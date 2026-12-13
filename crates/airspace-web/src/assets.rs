use crate::http::Response;

const CSS: &str = concat!(
    include_str!("../assets/css/base.css"),
    include_str!("../assets/css/now.css"),
    include_str!("../assets/css/gate.css"),
    include_str!("../assets/css/profiles.css"),
    include_str!("../assets/css/history.css"),
);
const JS: &str = concat!(
    include_str!("../assets/js/base.js"),
    include_str!("../assets/js/profiles.js"),
);

pub(crate) fn get(path: &str) -> Option<Response<'static>> {
    let (content_type, bytes): (_, &[u8]) = match path {
        "/assets/app.css" => ("text/css; charset=utf-8", CSS.as_bytes()),
        "/assets/app.js" => ("text/javascript; charset=utf-8", JS.as_bytes()),
        "/assets/fonts/inter-latin.woff2" => (
            "font/woff2",
            include_bytes!("../assets/fonts/inter-latin.woff2"),
        ),
        "/assets/fonts/jetbrains-mono-latin.woff2" => (
            "font/woff2",
            include_bytes!("../assets/fonts/jetbrains-mono-latin.woff2"),
        ),
        "/assets/fonts/OFL-Inter.txt" => (
            "text/plain; charset=utf-8",
            include_bytes!("../assets/fonts/OFL-Inter.txt"),
        ),
        "/assets/fonts/OFL-JetBrainsMono.txt" => (
            "text/plain; charset=utf-8",
            include_bytes!("../assets/fonts/OFL-JetBrainsMono.txt"),
        ),
        "/favicon.svg" => (
            "image/svg+xml",
            include_bytes!("../../../packaging/icons/airspace-32.svg"),
        ),
        "/apple-touch-icon.png" => (
            "image/png",
            include_bytes!("../../../packaging/icons/airspace-128.png"),
        ),
        _ => return None,
    };
    Some(Response::bytes(200, content_type, bytes).no_cache())
}
