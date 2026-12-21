//! Reading what `twg` prints.
//!
//! The first version of `ship` wanted stdout to be exactly one JSON document
//! and threw stdout and stderr away when it was not. That turned every
//! banner, update notice, colour code, stream, empty reply and JSON error
//! into "twg did not return JSON". The real trigger (see
//! `tests/fixtures/live/README.md`): `twg --output json` wraps its answer in
//! a YAML summary envelope (`output_files:` …, `--output-summary auto`) and
//! writes the JSON to a file, whatever the terminal. The parser here
//! tolerates every shape that ends in that message while twg exits 0, and
//! its errors carry what twg said.

use crate::exec::{self, Cmd, CommandFailed};
use anyhow::{Context, Result};
use regex::Regex;
use serde_json::{Deserializer, Value};
use std::fmt;
use std::sync::OnceLock;

/// What the error text shows of an unparseable stdout.
const HEAD_CHARS: usize = 300;

/// stdout was not (parseable as) JSON.
#[derive(Debug, Clone)]
pub struct BadOutput {
    pub what: String,
    pub reason: String,
    pub stdout: String,
    pub stderr: String,
}

impl BadOutput {
    fn new(reason: impl Into<String>, stdout: &str) -> Self {
        BadOutput {
            what: String::new(),
            reason: reason.into(),
            stdout: stdout.to_string(),
            stderr: String::new(),
        }
    }

    fn describing(mut self, what: &str, stderr: &str) -> Self {
        self.what = what.to_string();
        self.stderr = stderr.trim().to_string();
        self
    }
}

impl fmt::Display for BadOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "twg did not return JSON when asked to {}: {}",
            self.what, self.reason
        )?;
        let head: String = self.stdout.trim().chars().take(HEAD_CHARS).collect();
        if !head.is_empty() {
            write!(f, "\ntwg printed: {head}")?;
        }
        Ok(())
    }
}

impl std::error::Error for BadOutput {}

/// twg answered, and the answer says it failed.
#[derive(Debug, Clone)]
pub struct TwgError {
    pub message: String,
    pub code: Option<String>,
    #[allow(dead_code)] // parsed from the payload; kept for the error JSON
    pub status: Option<u64>,
    pub stderr: String,
    pub command: Option<Vec<String>>,
}

impl fmt::Display for TwgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "twg reported an error: {}", self.message)?;
        if let Some(code) = &self.code {
            write!(f, " [{code}]")?;
        }
        Ok(())
    }
}

impl std::error::Error for TwgError {}

fn ansi() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
            .expect("ansi pattern compiles")
    })
}

/// Text without terminal colour and control sequences.
pub fn strip_ansi(text: &str) -> String {
    ansi().replace_all(text, "").into_owned()
}

/// Parse what twg printed: colour stripped, lines that are not JSON skipped,
/// one document or a stream of them. One document is returned as it is, more
/// become an array; nothing at all is a [`BadOutput`].
pub fn parse_output(stdout: &str) -> Result<Value, BadOutput> {
    let clean = strip_ansi(stdout);
    if clean.trim().is_empty() {
        return Err(BadOutput::new("twg printed nothing", stdout));
    }
    if let Some(path) = summary_envelope_file(&clean) {
        // `--output-summary auto` (twg's default with `--output json`): the
        // YAML on stdout only points at the file that holds the payload.
        return match std::fs::read_to_string(&path) {
            Ok(text) if !text.trim().is_empty() => parse_documents(&text)
                .map_err(|e| BadOutput::new(format!("{} (read from {path})", e.reason), stdout)),
            _ => Err(BadOutput::new(
                format!(
                    "twg printed its YAML summary envelope and the payload file {path} is gone — add `--output-summary none` to the twg command"
                ),
                stdout,
            )),
        };
    }
    parse_documents(&clean).map_err(|mut e| {
        e.stdout = stdout.to_string();
        e
    })
}

/// The payload file named by twg's YAML summary envelope, if that is what
/// this output is.
fn summary_envelope_file(text: &str) -> Option<String> {
    let mut lines = text.lines().skip_while(|l| l.trim().is_empty());
    let first = lines.next()?;
    let is_envelope = first.trim_end() == "output_files:"
        || (first.trim_start().starts_with("ok:") && text.contains("\noutput_files:"));
    if !is_envelope {
        return None;
    }
    let mut in_files = false;
    for line in text.lines() {
        if line.trim_end() == "output_files:" {
            in_files = true;
            continue;
        }
        if in_files {
            if !line.starts_with(' ') {
                break;
            }
            if let Some(rest) = line.trim().strip_prefix("stdout:") {
                let path = rest.trim().trim_matches('"');
                if !path.is_empty() {
                    return Some(path.to_string());
                }
            }
        }
    }
    None
}

fn parse_documents(text: &str) -> Result<Value, BadOutput> {
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let first = line.trim_start().chars().next();
        if first != Some('{') && first != Some('[') {
            continue;
        }
        let from = start + (line.len() - line.trim_start().len());
        let mut docs = Vec::new();
        for doc in Deserializer::from_str(&text[from..]).into_iter::<Value>() {
            match doc {
                Ok(value) => docs.push(value),
                Err(_) => break,
            }
        }
        match docs.len() {
            0 => continue,
            1 => return Ok(docs.remove(0)),
            _ => return Ok(Value::Array(docs)),
        }
    }
    Err(BadOutput::new(
        "no JSON object or array in the output",
        text,
    ))
}

fn text_of(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Object(map) => ["message", "detail", "title", "error"]
            .iter()
            .find_map(|k| text_of(map.get(*k))),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(|v| text_of(Some(v))).collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("; "))
            }
        }
        _ => None,
    }
}

/// An error payload of twg (`{"ok":false,"error":{…}}`), of Jira
/// (`errorMessages`) or of Bitbucket REST (`{"type":"error","error":{…}}`).
fn error_of(map: &serde_json::Map<String, Value>) -> Option<TwgError> {
    if map.contains_key("id") || map.contains_key("key") || map.contains_key("uuid") {
        return None;
    }
    let failed = map.get("ok").and_then(Value::as_bool) == Some(false);
    let has_error = ["error", "errors", "errorMessages"]
        .iter()
        .any(|k| map.get(*k).is_some_and(|v| !v.is_null() && !is_empty(v)));
    if !failed && !has_error {
        return None;
    }
    let source = map
        .get("error")
        .or(map.get("errors"))
        .or(map.get("errorMessages"));
    let message = text_of(source)
        .or_else(|| text_of(map.get("errorMessages")))
        .or_else(|| text_of(map.get("message")))
        .unwrap_or_else(|| "(no message)".to_string());
    let object = source.and_then(Value::as_object);
    Some(TwgError {
        message,
        code: object
            .and_then(|o| o.get("code").or(o.get("kind")))
            .and_then(Value::as_str)
            .map(str::to_string),
        status: object
            .and_then(|o| o.get("statusCode").or(o.get("status")))
            .and_then(Value::as_u64),
        stderr: String::new(),
        command: None,
    })
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        Value::String(s) => s.is_empty(),
        _ => false,
    }
}

/// An error payload becomes a [`TwgError`]; otherwise the `data` and
/// `result` envelopes come off, and so does a sole `pullRequest` /
/// `pull_request` / `item` / `issue` / `page` key.
pub fn unwrap_envelope(value: Value) -> Result<Value, TwgError> {
    if let Value::Object(map) = &value {
        if let Some(err) = error_of(map) {
            return Err(err);
        }
    }
    let mut value = value;
    for key in ["data", "result"] {
        value = match value {
            Value::Object(mut map)
                if map
                    .get(key)
                    .is_some_and(|inner| inner.is_object() || inner.is_array()) =>
            {
                map.remove(key).unwrap_or(Value::Null)
            }
            other => other,
        };
    }
    if let Value::Object(map) = &value {
        if map.len() == 1 {
            let key = map.keys().next().cloned().unwrap_or_default();
            if ["pullRequest", "pull_request", "item", "issue", "page"].contains(&key.as_str()) {
                if let Some(inner) = map.get(&key).filter(|v| v.is_object()) {
                    return Ok(inner.clone());
                }
            }
        }
    }
    Ok(value)
}

const PAGE_KEYS: [&str; 5] = ["values", "items", "issues", "results", "comments"];

fn page_items(page: &Value) -> Option<&Vec<Value>> {
    PAGE_KEYS
        .iter()
        .find_map(|k| page.get(*k).and_then(Value::as_array))
}

fn more_pages(page: &Value) -> bool {
    let present = |k: &str| {
        page.get(k)
            .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
    };
    present("next")
        || present("nextCursor")
        || present("nextPageToken")
        || page.get("isLast").and_then(Value::as_bool) == Some(false)
        || page.get("hasMore").and_then(Value::as_bool) == Some(true)
}

/// The list in a reply: the array itself, the array under `values` /
/// `items` / `issues` / `results` / `comments`, or an array of such pages
/// joined. The flag is true when twg says there is more than it returned.
pub fn items(value: &Value) -> (Vec<Value>, bool) {
    match value {
        Value::Array(entries) => {
            let paged = !entries.is_empty()
                && entries
                    .iter()
                    .all(|e| e.is_object() && !e.get("id").is_some() && page_items(e).is_some());
            if paged {
                let all = entries
                    .iter()
                    .flat_map(|page| page_items(page).cloned().unwrap_or_default())
                    .collect();
                let truncated = entries.last().is_some_and(more_pages);
                (all, truncated)
            } else {
                (entries.clone(), false)
            }
        }
        Value::Object(_) => match page_items(value) {
            Some(list) => (list.clone(), more_pages(value)),
            None => (Vec::new(), false),
        },
        _ => (Vec::new(), false),
    }
}

/// `--output-summary none` is what turns the YAML envelope off. A template
/// from an older config file may lack it, so it is added when the command
/// asks for JSON and says nothing about the summary.
pub fn ensure_plain_json(mut argv: Vec<String>) -> Vec<String> {
    let is_twg = argv
        .first()
        .is_some_and(|a| a == "twg" || a.ends_with("/twg"));
    let asks_json = argv
        .windows(2)
        .any(|w| (w[0] == "--output" || w[0] == "-o") && (w[1] == "json" || w[1] == "jsonl"))
        || argv
            .iter()
            .any(|a| a == "--output=json" || a == "--output=jsonl");
    let has_summary = argv
        .iter()
        .any(|a| a == "--output-summary" || a.starts_with("--output-summary="));
    if is_twg && asks_json && !has_summary {
        argv.push("--output-summary".to_string());
        argv.push("none".to_string());
    }
    argv
}

/// Run a read-only twg command and return its JSON, tolerantly parsed,
/// envelopes and error payloads handled.
pub fn run_json(argv: Vec<String>, what: &str) -> Result<Value> {
    run_json_with(argv, what, false)
}

/// Like [`run_json`] for a command that changes something: printed instead
/// of run under `--dry-run` (the value is then `null`).
pub fn run_json_mut(argv: Vec<String>, what: &str) -> Result<Value> {
    run_json_with(argv, what, true)
}

/// A read-only twg command whose stdout is plain text (a diff, a log).
pub fn run_text(argv: Vec<String>, what: &str) -> Result<String> {
    run_text_with(argv, what, false)
}

fn cmd(argv: Vec<String>, mutating: bool) -> Cmd {
    let cmd = Cmd::new(argv);
    if mutating {
        cmd.mutating()
    } else {
        cmd
    }
}

fn run_text_with(argv: Vec<String>, what: &str, mutating: bool) -> Result<String> {
    let out = cmd(argv, mutating)
        .output()
        .with_context(|| format!("could not {what} with twg"))?;
    Ok(strip_ansi(&out.stdout))
}

fn run_json_with(argv: Vec<String>, what: &str, mutating: bool) -> Result<Value> {
    let argv = ensure_plain_json(argv);
    let outcome = cmd(argv.clone(), mutating).output();
    let out = match outcome {
        Ok(out) => out,
        Err(err) => return Err(failed(err, argv, what)),
    };
    if exec::dry_run() && mutating && out.stdout.trim().is_empty() {
        return Ok(Value::Null);
    }
    let value = parse_output(&out.stdout).map_err(|bad| bad.describing(what, &out.stderr))?;
    unwrap_envelope(value).map_err(|mut err| {
        err.stderr = out.stderr.trim().to_string();
        err.command = Some(argv);
        anyhow::Error::new(err).context(format!("could not {what} with twg"))
    })
}

/// A twg command that exited non-zero: when its stdout holds a JSON error,
/// that error is the cause; otherwise the failure as it was.
fn failed(err: anyhow::Error, argv: Vec<String>, what: &str) -> anyhow::Error {
    if let Some(cf) = err.downcast_ref::<CommandFailed>() {
        let stdout = cf.stdout.clone();
        if let Ok(value) = parse_output(&stdout) {
            if let Err(mut twg) = unwrap_envelope(value) {
                twg.stderr = cf.stderr.clone();
                twg.command = Some(argv);
                return anyhow::Error::new(twg).context(format!("could not {what} with twg"));
            }
        }
    }
    err.context(format!("could not {what} with twg"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LIVE_PR: &str = include_str!("../tests/fixtures/live/pr_get.json");
    const LIVE_ENVELOPE: &str = include_str!("../tests/fixtures/live/pr_get.summary_envelope.yaml");

    #[test]
    fn live_pr_parses_as_one_document() {
        let value = parse_output(LIVE_PR).unwrap();
        assert_eq!(value["id"], 1057);
        assert_eq!(value["state"], "MERGED");
    }

    #[test]
    fn live_summary_envelope_is_the_trigger() {
        // What `twg … --output json` really printed: YAML, not JSON.
        assert!(serde_json::from_str::<Value>(LIVE_ENVELOPE).is_err());
        let err = parse_output(LIVE_ENVELOPE).unwrap_err();
        assert!(
            err.reason.contains("--output-summary none"),
            "{}",
            err.reason
        );
        assert!(err.to_string().contains("twg printed: output_files:"));
    }

    #[test]
    fn summary_envelope_with_a_readable_payload_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stdout.json");
        std::fs::write(&file, r#"{"id": 7, "title": "T"}"#).unwrap();
        let yaml = format!(
            "output_files:\n  stdout: \"{}\"\n  stdout_lines: 1\nstdout_inline:\n  id: 7\n",
            file.display()
        );
        assert_eq!(parse_output(&yaml).unwrap()["id"], 7);
    }

    #[test]
    fn plain_json_flag_is_added_once() {
        let argv: Vec<String> = [
            "twg",
            "bitbucket",
            "pull-requests",
            "get",
            "1",
            "--output",
            "json",
        ]
        .map(String::from)
        .to_vec();
        let fixed = ensure_plain_json(argv.clone());
        assert_eq!(&fixed[fixed.len() - 2..], ["--output-summary", "none"]);
        assert_eq!(ensure_plain_json(fixed.clone()), fixed);
        // Not JSON, or not twg: untouched.
        let text: Vec<String> = ["twg", "x"].map(String::from).to_vec();
        assert_eq!(ensure_plain_json(text.clone()), text);
        let gh: Vec<String> = ["gh", "--output", "json"].map(String::from).to_vec();
        assert_eq!(ensure_plain_json(gh.clone()), gh);
    }

    #[test]
    fn banner_before_and_after_the_json() {
        let out = "twg 1.3.9 — update available\n\n{\"id\": 3}\nDone in 0.2s\n";
        assert_eq!(parse_output(out).unwrap(), json!({"id": 3}));
    }

    #[test]
    fn ansi_codes_are_stripped() {
        let out = "\u{1b}[32m✔\u{1b}[0m ok\n\u{1b}[1m{\"id\": 4}\u{1b}[0m\n";
        assert_eq!(parse_output(out).unwrap(), json!({"id": 4}));
    }

    #[test]
    fn bracketed_log_lines_are_skipped() {
        let out = "[info] reading\n[\n  {\"id\": 1}\n]\n";
        assert_eq!(parse_output(out).unwrap(), json!([{"id": 1}]));
    }

    #[test]
    fn ndjson_becomes_an_array() {
        let out = "{\"id\": 1}\n{\"id\": 2}\n{\"id\": 3}\n";
        assert_eq!(
            parse_output(out).unwrap(),
            json!([{"id": 1}, {"id": 2}, {"id": 3}])
        );
    }

    #[test]
    fn pretty_printed_json_spans_lines() {
        let out = "{\n  \"a\": {\n    \"b\": [1, 2]\n  }\n}\n";
        assert_eq!(parse_output(out).unwrap(), json!({"a": {"b": [1, 2]}}));
    }

    #[test]
    fn empty_and_json_free_output_is_bad_output() {
        let err = parse_output("  \n").unwrap_err();
        assert!(err.reason.contains("nothing"));
        let err = parse_output("Logged in as someone\n")
            .unwrap_err()
            .describing("read the pull request", "warn: x\n");
        let text = err.to_string();
        assert!(
            text.starts_with("twg did not return JSON when asked to read the pull request: "),
            "{text}"
        );
        assert!(text.contains("Logged in as someone"), "{text}");
        assert_eq!(err.stderr, "warn: x");
        assert_eq!(err.stdout, "Logged in as someone\n");
    }

    #[test]
    fn head_of_bad_output_is_capped() {
        let long = "x".repeat(2000);
        let err = parse_output(&long).unwrap_err().describing("read", "");
        assert!(err.to_string().len() < 500);
        assert_eq!(err.stdout.len(), 2000);
    }

    #[test]
    fn error_payload_with_exit_zero() {
        let v = parse_output(
            r#"{"error": {"message": "PR not found", "code": "NOT_FOUND", "statusCode": 404}}"#,
        )
        .unwrap();
        let err = unwrap_envelope(v).unwrap_err();
        assert_eq!(err.message, "PR not found");
        assert_eq!(err.code.as_deref(), Some("NOT_FOUND"));
        assert_eq!(err.status, Some(404));
        let v = json!({"errors": ["a", "b"]});
        assert_eq!(unwrap_envelope(v).unwrap_err().message, "a; b");
        let v = json!({"ok": false, "error": {"kind": "twg_command_input_validation_error", "message": "no workspace"}});
        let err = unwrap_envelope(v).unwrap_err();
        assert_eq!(err.message, "no workspace");
        let v = json!({"errorMessages": ["Issue does not exist"], "errors": {}});
        assert_eq!(
            unwrap_envelope(v).unwrap_err().message,
            "Issue does not exist"
        );
    }

    #[test]
    fn an_object_with_an_id_is_never_an_error() {
        let v = json!({"id": 1, "error": "something in the data"});
        assert_eq!(unwrap_envelope(v.clone()).unwrap(), v);
        let v = json!({"key": "A-1", "errors": []});
        assert_eq!(unwrap_envelope(v.clone()).unwrap(), v);
    }

    #[test]
    fn data_and_result_envelopes_come_off() {
        assert_eq!(
            unwrap_envelope(json!({"apiVersion": "v2", "data": {"id": 9}})).unwrap(),
            json!({"id": 9})
        );
        assert_eq!(
            unwrap_envelope(json!({"result": {"id": 9}})).unwrap(),
            json!({"id": 9})
        );
        assert_eq!(
            unwrap_envelope(json!({"data": [{"key": "A-1"}]})).unwrap(),
            json!([{"key": "A-1"}])
        );
        assert_eq!(
            unwrap_envelope(json!({"pullRequest": {"id": 2}})).unwrap(),
            json!({"id": 2})
        );
        assert_eq!(
            unwrap_envelope(json!({"data": {"issue": {"key": "A-1"}}})).unwrap(),
            json!({"key": "A-1"})
        );
        // A scalar `data` stays where it is.
        assert_eq!(
            unwrap_envelope(json!({"data": 3, "id": 1})).unwrap(),
            json!({"data": 3, "id": 1})
        );
    }

    #[test]
    fn items_of_a_page_and_of_pages() {
        let page = json!({"values": [{"id": 1}, {"id": 2}], "next": "https://x/2"});
        let (list, truncated) = items(&page);
        assert_eq!(list.len(), 2);
        assert!(truncated);

        let pages = json!([
            {"values": [{"id": 1}], "next": "https://x/2"},
            {"values": [{"id": 2}, {"id": 3}]}
        ]);
        let (list, truncated) = items(&pages);
        assert_eq!(
            list,
            vec![json!({"id": 1}), json!({"id": 2}), json!({"id": 3})]
        );
        assert!(!truncated);

        let (list, truncated) = items(&json!([{"id": 1}, {"id": 2}]));
        assert_eq!(list.len(), 2);
        assert!(!truncated);

        let (_, truncated) = items(&json!({"issues": [], "isLast": false}));
        assert!(truncated);
        let (_, truncated) = items(&json!({"items": [], "hasMore": true}));
        assert!(truncated);
        let (list, truncated) = items(&json!({"results": [{"id": 1}], "nextCursor": null}));
        assert_eq!((list.len(), truncated), (1, false));
        let (list, _) = items(&json!({"comments": [{"id": 1}]}));
        assert_eq!(list.len(), 1);
        assert_eq!(items(&json!({"id": 1})).0.len(), 0);
    }

    #[test]
    fn stream_of_pages_is_joined() {
        let out = "{\"values\": [{\"id\": 1}], \"next\": \"n\"}\n{\"values\": [{\"id\": 2}]}\n";
        let v = parse_output(out).unwrap();
        let (list, truncated) = items(&v);
        assert_eq!(list.len(), 2);
        assert!(!truncated);
    }

    #[test]
    fn live_pipelines_are_a_plain_array() {
        let v = parse_output(include_str!("../tests/fixtures/live/pipelines.json")).unwrap();
        let (list, truncated) = items(&unwrap_envelope(v).unwrap());
        assert_eq!(list.len(), 3);
        assert!(!truncated);
        assert_eq!(list[0]["state"]["name"], "COMPLETED");
    }

    #[test]
    fn live_jira_and_confluence_are_enveloped() {
        let v = parse_output(include_str!("../tests/fixtures/live/jira_get.json")).unwrap();
        let data = unwrap_envelope(v).unwrap();
        assert_eq!(data[0]["key"], "APP-1");
        let v = parse_output(include_str!("../tests/fixtures/live/confluence_get.json")).unwrap();
        let data = unwrap_envelope(v).unwrap();
        assert_eq!(data["id"], "1001");
    }

    #[test]
    fn live_error_payload_is_an_error() {
        let v = parse_output(include_str!("../tests/fixtures/live/error_no_repo.json")).unwrap();
        let err = unwrap_envelope(v).unwrap_err();
        assert!(err
            .message
            .contains("Could not determine Bitbucket repository"));
        assert_eq!(err.status, Some(400));
        assert_eq!(
            err.code.as_deref(),
            Some("TWG_COMMAND_INPUT_VALIDATION_ERROR")
        );
    }

    #[test]
    fn live_empty_comment_list() {
        let v = parse_output("[]\n").unwrap();
        assert_eq!(items(&unwrap_envelope(v).unwrap()), (vec![], false));
    }
}
