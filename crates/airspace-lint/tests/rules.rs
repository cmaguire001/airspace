use airspace_lint::{Severity, is_test_file, lint_file};

fn assert_rules(path: &str, source: &str, expected: &[(&str, Severity)]) {
    let findings = lint_file(path, source, &[]);
    let actual: Vec<_> = findings
        .iter()
        .map(|finding| (finding.rule.as_str(), finding.severity))
        .collect();
    assert_eq!(actual, expected, "{path}: {source}");
}

#[test]
fn go_listener_reports_the_exact_location() {
    let path = "pkg/net_test.go";
    let findings = lint_file(
        path,
        "package net\r\n\tnet.Listen(\"tcp\", \":8080\")\r\n",
        &[],
    );
    assert_eq!(findings.len(), 1);
    let finding = &findings[0];
    assert_eq!(finding.path, path);
    assert_eq!((finding.line, finding.col), (2, 22));
    assert_eq!(finding.rule, "fixed-port");
    assert_eq!(finding.severity, Severity::Error);
}

#[test]
fn fixed_port_bounds_and_literal_context() {
    let path = "net_test.go";
    for (address, expected) in [
        ("localhost:1024", true),
        ("localhost:65535", true),
        ("localhost:0", false),
        ("localhost:1023", false),
        ("localhost:65536", false),
        ("localhost:-8080", false),
        ("localhost:", false),
        ("localhost:8080oops", false),
        ("localhost:8080.5", false),
        ("localhost:99999999999999999999999", false),
        ("localhost: 8080", false),
        ("[::1]:8443", true),
        ("2001:db8::8080", false),
        ("https://example.net:8443/path", true),
        ("https://example.net/path:8443", false),
        ("notes about localhost:8080", false),
        (":$AIRSPACE_PORT_BASE", false),
    ] {
        let expected: &[_] = if expected {
            &[("fixed-port", Severity::Error)]
        } else {
            &[]
        };
        assert_rules(
            path,
            &format!("net.Listen(\"tcp\", \"{address}\")"),
            expected,
        );
    }
}

#[test]
fn fixed_ports_in_calls_and_assignments() {
    for (path, bad, good) in [
        (
            "net_test.go",
            "http.ListenAndServe(\":8080\", nil)",
            "net.Listen(\"tcp\", \":\" + os.Getenv(\"AIRSPACE_PORT_BASE\"))",
        ),
        ("net.test.ts", "server.listen(8080)", "server.listen(0)"),
        (
            "test_net.py",
            "sock.bind(('127.0.0.1', 8080))",
            "sock.bind(('127.0.0.1', int(os.environ['AIRSPACE_PORT_BASE'])))",
        ),
        (
            "tests/net.rs",
            "TcpStream::connect((Ipv4Addr::LOCALHOST, 8080))",
            "TcpStream::connect((Ipv4Addr::LOCALHOST, 0))",
        ),
        (
            "tests/net.sh",
            "port=8080",
            "port=${AIRSPACE_PORT_BASE:-8080}",
        ),
        (
            "net.spec.mjs",
            "net.createServer(8080)",
            "net.createServer(handler)",
        ),
        (
            "net.spec.cjs",
            "net.connect('localhost', 8080)",
            "net.connect(0, 8080)",
        ),
        ("net.test.jsx", "fn({ port: 65535 })", "fn({ port: 65536 })"),
        (
            "net.test.tsx",
            "fn({ port: '1024' })",
            "fn({ port: '1023' })",
        ),
        (
            "net.test.ts",
            "server.listen(port = 8080)",
            "server.listen(port = -8080)",
        ),
        (
            "net.test.ts",
            "let port = 8080;",
            "let port = 8080 + offset;",
        ),
        ("net_test.go", "bind(8080)", "bind(8080.0)"),
        (
            "tests/net.sh",
            "listen 8080",
            "listen \"$AIRSPACE_PORT_BASE\"",
        ),
    ] {
        assert_rules(path, bad, &[("fixed-port", Severity::Error)]);
        assert_rules(path, good, &[]);
    }
    assert_rules(
        "net.test.ts",
        "client.listen(0, 8080); const airport = 8080",
        &[],
    );
    assert_rules(
        "net.test.ts",
        "listen(1024); bind(65535)",
        &[
            ("fixed-port", Severity::Error),
            ("fixed-port", Severity::Error),
        ],
    );
}

#[test]
fn temp_literals_across_languages() {
    for (path, bad, good) in [
        (
            "path_test.go",
            "os.WriteFile(`/tmp/shared`, b, 0)",
            "os.WriteFile(t.TempDir(), b, 0)",
        ),
        (
            "path.test.js",
            "write('/var/tmp/shared')",
            "write(`${process.env.TMPDIR}/shared`)",
        ),
        (
            "test_path.py",
            "open('/tmp/shared')",
            "open(tmp_path / 'shared')",
        ),
        (
            "tests/path.rs",
            "File::create(r#\"/tmp/shared\"#)",
            "File::create(dir.join(\"shared\"))",
        ),
        (
            "tests/path.sh",
            "touch '/var/tmp/shared'",
            "touch \"$TMPDIR/shared\"",
        ),
    ] {
        assert_rules(path, bad, &[("fixed-tmp-path", Severity::Error)]);
        assert_rules(path, good, &[]);
    }
}

#[test]
fn temp_path_prefix_and_invalid_input() {
    let path = "path.test.ts";
    assert_rules(
        path,
        "write('/tmp/'); write('/var/tmp/')",
        &[
            ("fixed-tmp-path", Severity::Error),
            ("fixed-tmp-path", Severity::Error),
        ],
    );
    for safe in [
        "",
        "/tmp/shared",
        "'/tmp'",
        "'/var/tmp'",
        "'/tmpfile/x'",
        "'/home/tmp/x'",
        "'prefix /tmp/x'",
        "'/tmp/unclosed",
        "// write('/tmp/shared')",
    ] {
        assert_rules(path, safe, &[]);
    }
    let findings = lint_file(path, "é; '/tmp/shared'\n'/tmp/other'", &[]);
    let locations: Vec<_> = findings
        .iter()
        .map(|finding| (finding.line, finding.col))
        .collect();
    assert_eq!(locations, [(1, 5), (2, 2)]);
}

#[test]
fn suppression_applies_to_the_same_or_preceding_line() {
    let path = "net_test.go";
    let call = "net.Listen(\"tcp\", \":8080\")";
    for source in [
        format!("{call} // airspace-lint: allow fixed-port isolated namespace"),
        format!("// airspace-lint: allow fixed-port isolated namespace\n{call}"),
        format!("/* airspace-lint: allow fixed-port isolated namespace */ {call}"),
    ] {
        assert_rules(path, &source, &[]);
    }
    assert_rules(
        "test_paths.py",
        "open('/tmp/shared') # airspace-lint: allow fixed-tmp-path sandbox",
        &[],
    );
    assert_rules(
        "tests/net.sh",
        "# airspace-lint: allow fixed-port isolated namespace\nport=8080",
        &[],
    );
}

#[test]
fn suppression_requires_an_exact_rule_reason_and_comment() {
    let path = "net_test.go";
    let call = "net.Listen(\"tcp\", \":8080\")";
    for source in [
        call.to_owned(),
        format!("{call} // airspace-lint: allow fixed-tmp-path isolated namespace"),
        format!("{call} // airspace-lint: allow fixed-port-extra isolated namespace"),
        format!("{call} // airspace-lint: allow fixed-port \t"),
        format!("{call} /* airspace-lint: allow fixed-port */"),
        format!("{call} // airspace-lint: allow"),
        format!("{call} // airspace-lint: disallow fixed-port isolated namespace"),
        format!("// airspace-lint: allow fixed-port isolated namespace\n\n{call}"),
        format!("{call}\n// airspace-lint: allow fixed-port isolated namespace"),
        format!("log(\"// airspace-lint: allow fixed-port isolated namespace\")\n{call}"),
    ] {
        assert_rules(path, &source, &[("fixed-port", Severity::Error)]);
    }
    let source =
        format!("{call} // airspace-lint: allow fixed-port isolated namespace\n{call}\n{call}");
    let findings = lint_file(path, &source, &[]);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        (findings[0].line, findings[0].rule.as_str()),
        (3, "fixed-port")
    );

    let source = format!(
        "{call}; open(\"/tmp/shared\") // airspace-lint: allow fixed-port isolated namespace"
    );
    assert_rules(path, &source, &[("fixed-tmp-path", Severity::Error)]);
}

#[test]
fn default_test_file_globs() {
    for path in [
        "net_test.go",
        "nested/net_test.go",
        "x.test.ts",
        "nested/x.spec.tsx",
        "x.test.js",
        "x.spec.jsx",
        "x.spec.mjs",
        "x.test.cjs",
        "test_x.py",
        "nested/x_test.py",
        "tests/net.rs",
        "crate/tests/integration/net.rs",
        "tests/net.sh",
        "crate/tests/nested/net.sh",
    ] {
        assert!(is_test_file(path), "{path}");
        assert_eq!(lint_file(path, "port=8080", &[]).len(), 1, "{path}");
    }
    for path in [
        "",
        "net.go",
        "net_test.go.bak",
        "net_test.GO",
        "nested//net.go",
        "x.ts",
        "x.tests.ts",
        "x.spec.css",
        "x.test.ts.bak",
        "test/x.py",
        "test/x.rs",
        "contest/tests.sh",
        "contest/not-tests/net.rs",
        "src/test_helper.rs",
        "tests/net.txt",
        "tests.sh",
        "tests",
    ] {
        assert!(!is_test_file(path), "{path}");
        assert_rules(path, "port=8080; write('/tmp/shared')", &[]);
    }
    assert_rules("net_test.go", "", &[]);
}

#[test]
fn database_literals_across_languages() {
    for (path, bad, good) in [
        (
            "db_test.go",
            "sql.Open(\"mysql\", \"root@tcp(localhost)/shared?parseTime=true\")",
            "sql.Open(\"mysql\", os.Getenv(\"TEST_DSN\"))",
        ),
        (
            "db.test.ts",
            "connect('postgresql://user@db/shared?sslmode=disable')",
            "connect(`postgresql://user@db/${database}`)",
        ),
        (
            "test_db.py",
            "db.execute('cReAtE DaTaBaSe IF NOT EXISTS shared')",
            "db.execute('CREATE DATABASE ' + name)",
        ),
        (
            "tests/db.rs",
            "connect(\"host=localhost dbname=shared\")",
            "connect(std::env::var(\"TEST_DSN\")?)",
        ),
        (
            "tests/db.sh",
            "mysql -e 'USE `shared`'",
            "mysql -e \"USE $AIRSPACE_NAME\"",
        ),
    ] {
        assert_rules(path, bad, &[("shared-db-name", Severity::Warning)]);
        assert_rules(path, good, &[]);
    }
    assert_rules(
        "db.test.ts",
        "open('mongodb://db1:27017,db2:27018/shared')",
        &[
            ("fixed-port", Severity::Error),
            ("fixed-port", Severity::Error),
            ("shared-db-name", Severity::Warning),
        ],
    );
    assert_rules(
        "db.test.ts",
        r#"query("CREATE DATABASE \"shared\"; USE other")"#,
        &[
            ("shared-db-name", Severity::Warning),
            ("shared-db-name", Severity::Warning),
        ],
    );
    assert_rules(
        "db.test.ts",
        "const docs = 'Please use a temporary database'; open('https://example.org/path')",
        &[],
    );
}

#[test]
fn global_mutations_use_language_apis() {
    for (path, env_bad, env_good, chdir_bad, chdir_good) in [
        (
            "state_test.go",
            "os.Setenv(\"X\", \"1\")",
            "t.Setenv(\"X\", \"1\")",
            "os.Chdir(dir)",
            "t.Chdir(dir)",
        ),
        (
            "state.test.js",
            "process.env.X = '1'",
            "process.env.X === '1'",
            "process.chdir(dir)",
            "child.spawn('script', { cwd: dir })",
        ),
    ] {
        assert_rules(path, env_bad, &[("global-env-mutation", Severity::Warning)]);
        assert_rules(path, env_good, &[]);
        assert_rules(path, chdir_bad, &[("global-chdir", Severity::Warning)]);
        assert_rules(path, chdir_good, &[]);
    }
    assert_rules(
        "state.spec.ts",
        "process.env['X'] ||= '1'",
        &[("global-env-mutation", Severity::Warning)],
    );
    assert_rules(
        "state.spec.ts",
        "obj.process.chdir(dir); process.env.X == '1'; const cd = process.chdir",
        &[],
    );
    assert_rules(
        "state_test.go",
        "// os.Setenv(k,v)\nlog(\"os.Chdir(dir)\")",
        &[],
    );
}

#[test]
fn sleep_thresholds_across_languages() {
    for (path, bad, good) in [
        (
            "wait_test.go",
            "time.Sleep(1 * time.Second)",
            "time.Sleep(999 * time.Millisecond)",
        ),
        (
            "wait.test.ts",
            "setTimeout(() => run(a, b), 1000)",
            "setTimeout(() => run(a, b), 999)",
        ),
        (
            "wait.spec.js",
            "await Bun.sleep(1_000)",
            "await Bun.sleep(999.99)",
        ),
        ("test_wait.py", "time.sleep(1.0)", "time.sleep(0.999)"),
        (
            "tests/wait.rs",
            "std::thread::sleep(Duration::from_millis(1000));",
            "std::thread::sleep(Duration::from_millis(999));",
        ),
        ("tests/wait.sh", "sleep 1s", "sleep 0.999s"),
        (
            "wait_test.go",
            "time.Sleep(1000 * time.Millisecond)",
            "time.Sleep(0)",
        ),
        (
            "wait_test.go",
            "time.Sleep(time.Second)",
            "time.Sleep(-time.Second)",
        ),
        (
            "tests/wait.rs",
            "thread::sleep(Duration::from_secs(1))",
            "thread::sleep(Duration::from_secs(0))",
        ),
        ("tests/wait.sh", "sleep '2m'", "sleep \"$delay\""),
    ] {
        assert_rules(path, bad, &[("sleep-sync", Severity::Warning)]);
        assert_rules(path, good, &[]);
    }
    assert_rules(
        "wait.test.js",
        "const options = { timeout: 1000 }; Bun.sleep(delay); /* setTimeout(run, 1000) */",
        &[],
    );
    assert_rules("wait_test.go", "time.Sleep(time.Second / 2)", &[]);
}

#[test]
fn repo_allow_removes_only_matching_rules_without_retaining_state() {
    let path = "net_test.go";
    let source = "net.Listen(\"tcp\", \":8080\"); log(\"/tmp/shared\"); os.Chdir(dir)";
    let allowed = [
        "unknown".to_owned(),
        "fixed-port".to_owned(),
        "fixed-port".to_owned(),
    ];
    let findings = lint_file(path, source, &allowed);
    let actual: Vec<_> = findings
        .iter()
        .map(|finding| finding.rule.as_str())
        .collect();
    assert_eq!(actual, ["fixed-tmp-path", "global-chdir"]);
    assert_rules(
        path,
        source,
        &[
            ("fixed-port", Severity::Error),
            ("fixed-tmp-path", Severity::Error),
            ("global-chdir", Severity::Warning),
        ],
    );
}

#[test]
fn independent_lints_can_run_concurrently() {
    std::thread::scope(|scope| {
        let allowed = scope.spawn(|| lint_file("test_net.py", "port=8080", &["fixed-port".into()]));
        let active = scope.spawn(|| lint_file("test_net.py", "port=8080", &[]));
        assert_eq!(allowed.join().unwrap().len(), 0);
        let findings = active.join().unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(
            (findings[0].rule.as_str(), findings[0].line, findings[0].col),
            ("fixed-port", 1, 6)
        );
    });
}

#[test]
fn shell_literal_words_and_rust_character_literals() {
    assert_rules(
        "tests/net.sh",
        "port=8080 server; curl http://127.0.0.1:8080",
        &[
            ("fixed-port", Severity::Error),
            ("fixed-port", Severity::Error),
        ],
    );
    assert_rules(
        "tests/net.sh",
        "touch /tmp/shared; touch /var/tmp/shared",
        &[
            ("fixed-tmp-path", Severity::Error),
            ("fixed-tmp-path", Severity::Error),
        ],
    );
    assert_rules(
        "tests/net.sh",
        "port=0 server; curl http://127.0.0.1:0; touch $TMPDIR/shared",
        &[],
    );
    assert_rules(
        "tests/paths.rs",
        r#"let quote = '"'; File::create("/tmp/shared");"#,
        &[("fixed-tmp-path", Severity::Error)],
    );
    assert_rules(
        "tests/paths.rs",
        r#"let quote = '"'; File::create("shared");"#,
        &[],
    );
}

#[test]
fn env_assignment_accepts_a_unary_expression_and_rejects_comparison() {
    assert_rules(
        "env.test.ts",
        "process.env.X=-1; process.env.Y??=!enabled",
        &[
            ("global-env-mutation", Severity::Warning),
            ("global-env-mutation", Severity::Warning),
        ],
    );
    assert_rules("env.test.ts", "process.env.X===-1; process.env.X>=-1", &[]);
}
