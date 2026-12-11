use airspace_term::{Level, detect};

fn level(no_color: Option<&str>, term: Option<&str>, colorterm: Option<&str>, tty: bool) -> Level {
    detect(
        |key| match key {
            "NO_COLOR" => no_color,
            "TERM" => term,
            "COLORTERM" => colorterm,
            _ => panic!("unexpected environment lookup: {key}"),
        },
        tty,
    )
}

#[test]
fn nonempty_no_color_takes_precedence_over_terminal_capability() {
    for value in ["1", "0", " "] {
        assert_eq!(
            level(Some(value), Some("xterm-256color"), Some("truecolor"), true),
            Level::None
        );
    }
}

#[test]
fn dumb_term_overrides_colorterm() {
    assert_eq!(
        level(None, Some("dumb"), Some("truecolor"), true),
        Level::None
    );
}

#[test]
fn nonterminal_overrides_colour_advertising() {
    assert_eq!(
        level(None, Some("xterm-256color"), Some("truecolor"), false),
        Level::None
    );
    assert_eq!(level(None, None, None, false), Level::None);
}

#[test]
fn empty_no_color_does_not_disable_either_capability_source() {
    assert_eq!(
        level(Some(""), Some("xterm-256color"), None, true),
        Level::Ansi256
    );
    assert_eq!(
        level(Some(""), None, Some("truecolor"), true),
        Level::Ansi256
    );
}

#[test]
fn either_capability_variable_can_name_either_high_colour_level() {
    assert_eq!(
        level(None, Some("xterm-256color"), None, true),
        Level::Ansi256
    );
    assert_eq!(
        level(None, Some("xterm-truecolor"), None, true),
        Level::Ansi256
    );
    assert_eq!(level(None, None, Some("256color"), true), Level::Ansi256);
    assert_eq!(level(None, None, Some("24bit"), true), Level::Ansi256);
}

#[test]
fn missing_empty_or_unrecognized_capabilities_fall_back_to_sixteen() {
    for (term, colorterm) in [
        (None, None),
        (Some(""), Some("")),
        (Some("xterm"), Some("colour")),
        (Some("xterm-1256colors"), Some("nottruecolor")),
    ] {
        assert_eq!(level(None, term, colorterm, true), Level::Sixteen);
    }
}

#[test]
fn detection_is_per_call_and_accepts_owned_env_values() {
    for is_terminal in [true, false, true] {
        let level = detect(
            |key| (key == "TERM").then(|| String::from("xterm")),
            is_terminal,
        );
        assert_eq!(
            level,
            if is_terminal {
                Level::Sixteen
            } else {
                Level::None
            }
        );
    }
}

#[test]
fn any_nonempty_no_color_value_including_non_utf8_disables_colour() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;

    assert_eq!(
        detect(
            |key| (key == "NO_COLOR").then(|| OsString::from_vec(vec![0xff])),
            true
        ),
        Level::None
    );
}
