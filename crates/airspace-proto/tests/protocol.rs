use std::io::{BufReader, Cursor, ErrorKind};

use airspace_proto::{
    ExitCode, MAX_LINE_BYTES, Message, Request, is_write, read_line, remote_allowed, server_hello,
    write_line,
};
use serde_json::{Value, json};

const REQUESTS: &[(&str, bool, bool)] = &[
    (
        r#"{"type":"hello","proto":1,"client":"aspc","client_version":"0.9.0"}"#,
        false,
        false,
    ),
    (
        r#"{"type":"submit_run","argv":["cargo","test"],"cwd":"/abs","env":{"K":"V"},"threads":{"min":1,"max":8},"mem_bytes":null,"label":null,"fail_fast":false,"preemptible":true,"id":null}"#,
        true,
        false,
    ),
    (
        r#"{"type":"submit_gate","repo":"/abs","gate":"unit","steps":[],"base":null,"env":{},"fallback_argv":null,"fail_fast":false,"deadline_ms":null,"guard":"write","label":null,"client":"dp"}"#,
        true,
        false,
    ),
    (r#"{"type":"attach","id":"r-1"}"#, false, false),
    (r#"{"type":"cancel","id":"r-1"}"#, true, true),
    (r#"{"type":"status"}"#, false, true),
    (r#"{"type":"queue"}"#, false, true),
    (r#"{"type":"why","id":"r-1"}"#, false, true),
    (r#"{"type":"doctor"}"#, false, true),
    (r#"{"type":"profile_list"}"#, false, true),
    (
        r#"{"type":"profile_use","name":"gaming","for_ms":null,"until":null}"#,
        true,
        true,
    ),
    (
        r#"{"type":"hold_starts","for_ms":null,"until":null}"#,
        true,
        true,
    ),
    (r#"{"type":"release_starts"}"#, true, true),
    (
        r#"{"type":"hold_threads","purpose":"build","threads":8,"for_ms":null,"until":"2026-12-11T15:40:00-06:00"}"#,
        true,
        true,
    ),
    (
        r#"{"type":"release_threads","purpose":"build"}"#,
        true,
        true,
    ),
    (r#"{"type":"limit","id":"g-1","threads":4}"#, true, true),
    (r#"{"type":"limit","id":"g-1","threads":null}"#, true, true),
    (r#"{"type":"serial_list","repo":"/abs"}"#, false, true),
    (
        r#"{"type":"serial_add","repo":"/abs","step":"unit","unit":"x","reason":"race","evidence":null,"note":null}"#,
        true,
        true,
    ),
    (
        r#"{"type":"serial_remove","repo":"/abs","step":"unit","unit":"x"}"#,
        true,
        true,
    ),
    (
        r#"{"type":"serial_dismiss","repo":"/abs","step":"unit","unit":"x"}"#,
        true,
        true,
    ),
    (
        r#"{"type":"serial_prove","repo":"/abs","step":"unit","unit":"x","runs":3,"seed":null,"label":null,"client":null}"#,
        true,
        true,
    ),
    (
        r#"{"type":"submit_repro","id":"g-1","step":null,"shard":6,"label":null}"#,
        true,
        false,
    ),
    (
        r#"{"type":"config_set","key":"profiles.gaming.max_threads","value":"12"}"#,
        true,
        true,
    ),
    (
        r#"{"type":"config_set","key":"dashboard.listen","value":"other"}"#,
        true,
        false,
    ),
    (
        r#"{"type":"config_set","key":"dashboard","value":"{}"}"#,
        true,
        false,
    ),
    (
        r#"{"type":"config_set","key":"route.dashboard","value":"true"}"#,
        true,
        true,
    ),
    (r#"{"type":"dashboard_token","rotate":false}"#, true, false),
    (r#"{"type":"gate_detail","id":"g-1"}"#, false, true),
    (
        r#"{"type":"log","id":"g-1","step":"unit","shard":6,"offset":0,"max_bytes":524288}"#,
        false,
        true,
    ),
    (r#"{"type":"history","days":7}"#, false, true),
    (
        r#"{"type":"log","id":"g-1","step":"unit","shard":6,"offset":0,"max_bytes":0}"#,
        false,
        true,
    ),
    (
        r#"{"type":"config_set","key":" dashboard . listen","value":"other"}"#,
        true,
        false,
    ),
    (
        r#"{"type":"config_set","key":"'dashboard'.listen","value":"other"}"#,
        true,
        false,
    ),
];

#[test]
fn requests_round_trip_with_their_token_rules() {
    for &(line, write, remote) in REQUESTS {
        let document = serde_json::from_str(line).unwrap();
        let message = round_trip(&document);
        assert!(matches!(message, Message::Request(_)), "{document}");
        assert_eq!(is_write(&message), write, "{document}");
        assert_eq!(remote_allowed(&message), remote, "{document}");
        let mut extra_field = document.clone();
        extra_field["extra_field"] = json!(1);
        assert!(decode(&extra_field).is_err(), "{extra_field}");
    }
}

#[test]
fn rejects_malformed_requests() {
    for document in [
        json!({}),
        json!({"type":"mode_get"}),
        json!({"type":"hello","proto":-1,"client":"aspc","client_version":"0.1.0"}),
        json!({"type":"cancel"}),
        json!({"type":"cancel","id":2}),
        json!({"type":"log","id":"g-1","step":"unit","shard":6,"offset":0,"max_bytes":524_289}),
        json!({"type":"log","id":"g-1","step":"unit","shard":6,"offset":-1,"max_bytes":1}),
        json!({"type":"profile_use","name":"desk","for_ms":10,"until":"2026-12-11T15:40:00Z"}),
        json!({"type":"hold_starts","for_ms":10,"until":"2026-12-11T15:40:00Z"}),
        json!({"type":"hold_threads","purpose":"build","threads":1,"for_ms":null,"until":null}),
        json!({"type":"hold_threads","purpose":"build","threads":1,"for_ms":10,"until":"2026-12-11T15:40:00Z"}),
    ] {
        assert!(decode(&document).is_err(), "{document}");
    }
    let duplicate = b"{\"type\":\"cancel\",\"id\":\"r-1\",\"id\":\"r-2\"}\n";
    assert_eq!(
        read_line(&mut &duplicate[..]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn messages_require_named_fields_instead_of_positional_arrays() {
    for line in [
        r#"["status"]"#,
        r#"["cancel","r-1"]"#,
        r#"["started","g-1","j-1",123]"#,
        r#"{"type":"submit_run","argv":["cargo","test"],"cwd":"/abs","env":{},"threads":[1,8],"mem_bytes":null,"label":null,"fail_fast":false,"preemptible":true,"id":null}"#,
    ] {
        assert!(serde_json::from_str::<Message>(line).is_err(), "{line}");
        assert_eq!(
            read_line(&mut format!("{line}\n").as_bytes())
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData,
            "{line}"
        );
    }
}

#[test]
fn responses_and_events_round_trip_and_ignore_extensions() {
    let wait = json!({
        "ts":"2026-12-11T21:40:00Z","event":"leave","id":"g-1","job":"j-1","kind":"shard",
        "repo":"/abs","gate":"unit","step":"unit","shard":6,"reason":"cpu","detail":"busy",
        "position":1,"queue_depth":2,"busy_threads":31.5,"threads":32,"mem_available":512,
        "mode":"desk","waited_ms":1000
    });
    let proposal = json!({
        "step":"unit","unit":"a","gate":"g-1","observed_at":"2026-12-11T21:40:00Z",
        "failed_in_parallel":true,"passed_alone":true
    });
    let serial_entry = json!({
        "step":"unit","unit":"a","reason":"race","evidence":"g-1","since":"2026-12-11","note":null
    });
    let queued = json!({
        "position":1,"id":"g-1","job":"j-2","kind":"shard","repo":"/abs","gate":"unit",
        "step":"unit","shard":2,"since":"2026-12-11T21:40:00Z","reason":"resource:mysql","detail":"full",
        "need":{"kind":"resource","name":"mysql","need":1,"free":0,"total":4,"holder":"g-2","eta_ms":null}
    });
    let finding = json!({
        "path":"a/x_test.go","line":12,"col":9,"rule":"fixed-port","severity":"error","message":"fixed port"
    });
    let shard_wait = json!({"reason":"cpu","ms":1000});
    let result = json!({
        "type":"gate_result","proto":1,"id":"g-1","repo":"/abs","gate":"unit","outcome":"failed",
        "exit_code":1,"submitted_at":"2026-12-11T21:40:00Z","finished_at":"2026-12-11T21:40:06Z",
        "wall_ms":6000,"waited_ms":1000,"serial_proposals":[serial_entry],"serial_written":true,
        "lint":[finding],"resource_interruptions":[{"step":"e2e","shard":2,"kind":"memory_cap","detail":"limit"}],
        "steps":[{"step":"unit","outcome":"failed","needs":["install"],"wall_ms":5000,
            "shards":[{"shard":6,"of":6,"serial":false,"units":["./a"],"threads":4,"attempts":1,
                "outcome":"failed","exit_code":1,"duration_ms":4000,"log":"/logs/6","peak_bytes":123,"waits":[shard_wait]}],
            "guard":[{"unit":"a","failed_in_parallel":true,"passed_alone":true}]}]
    });
    for document in [
        json!({"type":"hello","proto":1,"min_proto":1,"server_version":"0.1.0","pid":1234}),
        json!({"type":"accepted","id":"r-1","state":"ready"}),
        json!({"type":"applied","op":"release_starts","detail":"released"}),
        json!({"type":"error","code":"token_required","message":"token required"}),
        json!({"type":"queue","entries":[queued]}),
        json!({"type":"why","id":"g-1","waits":[wait]}),
        json!({"type":"doctor","checks":[{"name":"psi","ok":false,"detail":"missing"}]}),
        json!({"type":"profiles","active":{"name":"gaming","source":"set","until":null,"set_at":"2026-12-11T21:40:00Z"},"default":"desk","profiles":[{"name":"gaming","builtin":false,"keep_cpus":"0-7,16-23","max_threads":12,"margin_bytes":8_589_934_592_u64,"new_work":"hold-heavy","priority":{"rucode":"low"}}]}),
        json!({"type":"serial","repo":"/abs","entries":[serial_entry],"proposals":[proposal]}),
        json!({"type":"token","token":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}),
        json!({"type":"gate_detail","id":"g-1","repo":"/abs","gate":"unit","label":null,"client":"dp",
            "state":"finished","outcome":"failed","submitted_at":"2026-12-11T21:40:00Z","started_at":null,
            "finished_at":"2026-12-11T21:40:06Z","limit":null,"seed":42,
            "steps":[{"step":"unit","state":"failed","needs":["install"],"threads_max":4,"shards_total":6,"shards_done":6,"wall_ms":5000}],
            "shards":[{"step":"unit","shard":6,"of":6,"serial":false,"guard":false,"units":["./a"],"state":"failed","threads":4,"attempts":1,
                "queued_at":"2026-12-11T21:40:00Z","started_at":"2026-12-11T21:40:01Z","finished_at":"2026-12-11T21:40:05Z",
                "estimate_ms":5000,"exit_code":1,"log":"/logs/6","waits":[shard_wait]}],
            "lint":[finding],"proposals":[proposal],"result":result}),
        json!({"type":"queued","id":"g-1","position":1,"of":2,"reason":"cpu","detail":"busy"}),
        json!({"type":"started","id":"r-1","job":"j-1","pid":1234}),
        json!({"type":"shard","id":"g-1","step":"unit","shard":6,"of":6,"state":"retrying","units":["a"],"log":"/logs/6"}),
        json!({"type":"shard","id":"g-1","step":"unit","shard":6,"of":6,"state":"failed","units":["a"],"log":"/logs/6","duration_ms":10,"exit_code":1,"reason":"memory"}),
        json!({"type":"preempted","id":"r-1","reason":"pressure"}),
        json!({"type":"run_finished","id":"r-1","outcome":"preempted","exit_code":76,"waited_ms":0,"wall_ms":1000,"peak_bytes":123}),
        json!({"type":"gate_finished","id":"g-1","result":result}),
    ] {
        assert!(
            matches!(round_trip(&document), Message::Response(_)),
            "{document}"
        );
        let mut extended = document.clone();
        extended["future"] = json!("ignored");
        let response = decode(&extended).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), document);
    }
}

#[test]
fn run_report_carries_its_type_and_result_fields() {
    let run = json!({"type":"run_result","proto":1,"id":"r-1","outcome":"passed","exit_code":0,"waited_ms":0,"wall_ms":1234,"peak_bytes":123_456_789});
    assert_eq!(
        serde_json::to_value(
            serde_json::from_value::<airspace_proto::RunResult>(run.clone()).unwrap()
        )
        .unwrap(),
        run
    );
}

#[test]
fn status_preserves_running_argv_and_other_dashboard_fields() {
    let running = json!({
        "id":"g-1","job":"j-1","kind":"shard","repo":"/abs","gate":"unit","step":"unit","shard":6,
        "of":6,"threads":4,"started_at":"2026-12-11T21:40:00Z","mem_current":123,"label":null,
        "argv":["cargo","test",""]
    });
    let mut empty_argv = running.clone();
    empty_argv["argv"] = json!([]);
    let queued = json!({
        "position":1,"id":"g-1","job":"j-2","kind":"shard","repo":"/abs","gate":"unit",
        "step":"unit","shard":2,"since":"2026-12-11T21:40:00Z","reason":"resource:mysql","detail":"full",
        "need":{"kind":"resource","name":"mysql","need":1,"free":0,"total":4,"holder":"g-2","eta_ms":null}
    });
    let proposal = json!({
        "step":"unit","unit":"a","gate":"g-1","observed_at":"2026-12-11T21:40:00Z",
        "failed_in_parallel":true,"passed_alone":true
    });
    let gates = json!([{"id":"g-1","repo":"/abs","gate":"unit","label":null,"client":"dp","state":"running",
                "submitted_at":"2026-12-11T21:40:00Z","started_at":"2026-12-11T21:40:01Z","threads":4,"limit":null,"mem_current":123,
                "steps":[{"step":"unit","state":"running","threads_max":4,
                    "shards":[{"shard":6,"state":"running","progress":0.5},{"shard":1,"state":"queued","progress":null}]}]}]);
    let mut status = json!({"type":"status","server_version":"0.1.0","proto":1,"mode":"desk",
            "enforcement":{"state":"advisory","reason":"conflict"},"memory_model":"shadow","pressure":"open",
            "host":{"name":"workstation","threads":32,"busy_threads":31.5,"mem_total":1024,"mem_available":512,
                "mem_used":512,"psi_mem_some_avg10":0.5,"psi_mem_full_avg10":null},
            "running":[running,empty_argv],"queued":[queued],"conflicts":[{"name":"dp-referee","active":true}],
            "sampled_at":"2026-12-11T21:40:00Z","free_threads":0,"kept_threads":0,"margin_bytes":512,
            "profile":{"name":"desk","source":"default","until":null},
            "holds":{"starts":{"until":null},"threads":[{"purpose":"build","threads":2,"until":"2026-12-11T21:50:00Z"}]},
            "gates":gates,
            "serial":[{"repo":"/abs","entries":1,"proposals":[proposal]}]});
    assert!(matches!(round_trip(&status), Message::Response(_)));
    status["running"][0]["future_field"] = json!(true);
    let response = decode(&status).unwrap();
    let mut encoded = serde_json::to_value(response).unwrap();
    assert_eq!(encoded["running"][0]["argv"], json!(["cargo", "test", ""]));
    assert_eq!(encoded["running"][1]["argv"], json!([]));
    assert_eq!(
        encoded["running"][0]
            .as_object_mut()
            .unwrap()
            .remove("future_field"),
        None
    );

    status["running"][0].as_object_mut().unwrap().remove("argv");
    assert!(decode(&status).is_err());
    status["running"][0]["argv"] = json!([42]);
    assert!(decode(&status).is_err());
}

#[test]
fn history_preserves_summary_and_series() {
    assert!(matches!(
        round_trip(
            &json!({"type":"history","from":"2026-12-04T00:00:00Z","to":"2026-12-11T00:00:00Z","days":7,
            "gates":{"count":1,"wall_ms":6000,"one_at_a_time_ms":4000},
            "hourly":[{"hour":"2026-12-11T21:00:00Z","threads":32,"busy_avg":18.5,"held_avg":2.5}],
            "held_windows":[{"purpose":"build","threads":2,"from":"2026-12-11T21:00:00Z","to":null}],
            "waiting_per_day":[{"day":"2026-12-11","waited_ms":1000,"by_reason":{"cpu":1000}}],
            "slowest_units":[{"repo":"/abs","step":"unit","unit":"a","median_ms":4000,"runs":3}],
            "memory":{"mode":"shadow","days_recorded":2,"days_required":7,"paused_starts":0,"waited_starts":1,
                "stops":[{"ts":"2026-12-11T21:40:00Z","repo":"/abs","step":"unit","job":"j-1","bytes":512}]}})
        ),
        Message::Response(_)
    ));
}

#[test]
fn log_size_is_an_integer_even_when_empty_or_larger_than_the_read_limit() {
    for (size, data, eof) in [
        (0_u64, "", true),
        (524_289, "one line\n", false),
        (4_294_967_297, "one line\n", false),
        (u64::MAX, "one line\n", false),
    ] {
        round_trip(&json!({
            "type":"log","id":"g-1","step":"unit","shard":6,"path":"/logs/6",
            "offset":0,"data":data,"eof":eof,"size_bytes":size
        }));
    }
    let mut invalid = json!({
        "type":"log","id":"g-1","step":"unit","shard":6,"path":"/logs/6",
        "offset":0,"data":"","eof":true,"size_bytes":-1
    });
    for size in [json!(-1), json!(1.5), json!("1"), json!(null)] {
        invalid["size_bytes"] = size;
        assert!(decode(&invalid).is_err(), "{invalid}");
    }
    invalid.as_object_mut().unwrap().remove("size_bytes");
    assert!(decode(&invalid).is_err());
}

#[test]
fn hello_accepts_current_protocol_and_rejects_both_sides_of_the_range() {
    let hello = server_hello(1, "0.1.0", 1234);
    assert_eq!(
        serde_json::to_value(hello).unwrap(),
        json!({
            "type":"hello","proto":1,"min_proto":1,"server_version":"0.1.0","pid":1234
        })
    );
    for proto in [0, 2, u32::MAX] {
        let error = serde_json::to_value(server_hello(proto, "0.1.0", 1234)).unwrap();
        assert_eq!(error["type"], "error");
        assert_eq!(error["code"], "version_skew");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains(&proto.to_string())
        );
    }
}

#[test]
fn framing_bounds_each_line_and_preserves_the_next_message() {
    const LIMIT: usize = 1_048_576;
    assert_eq!(MAX_LINE_BYTES, LIMIT);
    let prefix = b"{\"type\":\"cancel\",\"id\":\"";
    let suffix = b"\"}\n";
    for delta in [0, 1] {
        let padding = "x".repeat(LIMIT + delta - prefix.len() - suffix.len());
        let bytes = [prefix.as_slice(), padding.as_bytes(), suffix.as_slice()].concat();
        let mut reader = BufReader::new(Cursor::new(bytes));
        let decoded = read_line(&mut reader);
        let message = Message::Request(Request::Cancel { id: padding });
        let mut written = Vec::new();
        let encoded = write_line(&mut written, &message);
        if delta == 0 {
            assert_eq!(decoded.unwrap(), Some(message));
            encoded.unwrap();
            assert_eq!(written.len(), LIMIT);
        } else {
            assert_eq!(decoded.unwrap_err().kind(), ErrorKind::InvalidData);
            assert_eq!(encoded.unwrap_err().kind(), ErrorKind::InvalidData);
            assert_eq!(written, [] as [u8; 0]);
        }
    }
    let mut two = &b"{\"type\":\"status\"}\n{\"type\":\"queue\"}\n"[..];
    assert_eq!(
        read_line(&mut two).unwrap(),
        Some(decode(&json!({"type":"status"})).unwrap())
    );
    assert_eq!(
        read_line(&mut two).unwrap(),
        Some(decode(&json!({"type":"queue"})).unwrap())
    );
    assert_eq!(read_line(&mut two).unwrap(), None);
}

#[test]
fn framing_rejects_truncation_bad_utf8_and_non_objects() {
    for bytes in [
        b"{\"type\":\"status\"}".as_slice(),
        b"{\"type\":\"status\"}\xff\n".as_slice(),
        b"\n".as_slice(),
        b"null\n".as_slice(),
        b"{\"type\":\"status\"} {\"type\":\"queue\"}\n".as_slice(),
    ] {
        assert_eq!(
            read_line(&mut &bytes[..]).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn exit_codes_match_the_contract() {
    for (slug, code) in [
        ("gate_failed", 1),
        ("lint_failed", 1),
        ("prove_failed", 1),
        ("doctor_failed", 1),
        ("too_late", 1),
        ("usage", 64),
        ("unknown_id", 64),
        ("unknown_profile", 64),
        ("decl_invalid", 65),
        ("daemon_unreachable", 69),
        ("internal", 70),
        ("resource_interrupted", 71),
        ("queued", 75),
        ("preempted", 76),
        ("version_skew", 78),
        ("deadline", 124),
        ("spawn_failed", 125),
        ("not_executable", 126),
        ("not_found", 127),
        ("cancelled", 130),
        ("bad_request", 64),
        ("forbidden", 70),
        ("token_required", 70),
        ("unknown_error", 70),
    ] {
        let exit = airspace_proto::for_error_code(slug);
        let expected_slug = match slug {
            "bad_request" => "usage",
            "forbidden" | "token_required" | "unknown_error" => "internal",
            _ => slug,
        };
        assert_eq!(exit.code(), code, "{slug}");
        assert_eq!(exit.slug(), Some(expected_slug), "{slug}");
    }
    assert_eq!(ExitCode::Command(128 + 9).code(), 137);
    assert_eq!(ExitCode::Command(75).slug(), None);
    assert_eq!(ExitCode::Success.code(), 0);
    assert_eq!(ExitCode::Success.slug(), None);
    assert_eq!(ExitCode::GateFailed.slug(), Some("gate_failed"));
}

fn decode(document: &Value) -> std::io::Result<Message> {
    read_line(&mut format!("{document}\n").as_bytes())?
        .ok_or_else(|| std::io::Error::from(ErrorKind::UnexpectedEof))
}

fn round_trip(document: &Value) -> Message {
    let message = decode(document).unwrap();
    let mut bytes = Vec::new();
    write_line(&mut bytes, &message).unwrap();
    assert_eq!(bytes.last(), Some(&b'\n'));
    assert_eq!(bytes.split_inclusive(|&byte| byte == b'\n').count(), 1);
    assert_eq!(&serde_json::from_slice::<Value>(&bytes).unwrap(), document);
    assert_eq!(
        read_line(&mut bytes.as_slice()).unwrap(),
        Some(message.clone())
    );
    message
}
