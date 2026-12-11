use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use airspace_proto::{
    DailyWait, GateResult, HeldWindow, HistoryDoc, HistoryGates, HistoryMemory, HourlyUse,
    MemoryMode, MemoryStop, SlowUnit, WaitEvent,
};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, de::DeserializeOwned};

use crate::ledger::{LEDGER, visit_records};
use crate::{LedgerRecord, RequestResult, StoreError};

const HOUR_NS: i128 = 3_600_000_000_000;
const MEMORY_DAYS_REQUIRED: u32 = 7;

pub fn summarise(state_dir: &Path, days: u32, now: Timestamp) -> Result<HistoryDoc, StoreError> {
    let from = now
        .checked_sub(SignedDuration::from_secs(i64::from(days) * 86_400))
        .unwrap_or(Timestamp::MIN);
    let period = from..now;

    let mut summary = LedgerSummary::default();
    visit_ledger(state_dir, |record| summary.observe(record, &period))?;
    let holds = gather_holds(summary.hold_events, &period);

    let mut hours = BTreeMap::<i128, Hour>::new();
    visit_logs::<Utilisation>(state_dir, "utilisation.jsonl", |row| {
        if period.contains(&row.ts) {
            let hour = hours
                .entry(row.ts.as_nanosecond().div_euclid(HOUR_NS))
                .or_default();
            hour.add(&row);
        }
    })?;
    let hourly = hours
        .into_iter()
        .map(|(bucket, hour)| hour.finish(bucket, &holds, &period))
        .collect();

    let mut waits = BTreeMap::<String, DailyWait>::new();
    visit_logs::<Wait>(state_dir, "waits.jsonl", |row| {
        if period.contains(&row.ts)
            && matches!(row.event, WaitEvent::Admit | WaitEvent::Leave)
            && let Some(ms) = row.waited_ms
        {
            let day = utc_day(row.ts);
            let total = waits.entry(day.clone()).or_insert_with(|| DailyWait {
                day,
                waited_ms: 0,
                by_reason: BTreeMap::new(),
            });
            total.waited_ms = total.waited_ms.saturating_add(ms);
            let reason = total.by_reason.entry(row.reason).or_default();
            *reason = reason.saturating_add(ms);
        }
    })?;

    Ok(HistoryDoc {
        from: from.to_string(),
        to: now.to_string(),
        days,
        gates: summary.gates,
        hourly,
        held_windows: holds.into_iter().map(Hold::into_doc).collect(),
        waiting_per_day: waits.into_values().collect(),
        slowest_units: slowest_units(summary.unit_samples),
        memory: memory_history(state_dir, &period)?,
    })
}

fn utc_day(ts: Timestamp) -> String {
    ts.strftime("%Y-%m-%d").to_string()
}

fn visit_logs<T: DeserializeOwned>(
    state: &Path,
    name: &str,
    mut visit: impl FnMut(T),
) -> Result<(), StoreError> {
    for path in [state.join(format!("{name}.1")), state.join(name)] {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let mut reader = BufReader::new(file);
        let mut bytes = Vec::new();
        while reader.read_until(b'\n', &mut bytes)? > 0 {
            if let Ok(row) = serde_json::from_slice(&bytes) {
                visit(row);
            }
            bytes.clear();
        }
    }
    Ok(())
}

fn visit_ledger(state: &Path, mut visit: impl FnMut(LedgerRecord)) -> Result<(), StoreError> {
    let contents = match fs::read_dir(state) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut archives = Vec::new();
    for entry in contents {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(name) = name.to_str()
            && name != LEDGER
            && name.starts_with("ledger.")
            && Path::new(name)
                .extension()
                .is_some_and(|ext| ext == "jsonl")
        {
            archives.push(entry.path());
        }
    }
    archives.sort_unstable();
    visit_records(&state.join("ledger.jsonl.1"), &mut visit)?;
    for path in archives {
        visit_records(&path, &mut visit)?;
    }
    visit_records(&state.join(LEDGER), visit)
}

type Period = std::ops::Range<Timestamp>;
type UnitSamples = BTreeMap<(String, String, String), Vec<u64>>;

struct LedgerSummary {
    gates: HistoryGates,
    seen_gates: HashSet<String>,
    hold_events: Vec<HoldEvent>,
    unit_samples: UnitSamples,
}

impl Default for LedgerSummary {
    fn default() -> Self {
        Self {
            gates: HistoryGates {
                count: 0,
                wall_ms: 0,
                one_at_a_time_ms: 0,
            },
            seen_gates: HashSet::new(),
            hold_events: Vec::new(),
            unit_samples: BTreeMap::new(),
        }
    }
}

impl LedgerSummary {
    fn observe(&mut self, record: LedgerRecord, period: &Period) {
        let event = match record {
            LedgerRecord::RequestFinished {
                ts,
                result: RequestResult::Gate(gate),
            } if period.contains(&ts) => {
                if self.seen_gates.insert(gate.id.clone()) {
                    self.add_gate(gate);
                }
                return;
            }
            LedgerRecord::HoldSet {
                ts,
                purpose,
                threads,
                until,
            } if ts < period.end => HoldEvent {
                ts,
                purpose,
                change: HoldChange::Set { threads, until },
            },
            LedgerRecord::HoldReleased { ts, purpose } if ts < period.end => HoldEvent {
                ts,
                purpose,
                change: HoldChange::Release,
            },
            _ => return,
        };
        self.hold_events.push(event);
    }

    fn add_gate(&mut self, gate: GateResult) {
        self.gates.count += 1;
        self.gates.wall_ms = self.gates.wall_ms.saturating_add(gate.wall_ms);
        for step in gate.steps {
            for shard in step.shards {
                self.gates.one_at_a_time_ms = self
                    .gates
                    .one_at_a_time_ms
                    .saturating_add(shard.duration_ms);
                if !shard.units.is_empty() {
                    let per_unit = shard.duration_ms / shard.units.len() as u64;
                    for unit in shard.units {
                        self.unit_samples
                            .entry((gate.repo.clone(), step.step.clone(), unit))
                            .or_default()
                            .push(per_unit);
                    }
                }
            }
        }
    }
}

fn slowest_units(samples: UnitSamples) -> Vec<SlowUnit> {
    let mut units: Vec<_> = samples
        .into_iter()
        .map(|((repo, step, unit), mut times)| {
            times.sort_unstable();
            let mid = times.len() / 2;
            let median_ms = if times.len().is_multiple_of(2) {
                u64::midpoint(times[mid - 1], times[mid])
            } else {
                times[mid]
            };
            SlowUnit {
                repo,
                step,
                unit,
                median_ms,
                runs: times.len() as u64,
            }
        })
        .collect();
    units.sort_by_key(|unit| std::cmp::Reverse(unit.median_ms));
    units.truncate(10);
    units
}

struct HoldEvent {
    ts: Timestamp,
    purpose: String,
    change: HoldChange,
}

enum HoldChange {
    Set {
        threads: u32,
        until: Option<Timestamp>,
    },
    Release,
}

struct Hold {
    purpose: String,
    threads: u32,
    from: Timestamp,
    to: Option<Timestamp>,
}

impl Hold {
    fn into_doc(self) -> HeldWindow {
        HeldWindow {
            purpose: self.purpose,
            threads: self.threads,
            from: self.from.to_string(),
            to: self.to.map(|ts| ts.to_string()),
        }
    }
}

fn gather_holds(mut events: Vec<HoldEvent>, period: &Period) -> Vec<Hold> {
    events.sort_by_key(|event| event.ts);
    let mut active = BTreeMap::<String, Hold>::new();
    let mut windows = Vec::new();
    for event in events {
        if let Some(mut previous) = active.remove(&event.purpose) {
            previous.to = Some(previous.to.map_or(event.ts, |end| end.min(event.ts)));
            windows.push(previous);
        }
        if let HoldChange::Set { threads, until } = event.change {
            active.insert(
                event.purpose.clone(),
                Hold {
                    purpose: event.purpose,
                    threads,
                    from: event.ts,
                    to: until,
                },
            );
        }
    }
    windows.extend(active.into_values());
    windows
        .retain(|hold| hold.from.max(period.start) < hold.to.unwrap_or(period.end).min(period.end));
    windows.sort_by(|a, b| (a.from, &a.purpose).cmp(&(b.from, &b.purpose)));
    windows
}

#[derive(Deserialize)]
struct Utilisation {
    ts: Timestamp,
    threads: u32,
    busy_avg: f64,
}

#[derive(Default)]
struct Hour {
    last: Option<(Timestamp, u32)>,
    busy_sum: f64,
    samples: f64,
}

impl Hour {
    fn add(&mut self, row: &Utilisation) {
        if self.last.is_none_or(|(ts, _)| row.ts >= ts) {
            self.last = Some((row.ts, row.threads));
        }
        self.busy_sum += row.busy_avg;
        self.samples += 1.0;
    }

    fn finish(self, bucket: i128, holds: &[Hold], period: &Period) -> HourlyUse {
        let (sampled, threads) = self.last.expect("each hour contains a sample");
        let from = (bucket * HOUR_NS).max(period.start.as_nanosecond());
        let to = ((bucket + 1) * HOUR_NS).min(period.end.as_nanosecond());
        let held_seconds: f64 = holds
            .iter()
            .map(|hold| {
                let start = from.max(hold.from.as_nanosecond());
                let end = to.min(hold.to.unwrap_or(period.end).as_nanosecond());
                seconds((end - start).max(0)) * f64::from(hold.threads)
            })
            .sum();
        HourlyUse {
            hour: sampled.strftime("%Y-%m-%dT%H:00:00Z").to_string(),
            threads,
            busy_avg: self.busy_sum / self.samples,
            held_avg: held_seconds / seconds(to - from),
        }
    }
}

fn seconds(nanos: i128) -> f64 {
    SignedDuration::from_nanos(nanos.try_into().expect("interval is at most one hour"))
        .as_secs_f64()
}

#[derive(Deserialize)]
struct Wait {
    ts: Timestamp,
    event: WaitEvent,
    reason: String,
    waited_ms: Option<u64>,
}

#[derive(Deserialize)]
struct Decision {
    ts: Timestamp,
    would: String,
    enforced: bool,
    job: Option<String>,
    repo: Option<String>,
    step: Option<String>,
    bytes: Option<u64>,
    estimate: Option<u64>,
}

fn memory_history(state: &Path, period: &Period) -> Result<HistoryMemory, StoreError> {
    let mut days = BTreeSet::new();
    let mut waited_starts = 0;
    let mut paused_starts = 0;
    let mut stops = Vec::new();
    let mut latest = None;
    visit_logs::<Decision>(state, "decisions.jsonl", |row| {
        if !period.contains(&row.ts) {
            return;
        }
        days.insert(utc_day(row.ts));
        if latest.is_none_or(|(ts, _)| row.ts >= ts) {
            latest = Some((row.ts, row.enforced));
        }
        match row.would.as_str() {
            "wait" => waited_starts += 1,
            "pause" => paused_starts += 1,
            "stop" => {
                if let Some(job) = row.job {
                    stops.push((
                        row.ts,
                        MemoryStop {
                            ts: row.ts.to_string(),
                            repo: row.repo,
                            step: row.step,
                            job,
                            bytes: row.bytes.or(row.estimate).unwrap_or_default(),
                        },
                    ));
                }
            }
            _ => {}
        }
    })?;
    stops.sort_by_key(|(ts, _)| *ts);
    Ok(HistoryMemory {
        mode: if latest.is_some_and(|(_, enforced)| enforced) {
            MemoryMode::Enforce
        } else {
            MemoryMode::Shadow
        },
        days_recorded: days.len().try_into().expect("days fit in u32"),
        days_required: MEMORY_DAYS_REQUIRED,
        paused_starts,
        waited_starts,
        stops: stops.into_iter().map(|(_, stop)| stop).collect(),
    })
}

#[cfg(test)]
mod tests {
    use airspace_proto::{GateResult, Outcome, ShardResult, StepResult};
    use tempfile::tempdir;

    use crate::{Ledger, RequestResult};

    use super::*;

    fn ts(value: &str) -> Timestamp {
        value.parse().unwrap()
    }

    fn shard(units: Vec<String>, duration_ms: u64) -> ShardResult {
        ShardResult {
            shard: 1,
            of: 1,
            serial: false,
            units,
            threads: 1,
            attempts: 1,
            outcome: Outcome::Passed,
            exit_code: Some(0),
            duration_ms,
            log: String::new(),
            peak_bytes: 0,
            waits: vec![],
        }
    }

    fn gate(id: &str, wall_ms: u64, shards: Vec<ShardResult>) -> LedgerRecord {
        let finished_at = "2026-12-10T11:00:00Z";
        LedgerRecord::RequestFinished {
            ts: ts(finished_at),
            result: RequestResult::Gate(GateResult {
                proto: 1,
                id: id.into(),
                repo: "/repo".into(),
                gate: "unit".into(),
                outcome: Outcome::Passed,
                exit_code: 0,
                submitted_at: "2026-12-10T10:00:00Z".into(),
                finished_at: finished_at.into(),
                wall_ms,
                waited_ms: 0,
                steps: vec![StepResult {
                    step: "test".into(),
                    outcome: Outcome::Passed,
                    needs: vec![],
                    wall_ms,
                    shards,
                    guard: vec![],
                }],
                serial_proposals: vec![],
                serial_written: false,
                lint: vec![],
                resource_interruptions: vec![],
            }),
        }
    }

    fn write_history_logs(dir: &Path) {
        fs::write(
            dir.join("utilisation.jsonl.1"),
            concat!(
                "{\"ts\":\"2026-12-10T04:05:00-06:00\",\"threads\":16,\"busy_avg\":2}\n",
                "{\"ts\":\"2026-12-04T12:00:00Z\",\"threads\":16,\"busy_avg\":1}\n",
                "{\"ts\":\"2026-12-04T11:59:59Z\",\"threads\":16,\"busy_avg\":99}\n",
            ),
        )
        .unwrap();
        fs::write(
            dir.join("utilisation.jsonl"),
            concat!(
                "{\"ts\":\"2026-12-10T10:55:00Z\",\"threads\":16,\"busy_avg\":6}\n",
                "{\"ts\":\"2026-12-10T11:05:00Z\",\"threads\":16,\"busy_avg\":7}\n",
                "{\"ts\":\"2026-12-11T12:00:00Z\",\"threads\":16,\"busy_avg\":99}\n",
            ),
        )
        .unwrap();
        fs::write(dir.join("waits.jsonl"), concat!(
            "{\"ts\":\"2026-12-10T23:30:00-02:00\",\"event\":\"admit\",\"reason\":\"cpu\",\"waited_ms\":50}\n",
            "{\"ts\":\"2026-12-11T02:00:00Z\",\"event\":\"leave\",\"reason\":\"cpu\",\"waited_ms\":30}\n",
            "{\"ts\":\"2026-12-11T02:10:00Z\",\"event\":\"leave\",\"reason\":\"held\",\"waited_ms\":20}\n",
            "{\"ts\":\"2026-12-11T02:20:00Z\",\"event\":\"wait\",\"reason\":\"held\",\"waited_ms\":99}\n",
        )).unwrap();
        fs::write(dir.join("decisions.jsonl"), concat!(
            "{\"ts\":\"2026-12-11T02:00:00Z\",\"would\":\"stop\",\"enforced\":true,\"job\":\"j-1\",\"repo\":\"/repo\",\"step\":\"test\",\"bytes\":123}\n",
            "{\"ts\":\"2026-12-10T03:00:00Z\",\"would\":\"pause\",\"enforced\":false}\n",
            "{\"ts\":\"2026-12-10T02:00:00Z\",\"would\":\"wait\",\"enforced\":false}\n",
            "{\"ts\":\"2026-12-10T04:00:00Z\",\"would\":\"admit\",\"enforced\":false}\n",
        )).unwrap();
    }

    fn write_history_ledger(dir: &Path) {
        let (mut ledger, _) = Ledger::open(dir).unwrap();
        let hold = |purpose: &str, threads, from, to| LedgerRecord::HoldSet {
            ts: ts(from),
            purpose: purpose.into(),
            threads,
            until: Some(ts(to)),
        };
        let build = hold("build", 4, "2026-12-10T10:00:00Z", "2026-12-10T10:45:00Z");
        ledger.append(&build).unwrap();
        ledger
            .append(hold(
                "desk",
                2,
                "2026-12-10T10:15:00Z",
                "2026-12-10T11:15:00Z",
            ))
            .unwrap();
        let first_gate = gate("g-a", 200, vec![shard(vec!["a".into(), "b".into()], 400)]);
        ledger.append(&first_gate).unwrap();
        ledger.rotate_if_over(0, &[build, first_gate]).unwrap();
        ledger
            .append(LedgerRecord::HoldReleased {
                ts: ts("2026-12-10T10:30:00Z"),
                purpose: "build".into(),
            })
            .unwrap();
        ledger
            .append(hold(
                "desk",
                6,
                "2026-12-10T10:45:00Z",
                "2026-12-10T11:15:00Z",
            ))
            .unwrap();

        let mut shards = vec![shard(vec!["a".into()], 1_000)];
        shards.extend((0..9).map(|index| shard(vec![format!("top{index}")], 700 + index)));
        ledger.append(gate("g-b", 300, shards)).unwrap();
    }

    #[test]
    fn seven_days_roll_up_utc_logs_and_archived_ledger() {
        let state = tempdir().unwrap();
        let dir = state.path();
        write_history_logs(dir);
        write_history_ledger(dir);

        let report = summarise(dir, 7, ts("2026-12-11T12:00:00Z")).unwrap();
        assert_eq!(report.from, "2026-12-04T12:00:00Z");
        assert_eq!(report.to, "2026-12-11T12:00:00Z");
        assert_eq!(report.days, 7);
        assert_eq!(
            report.hourly,
            [
                HourlyUse {
                    hour: "2026-12-04T12:00:00Z".into(),
                    threads: 16,
                    busy_avg: 1.0,
                    held_avg: 0.0
                },
                HourlyUse {
                    hour: "2026-12-10T10:00:00Z".into(),
                    threads: 16,
                    busy_avg: 4.0,
                    held_avg: 4.5
                },
                HourlyUse {
                    hour: "2026-12-10T11:00:00Z".into(),
                    threads: 16,
                    busy_avg: 7.0,
                    held_avg: 1.5
                },
            ]
        );
        assert_eq!(
            report.held_windows,
            [
                HeldWindow {
                    purpose: "build".into(),
                    threads: 4,
                    from: "2026-12-10T10:00:00Z".into(),
                    to: Some("2026-12-10T10:30:00Z".into())
                },
                HeldWindow {
                    purpose: "desk".into(),
                    threads: 2,
                    from: "2026-12-10T10:15:00Z".into(),
                    to: Some("2026-12-10T10:45:00Z".into())
                },
                HeldWindow {
                    purpose: "desk".into(),
                    threads: 6,
                    from: "2026-12-10T10:45:00Z".into(),
                    to: Some("2026-12-10T11:15:00Z".into())
                },
            ]
        );
        assert_eq!(
            report.waiting_per_day,
            [DailyWait {
                day: "2026-12-11".into(),
                waited_ms: 100,
                by_reason: BTreeMap::from([("cpu".into(), 80), ("held".into(), 20)]),
            }]
        );
        assert_eq!(
            report.gates,
            HistoryGates {
                count: 2,
                wall_ms: 500,
                one_at_a_time_ms: 7_736
            }
        );
        assert_eq!(report.slowest_units.len(), 10);
        assert_eq!(report.slowest_units[0].unit, "top8");
        assert_eq!(report.slowest_units[0].median_ms, 708);
        assert_eq!(
            report.slowest_units[9],
            SlowUnit {
                repo: "/repo".into(),
                step: "test".into(),
                unit: "a".into(),
                median_ms: 600,
                runs: 2,
            }
        );
        assert_eq!(
            report.memory,
            HistoryMemory {
                mode: MemoryMode::Enforce,
                days_recorded: 2,
                days_required: 7,
                paused_starts: 1,
                waited_starts: 1,
                stops: vec![MemoryStop {
                    ts: "2026-12-11T02:00:00Z".into(),
                    repo: Some("/repo".into()),
                    step: Some("test".into()),
                    job: "j-1".into(),
                    bytes: 123,
                }],
            }
        );
    }

    #[test]
    fn a_same_timestamp_release_then_hold_preserves_the_new_hold() {
        let state = tempdir().unwrap();
        let dir = state.path();
        let (mut ledger, _) = Ledger::open(dir).unwrap();
        let set_at = ts("2026-12-10T10:00:00Z");
        let hold = LedgerRecord::HoldSet {
            ts: set_at,
            purpose: "build".into(),
            threads: 2,
            until: None,
        };
        ledger.append(&hold).unwrap();
        ledger
            .append(LedgerRecord::HoldReleased {
                ts: set_at,
                purpose: "build".into(),
            })
            .unwrap();
        ledger.append(hold).unwrap();

        let report = summarise(dir, 7, ts("2026-12-11T12:00:00Z")).unwrap();
        assert_eq!(
            report.held_windows,
            [HeldWindow {
                purpose: "build".into(),
                threads: 2,
                from: "2026-12-10T10:00:00Z".into(),
                to: None,
            }]
        );
    }

    #[test]
    fn missing_active_files_do_not_hide_rotated_data() {
        let state = tempdir().unwrap();
        let dir = state.path();
        let now = ts("2026-12-11T12:00:00Z");
        let empty = summarise(dir, 7, now).unwrap();
        assert_eq!(empty.gates.count, 0);
        assert_eq!(empty.hourly, [] as [HourlyUse; 0]);
        assert_eq!(empty.held_windows, [] as [HeldWindow; 0]);
        assert_eq!(empty.waiting_per_day, [] as [DailyWait; 0]);
        assert_eq!(empty.slowest_units, [] as [SlowUnit; 0]);
        assert_eq!(empty.memory.days_recorded, 0);
        assert_eq!(empty.memory.mode, MemoryMode::Shadow);

        fs::write(
            dir.join("decisions.jsonl.1"),
            b"{\"ts\":\"2026-12-10T02:00:00Z\",\"would\":\"wait\",\"enforced\":false}\n",
        )
        .unwrap();
        let (mut ledger, _) = Ledger::open(dir).unwrap();
        ledger.append(gate("g-archived", 7, Vec::new())).unwrap();
        drop(ledger);
        fs::rename(dir.join(LEDGER), dir.join("ledger.jsonl.1")).unwrap();
        let report = summarise(dir, 7, now).unwrap();
        assert_eq!(report.memory.waited_starts, 1);
        assert_eq!(
            report.gates,
            HistoryGates {
                count: 1,
                wall_ms: 7,
                one_at_a_time_ms: 0
            }
        );
        assert_eq!(summarise(dir, 0, now).unwrap().memory.waited_starts, 0);
    }
}
