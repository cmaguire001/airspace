use crate::backend::Backend;
use crate::http::{Request, Response};
use crate::pages::shell;

const COOKIE: &str = "airspace_session";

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
        .is_some_and(|authority| authority.eq_ignore_ascii_case(trusted_host))
}

pub(crate) fn login(
    request: &Request,
    backend: &dyn Backend,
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
    if let Some(token) = token.filter(|token| backend.dashboard_token_matches(token)) {
        return Response::login(format!(
            "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict"
        ));
    }
    Response::html(401, shell::login(true))
}
