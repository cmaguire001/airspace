use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use airspace_store::token::{mint_token, secret_eq};

use crate::backend::Backend;
use crate::http::{Request, Response};
use crate::pages::shell;

const COOKIE: &str = "airspace_session";
const SESSION_LIMIT: usize = 64;

pub(crate) struct Sessions {
    absolute_timeout: Duration,
    idle_timeout: Duration,
    table: Mutex<SessionTable>,
}

#[derive(Default)]
struct SessionTable {
    token: String,
    sessions: VecDeque<Session>,
}

struct Session {
    id: String,
    created: Instant,
    last_used: Instant,
}

impl SessionTable {
    fn find(&self, id: &str) -> Option<usize> {
        let mut found = None;
        for (index, session) in self.sessions.iter().enumerate() {
            let matches = secret_eq(session.id.as_bytes(), id.as_bytes());
            found = matches.then_some(index).or(found);
        }
        found
    }
}

impl Sessions {
    pub(crate) fn new(absolute_timeout: Duration, idle_timeout: Duration) -> Self {
        Self {
            absolute_timeout,
            idle_timeout,
            table: Mutex::default(),
        }
    }

    fn prune(&self, table: &mut SessionTable, now: Instant) {
        table.sessions.retain(|session| {
            now.duration_since(session.created) < self.absolute_timeout
                && now.duration_since(session.last_used) < self.idle_timeout
        });
    }

    fn create(&self, backend: &dyn Backend, token: &str) -> Response<'static> {
        let mut table = self.table.lock().unwrap_or_else(PoisonError::into_inner);
        if !backend.dashboard_token_matches(token) {
            return Response::html(401, shell::login(true));
        }

        if !secret_eq(table.token.as_bytes(), token.as_bytes()) {
            table.sessions.clear();
            token.clone_into(&mut table.token);
        }
        let now = Instant::now();
        self.prune(&mut table, now);
        let id = loop {
            let Ok(id) = mint_token() else {
                return Response::text(503, "Cannot create a dashboard session");
            };
            if !secret_eq(id.as_bytes(), token.as_bytes()) && table.find(&id).is_none() {
                break id;
            }
        };
        if table.sessions.len() == SESSION_LIMIT {
            table.sessions.pop_front();
        }
        let cookie = format!("{COOKIE}={id}; Path=/; HttpOnly; SameSite=Strict");
        table.sessions.push_back(Session {
            id,
            created: now,
            last_used: now,
        });
        Response::redirect_with_cookie(cookie)
    }

    pub(crate) fn token(&self, backend: &dyn Backend, id: &str, refresh: bool) -> Option<String> {
        let mut table = self.table.lock().unwrap_or_else(PoisonError::into_inner);
        let index = table.find(id)?;
        if !backend.dashboard_token_matches(&table.token) {
            *table = SessionTable::default();
            return None;
        }

        let now = Instant::now();
        let session = &mut table.sessions[index];
        if now.duration_since(session.created) >= self.absolute_timeout
            || now.duration_since(session.last_used) >= self.idle_timeout
        {
            table.sessions.remove(index);
            return None;
        }
        if refresh {
            session.last_used = now;
        }
        Some(table.token.clone())
    }

    pub(crate) fn logout(&self, request: &Request, host: &str) -> Response<'static> {
        if !same_origin(request, host) {
            return Response::text(403, "The request came from another site");
        }
        if let Some(id) = cookie(request) {
            let mut table = self.table.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(index) = table.find(id) {
                table.sessions.remove(index);
            }
        }
        Response::redirect_with_cookie(format!(
            "{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"
        ))
    }
}

pub(crate) struct Access<'a> {
    backend: &'a dyn Backend,
    sessions: &'a Sessions,
    credential: Credential,
}

enum Credential {
    Bearer(String),
    Session(String),
}

impl<'a> Access<'a> {
    pub(crate) fn new(
        request: &Request,
        backend: &'a dyn Backend,
        sessions: &'a Sessions,
    ) -> Option<Self> {
        let credential = if let Some(token) = bearer(request) {
            Credential::Bearer(token.to_owned())
        } else {
            Credential::Session(cookie(request)?.to_owned())
        };
        let access = Self {
            backend,
            sessions,
            credential,
        };
        access.check(true).then_some(access)
    }

    pub(crate) fn valid(&self) -> bool {
        self.check(false)
    }

    fn check(&self, refresh: bool) -> bool {
        match &self.credential {
            Credential::Bearer(token) => self.backend.dashboard_token_matches(token),
            Credential::Session(id) => self.sessions.token(self.backend, id, refresh).is_some(),
        }
    }
}

pub(crate) fn bearer(request: &Request) -> Option<&str> {
    let (scheme, token) = request.header("authorization")?.trim().split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

pub(crate) fn cookie(request: &Request) -> Option<&str> {
    request.header("cookie")?.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == COOKIE).then_some(value)
    })
}

pub(crate) fn same_origin(request: &Request, trusted_host: &str) -> bool {
    request
        .header("origin")
        .and_then(|origin| origin.strip_prefix("http://"))
        .is_some_and(|authority| same_authority(authority, trusted_host))
}

pub(crate) fn same_authority(left: &str, right: &str) -> bool {
    fn without_http_port(authority: &str) -> &str {
        authority
            .strip_suffix(":80")
            .filter(|host| !host.contains(':') || (host.starts_with('[') && host.ends_with(']')))
            .unwrap_or(authority)
    }
    without_http_port(left).eq_ignore_ascii_case(without_http_port(right))
}

pub(crate) fn login(
    request: &Request,
    backend: &dyn Backend,
    sessions: &Sessions,
    trusted_host: &str,
) -> Response<'static> {
    if !same_origin(request, trusted_host) {
        return Response::text(403, "The request came from another site");
    }
    let form = request.header("content-type").unwrap_or_default();
    if !form.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return Response::text(415, "Expected a login form");
    }
    let token = std::str::from_utf8(&request.body)
        .ok()
        .and_then(|body| body.strip_prefix("token="))
        .filter(|token| {
            token.len() == 64
                && token
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        });
    token.map_or_else(
        || Response::html(401, shell::login(true)),
        |token| sessions.create(backend, token),
    )
}
