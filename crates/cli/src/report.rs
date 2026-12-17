//! `report`: a test case's steps with what was expected, what happened, a
//! verdict and the evidence (screenshot, log), kept as JSON lines under
//! `DIR/CASE/` and rendered as Markdown. It runs on the CLI's side: the
//! evidence is asked of the daemon with the commands `screenshot` and `logs`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::Settings;
use crate::args::{self, ReportAdd, ReportArgs, ReportShow, ReportWhat};
use crate::client::{Failure, Reply};
use crate::code::INVALID_ARGUMENT;

/// Where reports live without `--dir`.
const DEFAULT_DIR: &str = "mobipilot-report";
/// The file of a case's steps.
const STEPS: &str = "report.jsonl";

fn invalid(message: impl Into<String>) -> Failure {
    Failure::new(INVALID_ARGUMENT, message)
}

/// A case's name is a directory name: no path can escape the report's directory.
fn case_dir(base: &Path, case: &str) -> Result<PathBuf, Failure> {
    let ok = !case.is_empty()
        && case.len() <= 64
        && !case.starts_with('.')
        && case
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if ok {
        Ok(base.join(case))
    } else {
        Err(invalid(
            "a case is named by 1 to 64 letters, digits, '_', '-' or '.', not starting with '.'",
        ))
    }
}

fn base(dir: Option<&PathBuf>, cwd: &Path) -> PathBuf {
    let dir = dir
        .cloned()
        .or_else(|| std::env::var_os("MOBIPILOT_REPORT_DIR").map(PathBuf::from))
        .unwrap_or_else(|| DEFAULT_DIR.into());
    cwd.join(dir)
}

pub(crate) fn run(args: &ReportArgs, settings: &Settings, cwd: &Path) -> Reply {
    let result = match &args.what {
        ReportWhat::Add(add) => add_step(add, settings, cwd),
        ReportWhat::Show(show) => show_cases(show, cwd),
    };
    result.unwrap_or_else(Reply::failed)
}

fn ok(data: Value) -> Reply {
    Reply {
        success: true,
        data,
        error: None,
        code: None,
        warning: None,
    }
}

fn read_steps(dir: &Path) -> Result<Vec<Value>, Failure> {
    let path = dir.join(STEPS);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(invalid(format!("cannot read {}: {e}", path.display()))),
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .map_err(|e| invalid(format!("{} holds a bad line: {e}", path.display())))
        })
        .collect()
}

fn add_step(add: &ReportAdd, settings: &Settings, cwd: &Path) -> Result<Reply, Failure> {
    let dir = case_dir(&base(add.dir.as_ref(), cwd), &add.case)?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| invalid(format!("cannot create {}: {e}", dir.display())))?;
    let number = read_steps(&dir)?.len() + 1;
    let mut warnings = Vec::new();
    let mut step = json!({
        "n": number,
        "step": add.step,
        "expected": add.expected,
        "actual": add.actual,
        "result": add.result.to_ascii_uppercase(),
        "at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    });
    // Evidence the daemon cannot give is a warning, not a lost step: the
    // verdict is the tester's and is recorded either way.
    if add.screenshot {
        let path = dir.join(format!("step-{number}.jpg"));
        let (_, reply) = crate::execute(
            &args::Command::Screenshot(args::ScreenshotArgs {
                path: Some(path.clone()),
                quality: None,
                max_dimension: None,
                burst: None,
                interval: None,
                diff: None,
                threshold: None,
                ignore: Vec::new(),
            }),
            settings,
            cwd,
        );
        if reply.success {
            step["screenshot"] = path.to_string_lossy().into_owned().into();
        } else {
            warnings.push(format!(
                "no screenshot: {}",
                reply.error.unwrap_or_default()
            ));
        }
    }
    if add.logs {
        let logs = |since_last_action| {
            crate::execute(
                &args::Command::Logs(args::LogsArgs {
                    app: add.app.clone(),
                    grep: None,
                    lines: Some(200),
                    crashes: false,
                    since_last_action,
                }),
                settings,
                cwd,
            )
            .1
        };
        // Without an action this session took, the window is the newest lines.
        let mut reply = logs(true);
        if !reply.success {
            reply = logs(false);
        }
        if reply.success {
            let lines: Vec<&str> = reply.data["lines"]
                .as_array()
                .map(|lines| lines.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let path = dir.join(format!("step-{number}.log"));
            std::fs::write(&path, lines.join("\n") + "\n")
                .map_err(|e| invalid(format!("cannot write {}: {e}", path.display())))?;
            step["log"] = path.to_string_lossy().into_owned().into();
        } else {
            warnings.push(format!("no logs: {}", reply.error.unwrap_or_default()));
        }
    }
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(STEPS))
        .map_err(|e| invalid(format!("cannot write the report: {e}")))?;
    writeln!(file, "{step}").map_err(|e| invalid(format!("cannot write the report: {e}")))?;
    let mut reply = ok(
        json!({"case": add.case, "message": format!("step {number} of {} recorded as {}", add.case, step["result"].as_str().unwrap_or("")), "step": step}),
    );
    if !warnings.is_empty() {
        reply.warning = Some(warnings.join("; "));
    }
    Ok(reply)
}

/// A table cell: one line, its pipes escaped.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

/// One case's Markdown: a heading, the verdict counts, a row per step.
pub(crate) fn render_case(case: &str, steps: &[Value]) -> String {
    let count = |result: &str| steps.iter().filter(|s| s["result"] == result).count();
    let mut out = format!(
        "## {case}\n\n{} steps: {} PASS, {} FAIL, {} BLOCKED\n\n",
        steps.len(),
        count("PASS"),
        count("FAIL"),
        count("BLOCKED")
    );
    out.push_str("| # | Step | Expected | Actual | Result | Evidence |\n|---|------|----------|--------|--------|----------|\n");
    for step in steps {
        let text = |key: &str| cell(step[key].as_str().unwrap_or(""));
        let evidence: Vec<String> = ["screenshot", "log"]
            .iter()
            .filter_map(|key| step[*key].as_str())
            .map(cell)
            .collect();
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            step["n"],
            text("step"),
            text("expected"),
            text("actual"),
            text("result"),
            evidence.join("<br>")
        ));
    }
    out
}

fn show_cases(show: &ReportShow, cwd: &Path) -> Result<Reply, Failure> {
    let base = base(show.dir.as_ref(), cwd);
    let mut cases: Vec<String> = match &show.case {
        Some(case) => {
            case_dir(&base, case)?;
            vec![case.clone()]
        }
        None => std::fs::read_dir(&base)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().join(STEPS).is_file())
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default(),
    };
    cases.sort();
    let mut markdown = String::from("# Test report\n\n");
    let mut failed = false;
    for case in &cases {
        let steps = read_steps(&base.join(case))?;
        if steps.is_empty() {
            return Err(invalid(format!(
                "no steps recorded for case {case} in {}",
                base.display()
            )));
        }
        failed |= steps.iter().any(|s| s["result"] != "PASS");
        markdown.push_str(&render_case(case, &steps));
        markdown.push('\n');
    }
    if cases.is_empty() {
        return Err(invalid(format!("no report in {}", base.display())));
    }
    if let Some(out) = &show.out {
        let path = cwd.join(out);
        std::fs::write(&path, &markdown)
            .map_err(|e| invalid(format!("cannot write {}: {e}", path.display())))?;
    }
    Ok(ok(
        json!({"markdown": markdown, "cases": cases, "allPass": !failed, "out": show.out}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_cannot_escape_the_report_directory() {
        let base = Path::new("/r");
        assert!(case_dir(base, "login-1").is_ok());
        for bad in ["", "../x", "a/b", ".hidden", "a b"] {
            assert!(case_dir(base, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_case_renders_its_counts_and_escapes_cells() {
        let steps = [
            json!({"n": 1, "step": "tap a|b", "expected": "x", "actual": "x", "result": "PASS", "screenshot": "/r/c/step-1.jpg"}),
            json!({"n": 2, "step": "tap\nc", "expected": "y", "actual": "z", "result": "FAIL", "log": "/r/c/step-2.log"}),
        ];
        let text = render_case("c", &steps);
        assert!(
            text.contains("2 steps: 1 PASS, 1 FAIL, 0 BLOCKED"),
            "{text}"
        );
        assert!(text.contains("tap a\\|b"), "{text}");
        assert!(
            text.contains("| 2 | tap c | y | z | FAIL | /r/c/step-2.log |"),
            "{text}"
        );
    }
}
