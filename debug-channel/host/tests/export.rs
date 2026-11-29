use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_venera-debug-host");
const ARCHIVE_SCHEMA: &str = include_str!("support/archive.sql");

#[test]
fn events_selects_latest_matching_projections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(ARCHIVE_SCHEMA).unwrap();
    db.execute_batch(
        r#"INSERT INTO events(id,received_at,message,raw_message,revision_target) VALUES
             (1,'2026-11-10T08:00:00.999999999Z','{"type":"gap","reason":"before"}',NULL,NULL),
             (2,'2026-11-10T08:00:01Z','{"type":"gap","reason":"queue overflow: 中文\nnext","observed_at":"2025-01-01T00:00:00Z"}','{"method":"gap","params":{}}',NULL),
             (3,'2026-11-10T08:00:01.999999999Z','{"type":"gap","reason":"journal_limit"}',NULL,NULL),
             (4,'2026-11-10T08:00:02Z','{"type":"gap","reason":"after"}',NULL,NULL),
             (5,'2026-11-10T08:00:01Z','{"type":"Gap","reason":"case"}',NULL,NULL),
             (6,'2026-11-10T08:00:01Z','{"type":"gap","reason":"revision"}',NULL,'2'),
             (7,'2026-11-10T09:00:01.5+01:00','{"type":"log","process":{"pid":42},"source_time":"2025-01-01T00:00:00Z","text":"corrected"}','{"method":"log","params":{"process":null}}',NULL);"#,
    )
    .unwrap();
    let run = |kind: &str, limit: &str| -> Vec<Value> {
        let output = Command::new(BIN)
            .args(["events", "--database"])
            .arg(&path)
            .args([
                "--kind",
                kind,
                "--limit",
                limit,
                "--from",
                "2026-11-10T09:00:01+01:00",
                "--until",
                "2026-11-10T08:00:02Z",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let latest = json!({"id":"3","received_at":"2026-11-10T08:00:01.999999999Z","message":{"type":"gap","reason":"journal_limit"}});
    assert_eq!(run("gap", "1"), vec![latest.clone()]);
    assert_eq!(
        run("gap", "10"),
        vec![
            latest,
            json!({"id":"2","received_at":"2026-11-10T08:00:01Z","message":{"type":"gap","reason":"queue overflow: 中文\nnext","observed_at":"2025-01-01T00:00:00Z"}})
        ]
    );
    assert_eq!(
        run("log", "10"),
        vec![
            json!({"id":"7","received_at":"2026-11-10T09:00:01.5+01:00","message":{"type":"log","process":{"pid":42},"source_time":"2025-01-01T00:00:00Z","text":"corrected"}})
        ]
    );
}

#[test]
fn events_pairs_journal_metadata_with_the_current_projection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(ARCHIVE_SCHEMA).unwrap();
    db.execute_batch(
        r#"INSERT INTO events(id,received_at,message,raw_message) VALUES
             (1,'2026-11-20T08:00:00Z','{"type":"gap","reason":"buffer_full"}',
              '{"cursor":{"journal_id":"journal-A","position":"9007199254740993"},"recorded_at_ms":"1794355200001","boot_id":"boot-A","startup":false,"event":{"type":"gap","gap":{"reason":"buffer_full"}}}'),
             (2,'2026-11-20T08:00:00Z','{"type":"log","process":{"pid":42},"text":"late attribution"}',
              '{"cursor":{"journal_id":"journal-A","position":"9007199254740994"},"recorded_at_ms":"1794355200002","boot_id":"boot-A","startup":false,"event":{"type":"log","record":{"process":null,"text":"late attribution"}}}');"#,
    )
    .unwrap();
    let output = Command::new(BIN)
        .args(["events", "--database"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            json!({"id":"2","received_at":"2026-11-20T08:00:00Z","message":{"type":"log","process":{"pid":42},"text":"late attribution"},"recorded_at_ms":"1794355200002","cursor":{"journal_id":"journal-A","position":"9007199254740994"}}),
            json!({"id":"1","received_at":"2026-11-20T08:00:00Z","message":{"type":"gap","reason":"buffer_full"},"recorded_at_ms":"1794355200001","cursor":{"journal_id":"journal-A","position":"9007199254740993"}}),
        ]
    );
}

#[test]
fn events_reads_a_diagnostic_from_an_existing_archive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(ARCHIVE_SCHEMA).unwrap();
    db.execute_batch(
        r#"INSERT INTO events(id,received_at,message)
           VALUES (9007199254740993,'2026-11-10T08:00:01Z','{"type":"host.started"}');"#,
    )
    .unwrap();
    let output = Command::new(BIN)
        .args(["events", "--database"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"id":"9007199254740993","received_at":"2026-11-10T08:00:01Z","message":{"type":"host.started"}}),
    );
}

#[test]
fn events_reports_a_missing_archive() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("archive");
    let path = parent.join("history.db");
    for missing in [&path, &dir.path().join("history.db")] {
        let output = Command::new(BIN)
            .args(["events", "--database"])
            .arg(missing)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("unable to open database file"));
        assert!(!missing.exists());
    }
    assert!(!parent.exists());
}

#[test]
fn export_mixed_history_keeps_rpc_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(ARCHIVE_SCHEMA).unwrap();
    let raw = "{\n \"jsonrpc\": \"2.0\", \"method\": \"log\", \"params\": {\"stream_id\":\"stream\",\"seq\":\"18446744073709551615\",\"observed_at\":\"2026-11-10T08:00:01Z\",\"source\":\"driver\",\"component\":\"UMD\",\"level\":\"ERROR\",\"raw_level\":\"error\",\"counter\":18446744073709551615,\"text\":\"中文  🙂\\nnext\"} }";
    db.execute(
        "INSERT INTO events(id,received_at,message,raw_message) VALUES(1,'2026-11-10T08:00:01Z',?1,?2)",
        params![r#"{"type":"log","text":"projection"}"#, raw],
    )
    .unwrap();
    db.execute(
        "INSERT INTO events(id,received_at,message) VALUES(2,'2026-11-10T08:00:02Z','{\"type\":\"host.started\"}')",
        [],
    )
    .unwrap();
    let output = Command::new(BIN)
        .args(["export", "--database"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            json!({"received_at":"2026-11-10T08:00:01Z","message":{"jsonrpc":"2.0","method":"log","params":{"stream_id":"stream","seq":"18446744073709551615","observed_at":"2026-11-10T08:00:01Z","source":"driver","component":"UMD","level":"ERROR","raw_level":"error","counter":18446744073709551615u64,"text":"中文  🙂\nnext"}}}),
            json!({"received_at":"2026-11-10T08:00:02Z","message":{"type":"host.started"}}),
        ]
    );
    assert!(text.contains("\"counter\":18446744073709551615"));
}

#[test]
fn export_selects_received_time_interval_through_cli() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(ARCHIVE_SCHEMA).unwrap();
    let fixtures = [
        (
            "2026-11-10T08:00:00Z",
            json!({"type":"log","seq":9007199254740993u64,"text":"before"}),
        ),
        (
            "2026-11-10T08:00:01Z",
            json!({"type":"log","seq":18446744073709551615u64,"text":"中文\n🙂"}),
        ),
        (
            "2026-11-10T09:00:01.500+01:00",
            json!({"type":"status","revision":7,"health":{"port":"present"}}),
        ),
        ("2026-11-10T08:00:02Z", json!({"type":"gap","count":2})),
        (
            "2026-11-10T08:00:03Z",
            json!({"type":"log","seq":0,"text":"after"}),
        ),
    ];
    for (received, message) in &fixtures {
        db.execute(
            "INSERT INTO events(received_at,message) VALUES(?1,?2)",
            params![received, message.to_string()],
        )
        .unwrap();
    }
    let run = |args: &[&str]| -> Output {
        Command::new(BIN)
            .arg("export")
            .arg("--database")
            .arg(&path)
            .args(args)
            .output()
            .unwrap()
    };
    let rows = |output: Output| -> Vec<Value> {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    assert_eq!(
        rows(run(&[
            "--from",
            "2026-11-10T09:00:01+01:00",
            "--until",
            "2026-11-10T08:00:02Z"
        ])),
        vec![
            json!({"received_at":"2026-11-10T08:00:01Z","message":{"type":"log","seq":18446744073709551615u64,"text":"中文\n🙂"}}),
            json!({"received_at":"2026-11-10T09:00:01.500+01:00","message":{"type":"status","revision":7,"health":{"port":"present"}}}),
        ]
    );
    let all: Vec<Value> = fixtures
        .iter()
        .map(|(received, message)| json!({"received_at":received,"message":message}))
        .collect();
    assert_eq!(rows(run(&[])), all);
    assert_eq!(
        rows(run(&["--until", "2026-11-10T08:00:01Z"])),
        vec![
            json!({"received_at":"2026-11-10T08:00:00Z","message":{"type":"log","seq":9007199254740993u64,"text":"before"}})
        ]
    );
    assert_eq!(
        rows(run(&["--from", "2026-11-10T08:00:03Z"])),
        vec![
            json!({"received_at":"2026-11-10T08:00:03Z","message":{"type":"log","seq":0,"text":"after"}})
        ]
    );
    assert_eq!(
        rows(run(&["--from", "2026-11-11T00:00:00Z"])),
        Vec::<Value>::new()
    );
    for args in [
        vec!["--from", "yesterday"],
        vec!["--until", "2026-11-10T08:00:02"],
        vec![
            "--from",
            "2026-11-10T08:00:02Z",
            "--until",
            "2026-11-10T08:00:01Z",
        ],
        vec![
            "--from",
            "2026-11-10T08:00:01Z",
            "--until",
            "2026-11-10T08:00:01Z",
        ],
    ] {
        let result = run(&args);
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(result.stdout, b"");
        assert!(!result.stderr.is_empty());
    }
}
