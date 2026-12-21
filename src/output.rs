//! What every command prints: one envelope, one error shape.
//!
//! Text mode: line 1 is `STATE: <VERDICT>`, then `Key: value` lines, list
//! items as `  - …`. JSON mode (`--json` or `SHIP_JSON=1`): one object whose
//! first keys are `schema` (`ship/<group>.<cmd>@1`) and `verdict`. An error is
//! `ship/error@1` with the kind, the cause, the failed command's
//! stderr and stdout (clipped) and a `hint`: the next command to run.

use crate::exec::{clip, render, CommandFailed, ToolMissing};
use crate::forge::UnsupportedHost;
use crate::twg::{BadOutput, TwgError};
use anyhow::Error;
use serde_json::{json, Map, Value};
use std::fmt;

/// The result of a command, before it is printed.
pub struct Outcome {
    pub schema: &'static str,
    pub verdict: String,
    /// A JSON object: the payload fields that follow `schema` and `verdict`.
    pub payload: Value,
    /// The text after the `STATE:` line.
    pub text: String,
    pub exit: u8,
}

impl Outcome {
    pub fn new(
        schema: &'static str,
        verdict: impl Into<String>,
        payload: Value,
        text: impl Into<String>,
    ) -> Self {
        Outcome {
            schema,
            verdict: verdict.into(),
            payload,
            text: text.into(),
            exit: 0,
        }
    }

    pub fn exit(mut self, code: u8) -> Self {
        self.exit = code;
        self
    }

    /// The JSON document: `schema`, `verdict`, then the payload.
    pub fn to_json(&self) -> Value {
        envelope(self.schema, &self.verdict, self.payload.clone())
    }

    /// The text document: `STATE:` first.
    pub fn to_text(&self) -> String {
        let mut out = format!("STATE: {}\n", self.verdict);
        let body = self.text.trim_end();
        if !body.is_empty() {
            out.push_str(body);
            out.push('\n');
        }
        out
    }
}

/// `schema` and `verdict` in front of the fields of `payload`; a payload that
/// is not an object is kept under `value`. A `schema` or `verdict` in the
/// payload is replaced, every other key stays in order.
pub fn envelope(schema: &str, verdict: &str, payload: Value) -> Value {
    let mut map = Map::new();
    map.insert("schema".into(), Value::String(schema.into()));
    map.insert("verdict".into(), Value::String(verdict.into()));
    match payload {
        Value::Object(fields) => {
            for (key, value) in fields {
                if key != "schema" && key != "verdict" {
                    map.insert(key, value);
                }
            }
        }
        Value::Null => {}
        other => {
            map.insert("value".into(), other);
        }
    }
    Value::Object(map)
}

/// Print an outcome the way the caller asked for.
pub fn emit(o: &Outcome, json: bool) {
    if json {
        println!("{}", pretty(&o.to_json()));
    } else {
        print!("{}", o.to_text());
    }
}

/// Print an already-built JSON value (an existing command's payload).
pub fn emit_value(schema: &str, verdict: &str, payload: Value) {
    println!("{}", pretty(&envelope(schema, verdict, payload)));
}

/// The string field `key` of a payload, empty when absent.
pub fn text_field(payload: &Value, key: &str) -> String {
    payload[key].as_str().unwrap_or_default().to_string()
}

/// `yes` when the payload's `pushed` is true, else `no`.
pub fn pushed_word(payload: &Value) -> &'static str {
    if payload["pushed"] == true {
        "yes"
    } else {
        "no"
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("json serialises")
}

/// What went wrong, in the words an agent switches on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Usage,
    InvalidInput,
    #[allow(dead_code)] // part of the documented kind list; exit 3 comes from typed causes
    Conflict,
    RefusedState,
    ToolMissing,
    UnsupportedHost,
    UnsupportedOperation,
    ForgeCliFailed,
    BadOutput,
    TwgReportedError,
    NotFound,
    Io,
    /// Anything else (a git failure, a refused path, an empty message).
    Failed,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Usage => "usage",
            Kind::InvalidInput => "invalid_input",
            Kind::Conflict => "conflict",
            Kind::RefusedState => "refused_state",
            Kind::ToolMissing => "tool_missing",
            Kind::UnsupportedHost => "unsupported_host",
            Kind::UnsupportedOperation => "unsupported_operation",
            Kind::ForgeCliFailed => "forge_cli_failed",
            Kind::BadOutput => "bad_output",
            Kind::TwgReportedError => "twg_reported_error",
            Kind::NotFound => "not_found",
            Kind::Io => "io",
            Kind::Failed => "error",
        }
    }

    /// The process exit code: 2 usage/invalid input, 3 conflict, 4 refused
    /// state, 5 unsupported or missing tool, 1 everything else.
    pub fn exit_code(self) -> u8 {
        match self {
            Kind::Usage | Kind::InvalidInput => 2,
            Kind::Conflict => 3,
            Kind::RefusedState => 4,
            Kind::ToolMissing | Kind::UnsupportedHost | Kind::UnsupportedOperation => 5,
            _ => 1,
        }
    }
}

/// A failure with an explicit kind, for the places that know better than the
/// chain does.
#[derive(Debug)]
pub struct Fail {
    pub kind: Kind,
    pub message: String,
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Fail {}

pub fn fail(kind: Kind, message: impl Into<String>) -> Error {
    Error::new(Fail {
        kind,
        message: message.into(),
    })
}

/// An error that knows the next command to run.
#[derive(Debug)]
pub struct Hinted {
    pub hint: String,
    pub source: Error,
}

impl fmt::Display for Hinted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.source, f)
    }
}

impl std::error::Error for Hinted {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// Attach the next command to run to an error.
pub fn hinted(e: Error, hint: impl Into<String>) -> Error {
    Error::new(Hinted {
        hint: hint.into(),
        source: e,
    })
}

/// The kind of an error: the first typed cause in the chain wins.
pub fn classify(err: &Error) -> Kind {
    for cause in err.chain() {
        if let Some(fail) = cause.downcast_ref::<Fail>() {
            return fail.kind;
        }
        if cause.downcast_ref::<ToolMissing>().is_some() {
            return Kind::ToolMissing;
        }
        if cause.downcast_ref::<UnsupportedHost>().is_some() {
            return Kind::UnsupportedHost;
        }
        if cause.downcast_ref::<BadOutput>().is_some() {
            return Kind::BadOutput;
        }
        if cause.downcast_ref::<TwgError>().is_some() {
            return Kind::TwgReportedError;
        }
        if let Some(failed) = cause.downcast_ref::<CommandFailed>() {
            return if !hook_git(&failed.argv) && is_not_found(&failed.text()) {
                Kind::NotFound
            } else {
                Kind::ForgeCliFailed
            };
        }
        if cause.downcast_ref::<std::io::Error>().is_some() {
            return Kind::Io;
        }
    }
    Kind::Failed
}

fn is_not_found(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "could not resolve to a",
        "not found",
        "404",
        "does not exist",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn is_auth(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "401",
        "not logged in",
        "authentication",
        "auth login",
        "unauthorized",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// The error and its causes as one line, each distinct message once.
pub fn chain_text(err: &Error) -> String {
    let mut parts: Vec<String> = Vec::new();
    for cause in err.chain() {
        let text = cause.to_string();
        if parts.last() != Some(&text) {
            parts.push(text);
        }
    }
    parts.join(": ")
}

/// The first line of an error with its causes: the part worth a note.
pub fn first_line(err: &Error) -> String {
    let text = chain_text(err);
    text.lines().next().unwrap_or("unknown error").to_string()
}

/// What a failed command said, without the wording ship wrapped around it:
/// the first non-empty line of its stderr (else stdout) when it printed
/// anything, else the first line of the root cause (a twg JSON error, an
/// exit code, output that is not JSON).
///
/// # Arguments
/// `err` is the error of a command run, with its causes.
pub fn command_reason(err: &Error) -> String {
    let said = err.chain().find_map(|cause| {
        let text = cause.downcast_ref::<CommandFailed>()?.text();
        let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
        Some(line.to_string())
    });
    said.unwrap_or_else(|| {
        let root = err.root_cause().to_string();
        root.lines().next().unwrap_or("unknown error").to_string()
    })
}

fn hint_in_chain(err: &Error) -> Option<String> {
    err.chain()
        .find_map(|cause| cause.downcast_ref::<Hinted>().map(|h| h.hint.clone()))
}

fn head_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// What the error says the failed command printed.
#[derive(Default)]
struct Captured {
    command: Option<Vec<String>>,
    stderr: Option<String>,
    stdout: Option<String>,
}

/// `text` clipped, or `None` when it holds nothing but whitespace.
fn clipped(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| clip(text))
}

fn captured(err: &Error) -> Captured {
    err.chain().find_map(captured_cause).unwrap_or_default()
}

/// What one error in the chain captured, if it is a failed command or twg error.
fn captured_cause(cause: &(dyn std::error::Error + 'static)) -> Option<Captured> {
    if let Some(f) = cause.downcast_ref::<CommandFailed>() {
        return Some(captured_command(f));
    }
    if let Some(b) = cause.downcast_ref::<BadOutput>() {
        return Some(captured_bad_output(b));
    }
    cause.downcast_ref::<TwgError>().map(captured_twg)
}

fn captured_command(f: &CommandFailed) -> Captured {
    Captured {
        command: Some(f.argv.clone()),
        stderr: clipped(&f.stderr),
        stdout: clipped(&f.stdout),
    }
}

fn captured_bad_output(b: &BadOutput) -> Captured {
    Captured {
        command: None,
        stderr: clipped(&b.stderr),
        stdout: Some(head_bytes(&b.stdout, 2000)).filter(|t| !t.trim().is_empty()),
    }
}

fn captured_twg(t: &TwgError) -> Captured {
    Captured {
        command: t.command.clone(),
        stderr: clipped(&t.stderr),
        stdout: None,
    }
}

/// `args` without the `-v` / `--verbose` tokens, so a re-run hint carries
/// exactly one `-v` however the user spelled it.
fn strip_verbose(args: &[String]) -> Vec<String> {
    let keep = |a: &&String| a.as_str() != "-v" && a.as_str() != "--verbose";
    args.iter().filter(keep).cloned().collect()
}

/// How to see more of a failed run: the `-v` re-run when it was not on yet.
fn rerun_hint(args: &[String]) -> String {
    let bare = strip_verbose(args);
    if bare.len() != args.len() {
        return "the commands ship ran are echoed above and the tool's output is in the error; fix what it reports and re-run".into();
    }
    format!(
        "the tool's output is in the error above; re-run with `ship -v {}` to also echo each command ship runs",
        render(&bare)
    )
}

/// True for a git command that runs hooks (`commit`, `push`, `merge`), whose
/// output is the hook's and not a forge's.
fn hook_git(argv: &[String]) -> bool {
    argv.first().map(String::as_str) == Some("git")
        && matches!(
            argv.get(1).map(String::as_str),
            Some("commit" | "push" | "merge")
        )
}

/// The argv of the first failed command in the chain.
fn failed_argv(err: &Error) -> Option<&[String]> {
    err.chain().find_map(|cause| {
        cause
            .downcast_ref::<CommandFailed>()
            .map(|f| f.argv.as_slice())
    })
}

fn tool_missing_hint(err: &Error) -> String {
    let name = err
        .chain()
        .find_map(|c| c.downcast_ref::<ToolMissing>().map(|t| t.0.clone()))
        .unwrap_or_else(|| "gh".to_string());
    let install = if name == "twg" {
        "install the Atlassian TWG CLI and run `twg login --product bitbucket`"
    } else {
        "install the GitHub CLI (https://cli.github.com) and run `gh auth login`"
    };
    format!("{install}, then run `ship doctor`")
}

fn bad_output_hint(err: &Error, args: &[String]) -> String {
    let mut hint = twg_command_hint(args);
    let asked = err.chain().find_map(|c| {
        let what = &c.downcast_ref::<BadOutput>()?.what;
        (!what.is_empty()).then(|| what.clone())
    });
    if let Some(what) = asked {
        hint.push_str(&format!("; check the template with `twg help describe \"<command>\"` and the matching `[bitbucket]`/`[jira]`/`[confluence]` key in `ship config path` (asked to {what})"));
    }
    hint
}

/// How to see the twg command ship ran: already echoed under `-v`, else the re-run.
fn twg_command_hint(args: &[String]) -> String {
    let bare = strip_verbose(args);
    if bare.len() != args.len() {
        return "the twg command is echoed above".to_string();
    }
    format!(
        "re-run with `ship -v {}` to see the twg command",
        render(&bare)
    )
}

const HOOK_HINT: &str = "the hook's and git's output is in the error above: fix what it reports, then re-run; skipping hooks (`--bypass-hooks`) is the user's decision only";

const HOST_HINT: &str =
    "add the host under [github].hosts or [bitbucket].hosts (see `ship config path`)";
const OPERATION_HINT: &str =
    "set the twg command template named in the error in `ship config path`";
const USAGE_HINT: &str = "run `ship <command> --help` for the arguments and examples";

/// The login to run for an auth failure of `tool`.
fn login_hint(tool: Option<&str>) -> String {
    match tool {
        Some("twg") => {
            "run `twg login --product bitbucket` (or jira/confluence), then retry".into()
        }
        _ => "run `gh auth status`, `gh auth login` if it is not logged in, then retry".into(),
    }
}

/// The hint of a failed external command: the hook text for git, a login for
/// an auth failure, else how to see more output.
fn tool_failure_hint(kind: Kind, err: &Error, args: &[String]) -> String {
    let argv = failed_argv(err).unwrap_or_default();
    if hook_git(argv) {
        HOOK_HINT.into()
    } else if is_auth(&chain_text(err)) {
        login_hint(argv.first().map(String::as_str))
    } else if kind == Kind::Failed {
        "fix the cause above and re-run; `ship <command> --help` has the usage".into()
    } else {
        rerun_hint(args)
    }
}

/// The next command to run when nothing in the chain says so.
fn default_hint(kind: Kind, err: &Error, args: &[String]) -> String {
    match kind {
        Kind::ToolMissing => tool_missing_hint(err),
        Kind::BadOutput => bad_output_hint(err, args),
        Kind::ForgeCliFailed | Kind::TwgReportedError | Kind::Failed | Kind::Io => {
            tool_failure_hint(kind, err, args)
        }
        _ => static_hint(kind).into(),
    }
}

/// The fixed hint of a kind whose cause needs no look into the error.
fn static_hint(kind: Kind) -> &'static str {
    match kind {
        Kind::UnsupportedHost => HOST_HINT,
        Kind::UnsupportedOperation => OPERATION_HINT,
        Kind::NotFound => "check the URL or key with `ship detect <url>` and retry",
        Kind::Usage | Kind::InvalidInput => USAGE_HINT,
        Kind::Conflict => "resolve the conflicts, commit, then re-run the command",
        _ => "run `ship pr status <url>` to see why, fix it, then retry",
    }
}

/// The error document (`ship/error@1`) and the exit code.
pub fn error_json(err: &Error, args: &[String]) -> (Value, u8) {
    let kind = classify(err);
    let code = kind.exit_code();
    let hint = hint_in_chain(err).unwrap_or_else(|| default_hint(kind, err, args));
    (error_doc(err, kind, hint), code)
}

/// The `ship/error@1` document of `err`.
fn error_doc(err: &Error, kind: Kind, hint: String) -> Value {
    let cap = captured(err);
    json!({
        "schema": "ship/error@1",
        "verdict": "ERROR",
        "kind": kind.as_str(),
        "error": chain_text(err),
        "hint": hint,
        "command": cap.command,
        "exit_code": kind.exit_code(),
        "stderr": cap.stderr,
        "stdout": cap.stdout,
    })
}

/// Print `note: <what>: <err chain>` to stderr for a failure ship carries on past.
pub fn note(what: &str, err: &Error) {
    eprintln!("note: {what}: {}", chain_text(err));
}

/// Report an error and return its exit code. Under `--json` stdout carries
/// `ship/error@1`; stderr always has `error:` and `hint:` for a person.
pub fn emit_error(err: &Error, json: bool, args: &[String]) -> u8 {
    let (doc, code) = error_json(err, args);
    eprintln!("error: {}", chain_text(err));
    if let Some(hint) = doc["hint"].as_str() {
        eprintln!("hint: {hint}");
    }
    if json {
        println!("{}", pretty(&doc));
    }
    code
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_command_reason_is_what_the_tool_said_not_ship_s_wrapper() {
        let failed = |stderr: &str, stdout: &str| -> Error {
            crate::exec::CommandFailed {
                command: "git fetch".into(),
                argv: Vec::new(),
                code: Some(128),
                stdout: stdout.into(),
                stderr: stderr.into(),
            }
            .into()
        };
        let wrapped = failed("fatal: no such ref\nmore", "").context("could not fetch `x`");
        assert_eq!(command_reason(&wrapped), "fatal: no such ref");
        assert_eq!(command_reason(&failed("", "out line")), "out line");
        let silent = failed("", "").context("could not read with twg");
        assert_eq!(command_reason(&silent), "`git fetch` failed (exit 128)");
        assert_eq!(command_reason(&anyhow::anyhow!("plain")), "plain");
    }

    use super::*;

    #[test]
    fn static_hints_keep_their_full_text() {
        let err = anyhow::anyhow!("x");
        let table = [
            (
                Kind::UnsupportedHost,
                "add the host under [github].hosts or [bitbucket].hosts (see `ship config path`)",
            ),
            (
                Kind::UnsupportedOperation,
                "set the twg command template named in the error in `ship config path`",
            ),
            (
                Kind::Usage,
                "run `ship <command> --help` for the arguments and examples",
            ),
            (
                Kind::InvalidInput,
                "run `ship <command> --help` for the arguments and examples",
            ),
        ];
        for (kind, text) in table {
            assert_eq!(default_hint(kind, &err, &[]), text);
        }
    }
    use anyhow::Context;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn envelope_puts_schema_and_verdict_first() {
        let o = Outcome::new(
            "ship/pr.view@1",
            "OK",
            json!({"number": 7, "verdict": "x", "url": "u"}),
            "Title: t",
        );
        let doc = o.to_json();
        let keys: Vec<&String> = doc.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["schema", "verdict", "number", "url"]);
        assert_eq!(doc["verdict"], "OK");
        assert_eq!(o.to_text(), "STATE: OK\nTitle: t\n");
        let bare = Outcome::new("ship/x@1", "DONE", json!({}), "");
        assert_eq!(bare.to_text(), "STATE: DONE\n");
    }

    #[test]
    fn kind_decides_the_exit_code() {
        for (kind, code) in [
            (Kind::Usage, 2),
            (Kind::InvalidInput, 2),
            (Kind::Conflict, 3),
            (Kind::RefusedState, 4),
            (Kind::ToolMissing, 5),
            (Kind::UnsupportedHost, 5),
            (Kind::UnsupportedOperation, 5),
            (Kind::ForgeCliFailed, 1),
            (Kind::BadOutput, 1),
            (Kind::TwgReportedError, 1),
            (Kind::NotFound, 1),
            (Kind::Io, 1),
            (Kind::Failed, 1),
        ] {
            assert_eq!(kind.exit_code(), code, "{kind:?}");
        }
    }

    #[test]
    fn classify_reads_the_chain() {
        let missing = Error::new(ToolMissing("gh".into())).context("could not read the PR");
        assert_eq!(classify(&missing), Kind::ToolMissing);
        let host = Error::new(UnsupportedHost("gitlab.com".into()));
        assert_eq!(classify(&host), Kind::UnsupportedHost);
        let bad = Error::new(BadOutput {
            what: "read".into(),
            reason: "r".into(),
            stdout: "x".into(),
            stderr: "e".into(),
        })
        .context("wrapped");
        assert_eq!(classify(&bad), Kind::BadOutput);
        let twg = Error::new(TwgError {
            message: "boom".into(),
            code: None,
            status: None,
            stderr: String::new(),
            command: None,
        });
        assert_eq!(classify(&twg), Kind::TwgReportedError);
        let gone = Error::new(CommandFailed {
            command: "gh pr view".into(),
            argv: args(&["gh", "pr", "view"]),
            code: Some(1),
            stdout: String::new(),
            stderr: "GraphQL: Could not resolve to a PullRequest".into(),
        });
        assert_eq!(classify(&gone), Kind::NotFound);
        let failed = Error::new(CommandFailed {
            command: "gh pr view".into(),
            argv: args(&["gh", "pr", "view"]),
            code: Some(1),
            stdout: String::new(),
            stderr: "boom".into(),
        });
        assert_eq!(classify(&failed), Kind::ForgeCliFailed);
        assert_eq!(classify(&anyhow::anyhow!("plain")), Kind::Failed);
        assert_eq!(
            classify(&fail(Kind::RefusedState, "merged already")),
            Kind::RefusedState
        );
    }

    #[test]
    fn hint_in_the_chain_wins_over_the_default() {
        let e = hinted(
            fail(Kind::InvalidInput, "unknown transition"),
            "pick one of: A, B",
        );
        let (doc, code) = error_json(&e, &args(&["jira", "transition"]));
        assert_eq!(code, 2);
        assert_eq!(doc["hint"], "pick one of: A, B");
        assert_eq!(doc["kind"], "invalid_input");
        assert_eq!(doc["schema"], "ship/error@1");
        assert_eq!(doc["verdict"], "ERROR");
        assert_eq!(doc["exit_code"], 2);
        assert_eq!(doc["error"], "unknown transition");
    }

    #[test]
    fn tool_missing_has_an_install_hint() {
        let e = Error::new(ToolMissing("twg".into()));
        let (doc, code) = error_json(&e, &args(&["pr", "status"]));
        assert_eq!(code, 5);
        let hint = doc["hint"].as_str().unwrap();
        assert!(
            hint.contains("twg login") && hint.contains("ship doctor"),
            "{hint}"
        );
    }

    #[test]
    fn bad_output_carries_stdout_and_a_verbose_hint() {
        let e = Error::new(BadOutput {
            what: "read the pull request".into(),
            reason: "no JSON".into(),
            stdout: "x".repeat(5000),
            stderr: "warn".into(),
        })
        .context("could not read");
        let (doc, code) = error_json(&e, &args(&["pr", "status", "URL"]));
        assert_eq!(code, 1);
        assert_eq!(doc["stdout"].as_str().unwrap().len(), 2000);
        assert_eq!(doc["stderr"], "warn");
        let hint = doc["hint"].as_str().unwrap();
        assert!(hint.contains("ship -v pr status URL"), "{hint}");
        assert!(hint.contains("twg help describe"), "{hint}");
    }

    #[test]
    fn failed_command_shows_clipped_stderr_and_an_auth_hint() {
        let lines: Vec<String> = (1..=60).map(|i| format!("line {i}")).collect();
        let e = Error::new(CommandFailed {
            command: "gh pr view".into(),
            argv: args(&["gh", "pr", "view"]),
            code: Some(1),
            stdout: String::new(),
            stderr: format!("HTTP 401: Bad credentials\n{}", lines.join("\n")),
        });
        let (doc, _) = error_json(&e, &args(&["pr", "view"]));
        let stderr = doc["stderr"].as_str().unwrap();
        assert_eq!(stderr.lines().count(), 61);
        assert!(stderr.contains("... 1 lines omitted ..."));
        assert!(stderr.ends_with("line 60"));
        assert_eq!(doc["command"], json!(["gh", "pr", "view"]));
        assert!(doc["hint"].as_str().unwrap().contains("gh auth status"));
        assert_eq!(doc["stdout"], Value::Null);
    }

    fn failed_git(sub: &str, stderr: &str) -> Error {
        Error::new(CommandFailed {
            command: format!("git {sub}"),
            argv: args(&["git", sub]),
            code: Some(1),
            stdout: "hook said no".into(),
            stderr: stderr.into(),
        })
    }

    #[test]
    fn rerun_hint_carries_exactly_one_verbose_flag() {
        for (raw, want) in [
            (&["-v", "push"][..], None),
            (&["--verbose", "push"], None),
            (&["push", "-v", "-m", "a b"], None),
            (&["push"], Some("`ship -v push`")),
            (&["commit", "-m", "a b"], Some("`ship -v commit -m 'a b'`")),
        ] {
            let hint = rerun_hint(&args(raw));
            match want {
                Some(cmd) => assert!(hint.contains(cmd), "{hint}"),
                None => {
                    assert!(!hint.contains("`ship -v"), "{hint}");
                    assert!(hint.starts_with("the commands ship ran are echoed above"));
                }
            }
        }
    }

    #[test]
    fn bad_output_hint_strips_the_verbose_flag() {
        let bad = Error::new(BadOutput {
            what: String::new(),
            reason: "r".into(),
            stdout: String::new(),
            stderr: String::new(),
        });
        assert_eq!(
            bad_output_hint(&bad, &args(&["-v", "pr", "status"])),
            "the twg command is echoed above"
        );
        assert!(bad_output_hint(&bad, &args(&["pr", "status"])).contains("`ship -v pr status`"));
    }

    #[test]
    fn git_hook_output_is_never_read_as_not_found_or_auth() {
        for text in ["remote: 404 from the hook", "HTTP 401 printed by a hook"] {
            let e = failed_git("push", text);
            assert_eq!(classify(&e), Kind::ForgeCliFailed, "{text}");
            let (doc, _) = error_json(&e, &args(&["push"]));
            let hint = doc["hint"].as_str().unwrap();
            assert!(hint.contains("hook's and git's output"), "{hint}");
            assert!(hint.contains("user's decision only"), "{hint}");
            assert_eq!(doc["stdout"], "hook said no");
        }
        assert_eq!(
            classify(&failed_git("fetch", "fatal: 404 not found")),
            Kind::NotFound
        );
    }

    #[test]
    fn hook_git_covers_commit_push_and_merge() {
        for (argv, want) in [
            (&["git", "commit"][..], true),
            (&["git", "push", "origin"], true),
            (&["git", "merge"], true),
            (&["git", "fetch"], false),
            (&["gh", "push"], false),
            (&[], false),
        ] {
            assert_eq!(hook_git(&args(argv)), want, "{argv:?}");
        }
    }

    #[test]
    fn chain_text_does_not_repeat_a_hinted_message() {
        let e = hinted(anyhow::anyhow!("inner"), "h").context("outer");
        assert_eq!(chain_text(&e), "outer: inner");
    }

    #[test]
    fn context_does_not_hide_the_kind() {
        let e = Err::<(), _>(fail(Kind::Conflict, "c"))
            .context("while syncing")
            .unwrap_err();
        assert_eq!(classify(&e), Kind::Conflict);
    }
}
