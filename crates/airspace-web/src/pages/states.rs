use airspace_proto::GateDetail;
use jiff::Timestamp;

use super::{Ctx, shell};
use crate::html::Html;

pub fn lost_contact(_: &Ctx, _: Option<Timestamp>) -> Html {
    shell::wrap(
        "Offline",
        &Html::raw("<main><strong>Offline</strong></main>"),
    )
}

pub fn gate_finished(gate: &GateDetail, _: &Ctx) -> Html {
    Html::raw(format!(
        "<p><strong>Gate finished</strong> · {}</p>",
        Html::text(&gate.gate)
    ))
}

pub fn not_found(path: &str) -> Html {
    shell::wrap(
        "Not found",
        &Html::raw(format!(
            "<main><strong>Not found</strong> · {} <a href=\"/\">Now</a></main>",
            Html::text(path),
        )),
    )
}
