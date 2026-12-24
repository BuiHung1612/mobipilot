//! The request types against the lines the CLI sends (task 3.1 of the
//! `mcp-server` change). `lines.json` holds, for each command and option,
//! the line `crates/cli/src/request.rs` built for it before the types
//! existed, with the fields the CLI adds to every line (`id`, `session`, and
//! `platform`, `device`, `force` and `defaultTimeout` when set), the line
//! `doctor` asks the daemon with (`crates/cli/src/doctor.rs`), and the lines
//! of the commands and options added since (`close --keep`, `cancel`,
//! `wait --change` and `wait --change --frames`, task 4 of the change) as
//! the types write them.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use wire::{Command, Request};

const LINES: &str = include_str!("lines.json");

/// The lines that give a parameter at its default, by their command line,
/// with those parameters: a request leaves a parameter at its default out
/// of the line it serializes to, which the daemon reads the same.
const AT_DEFAULT: [(&str, &[&str]); 8] = [
    ("swipe up", &["direction"]),
    ("swipe down 300", &["distance"]),
    ("scroll down", &["direction"]),
    ("scroll up 300", &["amount"]),
    (
        "scroll down 600 -s @e7 --until #row-150 --timeout 9000",
        &["direction"],
    ),
    (
        "screenshot --quality 80 --max-dimension 1000",
        &["maxDimension", "quality"],
    ),
    ("wait #x --state visible", &["state"]),
    ("wait --settle --quiet 200", &["quiet"]),
];

/// One line of `lines.json`.
struct Case {
    /// The command line, its words joined by spaces.
    command: String,
    line: Map<String, Value>,
}

fn cases() -> Vec<Case> {
    let entries: Vec<Value> = serde_json::from_str(LINES).expect("lines.json is JSON");
    entries
        .iter()
        .map(|entry| Case {
            command: entry["argv"]
                .as_array()
                .expect("argv is a list")
                .iter()
                .map(|word| word.as_str().expect("argv holds strings"))
                .collect::<Vec<_>>()
                .join(" "),
            line: entry["line"]
                .as_object()
                .cloned()
                .expect("line is an object"),
        })
        .collect()
}

#[track_caller]
fn parse(line: &Map<String, Value>) -> Request {
    serde_json::from_value(Value::Object(line.clone()))
        .unwrap_or_else(|e| panic!("{line:?} does not parse: {e}"))
}

fn line(value: Value) -> Map<String, Value> {
    value.as_object().cloned().expect("an object")
}

/// The parameters `line` gives at their default: those with which the
/// action alone parses to the same request as without them. The envelope's
/// `id` and `session` are written back as given.
fn at_default(line: &Map<String, Value>) -> BTreeSet<String> {
    let alone = |entry: Option<(&String, &Value)>| {
        let mut alone = Map::new();
        alone.insert("action".into(), line["action"].clone());
        if let Some((key, value)) = entry {
            alone.insert(key.clone(), value.clone());
        }
        parse(&alone)
    };
    let bare = alone(None);
    line.iter()
        .filter(|(key, _)| !matches!(key.as_str(), "action" | "id" | "session"))
        .filter(|entry| alone(Some(*entry)) == bare)
        .map(|(key, _)| key.clone())
        .collect()
}

#[test]
fn every_line_the_cli_sends_parses_into_its_action_and_serializes_back_to_the_same_json() {
    for case in cases() {
        let request = parse(&case.line);
        let excused: BTreeSet<String> = AT_DEFAULT
            .iter()
            .find(|(command, _)| *command == case.command)
            .map(|(_, keys)| keys.iter().map(|key| (*key).to_owned()).collect())
            .unwrap_or_default();
        assert_eq!(
            at_default(&case.line),
            excused,
            "{}: the parameters at their default",
            case.command
        );
        let mut expected = case.line.clone();
        expected.retain(|key, _| !excused.contains(key));
        let written = serde_json::to_value(&request).expect("a request serializes");
        assert_eq!(
            written,
            Value::Object(expected),
            "{}: the line written back",
            case.command
        );
        let again: Request = serde_json::from_value(written).expect("the line written back parses");
        assert_eq!(again, request, "{}: the line read back", case.command);
    }
}

#[test]
fn the_cli_lines_cover_every_action() {
    let covered: BTreeSet<String> = cases()
        .iter()
        .map(|case| case.line["action"].as_str().expect("an action").to_owned())
        .collect();
    // This internal, MCP-batch-only action is not offered by the CLI.
    let all: BTreeSet<String> = Command::ACTIONS
        .iter()
        .filter(|action| !matches!(**action, "checkpoint" | "batch" | "verified_step"))
        .map(|action| (*action).to_owned())
        .collect();
    assert_eq!(covered, all);
}

#[test]
fn every_action_s_name_reads_as_its_command() {
    for action in Command::ACTIONS {
        let value = if action == "verified_step" {
            json!({"action":action,"command":{"action":"snapshot"},"after":{}})
        } else if action == "batch" {
            json!({"action":"batch","steps":[],"bail":true,"budgetMs":1000,"notAfterMs":1})
        } else if action == "checkpoint" {
            json!({
                "action": action,
                "app": "dev.placeholder",
                "cases": [
                    {"name":"ready","selector":"#ready","verdict":"pass"},
                    {"name":"error","selector":"#error","verdict":"fail"}
                ]
            })
        } else {
            json!({"action": action})
        };
        let request = parse(&line(value));
        assert_eq!(request.command.action(), action);
    }
}

#[test]
fn checkpoint_round_trips_the_wire_only_cutoff_and_rejects_an_unknown_field() {
    let mut value = json!({
        "action":"checkpoint", "device":"a", "session":"test", "app":"dev.placeholder",
        "trigger":"#search", "notAfterMs":12345, "timeout":2500,
        "cases":[
            {"name":"ready","selector":"#ready","verdict":"pass"},
            {"name":"error","selector":"#error","verdict":"needs_agent"}
        ],
        "recovery":{"on":"error","selector":"#retry"}
    });
    let request = parse(&line(value.clone()));
    let Command::Checkpoint(checkpoint) = &request.command else {
        panic!("incorrect action");
    };
    checkpoint.validate().unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), value);
    value["recovery"]["other"] = json!("no");
    assert!(serde_json::from_value::<Request>(value).is_err());
}

#[test]
fn a_key_the_action_does_not_take_is_ignored() {
    for case in cases() {
        let mut extended = case.line.clone();
        extended.insert("frobnicate".into(), json!({"any": ["value"]}));
        assert_eq!(parse(&extended), parse(&case.line), "{}", case.command);
    }
}

/// The daemon reads a parameter only where a command uses it, so a value of
/// another type passes the parse and is kept as it came, for the daemon to
/// refuse when it reads it.
#[test]
fn a_number_a_point_or_a_list_of_another_type_is_kept_as_it_came() {
    for given in [
        json!({"action": "wait", "ms": "soon", "quiet": -1, "timeout": 2.5}),
        json!({"action": "snapshot", "maxDepth": "deep"}),
        json!({"action": "open", "app": "a", "env": "A=1"}),
        json!({"action": "open", "app": "a", "env": ["A=1", 2]}),
        json!({"action": "click", "x": "1", "y": [2], "hold": true}),
        json!({"action": "swipe", "from": [1, 2, 3], "to": "up", "distance": "far", "duration": -5}),
        json!({"action": "scroll", "amount": "a lot"}),
        json!({"action": "screenshot", "quality": "high", "maxDimension": 1.5}),
        json!({"action": "set_timeout", "ms": "soon"}),
        json!({"action": "status", "defaultTimeout": "soon"}),
    ] {
        let written = serde_json::to_value(parse(&line(given.clone()))).expect("serializes");
        for (key, value) in given.as_object().expect("an object") {
            assert_eq!(&written[key], value, "{given}: {key}");
        }
    }
}

/// The daemon has always read a string given another type as no string,
/// and a flag as set only by `true`; each case holds the same keys with
/// values that count, which parse to another request.
#[test]
fn a_string_of_another_type_is_absent_and_only_true_sets_a_flag() {
    let cases = [
        (
            json!({"action": "snapshot", "interactive": "yes", "delta": 1, "full": null}),
            json!({"action": "snapshot", "interactive": true, "delta": true, "full": true}),
        ),
        (
            json!({"action": "wait", "text": 5, "target": ["#a"], "state": false, "settle": "true", "change": 1, "frames": "yes"}),
            json!({"action": "wait", "text": "a", "target": "#a", "state": "hidden", "settle": true, "change": true, "frames": true}),
        ),
        (
            json!({"action": "scroll", "direction": 1, "target": {}, "until": 2}),
            json!({"action": "scroll", "direction": "up", "target": "@e1", "until": "#a"}),
        ),
        (
            json!({"action": "swipe", "direction": null}),
            json!({"action": "swipe", "direction": "left"}),
        ),
        (
            json!({"action": "screenshot", "path": 7, "inline": "yes"}),
            json!({"action": "screenshot", "path": "/tmp/a.jpg", "inline": true}),
        ),
        (
            json!({"action": "close", "keep": "true"}),
            json!({"action": "close", "keep": true}),
        ),
        (
            json!({"action": "open", "app": 5, "relaunch": "yes"}),
            json!({"action": "open", "app": "a", "relaunch": true}),
        ),
        (
            json!({"action": "get", "what": 1, "target": null}),
            json!({"action": "get", "what": "text", "target": "@e1"}),
        ),
        (
            json!({"action": "fill", "target": 1, "text": 2}),
            json!({"action": "fill", "target": "@e1", "text": ""}),
        ),
        (
            json!({"action": "press", "key": ["Enter"]}),
            json!({"action": "press", "key": "Enter"}),
        ),
        (
            json!({"action": "devices", "platform": 1, "device": true, "force": "yes"}),
            json!({"action": "devices", "platform": "ios", "device": "a", "force": true}),
        ),
    ];
    for (ignored, counted) in cases {
        let mut alone = Map::new();
        alone.insert("action".into(), ignored["action"].clone());
        let alone = parse(&alone);
        assert_eq!(parse(&line(ignored.clone())), alone, "{ignored}");
        assert_ne!(parse(&line(counted.clone())), alone, "{counted}");
    }
}

/// The daemon has always read a parameter given as null as one not given;
/// the same keys with values parse to another request.
#[test]
fn null_is_a_parameter_not_given() {
    for (action, keys) in [
        (
            "wait",
            &[
                ("ms", json!(5)),
                ("settle", json!(true)),
                ("quiet", json!(5)),
                ("treeOnly", json!(true)),
                ("change", json!(true)),
                ("frames", json!(true)),
                ("text", json!("a")),
                ("target", json!("#a")),
                ("state", json!("hidden")),
                ("timeout", json!(5)),
                ("defaultTimeout", json!(5)),
            ][..],
        ),
        (
            "open",
            &[
                ("env", json!(["A=1"])),
                ("timeout", json!(5)),
                ("relaunch", json!(true)),
            ][..],
        ),
        (
            "link",
            &[
                ("app", json!("a")),
                ("timeout", json!(5)),
                ("noConfirm", json!(true)),
            ][..],
        ),
        (
            "swipe",
            &[
                ("direction", json!("left")),
                ("distance", json!(5)),
                ("from", json!([1, 2])),
                ("to", json!([3, 4])),
                ("duration", json!(5)),
            ][..],
        ),
        (
            "scroll",
            &[
                ("direction", json!("up")),
                ("amount", json!(5)),
                ("target", json!("@e1")),
                ("until", json!("#a")),
            ][..],
        ),
        (
            "screenshot",
            &[
                ("path", json!("/tmp/a.jpg")),
                ("quality", json!(5)),
                ("maxDimension", json!(5)),
                ("inline", json!(true)),
                ("diff", json!("/tmp/base.png")),
                ("threshold", json!(0.5)),
                ("ignore", json!(["0,0,10,10"])),
            ][..],
        ),
        (
            "ocr",
            &[("level", json!("fast")), ("region", json!("0,0,10,10"))][..],
        ),
        (
            "logs",
            &[
                ("app", json!("a")),
                ("grep", json!("e")),
                ("lines", json!(5)),
                ("crashes", json!(true)),
            ][..],
        ),
        ("clipboard", &[("text", json!("a"))][..]),
        ("location", &[("position", json!("1,2"))][..]),
        (
            "device_acquire",
            &[
                ("wait", json!(5)),
                ("newSimulator", json!(true)),
                ("deviceType", json!("a")),
            ][..],
        ),
        ("close", &[("keep", json!(true))][..]),
        (
            "click",
            &[
                ("target", json!("@e1")),
                ("x", json!(1)),
                ("y", json!(2)),
                ("hold", json!(5)),
            ][..],
        ),
    ] {
        let mut alone = Map::new();
        alone.insert("action".into(), action.into());
        let (mut nulls, mut values) = (alone.clone(), alone.clone());
        for (key, value) in keys {
            nulls.insert((*key).into(), Value::Null);
            values.insert((*key).into(), value.clone());
        }
        let alone = parse(&alone);
        assert_eq!(parse(&nulls), alone, "{action}");
        assert_ne!(parse(&values), alone, "{action}");
    }
}

/// A command's `Default` is the request that gives none of its parameters,
/// as a tool called with `{}` gives none.
#[test]
fn an_action_s_default_parameters_are_those_of_a_request_that_gives_none() {
    let defaults = [
        Command::Status(Default::default()),
        Command::Devices(Default::default()),
        Command::Close(Default::default()),
        Command::Cancel(Default::default()),
        Command::SetTimeout(Default::default()),
        Command::Doctor(Default::default()),
        Command::Capabilities(Default::default()),
        Command::Open(Default::default()),
        Command::Snapshot(Default::default()),
        Command::DiffSnapshot(Default::default()),
        Command::Get(Default::default()),
        Command::Wait(Default::default()),
        Command::Screenshot(Default::default()),
        Command::Click(Default::default()),
        Command::Fill(Default::default()),
        Command::Type(Default::default()),
        Command::Press(Default::default()),
        Command::Swipe(Default::default()),
        Command::Scroll(Default::default()),
        Command::Shutdown(Default::default()),
    ];
    for command in defaults {
        let request = Request::new(command);
        let action = request.command.action();
        assert_eq!(parse(&line(json!({"action": action}))), request, "{action}");
        assert_eq!(
            serde_json::to_value(&request).expect("serializes"),
            json!({"action": action, "session": "default"}),
            "{action}"
        );
    }
}

#[test]
fn nested_steps_reject_bad_static_parameters_and_distinguish_read_from_write() {
    for action in [
        json!({"action":"open","app":"fixture","env":["BROKEN"]}),
        json!({"action":"location","position":"94,0"}),
        json!({"action":"swipe","direction":"diagonal"}),
        json!({"action":"ocr","level":"slow"}),
        json!({"action":"ocr","region":"128,2,x,4"}),
        json!({"action":"link","url":"not a URL"}),
        json!({"action":"wait","anyText":["a"],"settle":true}),
        json!({"action":"get","what":"box"}),
    ] {
        let s: wire::StepSpec = serde_json::from_value(json!({"command":action})).unwrap();
        assert!(s.validate().is_err(), "{s:?}");
    }
    let lost = wire::StepReply::failed("io_error", "no acknowledgement");
    for (cmd, expected) in [
        (json!({"action":"clipboard"}), wire::Dispatch::NotDispatched),
        (
            json!({"action":"clipboard","text":"test"}),
            wire::Dispatch::Unknown,
        ),
        (
            json!({"action":"location","position":"0,0"}),
            wire::Dispatch::Unknown,
        ),
    ] {
        let command: Command = serde_json::from_value(cmd).unwrap();
        assert_eq!(
            wire::StepOutcome::action_receipt(&command, &lost).dispatch,
            expected
        );
    }
}

#[test]
fn step_secret_is_removed_from_raw_debug_json_and_embedded_json_including_object_keys() {
    let secret = "test\"\n\\private";
    let debug = format!("{secret:?}");
    let encoded = serde_json::to_string(&secret).unwrap();
    let double = serde_json::to_string(&encoded).unwrap();
    let mut r = wire::StepReply::failed(&format!("{debug} err"), format!("{encoded}: {secret}"));
    r.warning = Some(format!("{double} warning"));
    r.data = json!({(format!("key:{debug}")):[debug,encoded,double,secret]});
    r.redact(secret);
    let output = serde_json::to_string(&r).unwrap();
    assert!(output.contains("••••••"));
    assert!(!output.contains("private"), "{output}");
}

#[test]
fn packed_native_milestones_require_positive_evidence_and_private_text_cannot_mask_disconnect() {
    for command in [
        json!({"action":"open","app":"fixture","wait":true}),
        json!({"action":"click","target":"@e1","expectTransient":"Saved"}),
        json!({"action":"link","url":"fixture://orders","waitFor":"#orders"}),
    ] {
        let cmd: Command = serde_json::from_value(command).unwrap();
        let mut out: wire::StepOutcome = serde_json::from_value(json!({
            "action":{"success":true,"data":{"accepted":true,"linked":"fixture://orders"}},
            "receipt":{"dispatch":"accepted","verification":"confirmed","observation":"not_requested"},
            "blocksBatch":false
        })).unwrap();
        out.check_evidence(&cmd, &wire::AfterStep::default());
        assert!(out.blocks_batch);
        assert_eq!(
            out.failure.as_ref().unwrap().code.as_deref(),
            Some("invalid_step_receipt")
        );
        assert_eq!(out.receipt.dispatch, wire::Dispatch::Accepted);
    }
    let mut lost = wire::StepOutcome::before_dispatch("disconnected", "private: e");
    lost.redact("e");
    assert!(lost.disconnected());
}
