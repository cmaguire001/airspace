pub const SERIAL_REASON: &str = "fails when run beside other shards; passes alone";

pub const RACE_NOTE: &str =
    "A parallel-only failure may be a real race in product code, not only test interference.";

/// A unit the runtime guard found failing beside other shards and passing alone, shaped like an
/// `airspace.serial.toml` entry; `since` is a `YYYY-MM-DD` local date.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SerialProposal {
    pub step: String,
    pub unit: String,
    pub reason: String,
    pub evidence: String,
    pub since: String,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuardResult {
    pub unit: String,
    pub failed_in_parallel: bool,
    pub passed_alone: bool,
}

pub(crate) fn proposal(
    step: &str,
    unit: &str,
    gate_id: &str,
    parallel_exit: Option<i32>,
    today: &str,
) -> SerialProposal {
    let parallel = if parallel_exit.is_some() {
        "failed in parallel"
    } else {
        "timed out in parallel"
    };
    SerialProposal {
        step: step.to_owned(),
        unit: unit.to_owned(),
        reason: SERIAL_REASON.to_owned(),
        evidence: format!("gate {gate_id}: {parallel}, passed alone"),
        since: today.to_owned(),
        note: Some(RACE_NOTE.to_owned()),
    }
}

pub(crate) fn over_limit_note(units: u32, max: u32) -> String {
    format!(
        "{units} units failed in parallel; the guard re-runs at most {max} per step alone, \
         so the step fails"
    )
}
