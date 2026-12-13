use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use airspace_model::format_size;
use airspace_proto::{NewWork, Priority, ProfileDoc, ProfilesDoc};
use serde_json::json;

use super::{Ctx, Page, PageError, PageRequest, Reach, Region, Tab, fmt, svg};
use crate::html::{Html, attr, esc};

const HALF_GIB: u64 = 1 << 29;
const HOLD_ICON: &str =
    r#"<svg class="i" viewBox="0 0 16 16" aria-hidden="true"><path d="M6 4v8m4-8v8"/></svg>"#;
const NEXT_ICON: &str =
    r#"<svg class="i" viewBox="0 0 16 16" aria-hidden="true"><path d="m6 4 4 4-4 4"/></svg>"#;
const MINUS_ICON: &str =
    r#"<svg class="i" viewBox="0 0 16 16" aria-hidden="true"><path d="M3.5 8h9"/></svg>"#;
const PLUS_ICON: &str =
    r#"<svg class="i" viewBox="0 0 16 16" aria-hidden="true"><path d="M8 3.5v9M3.5 8h9"/></svg>"#;
const DURATION_ID: &str = "use-duration";

pub fn render(request: &PageRequest<'_>) -> Result<Page, PageError> {
    let doc = &request.snapshot.profiles;
    let selected = match request.params.first() {
        Some(name) => Some(
            doc.profiles
                .iter()
                .find(|profile| profile.name == *name)
                .ok_or(PageError::NotFound)?,
        ),
        None => doc
            .profiles
            .iter()
            .find(|profile| profile.name == doc.active.name),
    };
    let host = &request.snapshot.status.host;
    Ok(Page {
        title: "Profiles".into(),
        tab: Tab::Profiles,
        regions: vec![
            list(doc, selected, host.threads),
            editor(
                selected,
                host.threads,
                host.mem_total,
                &request.ctx.config_path,
            ),
            machine(request.ctx),
        ],
    })
}

fn list(doc: &ProfilesDoc, selected: Option<&ProfileDoc>, threads: u32) -> Region {
    let mut rows = String::new();
    let default_first = doc
        .profiles
        .iter()
        .filter(|profile| profile.name == doc.default)
        .chain(
            doc.profiles
                .iter()
                .filter(|profile| profile.name != doc.default),
        );
    for profile in default_first {
        let name = esc(&profile.name);
        let current = selected.is_some_and(|chosen| chosen.name == profile.name);
        let (class, aria) = if current {
            (r#" class="sel""#, r#" aria-current="page""#)
        } else {
            ("", "")
        };
        let marks = match (profile.name == doc.active.name, profile.name == doc.default) {
            (true, true) => "<em>in use · default</em>",
            (true, false) => "<em>in use</em>",
            (false, true) => "<em>default</em>",
            (false, false) => "",
        };
        let (hold, held_label) = match profile.new_work {
            NewWork::Start => (String::new(), ""),
            NewWork::HoldHeavy => (
                format!(r#"<span class="hold-mark">{HOLD_ICON}heavy</span>"#),
                "; heavy starts held",
            ),
            NewWork::HoldAll => (
                format!(r#"<span class="hold-mark">{HOLD_ICON}all</span>"#),
                "; all starts held",
            ),
        };
        let margin = fmt::size(profile.margin_bytes);
        let label = format!(
            "airspace may use {} of {threads} threads; {margin} margin{held_label}",
            profile.max_threads,
        );
        let _ = write!(
            rows,
            r#"<li{class}><a class="nm" href="/profiles/{}" data-profile="{name}"{aria}>{}{marks}</a><p class="pc" aria-label="{}">{} · {margin}{hold}</p></li>"#,
            percent_encode(&profile.name),
            Html::text(&profile.name),
            attr(&label),
            svg::bar32(profile.max_threads, threads),
        );
    }
    let args = attr(&json!({ "key": "profiles.{name}.new_work", "value": "start" }).to_string());
    Region {
        id: "list".into(),
        html: Html::raw(format!(
            r#"<section class="p-list" data-region="list"><ul class="plist">{rows}<li class="add"><form class="new-profile" data-op="config_set" data-args="{args}" data-cmd="aspc config set profiles.{{name}}.new_work start" data-write>{PLUS_ICON}<input type="text" aria-label="New profile name" placeholder="New profile" required pattern="[A-Za-z0-9_\-]+" autocomplete="off" spellcheck="false"><button type="submit">Add</button></form></li></ul></section>"#,
        )),
    }
}

fn editor(
    profile: Option<&ProfileDoc>,
    threads: u32,
    mem_total: u64,
    config_path: &Path,
) -> Region {
    let Some(profile) = profile else {
        return Region {
            id: "editor".into(),
            html: Html::raw(r#"<section class="p-editor" data-region="editor"></section>"#),
        };
    };
    let name = &profile.name;
    let use_args = attr(&json!({ "name": name }).to_string());
    let use_cmd = attr(&format!("aspc profile use {}", shell_word(name)));
    let mut dials = String::new();
    dial(
        &mut dials,
        "Keep these CPUs free",
        &cpu_picker(profile, threads),
    );
    dial(&mut dials, "Thread cap", &thread_stepper(profile, threads));
    dial(
        &mut dials,
        "Memory margin",
        &margin_stepper(profile, mem_total),
    );
    dial(&mut dials, "New work", &new_work(profile));
    for (client, priority) in &profile.priority {
        dial(
            &mut dials,
            &format!("{client} priority"),
            &priority_control(profile, client, *priority),
        );
    }
    Region {
        id: "editor".into(),
        html: Html::raw(format!(
            r#"<section class="p-editor" data-region="editor"><div class="ed-head"><h2>{}</h2><form data-op="profile_use" data-args="{use_args}" data-cmd="{use_cmd}" data-write data-duration-source="{DURATION_ID}"><button type="submit">Use {}…</button></form></div>
<div id="{DURATION_ID}" class="for" data-duration-group data-write><span class="seg" role="group" aria-label="For"><button type="button" data-duration="" aria-pressed="true" aria-label="Until I switch back">∞</button><button type="button" data-duration="3600000" aria-pressed="false">1 h</button><button type="button" data-duration="7200000" aria-pressed="false">2 h</button><button type="button" data-duration="until" aria-pressed="false">Until…</button></span><input type="hidden" name="for_ms" value=""><input type="time" name="until" aria-label="Until" disabled hidden></div>
<div class="dials">{dials}</div>{}</section>"#,
            Html::text(name),
            Html::text(name),
            toml_block(profile, config_path),
        )),
    }
}

fn dial(out: &mut String, label: &str, control: &str) {
    let _ = write!(
        out,
        r#"<div class="dial"><span class="l">{}</span><span class="c">{control}</span></div>"#,
        Html::text(label),
    );
}

fn config_control(profile: &str, dial: &str, value: &str) -> (String, String) {
    let key = format!("profiles.{profile}.{dial}");
    let args = attr(&json!({ "key": key, "value": value }).to_string());
    let command = attr(&format!(
        "aspc config set {} {}",
        shell_word(&key),
        shell_word(value)
    ));
    (args, command)
}

fn cpu_picker(profile: &ProfileDoc, threads: u32) -> String {
    let selected = parse_cpus(&profile.keep_cpus, threads);
    let value = cpu_list(&selected);
    let (args, command) = config_control(&profile.name, "keep_cpus", &value);
    let cells: Vec<svg::Cell> = (0..threads)
        .map(|cpu| {
            if selected.contains(&cpu) {
                svg::Cell::Kept
            } else {
                svg::Cell::Free
            }
        })
        .collect();
    let ring = svg::ring(&cells, 92.0, 76.0, 2.2);
    let mut paths = String::new();
    for (cpu, piece) in (0_u32..).zip(ring.as_str().split("<path ").skip(1)) {
        let checked = selected.contains(&cpu);
        let tab = if cpu == 0 { 0 } else { -1 };
        let _ = write!(
            paths,
            r#"<path data-cpu="{cpu}" role="checkbox" aria-checked="{checked}" aria-label="CPU {cpu}" tabindex="{tab}" {piece}"#,
        );
    }
    let mut labels = String::new();
    for cpu in (0..threads).step_by(8) {
        let angle = (f64::from(cpu) + 0.5) * 360.0 / f64::from(threads);
        let (sin, cos) = angle.to_radians().sin_cos();
        let _ = write!(
            labels,
            r#"<text class="ix" x="{:.2}" y="{:.2}" text-anchor="middle" dominant-baseline="central">{cpu}</text>"#,
            100.0 + 57.0 * sin,
            100.0 - 57.0 * cos,
        );
    }
    let shown = if value.is_empty() { "none" } else { &value };
    format!(
        r#"<span class="cpupick" data-op="config_set" data-args="{args}" data-cmd="{command}" data-write><svg class="ring" viewBox="0 0 200 200" role="group" aria-label="CPUs kept free"><g>{paths}</g>{labels}</svg><code class="cpu-list">{}</code></span>"#,
        Html::text(shown),
    )
}

fn thread_stepper(profile: &ProfileDoc, threads: u32) -> String {
    let current = profile.max_threads;
    let down = (current > 1).then(|| current - 1);
    let up = (current < threads).then(|| current + 1);
    stepper(
        &profile.name,
        "max_threads",
        &current.to_string(),
        down.map(|value| value.to_string()),
        up.map(|value| value.to_string()),
        &format!(r#"{current} <span class="of">/ {threads}</span>"#),
        ("Fewer threads", "More threads"),
    )
}

fn margin_stepper(profile: &ProfileDoc, mem_total: u64) -> String {
    let current = profile.margin_bytes;
    let down = match current % HALF_GIB {
        0 => current.checked_sub(HALF_GIB),
        remainder => Some(current - remainder),
    };
    let up = (current / HALF_GIB + 1) * HALF_GIB;
    stepper(
        &profile.name,
        "margin",
        &gib(current),
        down.map(gib),
        (up <= mem_total).then(|| gib(up)),
        &Html::text(&fmt::size(current)).to_string(),
        ("Smaller margin", "Larger margin"),
    )
}

fn stepper(
    profile: &str,
    dial: &str,
    current: &str,
    down: Option<String>,
    up: Option<String>,
    shown: &str,
    labels: (&str, &str),
) -> String {
    let (_, command) = config_control(profile, dial, current);
    let button = |value: Option<String>, icon: &str, label: &str| match value {
        Some(value) => {
            let (args, command) = config_control(profile, dial, &value);
            format!(
                r#"<button type="button" data-op="config_set" data-args="{args}" data-cmd="{command}" data-write aria-label="{label}">{icon}</button>"#
            )
        }
        None => format!(
            r#"<button type="button" disabled aria-label="{label}" data-write>{icon}</button>"#
        ),
    };
    format!(
        r#"<span class="stepper" data-cmd="{command}">{}<span class="val">{shown}</span>{}</span>"#,
        button(down, MINUS_ICON, labels.0),
        button(up, PLUS_ICON, labels.1),
    )
}

fn new_work(profile: &ProfileDoc) -> String {
    let options = [
        (NewWork::Start, "Starts"),
        (NewWork::HoldHeavy, "Hold heavy"),
        (NewWork::HoldAll, "Hold all"),
    ];
    let mut out = String::from(r#"<span class="seg" role="group" aria-label="New work">"#);
    for (option, label) in options {
        let (args, command) = config_control(&profile.name, "new_work", new_work_value(option));
        let _ = write!(
            out,
            r#"<button type="button" aria-pressed="{}" data-op="config_set" data-args="{args}" data-cmd="{command}" data-write>{label}</button>"#,
            profile.new_work == option,
        );
    }
    out.push_str("</span>");
    out
}

fn priority_control(profile: &ProfileDoc, client: &str, current: Priority) -> String {
    let options = [
        (Priority::Low, "Low"),
        (Priority::Normal, "Normal"),
        (Priority::High, "High"),
    ];
    let mut out = format!(
        r#"<span class="seg" role="group" aria-label="{} priority">"#,
        attr(client),
    );
    for (option, label) in options {
        let pressed = current == option;
        if is_bare_key(client) {
            let (args, command) = config_control(
                &profile.name,
                &format!("priority.{client}"),
                priority_value(option),
            );
            let _ = write!(
                out,
                r#"<button type="button" aria-pressed="{pressed}" data-op="config_set" data-args="{args}" data-cmd="{command}" data-write>{label}</button>"#,
            );
        } else {
            let _ = write!(
                out,
                r#"<button type="button" aria-pressed="{pressed}" disabled>{label}</button>"#,
            );
        }
    }
    out.push_str("</span>");
    out
}

fn toml_block(profile: &ProfileDoc, config_path: &Path) -> String {
    let mut text = format!(
        r#"<span class="h">[profiles.{}]</span>"#,
        esc(&toml_key(&profile.name)),
    );
    let mut line = |key: &str, value: String| {
        let _ = write!(text, "\n<span class=\"k\">{key:<11}</span> = {value}");
    };
    let string = |value: &str| format!(r#"<span class="s">{}</span>"#, esc(&toml_string(value)));
    line("keep_cpus", string(&profile.keep_cpus));
    line("max_threads", profile.max_threads.to_string());
    line("margin", string(&gib(profile.margin_bytes)));
    line("new_work", string(new_work_value(profile.new_work)));
    if !profile.priority.is_empty() {
        let entries: Vec<String> = profile
            .priority
            .iter()
            .map(|(client, priority)| {
                format!(
                    "{} = {}",
                    esc(&toml_key(client)),
                    string(priority_value(*priority))
                )
            })
            .collect();
        line("priority", format!("{{ {} }}", entries.join(", ")));
    }
    format!(
        r#"<details class="file"><summary>{NEXT_ICON}<code>{}</code></summary><div class="toml">{text}</div></details>"#,
        Html::text(&config_path.display().to_string()),
    )
}

fn machine(ctx: &Ctx) -> Region {
    let Reach { bound, lan_on } = &ctx.reach;
    let mut chips = String::new();
    for addr in bound {
        let _ = write!(chips, r#"<span class="on">{addr}</span>"#);
    }
    chips.push_str(&chip("LAN", *lan_on));
    chips.push_str(&chip("tailscale", is_tailnet(ctx.host.as_deref())));
    Region {
        id: "machine".into(),
        html: Html::raw(format!(
            r#"<section class="p-machine" data-region="machine"><h2>This machine</h2><ul class="kv"><li><span>Dashboard reach</span><span class="v reach">{chips}</span></li></ul></section>"#,
        )),
    }
}

fn chip(name: &str, active: bool) -> String {
    let (class, state) = if active {
        ("on", "active")
    } else {
        ("off", "off")
    };
    format!(r#"<span class="{class}" aria-label="{name} {state}">{name}</span>"#)
}

fn is_tailnet(host: Option<&str>) -> bool {
    let Some(host) = host else { return false };
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
        _ => host,
    };
    name.trim_end_matches('.')
        .to_ascii_lowercase()
        .ends_with(".ts.net")
}

fn gib(bytes: u64) -> String {
    if bytes.is_multiple_of(HALF_GIB) {
        let halves = bytes / HALF_GIB;
        let tenth = if halves.is_multiple_of(2) { "" } else { ".5" };
        format!("{}{tenth}GiB", halves / 2)
    } else {
        format_size(bytes)
    }
}

fn new_work_value(work: NewWork) -> &'static str {
    match work {
        NewWork::Start => "start",
        NewWork::HoldHeavy => "hold-heavy",
        NewWork::HoldAll => "hold-all",
    }
}

fn priority_value(priority: Priority) -> &'static str {
    match priority {
        Priority::Low => "low",
        Priority::Normal => "normal",
        Priority::High => "high",
    }
}

fn parse_cpus(list: &str, threads: u32) -> BTreeSet<u32> {
    let mut cpus = BTreeSet::new();
    let Some(highest) = threads.checked_sub(1) else {
        return cpus;
    };
    for part in list.split(',') {
        let (start, end) = if let Some((start, end)) = part.split_once('-') {
            (start.trim().parse().ok(), end.trim().parse().ok())
        } else {
            let single: Option<u32> = part.trim().parse().ok();
            (single, single)
        };
        if let (Some(start), Some(end)) = (start, end) {
            cpus.extend(start..=end.min(highest));
        }
    }
    cpus
}

fn cpu_list(cpus: &BTreeSet<u32>) -> String {
    let mut out = String::new();
    let mut iter = cpus.iter().copied().peekable();
    while let Some(start) = iter.next() {
        let mut end = start;
        while iter.next_if_eq(&(end + 1)).is_some() {
            end += 1;
        }
        if !out.is_empty() {
            out.push(',');
        }
        let _ = if end == start {
            write!(out, "{start}")
        } else {
            write!(out, "{start}-{end}")
        };
    }
    out
}

fn is_bare_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

fn toml_key(key: &str) -> String {
    if is_bare_key(key) {
        key.into()
    } else {
        toml_string(key)
    }
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn shell_word(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.,".contains(&byte))
    {
        value.into()
    } else {
        format!("'{}'", value.replace('\'', "'\"'\"'"))
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}
