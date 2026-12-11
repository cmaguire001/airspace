use std::fmt::Write as _;

use crate::{Level, terminal_char};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Passed,
    Running,
    Waiting,
    Preempted,
    Failed,
    Idle,
    Cushion,
    Label,
}

impl Role {
    const fn style(self) -> (u8, u8, &'static str) {
        match self {
            Self::Passed => (151, 32, "✓"),
            Self::Running => (114, 92, "▶"),
            Self::Waiting => (222, 33, "…"),
            Self::Preempted => (216, 35, "↺"),
            Self::Failed => (174, 31, "✗"),
            Self::Idle => (65, 90, "·"),
            Self::Cushion => (109, 36, "┃"),
            Self::Label => (245, 90, ""),
        }
    }

    pub const fn glyph(self) -> &'static str {
        self.style().2
    }

    pub(crate) fn prefix(self, output: &mut String, level: Level) {
        let (index, code, _) = self.style();
        match level {
            Level::None => {}
            Level::Sixteen => write!(output, "\x1b[{code}m").unwrap(),
            Level::Ansi256 => write!(output, "\x1b[38;5;{index}m").unwrap(),
        }
    }

    pub(crate) fn reset(output: &mut String, level: Level) {
        if level != Level::None {
            output.push_str("\x1b[39m");
        }
    }
}

pub fn paint(text: &str, role: Role, level: Level) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut output = String::new();
    role.prefix(&mut output, level);
    output.extend(text.chars().map(terminal_char));
    Role::reset(&mut output, level);
    output
}
