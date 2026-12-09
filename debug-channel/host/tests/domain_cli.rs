use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_venera-debug-host");

#[test]
fn startup_target_respects_log_filter_before_archive_open() {
    let dir = tempfile::tempdir().unwrap();
    for (filter, visible) in [(None, true), (Some("warn"), false)] {
        let mut command = Command::new(BIN);
        command.env_remove("RUST_LOG");
        if let Some(filter) = filter {
            command.env("RUST_LOG", filter);
        }
        let output = command
            .args(["serve", "--cid", "73", "--no-web", "--control"])
            .arg(dir.path().join("control"))
            .arg("--database")
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let log = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            log.lines()
                .any(|line| line.contains("Starting host service") && line.contains("73")),
            visible,
            "{log}"
        );
    }
}

#[test]
fn direct_connection_requires_a_database_and_exclusive_address() {
    for (args, diagnostic) in [
        (vec!["serve", "--cid", "73"], "--database"),
        (
            vec!["serve", "73", "--cid", "73", "--database", "archive"],
            "cannot be used with",
        ),
    ] {
        let result = Command::new(BIN).args(args).output().unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(
            String::from_utf8(result.stderr)
                .unwrap()
                .contains(diagnostic)
        );
    }
}
