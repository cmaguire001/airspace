use airspace_proto::StatusDoc;

use crate::{Level, Line, Role};

#[derive(Clone, Copy, Debug)]
pub enum LineInput<'a> {
    Status {
        status: &'a StatusDoc,
        default_profile: &'a str,
    },
    Off,
    Skew,
}

pub fn render_line(input: LineInput<'_>, level: Level) -> String {
    let mut line = Line::new(level, 60);
    match input {
        LineInput::Off => line.styled("airspace off", Role::Idle),
        LineInput::Skew => line.styled("airspace skew", Role::Waiting),
        LineInput::Status {
            status,
            default_profile,
        } => {
            line.styled(&format!("{} idle", status.free_threads), Role::Idle);
            if !status.running.is_empty() {
                line.plain(" · ");
                line.styled(&format!("{} running", status.running.len()), Role::Running);
            }
            if let Some(first) = status.queued.first() {
                line.plain(" · ");
                line.styled(
                    &format!("{} queued ({})", status.queued.len(), first.reason),
                    Role::Waiting,
                );
            }
            if status.profile.name != default_profile {
                line.plain(" · ");
                line.styled(&status.profile.name, Role::Label);
            }
            if status.holds.starts.is_some() {
                line.plain(" · ");
                line.styled("hold", Role::Waiting);
            }
        }
    }
    line.finish()
}
