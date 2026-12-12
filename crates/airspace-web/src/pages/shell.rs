use std::fmt::Write as _;

use super::{Ctx, Page, Region, Snapshot, Tab};
use crate::html::Html;

pub fn document(page: &Page, snapshot: &Snapshot, ctx: &Ctx) -> Html {
    let mut body = header(snapshot, ctx).html.to_string();
    body.push_str("<nav aria-label=\"Sections\">");
    for (tab, name, path) in [
        (Tab::Now, "Now", "/"),
        (Tab::Gates, "Gates", "/gates"),
        (Tab::Profiles, "Profiles", "/profiles"),
        (Tab::History, "History", "/history"),
    ] {
        let current = if page.tab == tab {
            " aria-current=\"page\""
        } else {
            ""
        };
        let _ = write!(body, "<a href=\"{path}\"{current}>{name}</a>");
    }
    body.push_str("</nav><main>");
    for region in &page.regions {
        body.push_str(region.html.as_str());
    }
    body.push_str("</main>");
    wrap(&page.title, &Html::raw(body))
}

pub fn header(snapshot: &Snapshot, _: &Ctx) -> Region {
    Region {
        id: "header".into(),
        html: Html::raw(format!(
            "<header data-region=\"header\"><span>{}</span> <span>{}</span></header>",
            Html::text(&snapshot.status.host.name),
            Html::text(&snapshot.profiles.active.name),
        )),
    }
}

pub(super) fn wrap(title: &str, body: &Html) -> Html {
    Html::raw(format!(
        "<!doctype html><html lang=\"en\" class=\"view-only\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{}</title><link rel=\"stylesheet\" href=\"/assets/app.css\">\
         <link rel=\"icon\" href=\"/favicon.svg\"><link rel=\"apple-touch-icon\" href=\"/apple-touch-icon.png\">\
         <script src=\"/assets/app.js\" defer></script></head><body>{body}</body></html>",
        Html::text(title),
    ))
}
