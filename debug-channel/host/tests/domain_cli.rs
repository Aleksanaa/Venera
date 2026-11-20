use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_venera-debug-host");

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
