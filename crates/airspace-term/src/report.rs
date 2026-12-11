use std::collections::BTreeMap;

use airspace_proto::{HistoryDoc, HourlyUse, MemoryMode};

use crate::{Date, Level, Line, Role, duration, paint, repo_name, short_size, timestamp_ms};

pub fn render_report(history: &HistoryDoc, level: Level) -> String {
    let gates = &history.gates;
    let mut rows = vec![labelled(
        level,
        "gates",
        &format!(
            "{} · {} with airspace · {} one at a time",
            gates.count,
            duration(gates.wall_ms),
            duration(gates.one_at_a_time_ms)
        ),
    )];
    rows.push(paint("hourly use (UTC)", Role::Label, level));
    rows.extend(hourly_rows(history, level));
    rows.push(labelled(
        level,
        "held windows",
        &history.held_windows.len().to_string(),
    ));
    for hold in &history.held_windows {
        rows.push(text_row(
            level,
            &format!(
                "  {}  {} thr  {} → {}",
                hold.purpose,
                hold.threads,
                hold.from,
                hold.to.as_deref().unwrap_or("ongoing")
            ),
        ));
    }
    rows.push(paint("waiting per day (UTC)", Role::Label, level));
    for wait in &history.waiting_per_day {
        let mut line = Line::new(level, usize::MAX);
        line.plain(&format!("  {}  ", wait.day));
        line.styled(&duration(wait.waited_ms), Role::Waiting);
        for (reason, ms) in &wait.by_reason {
            line.plain(" · ");
            line.plain(&format!("{reason} {}", duration(*ms)));
        }
        rows.push(line.finish());
    }
    rows.push(paint("slowest units", Role::Label, level));
    for unit in &history.slowest_units {
        rows.push(text_row(
            level,
            &format!(
                "  {}  {}  {}  {} median · {} runs",
                repo_name(&unit.repo),
                unit.step,
                unit.unit,
                duration(unit.median_ms),
                unit.runs
            ),
        ));
    }
    let memory = &history.memory;
    let mode = match memory.mode {
        MemoryMode::Shadow => "shadow",
        MemoryMode::Enforce => "enforce",
    };
    rows.push(labelled(
        level,
        "memory model",
        &format!(
            "{mode} · {}/{} days recorded · {} paused · {} waited · {} stopped",
            memory.days_recorded,
            memory.days_required,
            memory.paused_starts,
            memory.waited_starts,
            memory.stops.len(),
        ),
    ));
    for stop in &memory.stops {
        let context = [stop.repo.as_deref().map(repo_name), stop.step.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  ");
        let mut line = Line::new(level, usize::MAX);
        line.plain(&format!("  {}  {}  ", stop.ts, stop.job));
        if !context.is_empty() {
            line.plain(&format!("{context}  "));
        }
        line.styled(&short_size(stop.bytes), Role::Preempted);
        rows.push(line.finish());
    }
    rows.join("\n")
}

fn labelled(level: Level, label: &str, value: &str) -> String {
    let mut line = Line::new(level, usize::MAX);
    line.styled(label, Role::Label);
    line.plain("  ");
    line.plain(value);
    line.finish()
}

fn text_row(level: Level, text: &str) -> String {
    let mut line = Line::new(level, usize::MAX);
    line.plain(text);
    line.finish()
}

fn hourly_rows(history: &HistoryDoc, level: Level) -> impl Iterator<Item = String> {
    const IDLE_DAY: [char; 24] = ['·'; 24];
    const MS_PER_HOUR: i64 = 3_600_000;
    const MS_PER_DAY: i64 = 24 * MS_PER_HOUR;

    let mut days = BTreeMap::new();
    if let Some((mut day, end)) = Date::parse(&history.from).zip(Date::parse(&history.to)) {
        for _ in 0..=history.days {
            let end_at_midnight =
                timestamp_ms(&history.to).is_some_and(|ms| ms.rem_euclid(MS_PER_DAY) == 0);
            if day > end || (day == end && end_at_midnight) {
                break;
            }
            days.insert(day, IDLE_DAY);
            day = day.next();
        }
    }
    for sample in &history.hourly {
        if let Some((day, ms)) = Date::parse(&sample.hour).zip(timestamp_ms(&sample.hour)) {
            let hour = usize::try_from(ms.rem_euclid(MS_PER_DAY) / MS_PER_HOUR).unwrap();
            days.entry(day).or_insert(IDLE_DAY)[hour] = hourly_cell(sample);
        }
    }
    days.into_iter().map(move |(day, cells)| {
        let mut line = Line::new(level, usize::MAX);
        line.plain("  ");
        line.styled(&day.to_string(), Role::Label);
        line.plain("  ");
        for run in cells.chunk_by(|a, b| a == b) {
            let role = if run[0] == '·' {
                Role::Idle
            } else {
                Role::Running
            };
            line.cells(run[0], run.len(), Some(role));
        }
        line.finish()
    })
}

fn hourly_cell(sample: &HourlyUse) -> char {
    const BARS: [char; 9] = ['·', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if sample.threads == 0 || !sample.busy_avg.is_finite() {
        return '·';
    }
    let fraction = (sample.busy_avg / f64::from(sample.threads)).clamp(0.0, 1.0);
    // Round up so that a measured nonzero load always has a visible mark.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = (fraction * 8.0).ceil() as usize;
    BARS[index]
}
