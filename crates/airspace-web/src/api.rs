use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use airspace_proto::{Message, Response as DaemonResponse};
use airspace_server::Caller;
use serde_json::{Value, json};

use crate::backend::Backend;
use crate::http::{Request, Response};

const REMOTE_WRITES: [&str; 12] = [
    "cancel",
    "limit",
    "hold_starts",
    "release_starts",
    "hold_threads",
    "release_threads",
    "profile_use",
    "serial_add",
    "serial_remove",
    "serial_dismiss",
    "serial_prove",
    "config_set",
];
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn handle(request: &Request, backend: &Arc<dyn Backend>) -> Response<'static> {
    let op = request.path.strip_prefix("/api/").unwrap_or_default();
    let Some(&op) = REMOTE_WRITES.iter().find(|&&known| known == op) else {
        return refuse(404, "unknown_op", "no such write");
    };
    if !same_origin(request) {
        return refuse(403, "cross_origin", "the request came from another site");
    }
    if !is_json(request.header("content-type")) {
        return refuse(415, "json_required", "the body must be application/json");
    }
    let Some(message) = parse(&request.body, op) else {
        return refuse(400, "bad_request", "the body does not describe this write");
    };
    let caller = Caller::Remote {
        token: bearer(request.header("authorization")),
    };
    answer(dispatch(backend, caller, message))
}

fn refuse(status: u16, code: &str, message: &str) -> Response<'static> {
    Response::json(status, &json!({ "code": code, "message": message }))
}

fn parse(body: &[u8], op: &str) -> Option<Message> {
    let Ok(Value::Object(mut fields)) = serde_json::from_slice(body) else {
        return None;
    };
    fields.insert("type".into(), op.into());
    match serde_json::from_value(Value::Object(fields)) {
        Ok(message @ Message::Request(_)) => Some(message),
        _ => None,
    }
}

fn is_json(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|value| {
        let media = value.split(';').next().unwrap_or_default().trim();
        media.eq_ignore_ascii_case("application/json")
    })
}

fn bearer(authorization: Option<&str>) -> Option<String> {
    let (scheme, token) = authorization?.trim().split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_owned())
}

// Absent Origin means a non-browser client; a browser always sends one on a POST.
fn same_origin(request: &Request) -> bool {
    let Some(origin) = request.header("origin") else {
        return true;
    };
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    let default_port = match scheme.to_ascii_lowercase().as_str() {
        "http" => 80,
        "https" => 443,
        _ => return false,
    };
    let host = request.header("host").unwrap_or_default();
    match (
        host_port(authority, default_port),
        host_port(host, default_port),
    ) {
        (Some(origin), Some(host)) => origin == host,
        _ => false,
    }
}

fn host_port(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        (host, after.strip_prefix(':'))
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port = match port {
        Some(port) => port.parse().ok()?,
        None => default_port,
    };
    (!host.is_empty() && !host.contains(['/', '@'])).then(|| (host.to_ascii_lowercase(), port))
}

enum Outcome {
    Reply(Box<Message>),
    Closed,
    Unavailable,
    NoAnswer,
}

fn dispatch(backend: &Arc<dyn Backend>, caller: Caller, message: Message) -> Outcome {
    let deadline = Instant::now() + REPLY_TIMEOUT;
    let backend = Arc::clone(backend);
    let (send, first) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("airspace-http-write".into())
        .spawn(move || {
            let events = match backend.dispatch(caller, message) {
                Ok(events) => events,
                Err(error) => {
                    let _ = send.send(Err(error));
                    return;
                }
            };
            let Ok(reply) = events.recv() else {
                let _ = send.send(Ok(None));
                return;
            };
            let streams = matches!(reply, Message::Response(DaemonResponse::Accepted { .. }));
            let _ = send.send(Ok(Some(reply)));
            // Dropping the receiver early would detach the request and cancel it after the grace.
            if streams {
                drain(&events);
            }
        });
    if spawned.is_err() {
        return Outcome::Unavailable;
    }
    match first.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(Ok(Some(reply))) => Outcome::Reply(Box::new(reply)),
        Ok(Ok(None)) => Outcome::Closed,
        Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => Outcome::Unavailable,
        Err(RecvTimeoutError::Timeout) => Outcome::NoAnswer,
    }
}

fn drain(events: &Receiver<Message>) {
    for event in events {
        if matches!(
            event,
            Message::Response(
                DaemonResponse::RunFinished { .. }
                    | DaemonResponse::GateFinished { .. }
                    | DaemonResponse::Error { .. }
            )
        ) {
            return;
        }
    }
}

fn answer(outcome: Outcome) -> Response<'static> {
    let reply = match outcome {
        Outcome::Reply(reply) => match *reply {
            Message::Response(reply) => reply,
            Message::Request(_) => {
                return refuse(500, "internal", "the daemon answered with a request");
            }
        },
        Outcome::Closed | Outcome::Unavailable => {
            return refuse(503, "daemon_unavailable", "the daemon is not answering");
        }
        Outcome::NoAnswer => {
            return refuse(
                504,
                "no_answer",
                "no answer within 10 s; the outcome is unknown",
            );
        }
    };
    match reply {
        DaemonResponse::Applied { op, detail } => {
            Response::json(200, &json!({ "op": op, "detail": detail }))
        }
        DaemonResponse::Accepted { id, state, .. } => {
            Response::json(202, &json!({ "id": id, "state": state }))
        }
        DaemonResponse::Error { code, message } => {
            let status = match code.as_str() {
                "token_required" => 401,
                "forbidden" => 403,
                "unknown_id" | "unknown_profile" => 404,
                "too_late" => 409,
                "bad_request" | "decl_invalid" => 400,
                _ => 500,
            };
            Response::json(status, &json!({ "code": code, "message": message }))
        }
        _ => refuse(500, "internal", "the daemon sent an unexpected reply"),
    }
}
