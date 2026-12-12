use airspace_proto::{GateDetail, Outcome};
use jiff::Timestamp;

use super::{Ctx, fmt, shell};
use crate::html::{Html, attr};

const WAIT_ICON: &str = r#"<svg class="i" viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="5.6" stroke-dasharray="2.2 2.6"/><circle cx="8" cy="2.4" r="1.4" fill="currentColor" stroke="none"/></svg>"#;
const PASS_ICON: &str =
    r#"<svg class="i" viewBox="0 0 16 16" aria-hidden="true"><path d="m3.4 8 3 3 6.2-6.3"/></svg>"#;
const FAIL_ICON: &str = r#"<svg class="i" viewBox="0 0 16 16" aria-hidden="true"><path d="m4.4 4.4 7.2 7.2m0-7.2-7.2 7.2"/></svg>"#;

pub fn lost_contact(ctx: &Ctx, last: Option<Timestamp>) -> Html {
    shell::wrap(
        "Offline",
        &Html::raw(format!(
            r#"<main class="body" data-live data-reload-on-contact>{}</main>"#,
            offline_banner(ctx, last, false)
        )),
    )
}

pub(super) fn offline_banner(ctx: &Ctx, last: Option<Timestamp>, hidden: bool) -> Html {
    let (label, reading) = match last {
        Some(last) => (
            format!(
                "Offline · {} s",
                ctx.now.duration_since(last).as_secs().max(0)
            ),
            format!(
                "last reading {} · retrying",
                fmt::clock_seconds(last, &ctx.zone)
            ),
        ),
        None => ("Offline".into(), "retrying".into()),
    };
    let hidden = if hidden { " hidden" } else { "" };
    let zone = ctx.zone.iana_name().unwrap_or_default();
    let offset = ctx.zone.to_offset(last.unwrap_or(ctx.now)).seconds();
    let sampled_at = last.map_or_else(String::new, |time| time.to_string());
    Html::raw(format!(
        r#"<div class="lost" data-offline data-zone="{}" data-offset="{offset}" data-sampled-at="{sampled_at}" role="status"{hidden}>{WAIT_ICON}<p><strong data-offline-label>{label}</strong> <span class="when" data-offline-last>{reading}</span></p></div>"#,
        attr(zone)
    ))
}

pub fn gate_finished(gate: &GateDetail, _: &Ctx) -> Html {
    let outcome = gate
        .result
        .as_ref()
        .map(|result| result.outcome)
        .or(gate.outcome);
    let wall = gate.result.as_ref().map_or(0, |result| result.wall_ms);
    let wall_time = fmt::elapsed(wall);
    let id = Html::text(&gate.id);
    let project = Html::text(fmt::repo_name(&gate.repo));
    let step = Html::text(&gate.gate);
    let (class, icon, label) = match outcome {
        Some(Outcome::Passed) => ("passed", PASS_ICON, "passed"),
        Some(Outcome::Failed) => ("failed", FAIL_ICON, "failed"),
        Some(Outcome::Cancelled) => ("failed", FAIL_ICON, "cancelled"),
        Some(Outcome::Deadline) => ("failed", FAIL_ICON, "deadline"),
        Some(Outcome::Preempted) => ("failed", FAIL_ICON, "preempted"),
        Some(Outcome::ResourceInterrupted) => ("failed", FAIL_ICON, "interrupted"),
        Some(Outcome::Skipped) => ("failed", FAIL_ICON, "skipped"),
        Some(Outcome::Error) => ("failed", FAIL_ICON, "error"),
        _ => ("failed", FAIL_ICON, "finished"),
    };
    let comparison = if let Some(result) = gate
        .result
        .as_ref()
        .filter(|result| result.outcome == Outcome::Passed)
    {
        let serial = result
            .steps
            .iter()
            .flat_map(|step| &step.shards)
            .map(|shard| u128::from(shard.duration_ms))
            .sum();
        let maximum = u128::from(wall).max(serial);
        let serial_time = fmt::elapsed_total(serial);
        let wall_width = width(u128::from(wall), maximum);
        let serial_width = width(serial, maximum);
        format!(
            r#"<div class="vs" role="img" aria-label="{wall_time} with airspace, {serial_time} one at a time"><span>with airspace</span><span class="tr"><i style="width:{wall_width}"></i></span><b>{wall_time}</b><span>one at a time</span><span class="tr"><i class="ghost" style="width:{serial_width}"></i></span><b>{serial_time}</b></div>"#
        )
    } else {
        String::new()
    };
    Html::raw(format!(
        r#"<div class="toast {class}"><span class="ic">{icon}</span><div><p><strong>{project} {step} <code>{id}</code> {label} · {wall_time}</strong></p>{comparison}</div></div>"#
    ))
}

fn width(value: u128, maximum: u128) -> String {
    if maximum == 0 {
        return "0.0%".into();
    }
    if value == maximum {
        return "100%".into();
    }
    let rounded = (value * 1000 + maximum / 2) / maximum;
    format!("{}.{:01}%", rounded / 10, rounded % 10)
}

pub fn not_found(path: &str) -> Html {
    shell::wrap(
        "Not found",
        &Html::raw(format!(
            r#"<main class="body"><strong>Not found</strong> · {} <a href="/">Now</a></main>"#,
            Html::text(path),
        )),
    )
}
