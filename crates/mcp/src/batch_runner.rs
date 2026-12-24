//! The MCP adapter prepares every step before input. A compatible plan is one
//! typed request and one target lease. Only host-wide/multi-target operations
//! or an explicit old-parser refusal choose the compatibility executor.
use super::*;
use crate::tools::Effect;

struct Prepared {
    tool: &'static Tool,
    call: Call,
    spec: wire::StepSpec,
    req: wire::Request,
}

#[derive(Default)]
struct Output {
    texts: Vec<String>,
    steps: Vec<Value>,
    failed: bool,
    observation: Option<Value>,
}
impl Output {
    fn invalid(&mut self, n: usize, total: usize, name: &str, reply: Reply) {
        self.failed = true;
        self.texts.push(format!(
            "✗ step {n} of {total}: {}; no steps ran",
            reply.error.as_deref().unwrap_or("invalid batch")
        ));
        self.steps.push(json!({"tool": name,"success": false, "code": reply.code,"receipt":Receipt::NOT_DISPATCHED}));
    }
    fn step(&mut self, n: usize, total: usize, t: &Tool, step: Step) -> bool {
        let ok = step.result.is_error != Some(true);
        self.texts.push(format!(
            "[{n}/{total}] {}\n{}",
            t.name,
            results::text_of(&step.result)
        ));
        let mut row = json!({"tool":t.name,"success":ok,"result":results::structured(step.data)});
        if Receipt::applies_to(t.action) {
            row["receipt"] = json!(step.receipt);
        }
        if let Some(code) = step.code {
            row["code"] = code.into();
        }
        if let Some(meta) = step.result.meta {
            for k in ["verificationCode", "observationCode"] {
                if let Some(v) = meta.0.get(k) {
                    row[k] = v.clone();
                }
            }
        }
        self.steps.push(row);
        self.failed |= !ok || step.blocks_batch;
        if ok && step.blocks_batch && n < total {
            self.texts.push(format!("⚠ stopped before step {} of {total}: the preceding dispatch or requested condition was not confirmed",n+1));
        }
        ok
    }
    fn checkpoint(&mut self, n: usize, total: usize, r: checkpoint::Outcome) {
        self.failed |= !r.pass;
        self.texts
            .push(format!("[{n}/{total}] checkpoint\n{}", r.text));
        self.steps.push(r.entry);
    }
    fn screen(&mut self, reply: Result<Reply, String>, secrets: &[String]) {
        match reply {
            Ok(mut r) if r.success && Receipt::has_snapshot(&r) => {
                for s in secrets {
                    cli::redact(&mut r, s);
                }
                self.texts
                    .push(results::text_of(&results::of("snapshot", &r)));
                self.observation = Some(json!({"observation":Observation::Available}));
            }
            other => {
                let code = match other {
                    Ok(r) => r.code.unwrap_or_else(|| "no_usable_snapshot".into()),
                    Err(c) => c,
                };
                self.texts.push(format!(
                    "⚠ final screen observation unavailable ({code}); step results are unchanged"
                ));
                self.observation =
                    Some(json!({"observation":Observation::Unavailable,"code":code}));
            }
        }
    }
    fn finish(self, structured: bool) -> (CallToolResult, Value) {
        let content = vec![ContentBlock::text(self.texts.join("\n\n"))];
        let mut result = if self.failed {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        };
        let mut meta = Map::new();
        // A result is either structured success or metadata, never both. Move
        // large snapshots just once; compact success drops result before sending.
        let data = if self.failed {
            meta.insert("steps".into(), Value::Array(self.steps));
            Value::Null
        } else if structured {
            Value::Object(Map::from_iter([("steps".into(), Value::Array(self.steps))]))
        } else {
            let mut compact = self.steps;
            for row in &mut compact {
                if let Some(map) = row.as_object_mut() {
                    map.remove("result");
                }
            }
            if !compact.is_empty() {
                meta.insert("steps".into(), Value::Array(compact));
            }
            Value::Null
        };
        if let Some(obs) = self.observation {
            meta.insert("batchObservation".into(), obs);
        }
        if !meta.is_empty() {
            result.meta = Some(MetaObject(meta));
        }
        (result, data)
    }
}

fn simulated_error(code: &str, msg: &str) -> Reply {
    Reply::failed(Failure::new(code, msg))
}

fn allowed_type(value: &Value, schema: &Value) -> bool {
    if value.is_null() {
        return !schema["type"].is_string() || schema["type"] == "null";
    }
    let matches = |s: &str| match s {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        _ => true,
    };
    match &schema["type"] {
        Value::String(s) => matches(s),
        Value::Array(a) => a.iter().any(|v| v.as_str().is_some_and(matches)),
        _ => true,
    }
}

impl Server {
    pub(super) async fn batch(
        &self,
        mut call: Call,
        by: tokio::time::Instant,
    ) -> Result<(CallToolResult, Value), ErrorData> {
        let checkpoint = checkpoint::parse(&call.line)
            .map_err(|e| ErrorData::invalid_params(e.to_owned(), None))?;
        if checkpoint.is_some() && self.0.options.profile != Profile::All {
            return Err(ErrorData::invalid_params(
                "checkpoint is not served by the read-only profile",
                None,
            ));
        }
        let bail = call.line.get("bail") != Some(&Value::Bool(false));
        let snapshot = call.line.get("snapshot") != Some(&Value::Bool(false));
        let steps = call
            .line
            .remove("steps")
            .and_then(|v| {
                if let Value::Array(a) = v {
                    Some(a)
                } else {
                    None
                }
            })
            .unwrap_or_default();
        let total = steps.len();
        let mut output = Output::default();
        let mut prepared = Vec::new();
        let mut legacy = false;
        let invalid = |s: &str| simulated_error(cli::code::INVALID_ARGUMENT, s);
        if call.session.is_none() {
            output.invalid(1, total, "batch", invalid("invalid batch session"));
            return Ok(output.finish(self.0.options.structured));
        }
        if total == 0 || total > wire::MAX_BATCH_STEPS {
            output.invalid(1, total, "batch", invalid("batch needs 1 to 256 steps"));
            return Ok(output.finish(self.0.options.structured));
        }
        for (idx, step) in steps.into_iter().enumerate() {
            let Value::Object(mut args) = step else {
                output.invalid(idx + 1, total, "", invalid("step must be an object"));
                return Ok(output.finish(self.0.options.structured));
            };
            let name = args
                .remove("tool")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            if name == "checkpoint" {
                continue;
            }
            let found = self
                .0
                .tools
                .iter()
                .find(|(t, _)| t.name == name && !crate::tools::STANDALONE.contains(&t.name));
            let Some((tool, def)) = found else {
                output.invalid(
                    idx + 1,
                    total,
                    &name,
                    invalid(&format!("{name:?} is no tool a step can be")),
                );
                return Ok(output.finish(self.0.options.structured));
            };
            let invalid_type = args
                .iter()
                .find(|(k, v)| {
                    def.input_schema
                        .get("properties")
                        .and_then(|p| p.get(*k))
                        .is_some_and(|s| !allowed_type(v, s))
                })
                .map(|(k, _)| format!("{name}: invalid type for {k}"));
            let missing = def
                .input_schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .find(|&k| args.get(k).is_none_or(Value::is_null));
            if let Some(r) = refused(tool, def, &args)
                .or_else(|| invalid_type.as_deref().map(invalid))
                .or_else(|| missing.map(|k| invalid(&format!("{name} requires {k}"))))
            {
                if let Some(trace) = &self.0.trace {
                    trace.record_with_code(
                        tool.action,
                        false,
                        Receipt::NOT_DISPATCHED,
                        Duration::ZERO,
                        r.code.as_deref(),
                    );
                }
                output.invalid(idx + 1, total, &name, r);
                return Ok(output.finish(self.0.options.structured));
            }
            for key in ["session", "device"] {
                if let Some(v) = call.line.get(key) {
                    args.entry(key).or_insert_with(|| v.clone());
                }
            }
            let child = tool.call(
                def,
                args,
                &self.0.sessions.own,
                &self.0.cwd,
                self.0.options.bound,
            );
            let req =
                match serde_json::from_value::<wire::Request>(Value::Object(child.line.clone())) {
                    Ok(r) => r,
                    Err(_) => {
                        output.invalid(
                            idx + 1,
                            total,
                            &name,
                            invalid(
                                "invalid step envelope: check its session, device and arguments",
                            ),
                        );
                        return Ok(output.finish(self.0.options.structured));
                    }
                };
            let administrative = matches!(
                tool.action,
                "status"
                    | "devices"
                    | "capabilities"
                    | "close"
                    | "device_acquire"
                    | "device_release"
            );
            legacy |= administrative;
            let mut after = Self::step_after(&child, by);
            after.not_after_ms = None;
            let spec = wire::StepSpec {
                command: Box::new(req.command.clone()),
                after,
            };
            if !administrative && let Err(e) = spec.validate() {
                output.invalid(idx + 1, total, &name, invalid(e));
                return Ok(output.finish(self.0.options.structured));
            }
            prepared.push(Prepared {
                tool,
                call: child,
                req,
                spec,
            });
        }
        // Use the first explicitly selected target when all steps share it.
        // A no-prefix checkpoint instead binds the top-level envelope.
        let mut request = wire::Request::new(wire::Command::Status(Default::default()));
        request.session = call
            .session
            .clone()
            .unwrap_or_else(|| self.0.sessions.own.clone());
        request.device = call.device.clone();
        if let Some(first) = prepared.first() {
            request.session = first.req.session.clone();
            request.device = first.req.device.clone();
            request.platform = first.req.platform.clone();
            request.force = first.req.force;
            legacy |= prepared.iter().any(|p| {
                p.req.session != request.session
                    || p.req.device != request.device
                    || p.req.platform != request.platform
                    || p.req.force != request.force
            });
        }
        request.id = cli::client::request_id().into();
        let remaining = by
            .saturating_duration_since(tokio::time::Instant::now())
            // One fenced worker now bounds every action and observation. The
            // legacy ten-second threshold only governed when to START a new
            // round trip; reserving it across a whole plan truncates guards.
            .saturating_sub(crate::tools::MARGIN);
        let budget_ms = remaining.as_millis().min(u128::from(wire::MAX_BATCH_MS)) as u64;
        if budget_ms == 0 {
            output.failed = true;
            output.texts.push(format!(
                "⚠ stopped before step 1 of {total}: the server's bound of {} s is near",
                self.0.options.bound.as_secs()
            ));
            return Ok(output.finish(self.0.options.structured));
        }
        let plan = wire::Batch {
            steps: prepared.iter().map(|p| p.spec.clone()).collect(),
            checkpoint: checkpoint.clone(),
            bail,
            final_observation: snapshot,
            budget_ms,
            not_after_ms: wire::Batch::deadline_ms(budget_ms),
        };
        let declared: Vec<_> = prepared
            .iter()
            .filter(|p| p.call.line.get("secret") == Some(&Value::Bool(true)))
            .filter_map(|p| p.call.line.get("text").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let mut packed = None;
        if !legacy {
            if let Err(e) = plan.validate() {
                output.invalid(1, total, "batch", invalid(e));
                return Ok(output.finish(self.0.options.structured));
            }
            request.command = wire::Command::Batch(plan);
            let shared = self.0.clone();
            let (env, request) = blocking(move || {
                let r = cli::client::call_checked_typed(
                    &shared.endpoint,
                    &request,
                    &shared.checked,
                    Data::WithoutRefs,
                )
                .unwrap_or_else(Reply::failed);
                (r, request)
            })
            .await?;
            if !wire::Batch::unsupported_before_dispatch(
                env.success,
                &env.data,
                env.code.as_deref(),
                env.error.as_deref(),
            ) {
                let wire::Command::Batch(plan) = &request.command else {
                    unreachable!()
                };
                let preflight = wire::Batch::refused_before_dispatch(
                    env.success,
                    &env.data,
                    env.code.as_deref(),
                );
                let parsed =
                    wire::BatchOutcome::decode(env.success, env.data, env.code.as_deref(), plan);
                if let Some(r) = parsed {
                    packed = Some(r);
                } else {
                    let mut diagnostic = simulated_error(
                        env.code.as_deref().unwrap_or("batch_unconfirmed"),
                        env.error.as_deref().unwrap_or(
                            "no usable batch receipt; inspect the target before retrying",
                        ),
                    );
                    for secret in &declared {
                        cli::redact(&mut diagnostic, secret);
                        if let Some(code) = &mut diagnostic.code {
                            wire::redact_code(code, secret);
                        }
                    }
                    let env = diagnostic;
                    let code = env.code.as_deref().unwrap_or("batch_unconfirmed");
                    if prepared.is_empty()
                        && let Some(c) = &checkpoint
                    {
                        let err = simulated_error(
                            code,
                            env.error.as_deref().unwrap_or(
                                "batch reply unavailable; inspect before sending another input",
                            ),
                        );
                        output.checkpoint(
                            1,
                            1,
                            checkpoint::render(err, c.trigger.is_some(), preflight, &[]),
                        );
                        return Ok(output.finish(self.0.options.structured));
                    }
                    let mut r = CallToolResult::error(vec![ContentBlock::text(format!(
                        "batch stopped ({code}): {}; no step was resent",
                        env.error.as_deref().unwrap_or(
                            "no usable batch receipt; inspect the target before retrying"
                        )
                    ))]);
                    r.meta=Some(MetaObject(json!({"code":code,"receipt":{"dispatch":if preflight{"not_dispatched"}else{"unknown"},"verification":"unverified","observation":"unavailable"}}).as_object().unwrap().clone()));
                    return Ok((r, Value::Null));
                }
            }
        }
        let is_packed = packed.is_some();
        if !is_packed && checkpoint.is_some() {
            let r = simulated_error(
                "batch_unsupported",
                "checkpoint requires one target worker across the entire plan; update the daemon to run this batch",
            );
            output.invalid(1, total, "batch", r);
            return Ok(output.finish(self.0.options.structured));
        }
        let mut packed = packed.unwrap_or_default();
        let mut rows = std::mem::take(&mut packed.steps).into_iter().zip(
            std::mem::take(&mut packed.elapsed_us)
                .into_iter()
                .chain(std::iter::repeat(0)),
        );
        let mut secrets = Vec::new();

        for (idx, mut p) in prepared.into_iter().enumerate() {
            let n = idx + 1;
            let legacy_final =
                !is_packed && n == total && snapshot && p.tool.effect == Effect::Acts;
            if legacy_final {
                p.call.after.snapshot = true;
            }
            let s = if is_packed {
                let Some((row, us)) = rows.next() else { break };
                let at = Instant::now()
                    .checked_sub(Duration::from_micros(us))
                    .unwrap_or_else(Instant::now);
                self.render_step(p.tool, &p.call, row, at, &secrets)
            } else {
                if by.saturating_duration_since(tokio::time::Instant::now()) <= BATCH_ROOM {
                    output.texts.push(format!(
                        "⚠ stopped before step {n} of {total}: the server's bound is near"
                    ));
                    output.failed = true;
                    break;
                }
                self.act(p.tool, p.call.clone(), by, &secrets).await
            };
            if p.call.line.get("secret") == Some(&Value::Bool(true))
                && let Some(v) = p.call.line.get("text").and_then(Value::as_str)
            {
                secrets.push(v.to_owned());
            }
            let block = s.blocks_batch || s.code.as_deref().is_some_and(wire::batch_scope_error);
            if legacy_final {
                let obs = s.receipt.observation;
                output.observation = Some(
                    json!({"observation":if obs==Observation::Available{"available"}else{"unavailable"}}),
                );
            }
            let ok = output.step(n, total, p.tool, s);
            if block || (!ok && bail) {
                break;
            }
        }
        if let Some(mut s) = packed.stop {
            for secret in &declared {
                wire::redact_code(&mut s.code, secret);
                wire::redact_text(&mut s.message, secret);
            }
            output.failed = true;
            output
                .texts
                .push(format!("⚠ batch stopped ({}): {}", s.code, s.message));
        }
        if let Some(c) = checkpoint {
            if let Some(r) = packed.checkpoint {
                output.checkpoint(
                    total,
                    total,
                    checkpoint::render(r.into(), c.trigger.is_some(), false, &secrets),
                );
            }
        } else if let Some(r) = packed.final_screen {
            output.screen(Ok(r.into()), &declared);
        }
        Ok(output.finish(self.0.options.structured))
    }
}
