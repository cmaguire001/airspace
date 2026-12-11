use std::fs;

use airspace_decl::{SERIAL_FILE, SerialEntry, SerialFile};
use tempfile::TempDir;
use toml::value::Date;

const COMMENTED: &str = r#"# Serial lane for this repo. Tool-written; comments are kept.
version = 1

# First entry: flaky with mysql.
[[serial]]
step     = "unit"
unit     = "scripts/foo.test.ts"          # a unit exactly as the step expands it
reason   = "fails when run beside other shards; passes alone"
evidence = "gate g-20261210T175305-0001: failed in parallel, passed alone"
since    = 2026-12-10                     # TOML local date
note     = "A parallel-only failure may be a real race in product code."

# Second entry.
[[serial]]
step = "unit"
unit = "./pkg/racy"
# why: shared temp dir
reason = "fails beside others"
since = 2026-11-01

[[serial]]
step = "e2e"
unit = "tests/login.spec.ts"
reason = "port clash"   # see ticket
since = 2026-10-05
"#;

const WITHOUT_SECOND: &str = r#"# Serial lane for this repo. Tool-written; comments are kept.
version = 1

# First entry: flaky with mysql.
[[serial]]
step     = "unit"
unit     = "scripts/foo.test.ts"          # a unit exactly as the step expands it
reason   = "fails when run beside other shards; passes alone"
evidence = "gate g-20261210T175305-0001: failed in parallel, passed alone"
since    = 2026-12-10                     # TOML local date
note     = "A parallel-only failure may be a real race in product code."

[[serial]]
step = "e2e"
unit = "tests/login.spec.ts"
reason = "port clash"   # see ticket
since = 2026-10-05
"#;

fn repo(text: Option<&str>) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    if let Some(text) = text {
        fs::write(dir.path().join(SERIAL_FILE), text).unwrap();
    }
    dir
}

fn date(year: u16, month: u8, day: u8) -> Date {
    Date { year, month, day }
}

fn proposal(step: &str, unit: &str) -> SerialEntry {
    SerialEntry {
        step: step.into(),
        unit: unit.into(),
        reason: "fails when run beside other shards; passes alone".into(),
        evidence: Some("gate g-20261211T090000-0002: failed in parallel, passed alone".into()),
        since: date(2026, 12, 11),
        note: Some("A parallel-only failure may be a real race in product code.".into()),
    }
}

#[test]
fn load_reads_every_entry() {
    let dir = repo(Some(COMMENTED));
    let file = SerialFile::load(dir.path()).unwrap();
    assert_eq!(file.path(), dir.path().join(SERIAL_FILE));
    assert_eq!(
        file.entries(),
        &[
            SerialEntry {
                step: "unit".into(),
                unit: "scripts/foo.test.ts".into(),
                reason: "fails when run beside other shards; passes alone".into(),
                evidence: Some(
                    "gate g-20261210T175305-0001: failed in parallel, passed alone".into()
                ),
                since: date(2026, 12, 10),
                note: Some("A parallel-only failure may be a real race in product code.".into()),
            },
            SerialEntry {
                step: "unit".into(),
                unit: "./pkg/racy".into(),
                reason: "fails beside others".into(),
                evidence: None,
                since: date(2026, 11, 1),
                note: None,
            },
            SerialEntry {
                step: "e2e".into(),
                unit: "tests/login.spec.ts".into(),
                reason: "port clash".into(),
                evidence: None,
                since: date(2026, 10, 5),
                note: None,
            },
        ]
    );
}

#[test]
fn append_keeps_every_existing_byte_and_adds_after() {
    let dir = repo(Some(COMMENTED));
    let mut file = SerialFile::load(dir.path()).unwrap();
    let added = file
        .append(&[proposal("unit", "./a/pkg"), proposal("e2e", "x.spec.ts")])
        .unwrap();
    assert_eq!(added, 2);

    let text = file.text();
    let appended = text
        .strip_prefix(COMMENTED)
        .unwrap_or_else(|| panic!("original text must be kept as a prefix:\n{text}"));
    assert_eq!(
        appended,
        "\n[[serial]]\nstep = \"unit\"\nunit = \"./a/pkg\"\n\
         reason = \"fails when run beside other shards; passes alone\"\n\
         evidence = \"gate g-20261211T090000-0002: failed in parallel, passed alone\"\n\
         since = 2026-12-11\n\
         note = \"A parallel-only failure may be a real race in product code.\"\n\
         \n[[serial]]\nstep = \"e2e\"\nunit = \"x.spec.ts\"\n\
         reason = \"fails when run beside other shards; passes alone\"\n\
         evidence = \"gate g-20261211T090000-0002: failed in parallel, passed alone\"\n\
         since = 2026-12-11\n\
         note = \"A parallel-only failure may be a real race in product code.\"\n"
    );

    let original = SerialFile::load(dir.path()).unwrap();
    let reparsed = SerialFile::parse(&text, file.path()).unwrap();
    let mut expected = original.entries().to_vec();
    expected.extend([proposal("unit", "./a/pkg"), proposal("e2e", "x.spec.ts")]);
    assert_eq!(reparsed.entries(), expected.as_slice());
    assert_eq!(file.entries(), expected.as_slice());
}

#[test]
fn append_keeps_a_comment_at_the_end_of_the_file() {
    let original = format!("{COMMENTED}# end of lane\n");
    let dir = repo(Some(&original));
    let mut file = SerialFile::load(dir.path()).unwrap();
    file.append(&[proposal("unit", "./a/pkg")]).unwrap();
    let text = file.text();
    let mut remaining = text.lines();
    for line in original.lines() {
        assert!(
            remaining.any(|candidate| candidate == line),
            "line {line:?} lost or reordered in:\n{text}"
        );
    }
    assert_eq!(
        SerialFile::parse(&text, file.path())
            .unwrap()
            .entries()
            .len(),
        4
    );
}

#[test]
fn append_skips_an_entry_already_in_the_lane() {
    let dir = repo(Some(COMMENTED));
    let mut file = SerialFile::load(dir.path()).unwrap();
    let duplicate = proposal("unit", "./pkg/racy");
    let fresh = proposal("unit", "./new");
    assert_eq!(file.append(&[duplicate, fresh.clone(), fresh]).unwrap(), 1);
    assert_eq!(file.entries().len(), 4);
    assert_eq!(file.text().matches("[[serial]]").count(), 4);
}

#[test]
fn same_unit_under_another_step_is_a_new_entry() {
    let dir = repo(Some(COMMENTED));
    let mut file = SerialFile::load(dir.path()).unwrap();
    assert_eq!(file.append(&[proposal("e2e", "./pkg/racy")]).unwrap(), 1);
}

#[test]
fn append_then_remove_restores_the_file_byte_for_byte() {
    for original in [COMMENTED.to_owned(), format!("{COMMENTED}# end of lane\n")] {
        let dir = repo(Some(&original));
        let mut file = SerialFile::load(dir.path()).unwrap();
        file.append(&[proposal("unit", "./a/pkg")]).unwrap();
        assert!(file.remove("unit", "./a/pkg"));
        assert_eq!(file.text(), original);
        assert_eq!(file.entries().len(), 3);
    }
}

#[test]
fn remove_drops_only_the_matching_entry() {
    let dir = repo(Some(COMMENTED));
    let mut file = SerialFile::load(dir.path()).unwrap();
    assert!(file.remove("unit", "./pkg/racy"));
    assert_eq!(file.text(), WITHOUT_SECOND);
    let units: Vec<&str> = file.entries().iter().map(|e| e.unit.as_str()).collect();
    assert_eq!(units, ["scripts/foo.test.ts", "tests/login.spec.ts"]);
}

#[test]
fn remove_of_an_absent_entry_changes_nothing() {
    let dir = repo(Some(COMMENTED));
    let mut file = SerialFile::load(dir.path()).unwrap();
    assert!(!file.remove("e2e", "./pkg/racy"));
    assert!(!file.remove("unit", "nope"));
    assert_eq!(file.text(), COMMENTED);
    assert_eq!(file.entries().len(), 3);
}

#[test]
fn missing_file_loads_empty_and_save_creates_it() {
    let dir = repo(None);
    let mut file = SerialFile::load(dir.path()).unwrap();
    assert_eq!(file.entries(), &[]);
    assert!(!file.remove("unit", "x"));
    file.append(&[proposal("unit", "./a/pkg")]).unwrap();
    file.save().unwrap();

    let written = fs::read_to_string(dir.path().join(SERIAL_FILE)).unwrap();
    assert!(
        written.starts_with("version = 1\n\n[[serial]]\n"),
        "{written}"
    );
    let reloaded = SerialFile::load(dir.path()).unwrap();
    assert_eq!(reloaded.entries(), &[proposal("unit", "./a/pkg")]);
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(leftovers, [SERIAL_FILE]);
}

#[test]
fn save_writes_the_edited_text() {
    let dir = repo(Some(COMMENTED));
    let mut file = SerialFile::load(dir.path()).unwrap();
    file.remove("unit", "./pkg/racy");
    file.save().unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join(SERIAL_FILE)).unwrap(),
        WITHOUT_SECOND
    );
}

#[test]
fn set_evidence_replaces_or_adds_and_keeps_comments() {
    let dir = repo(Some(COMMENTED));
    let mut file = SerialFile::load(dir.path()).unwrap();
    let evidence = "gate g-1: failed in parallel | prove 2026-12-11: failed 1/3 (seeds 7)";
    assert!(file.set_evidence("unit", "scripts/foo.test.ts", evidence));
    assert!(file.set_evidence("e2e", "tests/login.spec.ts", "seen once"));
    assert!(!file.set_evidence("e2e", "missing", "x"));
    let text = file.text();
    assert!(
        text.contains(&format!("evidence = \"{evidence}\"")),
        "{text}"
    );
    assert!(text.contains("# a unit exactly as the step expands it"));
    let reparsed = SerialFile::parse(&text, file.path()).unwrap();
    assert_eq!(reparsed.entries()[0].evidence.as_deref(), Some(evidence));
    assert_eq!(reparsed.entries()[2].evidence.as_deref(), Some("seen once"));
    assert_eq!(file.entries(), reparsed.entries());
}

#[test]
fn since_must_be_a_local_date() {
    for since in [
        "2026-12-10T10:00:00",
        "2026-12-10T10:00:00Z",
        "\"2026-12-10\"",
    ] {
        let text = format!(
            "version = 1\n\n[[serial]]\nstep = \"unit\"\nunit = \"x\"\nreason = \"r\"\nsince = {since}\n"
        );
        let dir = repo(Some(&text));
        let error = SerialFile::load(dir.path()).unwrap_err();
        assert_eq!(error.file, dir.path().join(SERIAL_FILE), "{error}");
        assert_eq!(error.line, Some(7), "{since}: {error}");
        assert_eq!(error.key, "serial[0].since", "{since}: {error}");
    }
}

#[test]
fn missing_required_field_names_it() {
    let text = "version = 1\n[[serial]]\nstep = \"unit\"\nunit = \"x\"\nreason = \"r\"\nsince = 2026-01-01\n[[serial]]\nstep = \"unit\"\nunit = \"y\"\nsince = 2026-01-01\n";
    let dir = repo(Some(text));
    let error = SerialFile::load(dir.path()).unwrap_err();
    assert_eq!(error.key, "serial[1].reason", "{error}");
}

#[test]
fn unknown_keys_and_versions_are_rejected() {
    let dir = repo(Some(
        "version = 1\n[[serial]]\nstep = \"u\"\nunit = \"x\"\nreason = \"r\"\nsince = 2026-01-01\nowner = \"me\"\n",
    ));
    let error = SerialFile::load(dir.path()).unwrap_err();
    assert_eq!(error.key, "serial[0].owner", "{error}");
    assert_eq!(error.line, Some(7), "{error}");

    let dir = repo(Some("version = 3\n"));
    let error = SerialFile::load(dir.path()).unwrap_err();
    assert_eq!((error.key.as_str(), error.line), ("version", Some(1)));
}
