//! Manual, fake-only comparison on the actual MCP stdio entry point.

mod support;

use std::time::Instant;

use serde_json::{Value, json};
use support::{Raw, TestEnv, is_error, ok, text};

const APP: &str = "dev.mobipilot.placeholder";
const DEVICE: &str = "bench-search-fake";
const DELAY_MS: u32 = 120;
const BROWSE: &str = "Browse fixture";
const READY: &str = "Search fixture ready";
const RETRY: &str = "Search temporarily unavailable";
const EMPTY: &str = "No results found";
const FLOW: [(&str, &str); 3] = [
    ("#bench-open-search", READY),
    ("#bench-run-search", RETRY),
    ("#bench-retry-search", EMPTY),
];

fn args(mut values: Value) -> Value {
    values["device"] = json!(DEVICE);
    values
}

fn clients() -> (TestEnv, Raw) {
    let env = TestEnv::start_with(
        "android:bench-search-fake",
        &[("MOBIPILOT_FAKE_LATENCY_MS", &DELAY_MS.to_string())],
    );
    let mcp = Raw::spawn_with(&env, &["--structured", "--call-timeout", "12"]);
    (env, mcp)
}

fn read_full(client: &mut Raw) -> String {
    ok(&client.call("snapshot", args(json!({"delta": true, "full": true}))))
}

fn has_marker(listing: &str, id: &str, label: &str) -> bool {
    let label = format!("{label:?}");
    let id = format!("id={id}");
    listing
        .lines()
        .any(|line| line.contains(&id) && line.contains(&label))
}

#[track_caller]
fn stage(listing: &str, expected: &str) {
    assert!(
        has_marker(listing, "bench-search-stage", expected),
        "no {expected:?} in snapshot evidence:\n{listing}"
    );
}

#[track_caller]
fn requests(listing: &str, count: u8) {
    assert!(
        has_marker(
            listing,
            "bench-search-requests",
            &format!("Search requests: {count}")
        ),
        "expected exactly {count} fake search requests:\n{listing}"
    );
}

fn reset(client: &mut Raw) {
    ok(&client.call(
        "open",
        args(json!({
            "app": APP,
            "env": ["PLACEHOLDER_SCREEN=search"],
            "relaunch": true,
            "wait": true,
            "timeout": 3000,
        })),
    ));
    let listing = read_full(client);
    stage(&listing, BROWSE);
    requests(&listing, 0);
}

fn batch_steps() -> Vec<Value> {
    FLOW.iter()
        .map(|(selector, expected)| json!({"tool": "click", "selector": selector, "expect": expected}))
        .collect()
}

#[test]
fn a_mismatched_search_guard_stops_before_retry() {
    let (_env, mut client) = clients();
    reset(&mut client);
    let mut steps = batch_steps();
    steps[1]["expect"] = json!(EMPTY);
    let result = client.call("batch", args(json!({"steps": steps, "bail": true})));
    let evidence = text(&result);
    assert!(
        is_error(&result) && evidence.contains("expectation_failed") && !evidence.contains("[3/3]"),
        "expected a failure at the second step: {result}"
    );
    let rows = result["_meta"]["steps"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{result}");
    assert_eq!(rows[1]["verificationCode"], "wait_timeout", "{result}");
    assert_eq!(rows[1]["receipt"]["dispatch"], "accepted", "{result}");
    assert_eq!(rows[1]["receipt"]["verification"], "unmet", "{result}");
    let listing = read_full(&mut client);
    stage(&listing, RETRY);
    requests(&listing, 1);
    assert!(client.close().success());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Batch,
    Stepwise,
    Response,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Batch => "batch",
            Self::Stepwise => "stepwise",
            Self::Response => "response_evidence",
        }
    }
}

#[derive(Default)]
struct Measurements {
    tool_ms: Vec<f64>,
    dispatch_ms: Vec<f64>,
    tree_delta_ms: Vec<Option<f64>>,
}

fn millis(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

impl Measurements {
    fn call(&mut self, client: &mut Raw, name: &str, values: Value) -> Value {
        let started = Instant::now();
        let result = client.call(name, args(values));
        self.tool_ms.push(millis(started));
        result
    }

    #[track_caller]
    fn click(&mut self, data: &Value) {
        assert_eq!(data["accepted"], true, "click was not accepted: {data}");
        self.dispatch_ms.push(
            data["dispatchMs"]
                .as_f64()
                .expect("no dispatch measurement in the click result"),
        );
        self.tree_delta_ms.push(data["treeDeltaMs"].as_f64());
    }
}

fn trial(client: &mut Raw, mode: Mode) -> Value {
    reset(client);
    let mut measures = Measurements::default();
    let started = Instant::now();
    if mode == Mode::Batch {
        let result = measures.call(
            client,
            "batch",
            json!({"steps": batch_steps(), "bail": true}),
        );
        stage(&ok(&result), EMPTY);
        let steps = result["structuredContent"]["steps"]
            .as_array()
            .expect("batch did not return step evidence");
        assert_eq!(steps.len(), FLOW.len());
        for step in steps {
            assert_eq!(step["success"], true, "batch step failed: {step}");
            measures.click(&step["result"]);
        }
    } else {
        for (selector, expected) in FLOW {
            let mut click = json!({"selector": selector, "expect": expected});
            if mode == Mode::Response {
                click["snapshot"] = json!(true);
            }
            let action = measures.call(client, "click", click);
            let action_text = ok(&action);
            measures.click(&action["structuredContent"]);
            let evidence = if mode == Mode::Response {
                action_text
            } else {
                ok(&measures.call(client, "snapshot", json!({})))
            };
            stage(&evidence, expected);
        }
    }
    let wall_ms = millis(started);
    // Always apply the same oracle after timing, even if a tool reported success.
    let listing = read_full(client);
    stage(&listing, EMPTY);
    requests(&listing, 2);
    assert!(!listing.contains("id=bench-retry-search"), "{listing}");
    json!({
        "mode": mode.label(),
        "wall_ms": wall_ms,
        "tool_calls": measures.tool_ms.len(),
        "mcp_round_trip_ms": measures.tool_ms,
        "click_dispatch_ms": measures.dispatch_ms,
        "click_first_tree_delta_ms": measures.tree_delta_ms,
    })
}

fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    (samples[(n - 1) / 2] + samples[n / 2]) / 2.0
}

#[test]
#[ignore = "manual fake-only latency pilot; see docs/research/search-flow-benchmark.md"]
fn compare_search_flow() {
    let pairs: usize = std::env::var("MOBIPILOT_SEARCH_BENCH_PAIRS")
        .unwrap_or_else(|_| "12".to_owned())
        .parse()
        .expect("MOBIPILOT_SEARCH_BENCH_PAIRS must be an integer");
    assert!((1..=30).contains(&pairs), "use 1–30 pairs");
    let (_env, mut client) = clients();
    let tools = client.list_tools();
    let click = tools
        .iter()
        .find(|tool| tool["name"] == "click")
        .expect("no MCP click tool");
    let snapshot_supported = click["inputSchema"]["properties"]["snapshot"]["type"] == "boolean";
    let mut modes = vec![Mode::Batch, Mode::Stepwise];
    if snapshot_supported {
        modes.push(Mode::Response);
    }
    for &mode in &modes {
        trial(&mut client, mode);
    }
    let mut rows = Vec::new();
    for pair in 0..pairs {
        let n = modes.len();
        for position in 0..n {
            // Rotate then reverse each block to counterbalance without a random seed.
            let offset = if (pair / n).is_multiple_of(2) {
                position
            } else {
                n - 1 - position
            };
            let mut row = trial(&mut client, modes[(pair + offset) % n]);
            row["pair"] = json!(pair + 1);
            row["position"] = json!(position + 1);
            rows.push(row);
        }
    }
    let samples = |mode: Mode| {
        rows.iter()
            .filter(|row| row["mode"] == mode.label())
            .map(|row| row["wall_ms"].as_f64().unwrap())
            .collect::<Vec<_>>()
    };
    let baseline = samples(Mode::Batch);
    let summary = modes
        .iter()
        .map(|&mode| {
            let mut times = samples(mode);
            let differences = times.iter().zip(&baseline).map(|(t, b)| t - b).collect();
            times.sort_by(f64::total_cmp);
            let tool_calls = rows
                .iter()
                .find(|row| row["mode"] == mode.label())
                .map(|row| &row["tool_calls"]);
            json!({
                "mode": mode.label(),
                "runs": times.len(),
                "wall_p95_ms": times[(times.len() * 95).div_ceil(100) - 1],
                "wall_median_ms": median(times),
                "paired_median_difference_vs_batch_ms": median(differences),
                "tool_calls_per_trial": tool_calls,
            })
        })
        .collect::<Vec<_>>();
    assert!(client.close().success());
    let report = json!({
        "benchmark": "mcp_fake_search_retry_empty",
        "mobipilot_package_version": env!("CARGO_PKG_VERSION"),
        "build": if cfg!(debug_assertions) { "debug" } else { "release" },
        "configured_change_delay_ms": DELAY_MS,
        "pairs": pairs,
        "baseline": "batch",
        "skipped": (!snapshot_supported).then_some("click does not advertise snapshot evidence"),
        "target": "fake_android",
        "start": "warm-daemon, reset fake app before each trial",
        "daemon_request_round_trip_ms": null,
        "llm_ms": null,
        "summary": summary,
        "trials": rows,
    });
    println!("{report}");
}
