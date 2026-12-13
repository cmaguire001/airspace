use std::sync::Arc;

use airspace_proto::{Message, Request as DaemonRequest, Response as DaemonResponse};

use crate::backend::{Backend, QueryError, query};
use crate::http::{IncomingRequest, Response};
use crate::pages::{
    Ctx, Page, PageError, PageRequest, Reach, Snapshot, gate, history, now, profiles, shell, states,
};
use crate::server::WebConfig;
use crate::{api, assets, auth, events};

pub(crate) type Render = fn(&PageRequest<'_>) -> Result<Page, PageError>;

enum View {
    Page(Render),
    Latest,
    FullLog,
}

fn view(path: &str) -> Option<(View, Vec<String>)> {
    let (view, params): (_, &[_]) = match path.split('/').collect::<Vec<_>>().as_slice() {
        ["", ""] => (View::Page(now::render), &[]),
        ["", "gates"] => (View::Page(gate::list), &[]),
        ["", "gates", "latest"] => (View::Latest, &[]),
        ["", "gates", id] if !id.is_empty() => (View::Page(gate::render), &[*id]),
        ["", "gates", id, "log", step, shard]
            if !id.is_empty() && !step.is_empty() && gate::shard_number(shard).is_some() =>
        {
            (View::FullLog, &[*id, *step, *shard])
        }
        ["", "profiles"] => (View::Page(profiles::render), &[]),
        ["", "profiles", name] if !name.is_empty() => (View::Page(profiles::render), &[*name]),
        ["", "history"] => (View::Page(history::render), &[]),
        _ => return None,
    };
    Some((view, params.iter().map(|param| (*param).into()).collect()))
}

pub(crate) fn read_snapshot(backend: &Arc<dyn Backend>) -> Result<Snapshot, QueryError> {
    let Message::Response(DaemonResponse::Status(status)) =
        query(backend, Message::Request(DaemonRequest::Status {}))?
    else {
        return Err(QueryError::Unavailable);
    };
    let Message::Response(DaemonResponse::Profiles(profiles)) =
        query(backend, Message::Request(DaemonRequest::ProfileList {}))?
    else {
        return Err(QueryError::Unavailable);
    };
    Ok(Snapshot {
        status: *status,
        profiles,
    })
}

pub(crate) fn route<'a>(
    incoming: IncomingRequest,
    backend: &'a Arc<dyn Backend>,
    config: &WebConfig,
    reach: &Reach,
    authorities: &[String],
) -> Response<'a> {
    let IncomingRequest {
        request,
        event_peer,
    } = incoming;
    let Some(host) = request.header("host").filter(|host| {
        authorities
            .iter()
            .any(|authority| host.eq_ignore_ascii_case(authority))
    }) else {
        return Response::text(421, "Unrecognized dashboard host");
    };
    let not_found = || Response::html(404, states::not_found(&request.path));
    if request.method == "POST" {
        if request.path == "/login" {
            return auth::login(&request, backend.as_ref(), host);
        }
        if request.path.starts_with("/api/") {
            return api::handle(&request, backend, host);
        }
    }
    if request.method != "GET" {
        return not_found();
    }
    if let Some(asset) = assets::get(&request.path) {
        return asset;
    }
    let ctx = Ctx {
        now: jiff::Timestamp::now(),
        zone: config.zone.clone(),
        reach: reach.clone(),
        config_path: config.config_path.clone(),
        host: Some(host.to_owned()),
    };
    let authorized = auth::bearer(&request)
        .or_else(|| auth::cookie(&request))
        .filter(|token| backend.dashboard_token_matches(token));
    if request.path == "/events" {
        let mut paths = request.query.iter().filter(|(key, _)| key == "view");
        let Some((_, path)) = paths.next().filter(|_| paths.next().is_none()) else {
            return not_found();
        };
        let Some((View::Page(render), params)) = view(path) else {
            return Response::html(404, states::not_found(path));
        };
        let Some(token) = authorized.map(str::to_owned) else {
            return Response::text(401, "Dashboard token required");
        };
        let Some(peer) = event_peer else {
            return Response::text(503, "Event stream unavailable");
        };
        let query = request
            .query
            .into_iter()
            .filter(|(key, _)| key != "view")
            .collect();
        return events::response(backend, ctx, render, params, query, (peer, token));
    }
    let Some((view, params)) = view(&request.path) else {
        return not_found();
    };

    if authorized.is_none() {
        return match view {
            View::FullLog => Response::text(401, "Dashboard token required"),
            _ => Response::html(401, shell::login(false)),
        };
    }

    let snapshot = match read_snapshot(backend) {
        Ok(snapshot) => snapshot,
        Err(error) => return page_error(&error.into(), &ctx, &request.path),
    };

    let path = request.path;
    let query = request.query;
    if let View::FullLog = view {
        return Response::try_stream("text/plain; charset=utf-8", move |writer| {
            let page_request = PageRequest {
                backend,
                snapshot: &snapshot,
                ctx: &ctx,
                params,
                query,
            };
            gate::full_log(&page_request, writer).map_err(|error| page_error(&error, &ctx, &path))
        });
    }

    let page_request = PageRequest {
        backend,
        snapshot: &snapshot,
        ctx: &ctx,
        params,
        query,
    };
    let response = match view {
        View::Page(render) => render(&page_request)
            .map(|page| Response::html(200, shell::document(&page, &snapshot, &ctx))),
        View::Latest => gate::latest(&page_request).map(Response::redirect),
        View::FullLog => unreachable!(),
    };
    response.unwrap_or_else(|error| page_error(&error, &ctx, &path))
}

fn page_error(error: &PageError, ctx: &Ctx, path: &str) -> Response<'static> {
    match error {
        PageError::NotFound => Response::html(404, states::not_found(path)),
        PageError::Backend(_) => Response::html(503, states::lost_contact(ctx, None)),
    }
}
