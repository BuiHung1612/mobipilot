mod support;

use serde_json::{Value, json};
use support::{APP, Raw, TestEnv, is_error, ok};

#[test]
fn mcp_records_only_terminal_receipts_without_inputs_or_screen_contents() {
    let env = TestEnv::start("android");
    let mut client =
        Raw::spawn_with_env(&env, &[], &[("MOBIPILOT_TERMINAL_TRACE", "terminal.jsonl")]);
    ok(&client.call("open", json!({"app": APP})));
    ok(&client.call(
        "fill",
        json!({"selector": "#login-password", "text": "FAKE_PRIVATE_INPUT", "secret": true}),
    ));
    let stopped = client.call(
        "batch",
        json!({"steps": [
            {"tool": "click", "selector": "@e999"},
            {"tool": "snapshot"},
        ]}),
    );
    assert!(is_error(&stopped), "{stopped}");
    assert!(client.close().success(), "{}", env.server_log());

    let text = std::fs::read_to_string(env.path().join("terminal.jsonl")).unwrap();
    for private in [
        "FAKE_PRIVATE_INPUT",
        "login-password",
        APP,
        "emulator-5554",
        "e999",
    ] {
        assert!(!text.contains(private), "{text}");
    }
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 3, "{text}");
    for (ordinal, (row, (action, status))) in rows
        .iter()
        .zip([
            ("open", "success"),
            ("fill", "success"),
            ("click", "failure"),
        ])
        .enumerate()
    {
        assert_eq!(row.as_object().unwrap().len(), 11, "{row}");
        assert_eq!(row["schema_version"], 1);
        assert_eq!(row["source"], "mcp");
        assert_eq!(row["run_id"], rows[0]["run_id"]);
        assert_eq!(row["ordinal"], ordinal + 1);
        assert_eq!(row["action"], action);
        assert_eq!(row["status"], status);
        assert!(row["elapsed_ms"].as_f64().is_some_and(|ms| ms >= 0.0));
    }
    assert!(rows[0]["code"].is_null());
    assert_eq!(rows[2]["code"], "unknown_ref");
    assert_eq!(rows[1]["verification"], "confirmed");
    assert_eq!(rows[2]["dispatch"], "not_dispatched");
}
