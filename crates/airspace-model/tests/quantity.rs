use std::sync::Arc;
use std::time::Duration;

use airspace_model::{
    CounterIds, CpuList, IdSource, JobKind, RequestKind, ThreadRange, WaitReason, class_key_for,
    fingerprint, format_size, parse_duration, parse_percent, parse_size, parse_until,
};
use jiff::{Timestamp, ZonedDateTime as Zoned};
use proptest::prelude::*;

#[test]
fn size_parsing_uses_binary_units_and_checks_overflow() {
    for (text, expected) in [
        ("0", 0),
        ("512", 512),
        ("0.5KiB", 512),
        ("512MiB", 536_870_912),
        ("1.5GiB", 1_610_612_736),
        ("4.2GiB", 4_509_715_660),
        (" 4 GiB ", 4_294_967_296),
        ("18446744073709551615", u64::MAX),
    ] {
        assert_eq!(parse_size(text).unwrap(), expected, "{text}");
    }
    for text in [
        "",
        "-1",
        "1GB",
        "KiB",
        "1.2",
        "1.2.3KiB",
        "1e3KiB",
        "18446744073709551616",
        "17179869184GiB",
    ] {
        assert!(parse_size(text).is_err(), "{text}");
    }
    assert_eq!(format_size(0), "0");
    assert_eq!(format_size(1024), "1KiB");
    assert_eq!(format_size(1_610_612_736), "1.5GiB");
}

#[test]
fn percentages_are_fractions_with_inclusive_bounds() {
    for (text, expected) in [("0%", 0.0), ("15%", 0.15), ("12.5%", 0.125), ("100%", 1.0)] {
        assert!(
            (parse_percent(text).unwrap() - expected).abs() < f64::EPSILON,
            "{text}"
        );
    }
    for text in ["", "-1%", "101%", "5", "x%", "NaN%", "inf%"] {
        assert!(parse_percent(text).is_err(), "{text}");
    }
}

#[test]
fn durations_accept_friendly_units_and_reject_larger_units() {
    for (text, expected) in [
        ("0s", Duration::ZERO),
        ("90s", Duration::from_secs(90)),
        ("10m", Duration::from_secs(600)),
        ("1h30m", Duration::from_secs(5400)),
        ("250ms", Duration::from_millis(250)),
        ("24h", Duration::from_secs(86_400)),
    ] {
        assert_eq!(parse_duration(text).unwrap(), expected);
    }
    for text in [
        "",
        "1",
        "-1s",
        "1d",
        "1w",
        "1mo",
        "1y",
        "not a time",
        "999999999999999999999h",
    ] {
        assert!(parse_duration(text).is_err(), "{text}");
    }
}

#[test]
fn until_is_local_and_rolls_to_tomorrow_only_when_past() {
    let now: Zoned = "2026-12-11T16:00:00-06:00[America/Chicago]"
        .parse()
        .unwrap();
    for (text, expected) in [
        ("15:40", "2026-12-12T21:40:00Z"),
        ("16:00", "2026-12-11T22:00:00Z"),
        ("16:01", "2026-12-11T22:01:00Z"),
        ("00:00", "2026-12-12T06:00:00Z"),
        ("23:59", "2026-12-12T05:59:00Z"),
        ("2026-12-11T16:01:00-06:00", "2026-12-11T22:01:00Z"),
        ("2026-12-11T22:00:00Z", "2026-12-11T22:00:00Z"),
    ] {
        assert_eq!(
            parse_until(text, now.clone()).unwrap().timestamp(),
            expected.parse::<Timestamp>().unwrap(),
            "{text}"
        );
    }
    for text in [
        "",
        "1:00",
        "16:0",
        "24:00",
        "23:60",
        "-1:00",
        "16:00:00",
        "2026-12-11T15:40:00-06:00",
        "2026-12-12T16:00:00",
    ] {
        assert!(parse_until(text, now.clone()).is_err(), "{text}");
    }
}

#[test]
fn until_uses_calendar_days_and_can_select_the_second_fall_back_hour() {
    let before_spring: Zoned = "2026-03-07T16:00:00-06:00[America/Chicago]"
        .parse()
        .unwrap();
    let after_first_fall: Zoned = "2026-11-01T01:40:00-05:00[America/Chicago]"
        .parse()
        .unwrap();
    for (now, text, timestamp) in [
        (before_spring, "15:40", "2026-03-08T20:40:00Z"),
        (after_first_fall, "01:30", "2026-11-01T07:30:00Z"),
    ] {
        assert_eq!(
            parse_until(text, now).unwrap().timestamp(),
            timestamp.parse::<Timestamp>().unwrap()
        );
    }
}

#[test]
fn cpu_lists_and_thread_ranges_validate_and_normalize() {
    for (input, normalized, count) in [
        ("", "", 0),
        ("0", "0", 1),
        ("0-7,16-23", "0-7,16-23", 16),
        ("5,2-4,3,0", "0,2-5", 5),
        ("4294967295", "4294967295", 1),
    ] {
        let list = CpuList::parse(input).unwrap();
        assert_eq!(list.to_string(), normalized);
        assert_eq!(list.count(), count);
    }
    for input in ["-1", "3-2", "1,", ",1", "0,,1", "0-1-2", "4294967296"] {
        assert!(CpuList::parse(input).is_err(), "{input}");
    }
    for (input, min, max) in [("1", 1, 1), ("1..8", 1, 8), ("8..8", 8, 8)] {
        let range: ThreadRange = input.parse().unwrap();
        assert_eq!((range.min, range.max), (min, max));
    }
    for input in [
        "",
        "0",
        "-1",
        "0..1",
        "8..1",
        "1..",
        "1..2..3",
        "4294967296",
    ] {
        assert!(input.parse::<ThreadRange>().is_err(), "{input}");
    }
}

#[test]
fn waits_use_the_durable_reason_codes() {
    for (reason, code) in [
        (WaitReason::Cpu, "cpu"),
        (WaitReason::Memory, "memory"),
        (WaitReason::Resource("mysql".into()), "resource:mysql"),
        (WaitReason::Profile, "profile"),
        (WaitReason::Hold, "hold"),
        (WaitReason::Held, "held"),
        (WaitReason::GateLimit, "gate_limit"),
        (WaitReason::Pressure, "pressure"),
        (WaitReason::StartBurst, "start_burst"),
        (WaitReason::AgeLimit, "age_limit"),
        (WaitReason::Reconciling, "reconciling"),
        (WaitReason::EngineBusy, "engine_busy"),
        (WaitReason::NotAttached, "not_attached"),
    ] {
        assert_eq!(reason.code(), code);
    }
}

#[test]
fn identifiers_are_deterministic_and_unique_across_concurrent_calls() {
    let ids = Arc::new(CounterIds::default());
    assert_eq!(ids.request_id(RequestKind::Run).as_str(), "r-0001");
    assert_eq!(ids.request_id(RequestKind::Gate).as_str(), "g-0002");
    assert_eq!(ids.job_id(JobKind::Shard).as_str(), "j-0003");
    let mut issued = Vec::new();
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..4 {
            let ids = Arc::clone(&ids);
            workers.push(scope.spawn(move || ids.job_id(JobKind::Run).to_string()));
        }
        issued.extend(workers.into_iter().map(|worker| worker.join().unwrap()));
    });
    issued.sort();
    assert_eq!(issued, ["j-0004", "j-0005", "j-0006", "j-0007"]);
}

#[test]
fn class_key_uses_executable_basename_and_fingerprint_preserves_argv_boundaries() {
    let argv = ["/bin/cargo".to_owned(), "test".to_owned()];
    let class = class_key_for(&argv, "/work/airspace");
    assert_eq!(class.tool, "cargo");
    assert_eq!(class.repo, "/work/airspace");
    assert_eq!(class_key_for(&[], "/work").tool, "");
    assert_eq!(fingerprint("", &[]), 0xaf63_bd4c_8601_b7df);
    assert_ne!(
        fingerprint("/work", &["ab".into(), "c".into()]),
        fingerprint("/work", &["a".into(), "bc".into()])
    );
    assert_ne!(
        fingerprint("/work", &argv),
        fingerprint("/elsewhere", &argv)
    );
}

proptest! {
    #[test]
    fn size_format_round_trips_every_byte_count(bytes in any::<u64>()) {
        prop_assert_eq!(parse_size(&format_size(bytes)).unwrap(), bytes);
    }

    #[test]
    fn local_until_is_never_before_now(now_minute in 0..1440_u32, target in 0..1440_u32) {
        let now: Zoned = format!("2026-12-11T{:02}:{:02}:00-06:00[America/Chicago]", now_minute / 60, now_minute % 60).parse().unwrap();
        let time = format!("{:02}:{:02}", target / 60, target % 60);
        let result = parse_until(&time, now.clone()).unwrap();
        prop_assert!(result >= now);
    }
}
