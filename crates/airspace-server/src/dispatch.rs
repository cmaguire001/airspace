use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, Thread};

use airspace_engine::{CallerKind, Engine, EngineError, GateLint, Stdio};
use airspace_model::RequestId;
use airspace_proto::{Message, Request, Response, is_write, remote_allowed};
use airspace_store::{read_or_mint_token, token_matches};

use crate::ServeError;

/// Who sent a request. The socket server dispatches as `Local`; an HTTP front end forwards
/// as `Remote` with the token it received, and the token rule applies.
#[derive(Clone, PartialEq, Eq)]
pub enum Caller {
    Local,
    Remote { token: Option<String> },
}

/// A cloneable route to the engine thread; every request reaches the engine through it.
#[derive(Clone)]
pub struct EngineHandle {
    commands: Sender<Command>,
    stop: Arc<AtomicBool>,
    engine: Thread,
    token_file: Arc<Path>,
}

// Identifies one streaming attachment, so a stale disconnect cannot detach a newer client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Attachment {
    id: RequestId,
    generation: u64,
}

pub(crate) struct Dispatched {
    pub(crate) events: Receiver<Message>,
    pub(crate) attachment: Option<Attachment>,
}

enum Command {
    HasSubmission {
        token: String,
        reply: Sender<bool>,
    },
    Serve {
        caller: CallerKind,
        request: Box<Request>,
        lint: Option<Result<GateLint, EngineError>>,
        stdio: Option<Stdio>,
        reply: Sender<Dispatched>,
    },
    Detach(Attachment),
    Done(Attachment),
}

pub(crate) fn spawn_engine(
    mut engine: Engine,
    token_file: PathBuf,
    exits: Sender<ServeError>,
) -> Result<EngineHandle, ServeError> {
    let (commands, inbox) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let thread = thread::Builder::new()
        .name("airspace-engine".into())
        .spawn(move || {
            let _ = exits.send(engine_loop(&mut engine, &inbox, &thread_stop));
        })
        .map_err(|source| ServeError::io("start the engine thread", source))?;
    Ok(EngineHandle {
        commands,
        stop,
        engine: thread.thread().clone(),
        token_file: token_file.into(),
    })
}

fn engine_loop(engine: &mut Engine, inbox: &Receiver<Command>, stop: &AtomicBool) -> ServeError {
    let mut attachments = BTreeMap::new();
    let mut generation = 0;
    loop {
        if let Err(error) = engine.run_loop(stop) {
            return ServeError::Engine(error);
        }
        // Cleared before draining: a command queued after the drain raises the flag again.
        stop.store(false, Ordering::SeqCst);
        loop {
            match inbox.try_recv() {
                Ok(Command::HasSubmission { token, reply }) => {
                    let _ = reply.send(engine.submission_id(&token, None).is_ok());
                }
                Ok(Command::Serve {
                    caller,
                    request,
                    lint,
                    stdio,
                    reply,
                }) => {
                    let token = match request.as_ref() {
                        Request::CancelSubmission {
                            submission_token, ..
                        } => Some(submission_token.clone()),
                        request => request.submission_token().map(str::to_owned),
                    };
                    let dispatched = match serve(engine, caller, *request, stdio, lint) {
                        Ok((events, Some(id))) => {
                            generation += 1;
                            attachments.insert(id.clone(), generation);
                            Dispatched {
                                events,
                                attachment: Some(Attachment { id, generation }),
                            }
                        }
                        Ok((events, None)) => Dispatched {
                            events,
                            attachment: None,
                        },
                        Err(error) => {
                            let code = if matches!(error, EngineError::Internal(_))
                                && token
                                    .is_some_and(|token| engine.submission_id(&token, None).is_ok())
                            {
                                "outcome_unknown"
                            } else {
                                error.code()
                            };
                            Dispatched {
                                events: single(error_message(code, error.to_string())),
                                attachment: None,
                            }
                        }
                    };
                    let _ = reply.send(dispatched);
                }
                Ok(Command::Detach(attachment)) => {
                    if attachments.get(&attachment.id) == Some(&attachment.generation) {
                        attachments.remove(&attachment.id);
                        let _ = engine.detach(attachment.id);
                    }
                }
                Ok(Command::Done(attachment)) => {
                    if attachments.get(&attachment.id) == Some(&attachment.generation) {
                        attachments.remove(&attachment.id);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return ServeError::EngineStopped,
            }
        }
    }
}

fn serve(
    engine: &mut Engine,
    caller: CallerKind,
    request: Request,
    stdio: Option<Stdio>,
    lint: Option<Result<GateLint, EngineError>>,
) -> Result<(Receiver<Message>, Option<RequestId>), EngineError> {
    if matches!(request, Request::SubmitRun { .. }) && stdio.is_none() {
        return Err(EngineError::BadRequest(
            "submit_run requires three descriptors".into(),
        ));
    }
    let (id, stdio) = if let Some(id) = engine.existing_submission(&request)? {
        if let Some(events) = engine.queued_retry(&id) {
            return Ok((events, None));
        }
        (id, stdio)
    } else {
        match request {
            Request::Cancel { .. } | Request::CancelSubmission { .. } => {
                return Ok((engine.cancel_and_wait(request, caller)?, None));
            }
            Request::AttachSubmission {
                submission_token,
                fingerprint,
            } => {
                let id = engine.submission_id(&submission_token, fingerprint.as_deref())?;
                if fingerprint.is_some()
                    && let Some(events) = engine.queued_retry(&id)
                {
                    return Ok((events, None));
                }
                let stdio = stdio.filter(|_| engine.is_run(&id));
                (id, stdio)
            }
            Request::SubmitRun { .. } => (engine.submit_run(request, stdio.unwrap())?, None),
            Request::SubmitGate { .. } => {
                let id = match lint {
                    Some(lint) => engine.submit_linted_gate(request, lint?)?,
                    None => engine.submit_gate(request)?,
                };
                (id, None)
            }
            Request::SerialProve { .. } => (engine.submit_prove_as(request, caller)?, None),
            Request::SubmitRepro { .. } => (engine.submit_repro(request)?, None),
            Request::Attach { id } => (RequestId(id), stdio),
            request => {
                let reply = engine.control(Message::Request(request), caller)?;
                return Ok((single(reply), None));
            }
        }
    };
    let events = engine.attach(id.clone(), stdio)?;
    Ok((events, Some(id)))
}

impl EngineHandle {
    /// Applies the token rule to remote callers, then routes `request` to the engine; the
    /// receiver yields what a socket client would read, ending after the terminal or single reply.
    pub fn dispatch(
        &self,
        caller: Caller,
        request: Message,
    ) -> Result<Receiver<Message>, ServeError> {
        let dispatched = self.dispatch_with(caller, request, None)?;
        if let Some(attachment) = dispatched.attachment {
            self.done(attachment);
        }
        Ok(dispatched.events)
    }

    pub(crate) fn dispatch_with(
        &self,
        caller: Caller,
        request: Message,
        stdio: Option<Stdio>,
    ) -> Result<Dispatched, ServeError> {
        let refused = |code: &str, message: &str| {
            Ok(Dispatched {
                events: single(error_message(code, message)),
                attachment: None,
            })
        };
        let caller = match caller {
            Caller::Local => CallerKind::Local,
            Caller::Remote { token } => {
                if let Some((code, message)) = self.refuse_remote(&request, token.as_deref()) {
                    return refused(code, message);
                }
                CallerKind::Remote
            }
        };
        let Message::Request(request) = request else {
            return refused("bad_request", "expected a request");
        };
        if let Err(message) = request.validate() {
            return refused("bad_request", message);
        }
        match &request {
            Request::Hello { .. } => {
                return refused(
                    "bad_request",
                    "hello is only valid as a connection's first line",
                );
            }
            Request::SubmitRun { .. }
            | Request::Attach { .. }
            | Request::AttachSubmission { .. } => {}
            _ if stdio.is_some() => {
                return refused(
                    "bad_request",
                    "only submit_run and attach carry descriptors",
                );
            }
            Request::DashboardToken { rotate } => {
                let reply = match read_or_mint_token(&self.token_file, *rotate) {
                    Ok(token) => Message::Response(Response::Token { token }),
                    Err(error) => error_message(
                        "internal",
                        format!("dashboard token {}: {error}", self.token_file.display()),
                    ),
                };
                return Ok(Dispatched {
                    events: single(reply),
                    attachment: None,
                });
            }
            _ => {}
        }
        // Scan on the connection thread. The engine checks the token again before using the scan.
        let lint = match &request {
            Request::SubmitGate {
                repo,
                base: Some(base),
                submission_token,
                ..
            } if !self.has_submission(submission_token.as_deref())? => {
                Some(GateLint::scan(Path::new(repo), base))
            }
            _ => None,
        };
        let (reply, dispatched) = mpsc::channel();
        self.send(Command::Serve {
            caller,
            request: Box::new(request),
            lint,
            stdio,
            reply,
        })?;
        dispatched.recv().map_err(|_| ServeError::EngineStopped)
    }

    fn has_submission(&self, token: Option<&str>) -> Result<bool, ServeError> {
        let Some(token) = token else {
            return Ok(false);
        };
        let (reply, known) = mpsc::channel();
        self.send(Command::HasSubmission {
            token: token.to_owned(),
            reply,
        })?;
        known.recv().map_err(|_| ServeError::EngineStopped)
    }

    fn refuse_remote(
        &self,
        request: &Message,
        token: Option<&str>,
    ) -> Option<(&'static str, &'static str)> {
        if !remote_allowed(request) {
            return Some(("forbidden", "request is not allowed for remote callers"));
        }
        if !is_write(request) {
            return None;
        }
        match token {
            None => Some((
                "token_required",
                "remote writes require the dashboard token",
            )),
            Some(token) if token_matches(&self.token_file, token) => None,
            Some(_) => Some(("forbidden", "dashboard token does not match")),
        }
    }

    pub(crate) fn detach(&self, attachment: Attachment) {
        let _ = self.send(Command::Detach(attachment));
    }

    pub(crate) fn done(&self, attachment: Attachment) {
        let _ = self.send(Command::Done(attachment));
    }

    fn send(&self, command: Command) -> Result<(), ServeError> {
        self.commands
            .send(command)
            .map_err(|_| ServeError::EngineStopped)?;
        self.stop.store(true, Ordering::SeqCst);
        self.engine.unpark();
        Ok(())
    }
}

fn single(message: Message) -> Receiver<Message> {
    let (send, receive) = mpsc::channel();
    let _ = send.send(message);
    receive
}

pub(crate) fn error_message(code: &str, message: impl Into<String>) -> Message {
    Message::Response(Response::Error {
        code: code.into(),
        message: message.into(),
    })
}
