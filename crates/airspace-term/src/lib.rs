#![deny(unsafe_code)]

pub mod board;
pub mod level;
pub mod line;
pub mod palette;
pub mod progress;
pub mod report;

pub use board::{render_board, render_board_with_headroom, render_connecting, render_offline};
pub use level::{Level, detect};
pub use line::{LineInput, render_line};
pub use palette::{Role, paint};
pub use progress::{render_guard, render_progress};
pub use report::render_report;

use std::fmt;
use std::path::Path;

struct Line {
    output: String,
    remaining: usize,
    level: Level,
}

impl Line {
    fn new(level: Level, width: usize) -> Self {
        Self {
            output: String::new(),
            remaining: width,
            level,
        }
    }

    fn plain(&mut self, text: &str) {
        self.write(text, None);
    }

    fn styled(&mut self, text: &str, role: Role) {
        self.write(text, Some(role));
    }

    fn write(&mut self, text: &str, role: Option<Role>) {
        if self.remaining == 0 {
            return;
        }
        let mut end = text.len();
        for (offset, width) in column_widths(text) {
            if width > self.remaining {
                self.remaining = 0;
                end = offset;
                break;
            }
            self.remaining -= width;
        }

        let text = &text[..end];
        if !text.is_empty() {
            if let Some(role) = role {
                role.prefix(&mut self.output, self.level);
            }
            self.output.extend(text.chars().map(terminal_char));
            if role.is_some() {
                Role::reset(&mut self.output, self.level);
            }
        }
    }

    fn cells(&mut self, glyph: char, count: usize, role: Option<Role>) {
        let count = count.min(self.remaining);
        if count == 0 {
            return;
        }
        if let Some(role) = role {
            role.prefix(&mut self.output, self.level);
        }
        self.output.extend(std::iter::repeat_n(glyph, count));
        if role.is_some() {
            Role::reset(&mut self.output, self.level);
        }
        self.remaining -= count;
    }

    fn field(&mut self, text: &str, width: usize, gap: usize) {
        self.plain(text);
        self.cells(' ', width.saturating_sub(columns(text)).max(gap), None);
    }

    fn finish(self) -> String {
        self.output
    }
}

fn terminal_char(c: char) -> char {
    if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
        '�'
    } else {
        c
    }
}

fn columns(text: &str) -> usize {
    column_widths(text).map(|(_, width)| width).sum()
}

fn column_widths(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        let (offset, c) = chars.next()?;
        let mut width = column_width(terminal_char(c));
        if width == 1 && matches!(chars.peek(), Some((_, '\u{fe0f}' | '\u{20e3}'))) {
            width = 2;
        }
        Some((offset, width))
    })
}

// Ambiguous-width glyphs occupy one cell in the board's terminal palette.
fn column_width(c: char) -> usize {
    match c {
        '\u{0300}'..='\u{036f}'
        | '\u{1160}'..='\u{11ff}'
        | '\u{1ab0}'..='\u{1aff}'
        | '\u{1dc0}'..='\u{1dff}'
        | '\u{200b}'..='\u{200f}'
        | '\u{20d0}'..='\u{20ff}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{fe20}'..='\u{fe2f}'
        | '\u{e0100}'..='\u{e01ef}' => 0,
        '\u{1100}'..='\u{115f}'
        | '\u{231a}'..='\u{231b}'
        | '\u{2329}'..='\u{232a}'
        | '\u{23e9}'..='\u{23ec}'
        | '\u{23f0}'
        | '\u{23f3}'
        | '\u{25fd}'..='\u{25fe}'
        | '\u{2614}'..='\u{2615}'
        | '\u{2630}'..='\u{2637}'
        | '\u{2648}'..='\u{2653}'
        | '\u{267f}'
        | '\u{268a}'..='\u{268f}'
        | '\u{2693}'
        | '\u{26a1}'
        | '\u{26aa}'..='\u{26ab}'
        | '\u{26bd}'..='\u{26be}'
        | '\u{26c4}'..='\u{26c5}'
        | '\u{26ce}'
        | '\u{26d4}'
        | '\u{26ea}'
        | '\u{26f2}'..='\u{26f3}'
        | '\u{26f5}'
        | '\u{26fa}'
        | '\u{26fd}'
        | '\u{2705}'
        | '\u{270a}'..='\u{270b}'
        | '\u{2728}'
        | '\u{274c}'
        | '\u{274e}'
        | '\u{2753}'..='\u{2755}'
        | '\u{2757}'
        | '\u{2795}'..='\u{2797}'
        | '\u{27b0}'
        | '\u{27bf}'
        | '\u{2b1b}'..='\u{2b1c}'
        | '\u{2b50}'
        | '\u{2b55}'
        | '\u{2e80}'..='\u{a4cf}'
        | '\u{a960}'..='\u{a97c}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}'
        | '\u{fe10}'..='\u{fe19}'
        | '\u{fe30}'..='\u{fe6f}'
        | '\u{ff01}'..='\u{ff60}'
        | '\u{ffe0}'..='\u{ffe6}'
        | '\u{16fe0}'..='\u{18dff}'
        | '\u{1aff0}'..='\u{1b2ff}'
        | '\u{1d300}'..='\u{1d376}'
        | '\u{1f004}'
        | '\u{1f0cf}'
        | '\u{1f18e}'
        | '\u{1f191}'..='\u{1f19a}'
        | '\u{1f200}'..='\u{1faff}'
        | '\u{20000}'..='\u{3fffd}' => 2,
        _ => 1,
    }
}

fn repo_name(repo: &str) -> &str {
    Path::new(repo)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(repo)
}

const GIB: u64 = 1 << 30;

fn gibibytes(bytes: u64) -> (u64, u64) {
    let tenths = bytes / GIB * 10 + (bytes % GIB * 10 + GIB / 2) / GIB;
    (tenths / 10, tenths % 10)
}

fn short_size(bytes: u64) -> String {
    let (whole, fraction) = gibibytes(bytes);
    format!("{whole}.{fraction}G")
}

fn duration(ms: u64) -> String {
    let seconds = ms / 1_000;
    let fraction = ms % 1_000;
    let minutes = seconds / 60;
    if minutes >= 60 {
        format!("{}h{:02}m{:02}s", minutes / 60, minutes % 60, seconds % 60)
    } else if minutes > 0 {
        format!("{minutes}m{:02}s", seconds % 60)
    } else if fraction == 0 {
        format!("{seconds}s")
    } else if seconds == 0 {
        format!("{fraction}ms")
    } else {
        let fraction = format!("{fraction:03}");
        format!("{seconds}.{}s", fraction.trim_end_matches('0'))
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    fn parse(text: &str) -> Option<Self> {
        let [y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2, ..] = *text.as_bytes() else {
            return None;
        };
        let year = u16::from(pair(y1, y2)?) * 100 + u16::from(pair(y3, y4)?);
        let month = pair(m1, m2)?;
        let day = pair(d1, d2)?;
        let date = Self { year, month, day };
        (month >= 1 && day >= 1 && day <= date.days_in_month()).then_some(date)
    }

    fn days_in_month(self) -> u8 {
        match self.month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if self.year.is_multiple_of(4)
                && (!self.year.is_multiple_of(100) || self.year.is_multiple_of(400)) =>
            {
                29
            }
            2 => 28,
            _ => 0,
        }
    }

    fn next(self) -> Self {
        if self.day < self.days_in_month() {
            Self {
                day: self.day + 1,
                ..self
            }
        } else if self.month < 12 {
            Self {
                month: self.month + 1,
                day: 1,
                ..self
            }
        } else {
            Self {
                year: self.year + 1,
                month: 1,
                day: 1,
            }
        }
    }

    fn ordinal(self) -> i64 {
        let year = i64::from(self.year) - 1;
        let earlier_months: i64 = (1..self.month)
            .map(|month| i64::from(Self { month, ..self }.days_in_month()))
            .sum();
        365 * year + year.div_euclid(4) - year.div_euclid(100)
            + year.div_euclid(400)
            + earlier_months
            + i64::from(self.day)
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn pair(a: u8, b: u8) -> Option<u8> {
    (a.is_ascii_digit() && b.is_ascii_digit()).then(|| (a - b'0') * 10 + b - b'0')
}

fn timestamp_ms(text: &str) -> Option<i64> {
    let date = Date::parse(text)?;
    let [
        b'T' | b't',
        h1,
        h2,
        b':',
        m1,
        m2,
        b':',
        s1,
        s2,
        ref rest @ ..,
    ] = *text.as_bytes().get(10..)?
    else {
        return None;
    };
    let hour = i64::from(pair(h1, h2)?);
    let minute = i64::from(pair(m1, m2)?);
    let second = i64::from(pair(s1, s2)?);
    if hour >= 24 || minute >= 60 || second > 60 {
        return None;
    }
    let (millis, zone) = if let Some(fraction) = rest.strip_prefix(b".") {
        let length = fraction
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if length == 0 {
            return None;
        }
        let millis: i64 = fraction[..length.min(3)]
            .iter()
            .zip([100, 10, 1])
            .map(|(&digit, scale)| i64::from(digit - b'0') * scale)
            .sum();
        (millis, &fraction[length..])
    } else {
        (0, rest)
    };
    let offset = match zone {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let hours = i64::from(pair(*h1, *h2)?);
            let minutes = i64::from(pair(*m1, *m2)?);
            if hours >= 24 || minutes >= 60 {
                return None;
            }
            (hours * 60 + minutes) * if *sign == b'+' { 60 } else { -60 }
        }
        _ => return None,
    };
    Some(
        (date.ordinal() * 86_400 + hour * 3_600 + minute * 60 + second.min(59) - offset) * 1_000
            + millis,
    )
}
