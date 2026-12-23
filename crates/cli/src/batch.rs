//! `batch`, as agent-browser runs it: commands as quoted strings, or a JSON
//! array of argv arrays on standard input, run in order on the client, each
//! one request to the daemon. `--bail` stops at the first failure. In JSON
//! mode the output is one array of `{command, success, result, error}` plus
//! `code`, `warning` and an input receipt when set; otherwise each command's output in turn,
//! a blank line between them. The exit status is 1 when any command failed.

use std::io::Read;
use std::path::Path;
use std::time::Instant;

use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches};
use serde_json::{Map, Value};

use crate::args::{BatchArgs, Cli, Command};
use crate::client::{Failure, Reply};
use crate::code::{EXPECTATION_FAILED, INVALID_ARGUMENT, UNKNOWN_COMMAND};
use crate::receipt::Receipt;
use crate::trace::{Source, TerminalTrace};
use crate::{Settings, execute, output, write};

/// Splits a command line into words as a POSIX shell does: whitespace
/// separates words, single quotes keep everything up to the next single
/// quote, double quotes keep everything but a backslash before `"`, `\`, `$`
/// or a backtick, and a backslash outside quotes keeps the next character.
pub fn split(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            '\'' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Err(format!("unclosed single quote in {line:?}")),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                            Some(c) => {
                                word.push('\\');
                                word.push(c);
                            }
                            None => return Err(format!("unclosed double quote in {line:?}")),
                        },
                        Some(c) => word.push(c),
                        None => return Err(format!("unclosed double quote in {line:?}")),
                    }
                }
            }
            '\\' => {
                started = true;
                match chars.next() {
                    Some(c) => word.push(c),
                    None => return Err(format!("a trailing backslash in {line:?}")),
                }
            }
            c => {
                started = true;
                word.push(c);
            }
        }
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

/// Parses one batch entry. The batch's settings apply, except a session,
/// device, platform or force flag written on the entry's own command line.
fn parse(argv: &[String], batch: &Settings) -> Result<(Command, Settings), Failure> {
    let mut line = vec!["mobipilot".to_owned()];
    line.extend(argv.iter().map(|word| unquote_selector(word)));
    let parsed = Cli::command()
        .try_get_matches_from(&line)
        .and_then(|matches| Cli::from_arg_matches(&matches).map(|cli| (cli, matches)));
    let (cli, matches) = parsed.map_err(|error| {
        let code = if error.kind() == clap::error::ErrorKind::InvalidSubcommand {
            UNKNOWN_COMMAND
        } else {
            INVALID_ARGUMENT
        };
        let message = error.to_string();
        Failure::new(
            code,
            with_selector_hint(argv, message.trim().trim_start_matches("error: ")),
        )
    })?;
    if matches!(cli.command, Command::Batch(_)) {
        return Err(Failure::new(
            INVALID_ARGUMENT,
            "batch cannot run inside batch",
        ));
    }
    let own = |id: &str| matches.value_source(id) == Some(ValueSource::CommandLine);
    let mut settings = batch.clone();
    if own("session")
        && let Some(session) = cli.global.session.clone()
    {
        settings.session = session;
        settings.auto_session = false;
    }
    if own("device") {
        settings.device = cli.global.device.clone();
        if settings.auto_session {
            settings.session = crate::default_session(settings.device.as_deref());
        }
    }
    if own("platform") {
        settings.platform = cli.global.platform.clone();
    }
    if own("force") {
        settings.force = cli.global.force;
    }
    if own("trace") {
        settings.trace = cli.global.trace.clone();
    }
    if own("record") {
        settings.record = cli.global.record.clone();
    }
    Ok((cli.command, settings))
}

/// `text=="Sign up"` (quotes inside the word, as a JSON argv or a
/// single-quoted entry gives it) is the selector `text==Sign up`.
fn unquote_selector(word: &str) -> String {
    for prefix in ["text==", "text=", "text~="] {
        if let Some(value) = word.strip_prefix(prefix)
            && let Some(value) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'))
            && !value.contains('"')
        {
            return format!("{prefix}{value}");
        }
    }
    word.to_owned()
}

/// Whether `argv` holds a selector word followed by a bare word, the sign of
/// a selector with spaces that was not quoted.
fn split_selector(argv: &[String]) -> bool {
    argv.windows(2).any(|pair| {
        ["text=", "text==", "text~=", "role=", "label="]
            .iter()
            .any(|p| pair[0].starts_with(p))
            && !pair[1].starts_with(['-', '@', '#'])
            && !pair[1].contains('=')
    })
}

/// `message`, with the cause and the fix added when a selector with spaces
/// was split into words.
fn with_selector_hint(argv: &[String], message: &str) -> String {
    if !split_selector(argv) {
        return message.to_owned();
    }
    format!(
        "{message}\nhint: a batch string is split on spaces like a shell, so an unquoted selector with spaces became several arguments. Quote it inside the entry, such as 'click \"text==Sign up\"', or use the JSON argv form, such as [[\"click\", \"text==Sign up\"]]"
    )
}

/// One command of a batch.
struct Entry {
    argv: Vec<String>,
    /// The entry as written, with placeholders, for the output: a replayed
    /// secret is sent to the daemon and shown nowhere.
    shown: Vec<String>,
    /// Why the command line could not be split into words.
    problem: Option<String>,
}

/// The `(name, value)` pairs a replay may fill in.
type Secrets = Vec<(String, String)>;

/// The entries to run: the arguments' commands split into words, else a
/// JSON array of argv arrays read from standard input.
fn entries(args: &BatchArgs) -> Result<(Vec<Entry>, Secrets), Failure> {
    if !args.commands.is_empty() {
        return Ok((
            args.commands
                .iter()
                .map(|line| match split(line) {
                    Ok(argv) => Entry {
                        shown: argv.clone(),
                        argv,
                        problem: None,
                    },
                    Err(problem) => Entry {
                        argv: vec![line.clone()],
                        shown: vec![line.clone()],
                        problem: Some(problem),
                    },
                })
                .collect(),
            Vec::new(),
        ));
    }
    let mut input = String::new();
    if let Some(path) = &args.file {
        input = std::fs::read_to_string(path).map_err(|e| {
            Failure::new(
                INVALID_ARGUMENT,
                format!("cannot read batch file {}: {e}", path.display()),
            )
        })?;
    } else {
        std::io::stdin().read_to_string(&mut input).map_err(|e| {
            Failure::new(INVALID_ARGUMENT, format!("cannot read standard input: {e}"))
        })?;
    }
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Commands {
        Argv(Vec<Vec<String>>),
        Lines(Vec<String>),
        /// What `--record` writes: the steps, and the names of the
        /// placeholders its steps hold in place of secrets.
        Recording {
            steps: Vec<Vec<String>>,
            #[serde(default)]
            secrets: Vec<String>,
        },
    }
    let commands: Commands = serde_json::from_str(&input).map_err(|e| {
        Failure::new(
            INVALID_ARGUMENT,
            format!(
                "invalid JSON input: {e}; expected an array of string arrays, such as [[\"open\", \"dev.example.app\"], [\"snapshot\", \"-i\"]]"
            ),
        )
    })?;
    let mut secrets = Vec::new();
    let commands = match commands {
        Commands::Argv(commands) => commands,
        Commands::Recording {
            steps,
            secrets: names,
        } => {
            for name in names {
                let value = std::env::var(&name).map_err(|_| {
                    Failure::new(
                        INVALID_ARGUMENT,
                        format!(
                            "this recording needs {name} in the environment to replay; nothing ran"
                        ),
                    )
                })?;
                if !value.is_empty() {
                    secrets.push((name, value));
                }
            }
            steps
        }
        Commands::Lines(lines) => lines
            .iter()
            .map(|line| split(line).map_err(|e| Failure::new(INVALID_ARGUMENT, e)))
            .collect::<Result<_, _>>()?,
    };
    let entries = commands
        .into_iter()
        .map(|shown| Entry {
            argv: shown.clone(),
            shown,
            problem: None,
        })
        .collect();
    Ok((entries, secrets))
}

/// One entry of the JSON array.
fn result_entry(argv: &[String], reply: &Reply, receipt: Option<Receipt>) -> Value {
    let mut entry = Map::new();
    entry.insert("command".into(), argv.to_vec().into());
    entry.insert("success".into(), reply.success.into());
    entry.insert("result".into(), reply.data.clone());
    entry.insert("error".into(), reply.error.clone().into());
    if let Some(code) = &reply.code {
        entry.insert("code".into(), code.clone().into());
    }
    if let Some(warning) = &reply.warning {
        entry.insert("warning".into(), warning.clone().into());
    }
    if let Some(receipt) = receipt {
        entry.insert("receipt".into(), serde_json::json!(receipt));
    }
    Value::Object(entry)
}

/// Replaces each `${NAME}` of a declared secret in `text`, once: a value
/// is copied as it is and never scanned again, and a `${X}` that no secret
/// declares stays as written.
fn fill_in(text: &str, secrets: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let tail = &rest[start + 2..];
        match tail.find('}').and_then(|end| {
            secrets
                .iter()
                .find(|(name, _)| name == &tail[..end])
                .map(|(_, value)| (end, value))
        }) {
            Some((end, value)) => {
                out.push_str(value);
                rest = &tail[end + 1..];
            }
            None => {
                out.push_str("${");
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Puts the replay's secrets into the text a `fill` or `type` enters, and
/// nowhere else: not a selector, a link, an `--env` or any other argument.
fn substitute(command: &mut Command, secrets: &[(String, String)]) {
    let text = match command {
        Command::Fill(args) => &mut args.text,
        Command::Type(args) => match args.args.last_mut() {
            Some(text) => text,
            None => return,
        },
        _ => return,
    };
    *text = fill_in(text, secrets);
}

/// `text` with each secret's value shown as its placeholder: the value as
/// it stands and as JSON escapes it (for text that embeds JSON). A value
/// shorter than 4 characters would corrupt anything it occurs in, so it is
/// replaced only where it is the whole text or stands quoted.
fn hide(text: &str, secrets: &[(String, String)]) -> String {
    let mut text = text.to_owned();
    for (name, value) in secrets {
        let placeholder = format!("${{{name}}}");
        if value.chars().count() < 4 {
            if text == *value {
                text = placeholder.clone();
            }
            text = text.replace(&format!("{value:?}"), &format!("{placeholder:?}"));
            continue;
        }
        let escaped = serde_json::to_string(value).unwrap_or_default();
        let escaped = escaped.trim_matches('"');
        if escaped != value {
            text = text.replace(escaped, &placeholder);
        }
        text = text.replace(value.as_str(), &placeholder);
    }
    text
}

fn hide_in(value: &mut Value, secrets: &[(String, String)]) {
    match value {
        Value::String(text) => *text = hide(text, secrets),
        Value::Array(items) => items.iter_mut().for_each(|v| hide_in(v, secrets)),
        Value::Object(map) => map.values_mut().for_each(|v| hide_in(v, secrets)),
        _ => {}
    }
}

/// `reply` with each replayed secret, which the daemon echoes in a fill's
/// read-back, shown as its placeholder. The secrets are ordered longest
/// first so that one value inside another cannot leave a fragment.
fn redacted(mut reply: Reply, secrets: &[(String, String)]) -> Reply {
    if secrets.is_empty() {
        return reply;
    }
    let mut ordered = secrets.to_vec();
    ordered.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
    hide_in(&mut reply.data, &ordered);
    reply.error = reply.error.map(|text| hide(&text, &ordered));
    reply.warning = reply.warning.map(|text| hide(&text, &ordered));
    reply
}

/// Runs a batch and returns the exit status.
pub fn run(args: &BatchArgs, settings: &Settings, cwd: &Path) -> i32 {
    let terminal = TerminalTrace::from_env(cwd, Source::Cli);
    run_with_trace(args, settings, cwd, terminal.as_ref())
}

pub(crate) fn run_with_trace(
    args: &BatchArgs,
    settings: &Settings,
    cwd: &Path,
    terminal: Option<&TerminalTrace>,
) -> i32 {
    let started = Instant::now();
    let (entries, secrets) = match entries(args) {
        Ok(found) => found,
        Err(failure) => {
            if let Some(trace) = terminal {
                trace.record_with_code(
                    "invalid",
                    false,
                    Receipt::NOT_DISPATCHED,
                    started.elapsed(),
                    Some(&failure.code),
                );
            }
            let reply = Reply::failed(failure);
            crate::evidence::capture(
                args,
                cwd,
                None,
                "",
                &reply,
                Receipt::NOT_DISPATCHED,
                crate::evidence::Scope::Ended(None),
            );
            return crate::finish(settings.json, "", &reply);
        }
    };
    let mut results = Vec::new();
    let mut failed = false;
    let mut printed = false;
    let last = entries.iter().rposition(|entry| !entry.argv.is_empty());
    for (
        index,
        Entry {
            argv,
            shown,
            problem,
        },
    ) in entries.into_iter().enumerate()
    {
        if argv.is_empty() {
            continue;
        }
        let started = Instant::now();
        let (action, reply, receipt, evidence_settings) = match problem {
            Some(problem) => (
                String::new(),
                Reply::failed(Failure::new(INVALID_ARGUMENT, problem)),
                Receipt::NOT_DISPATCHED,
                None,
            ),
            None => match parse(&argv, settings) {
                Ok((mut command, entry_settings)) => {
                    // The recording gets the command as written, with its
                    // `${NAME}` placeholders, never the secret's value.
                    let written = parse(&argv, settings).ok().map(|(c, _)| c);
                    substitute(&mut command, &secrets);
                    let probe = crate::record::probe(&command, &entry_settings);
                    let (action, mut reply) = execute(&command, &entry_settings, cwd);
                    if reply.code.as_deref() == Some(INVALID_ARGUMENT)
                        && let Some(error) = reply.error.take()
                    {
                        reply.error = Some(with_selector_hint(&argv, &error));
                    }
                    let (mut reply, receipt) = crate::follow_up(
                        &command,
                        &action,
                        reply,
                        &entry_settings,
                        // A step that waited for a response shows its own
                        // delta, so its `new text` is its own.
                        Some(index) == last
                            || matches!(&command, Command::Click(a) if a.wait_response.is_some()),
                    );
                    crate::record::step(
                        written.as_ref().unwrap_or(&command),
                        probe,
                        &mut reply,
                        &entry_settings,
                        cwd,
                    );
                    (action, reply, receipt, Some(entry_settings))
                }
                Err(failure) => (
                    String::new(),
                    Reply::failed(failure),
                    Receipt::NOT_DISPATCHED,
                    None,
                ),
            },
        };
        let reply = redacted(reply, &secrets);
        if let Some(trace) = terminal {
            let name = if action.is_empty() {
                "invalid"
            } else {
                &action
            };
            trace.record_with_code(
                name,
                reply.success,
                receipt,
                started.elapsed(),
                reply.code.as_deref(),
            );
        }
        let should_stop =
            !reply.success && (args.bail || reply.code.as_deref() == Some(EXPECTATION_FAILED));
        if !failed && !reply.success {
            let redact = |reply| redacted(reply, &secrets);
            let target = evidence_settings
                .as_ref()
                .filter(|_| {
                    Receipt::applies_to(&action)
                        || matches!(action.as_str(), "get" | "ocr" | "screenshot" | "logs")
                })
                .map(|settings| crate::evidence::Target {
                    settings,
                    redact: &redact,
                });
            let scope = if should_stop || Some(index) == last {
                crate::evidence::Scope::Ended(target)
            } else {
                crate::evidence::Scope::Continuing
            };
            crate::evidence::capture(args, cwd, Some(index + 1), &action, &reply, receipt, scope);
        }
        failed |= !reply.success;
        if settings.json {
            results.push(result_entry(
                &shown,
                &reply,
                Receipt::applies_to(&action).then_some(receipt),
            ));
        } else {
            let (out, err) = output::human(&action, &reply);
            if !out.is_empty() {
                if printed {
                    write(&mut std::io::stdout().lock(), "\n");
                }
                write(&mut std::io::stdout().lock(), &out);
                printed = true;
            }
            write(&mut std::io::stderr().lock(), &err);
        }
        if should_stop {
            break;
        }
    }
    if settings.json {
        write(
            &mut std::io::stdout().lock(),
            &format!("{}\n", Value::Array(results)),
        );
    }
    i32::from(failed)
}

#[cfg(test)]
mod tests {
    use super::{fill_in, hide, split, unquote_selector, with_selector_hint};

    #[test]
    fn a_split_selector_gets_a_hint_and_a_quoted_one_is_unquoted() {
        let argv = |line: &str| split(line).unwrap();
        assert!(with_selector_hint(&argv("click text==Sign up"), "bad").contains("Quote it"));
        assert_eq!(
            with_selector_hint(&argv("click 'text==Sign up'"), "bad"),
            "bad"
        );
        assert_eq!(with_selector_hint(&argv("click @e2 text"), "bad"), "bad");
        assert_eq!(unquote_selector("text==\"Sign up\""), "text==Sign up");
        assert_eq!(unquote_selector("text=\"a\"b\""), "text=\"a\"b\"");
        assert_eq!(argv(r#"click text=="Sign up""#), ["click", "text==Sign up"]);
    }

    #[test]
    fn secrets_fill_in_once_and_only_where_declared() {
        let secrets = [
            ("A".to_owned(), "${B}".to_owned()),
            ("B".to_owned(), "b".into()),
        ];
        assert_eq!(fill_in("x${A}y${B}z${C}", &secrets), "x${B}ybz${C}");
        assert_eq!(fill_in("${A", &secrets), "${A");
    }

    #[test]
    fn hiding_covers_escapes_and_spares_short_values() {
        let secrets = [("P".to_owned(), "a\"b\\c".to_owned())];
        let escaped = serde_json::to_string(&serde_json::json!({"t": "a\"b\\c"})).unwrap();
        assert_eq!(hide(&escaped, &secrets), r#"{"t":"${P}"}"#);
        let short = [("S".to_owned(), "1".to_owned())];
        assert_eq!(
            hide("read back 1 of 10 \"1\"", &short),
            "read back 1 of 10 \"${S}\""
        );
        assert_eq!(hide("1", &short), "${S}");
    }

    #[test]
    fn words_split_as_a_shell_splits_them() {
        assert_eq!(split("click @e2").unwrap(), ["click", "@e2"]);
        assert_eq!(
            split(r#"fill #name "agent smith""#).unwrap(),
            ["fill", "#name", "agent smith"]
        );
        assert_eq!(
            split("get text '#login-status'").unwrap(),
            ["get", "text", "#login-status"]
        );
        assert_eq!(
            split(r#"type "say \"hi\"" x\ y"#).unwrap(),
            ["type", "say \"hi\"", "x y"]
        );
        assert_eq!(split("fill x ''").unwrap(), ["fill", "x", ""]);
        assert_eq!(split("  ").unwrap(), Vec::<String>::new());
        assert!(split("fill 'x").is_err());
        assert!(split("fill \"x").is_err());
    }
}
