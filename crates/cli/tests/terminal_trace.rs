mod support;

use serde_json::Value;
use support::{APP, TestEnv};

#[test]
fn terminal_trace_has_a_row_per_attempt_and_preserves_legacy_trace() {
    let env = TestEnv::start("android");
    env.cli(&["open", APP]).ok();
    let terminal = [("MOBIPILOT_TERMINAL_TRACE", "terminal.jsonl")];
    env.cli_env(
        &[
            "--json",
            "--trace",
            "legacy.jsonl",
            "batch",
            "--bail",
            "fill #login-password FAKE_PRIVATE_INPUT",
            "click @e999",
            "screenshot",
        ],
        &terminal,
    )
    .failed();
    // A parse failure is a distinct attempt in its own process. Its raw
    // command (which might be the sensitive part) is deliberately not named.
    env.cli_env(&["FAKE_UNKNOWN_VERB"], &terminal).failed();

    let path = env.path().join("terminal.jsonl");
    let text = std::fs::read_to_string(&path).unwrap();
    for private in [
        "FAKE_PRIVATE_INPUT",
        "FAKE_UNKNOWN_VERB",
        "login-password",
        "e999",
        "emulator-5554",
    ] {
        assert!(!text.contains(private), "{text}");
    }
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 3, "{text}");
    assert_eq!(rows[0]["run_id"], rows[1]["run_id"]);
    assert_ne!(rows[0]["run_id"], rows[2]["run_id"]);
    for (row, (action, ordinal, status, dispatch, verification)) in rows.iter().zip([
        ("fill", 1, "success", "accepted", "confirmed"),
        ("click", 2, "failure", "not_dispatched", "not_requested"),
        ("invalid", 1, "failure", "not_dispatched", "not_requested"),
    ]) {
        assert_eq!(row.as_object().unwrap().len(), 11, "{row}");
        assert_eq!(row["schema_version"], 1);
        assert_eq!(row["source"], "cli");
        assert_eq!(row["action"], action);
        assert_eq!(row["ordinal"], ordinal);
        assert_eq!(row["status"], status);
        assert_eq!(row["dispatch"], dispatch, "{row}");
        assert_eq!(row["verification"], verification, "{row}");
        assert!(row["elapsed_ms"].as_f64().is_some_and(|ms| ms >= 0.0));
    }
    assert!(rows[0]["code"].is_null());
    assert_eq!(rows[1]["code"], "unknown_ref");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let legacy = std::fs::read_to_string(env.path().join("legacy.jsonl")).unwrap();
    let previous: Vec<Value> = legacy
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(previous.len(), 2);
    for row in previous {
        assert_eq!(row["scope"], "daemon_request");
        assert!(row.get("process_ms").is_some());
        assert!(row.get("schema_version").is_none());
    }
}

#[test]
fn a_trace_write_failure_does_not_change_the_action_result() {
    let env = TestEnv::start("android");
    let run = env
        .cli_env(&["--json", "status"], &[("MOBIPILOT_TERMINAL_TRACE", ".")])
        .ok();
    assert_eq!(run.json()["success"], true);
    assert!(
        run.stderr
            .contains("do not retry an action to recover its trace"),
        "{run:?}"
    );
}

#[test]
fn packed_guard_failure_keeps_dispatch_success_out_of_the_terminal_verdict() {
    let env = TestEnv::start("android");
    env.cli(&["open", APP]).ok();
    env.cli_env(
        &[
            "--json",
            "--default-timeout",
            "300",
            "--trace",
            "wire.jsonl",
            "batch",
            "click '#tab-list' --expect 'Not a marker'",
            "click '#tab-login'",
        ],
        &[("MOBIPILOT_TERMINAL_TRACE", "terminal.jsonl")],
    )
    .failed();
    let one = |path: &str| -> Value {
        let text = std::fs::read_to_string(env.path().join(path)).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        serde_json::from_str(&text).unwrap()
    };
    assert_eq!(one("wire.jsonl")["success"], true);
    let terminal = one("terminal.jsonl");
    assert_eq!(terminal["status"], "failure");
    assert_eq!(terminal["dispatch"], "accepted");
}
