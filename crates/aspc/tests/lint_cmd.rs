use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

struct Env {
    dir: tempfile::TempDir,
    repo: PathBuf,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        git(&repo, &["config", "user.name", "test"]);
        Self { dir, repo }
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.repo.join(name), text).unwrap();
    }

    fn commit(&self) {
        git(&self.repo, &["add", "."]);
        git(&self.repo, &["commit", "-qm", "c"]);
    }

    fn aspc(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_aspc"))
            .args(args)
            .current_dir(&self.repo)
            .env("AIRSPACE_SOCKET", self.dir.path().join("missing.sock"))
            .env("AIRSPACE_STATE_DIR", self.dir.path().join("state"))
            .env("AIRSPACE_CONFIG", self.dir.path().join("machine.toml"))
            .env("NO_COLOR", "1")
            .output()
            .unwrap()
    }
}

fn git(dir: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap()
            .success()
    );
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn error_codes(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter_map(|line| line.strip_prefix("ERROR_CODE="))
        .map(str::to_owned)
        .collect()
}

const FIXED_PORT: &str =
    "package x\n\nfunc TestServe(t *testing.T) {\n\tnet.Listen(\"tcp\", \":8080\")\n}\n";
const CHDIR: &str = "package x\n\nfunc TestDir(t *testing.T) {\n\tos.Chdir(\"/\")\n}\n";

#[test]
fn explicit_error_finding_prints_the_human_line_and_exits_one() {
    let env = Env::new();
    env.write("serve_test.go", FIXED_PORT);
    let output = env.aspc(&["lint", "serve_test.go"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(error_codes(&output), ["lint_failed"]);
    let text = stdout(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(
        lines[0].starts_with("serve_test.go:4:"),
        "path:line:col first: {text}"
    );
    assert!(lines[0].contains(": error fixed-port: "), "{text}");
}

#[test]
fn warnings_alone_exit_zero_and_json_is_an_array() {
    let env = Env::new();
    env.write("dir_test.go", CHDIR);
    let output = env.aspc(&["--json", "lint", "dir_test.go"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(error_codes(&output), Vec::<String>::new());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    let findings = value.as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["path"], "dir_test.go");
    assert_eq!(findings[0]["line"], 4);
    assert_eq!(findings[0]["col"], 2);
    assert_eq!(findings[0]["rule"], "global-chdir");
    assert_eq!(findings[0]["severity"], "warning");
}

#[test]
fn clean_files_print_nothing() {
    let env = Env::new();
    env.write("ok_test.go", "package x\n");
    let output = env.aspc(&["--json", "lint", "ok_test.go"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!([])
    );
}

#[test]
fn without_paths_lints_test_files_changed_since_base_and_untracked() {
    let env = Env::new();
    env.write("old_test.go", "package x\n");
    env.write("kept_test.go", FIXED_PORT);
    env.commit();
    env.write("old_test.go", CHDIR);
    env.write("new_test.go", FIXED_PORT);
    env.write("helper.go", FIXED_PORT);
    let output = env.aspc(&["--json", "lint", "--base", "HEAD"]);
    assert_eq!(output.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut seen: Vec<(String, String)> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| {
            (
                finding["path"].as_str().unwrap().to_owned(),
                finding["rule"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            ("new_test.go".to_owned(), "fixed-port".to_owned()),
            ("old_test.go".to_owned(), "global-chdir".to_owned())
        ]
    );
}

#[test]
fn repo_allow_list_switches_a_rule_off() {
    let env = Env::new();
    env.write(
        "airspace.toml",
        "version = 1\n[steps.a]\nrun = \"true\"\n[gates]\ndefault = [\"a\"]\n[lint]\nallow = [\"fixed-port\"]\n",
    );
    env.write("serve_test.go", FIXED_PORT);
    let output = env.aspc(&["--json", "lint", "serve_test.go"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!([])
    );
}

#[test]
fn a_missing_path_is_a_usage_error() {
    let env = Env::new();
    let output = env.aspc(&["lint", "absent_test.go"]);
    assert_eq!(output.status.code(), Some(64));
    assert_eq!(error_codes(&output), ["usage"]);
}
