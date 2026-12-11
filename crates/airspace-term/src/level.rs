#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level {
    None,
    Sixteen,
    Ansi256,
}

pub fn detect<S: AsRef<OsStr>>(get_env: impl Fn(&str) -> Option<S>, is_terminal: bool) -> Level {
    if !is_terminal || get_env("NO_COLOR").is_some_and(|value| !value.as_ref().is_empty()) {
        return Level::None;
    }

    let term = get_env("TERM");
    if term.as_ref().is_some_and(|value| value.as_ref() == "dumb") {
        return Level::None;
    }

    if term.is_some_and(|value| high_color(value.as_ref()))
        || get_env("COLORTERM").is_some_and(|value| high_color(value.as_ref()))
    {
        Level::Ansi256
    } else {
        Level::Sixteen
    }
}

fn high_color(value: &OsStr) -> bool {
    let Some(value) = value.to_str() else {
        return false;
    };
    value
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "256color" | "256colors" | "truecolor" | "24bit"
            )
        })
}
use std::ffi::OsStr;
