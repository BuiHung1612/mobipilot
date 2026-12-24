//! Opt-in final step of an MCP batch, sent as one bounded worker request.

use cli::client::Reply;
use serde_json::{Map, Value, json};

pub(super) fn parse(args: &Map<String, Value>) -> Result<Option<wire::Checkpoint>, &'static str> {
    let Some(steps) = args.get("steps").and_then(Value::as_array) else {
        return Ok(None);
    };
    let mut checkpoints = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step["tool"] == "checkpoint");
    let Some((index, step)) = checkpoints.next() else {
        return Ok(None);
    };
    if checkpoints.next().is_some() || index + 1 != steps.len() {
        return Err("batch allows only one checkpoint and it must be the final step");
    }
    if args.get("bail") == Some(&Value::Bool(false)) {
        return Err(
            "a checkpoint batch must stop on the first prefix failure (bail cannot be false)",
        );
    }
    if args
        .get("device")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Err("a checkpoint batch requires one explicit top-level device");
    }
    if args
        .get("session")
        .is_some_and(|session| !session.is_null() && session.as_str().is_none_or(str::is_empty))
    {
        return Err("a checkpoint batch's session must be a nonempty string");
    }
    if steps.iter().any(|step| {
        ["device", "session", "platform", "force"]
            .iter()
            .any(|key| step.get(key).is_some())
    }) {
        return Err(
            "a checkpoint batch cannot override its device, session, platform, or claim in any step",
        );
    }
    let mut parameters = step
        .as_object()
        .cloned()
        .ok_or("checkpoint must be an object")?;
    parameters.remove("tool");
    if parameters.contains_key("notAfterMs") {
        return Err("notAfterMs is not a public checkpoint argument");
    }
    let parsed: wire::Checkpoint = serde_json::from_value(Value::Object(parameters))
        .map_err(|_| "checkpoint accepts only app, trigger, cases, recovery and timeout with the advertised field types")?;
    parsed.validate()?;
    Ok(Some(parsed))
}

pub(super) struct Outcome {
    pub text: String,
    pub entry: Value,
    pub pass: bool,
}

/// Reads only structured receipts with the fields known to the MCP adapter;
/// a lost reply has no evidence on whether a mutating checkpoint dispatched.
fn receipt(data: &Value, mutating: bool) -> Value {
    let value = &data["receipt"];
    if value.is_object() {
        return value.clone();
    }
    json!({
        "dispatch": if mutating { "unknown" } else { "not_dispatched" },
        "observation": "unavailable",
        "verification": "unverified"
    })
}

pub(super) fn render(
    mut reply: Reply,
    mutating: bool,
    before_dispatch: bool,
    secrets: &[String],
) -> Outcome {
    for secret in secrets {
        cli::redact(&mut reply, secret);
    }
    let pass = reply.success && reply.data["verdict"] == "pass";
    let code = if !reply.success {
        reply.code.as_deref().unwrap_or("checkpoint_unverified")
    } else if pass {
        "checkpoint_pass"
    } else if reply.data["verdict"] == "fail" {
        "checkpoint_failed"
    } else {
        "checkpoint_needs_agent"
    };
    let text = if reply.success {
        format!(
            "Checkpoint {}: {} ({code}, recovered={})",
            reply.data["outcome"], reply.data["verdict"], reply.data["recovered"],
        )
    } else {
        format!(
            "Checkpoint stopped ({code}): {}",
            reply.error.as_deref().unwrap_or("outcome unverified")
        )
    };
    let mut checkpoint_data = reply.data;
    if !checkpoint_data.is_object() {
        checkpoint_data = json!({});
    }
    if !reply.success {
        checkpoint_data["verdict"] = "needs_agent".into();
    }
    let entry = json!({
        "tool": "checkpoint",
        "success": pass,
        "code": code,
        "receipt": if before_dispatch {
            json!({"dispatch":"not_dispatched","observation":"unavailable","verification":"unverified"})
        } else { receipt(&checkpoint_data, mutating) },
        "checkpoint": checkpoint_data
    });
    Outcome { text, entry, pass }
}
