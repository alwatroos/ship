//! Pull-request operations, dispatched to the forge the link belongs to.

use crate::config::Config;
use crate::exec;
use crate::forge::{Forge, PrRef, RepoRef};
use crate::model::{
    Check, CheckState, Comment, CommentKind, InlineDraft, ListQuery, ListState, LogExcerpt,
    NewComment, Person, PrItem, PrView, ReviewRequest, Thread,
};
use crate::output::{fail, hinted, Kind, Outcome};
use crate::status::{ci_from_checks, Ci, PrState, PrStatus};
use crate::{bitbucket, github};
use anyhow::Result;
use clap::ValueEnum;
use serde::Serialize;
use serde_json::{json, Value};
use std::fmt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Squash,
    Merge,
    Rebase,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Squash => "squash",
            Method::Merge => "merge",
            Method::Rebase => "rebase",
        }
    }

    pub fn parse(name: &str) -> Option<Method> {
        match name {
            "squash" => Some(Method::Squash),
            "merge" => Some(Method::Merge),
            "rebase" => Some(Method::Rebase),
            _ => None,
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub struct CreateRequest {
    pub title: String,
    pub body: String,
    pub base: String,
    pub head: String,
    pub draft: bool,
}

#[derive(Serialize)]
pub struct MergeResult {
    pub url: String,
    pub method: String,
    pub merge_commit: Option<String>,
}

pub fn status(pr: &PrRef, cfg: &Config) -> Result<PrStatus> {
    match pr.repo.forge {
        Forge::GitHub => github::status(pr, &cfg.ci.optional),
        Forge::Bitbucket => bitbucket::status(pr, &cfg.bitbucket, &cfg.ci.optional),
    }
}

/// Poll until no counted check is pending, the PR leaves the open state, or
/// `timeout` passes (then the last status, still pending, is returned).
/// Manual and optional checks never count, so a step that waits for a
/// person does not keep the wait going.
pub fn wait_for_checks(
    pr: &PrRef,
    cfg: &Config,
    timeout: Duration,
    interval: Duration,
) -> Result<PrStatus> {
    let started = Instant::now();
    loop {
        let current = status(pr, cfg)?;
        if current.ci != Ci::Pending || current.state != PrState::Open {
            return Ok(current);
        }
        if started.elapsed() >= timeout {
            return Ok(current);
        }
        eprintln!(
            "checks pending ({}); waiting {}s",
            current.ci_pending.join(", "),
            interval.as_secs()
        );
        thread::sleep(interval);
    }
}

/// The forge took the merge call without an error, yet the pull request is
/// not merged: it went into the repository's merge queue (which merges it
/// later, unless someone takes it out), or a merge check refused it.
#[derive(Debug)]
pub struct NotMerged {
    pub url: String,
}

impl std::fmt::Display for NotMerged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the merge was accepted but {} is still not merged",
            self.url
        )
    }
}

impl std::error::Error for NotMerged {}

pub fn merge(
    pr: &PrRef,
    cfg: &Config,
    method: Option<Method>,
    delete_branch: bool,
) -> Result<MergeResult> {
    match pr.repo.forge {
        Forge::GitHub => github::merge(pr, cfg, method, delete_branch),
        Forge::Bitbucket => bitbucket::merge(pr, &cfg.bitbucket, method, delete_branch),
    }
}

/// A created pull request, or the open one that was already there.
pub struct CreateOutcome {
    pub url: String,
    pub existed: bool,
}

/// Create the pull request, unless exactly one open PR from `head` to `base`
/// exists already (then that one is returned and `existed` is set). The look-up
/// is a read; when it fails the PR is created as before.
pub fn create(repo: &RepoRef, cfg: &Config, request: &CreateRequest) -> Result<CreateOutcome> {
    if !exec::dry_run() {
        let query = ListQuery {
            head: Some(request.head.clone()),
            base: Some(request.base.clone()),
            state: ListState::Open,
            limit: 2,
        };
        if let Ok((items, _)) = list_items(repo, cfg, &query) {
            if let [only] = items.as_slice() {
                return Ok(CreateOutcome {
                    url: only.url.clone(),
                    existed: true,
                });
            }
        }
    }
    let url = match repo.forge {
        Forge::GitHub => github::create(repo, request)?,
        Forge::Bitbucket => bitbucket::create(repo, &cfg.bitbucket, request)?,
    };
    Ok(CreateOutcome {
        url,
        existed: false,
    })
}

/// What closing a pull request did.
pub enum Closed {
    Merged,
    Already,
    Now,
}

// ---------------------------------------------------------------------------
// Helpers shared by both forges
// ---------------------------------------------------------------------------

/// A review summary with inline comments folded in as `- path:line — text`.
pub fn fold_comments(body: &str, folded: &[InlineDraft]) -> String {
    if folded.is_empty() {
        return body.to_string();
    }
    let mut out = body.trim_end().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    for draft in folded {
        out.push_str(&format!(
            "- {}:{} — {}\n",
            draft.path,
            draft.line,
            draft.body.trim().replace('\n', "\n  ")
        ));
    }
    out.trim_end().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffFile {
    pub path: String,
    pub status: String,
}

/// The files a unified diff touches, with how (`added`, `deleted`, `renamed`,
/// `modified`).
pub fn diff_files(diff: &str) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest
                .split_once(" b/")
                .map(|(_, b)| b.to_string())
                .or_else(|| {
                    rest.rsplit(' ')
                        .next()
                        .map(|s| s.trim_start_matches("b/").to_string())
                })
                .unwrap_or_default();
            files.push(DiffFile {
                path,
                status: "modified".into(),
            });
        } else if let Some(file) = files.last_mut() {
            if line.starts_with("new file mode") {
                file.status = "added".into();
            } else if line.starts_with("deleted file mode") {
                file.status = "deleted".into();
            } else if line.starts_with("rename from") || line.starts_with("rename to") {
                file.status = "renamed".into();
            }
        }
    }
    files
}

/// A log cut down to what an agent needs: the failure, then the end.
pub struct Excerpt {
    /// The kept text, with an omission marker where lines were cut.
    pub text: String,
    /// Whether any line was cut.
    pub truncated: bool,
    /// The line count of the log as handed to `excerpt` (on Bitbucket the
    /// configured `pipeline_logs` command may already have cut it to `lines`).
    pub total_lines: usize,
    /// The 1-based lines kept around the first failure, when there are any.
    pub around: Option<(usize, usize)>,
}

const FAILURE_MARKERS: [&str; 5] = ["error", "fail", "panicked", "exception", "fatal"];
const LINES_BEFORE_FAILURE: usize = 5;
const LINES_AFTER_FAILURE: usize = 25;

/// The index of the first line before `end` that looks like a failure.
fn first_failure(all: &[&str], end: usize) -> Option<usize> {
    all[..end].iter().position(|line| {
        let line = line.to_ascii_lowercase();
        FAILURE_MARKERS.iter().any(|m| line.contains(m))
    })
}

/// The excerpt of a text that is shown whole: `total_lines` long, nothing cut.
fn whole_excerpt(text: &str, total_lines: usize) -> Excerpt {
    let text = text.trim_end().to_string();
    Excerpt {
        text,
        truncated: false,
        total_lines,
        around: None,
    }
}

/// The 0-based line range `[from, to)` kept around a failure at `hit`, ending before `start`.
fn failure_window(hit: usize, start: usize) -> (usize, usize) {
    let from = hit.saturating_sub(LINES_BEFORE_FAILURE);
    (from, (hit + LINES_AFTER_FAILURE + 1).min(start))
}

/// The lines of the failure `window`, a gap marker, then the lines from `start` on.
fn kept_lines(all: &[&str], start: usize, window: Option<(usize, usize)>) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some((from, to)) = window {
        parts.extend(all[from..to].iter().map(|l| l.to_string()));
        if to < start {
            parts.push(format!("... {} lines omitted ...", start - to));
        }
    }
    parts.extend(all[start..].iter().map(|l| l.to_string()));
    parts
}

/// The last `lines` lines of `text`, preceded by the lines around the first
/// failure when it lies before them; the whole text when `lines` is 0 or covers it.
///
/// * `text` - the raw log.
/// * `lines` - how many trailing lines to keep; 0 keeps everything.
///
/// Returns the cut text, whether anything was cut, the total line count and
/// the kept failure range.
pub fn excerpt(text: &str, lines: usize) -> Excerpt {
    let all: Vec<&str> = text.lines().collect();
    let total_lines = all.len();
    if lines == 0 || total_lines <= lines {
        return whole_excerpt(text, total_lines);
    }
    cut_excerpt(&all, total_lines - lines)
}

/// The excerpt of `all` from line `start` on, with the failure window before it.
fn cut_excerpt(all: &[&str], start: usize) -> Excerpt {
    let window = first_failure(all, start).map(|hit| failure_window(hit, start));
    Excerpt {
        text: kept_lines(all, start, window).join("\n"),
        truncated: true,
        total_lines: all.len(),
        around: window.map(|(from, to)| (from + 1, to)),
    }
}

/// The line under a check's heading that says how much of its log follows.
fn log_notice(e: &LogExcerpt, lines: usize, around: Option<(usize, usize)>) -> String {
    let total = e.total_lines;
    match around {
        Some((a, b)) => format!(
            "(log: {total} lines; showing lines {a}-{b} around the first failure and the last {lines}; more with --lines)\n"
        ),
        None => format!("(log: {total} lines; showing the last {lines}; more with --lines)\n"),
    }
}

fn to_value<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("model serialises")
}

fn state_word(state: PrState) -> &'static str {
    match state {
        PrState::Open => "open",
        PrState::Merged => "merged",
        PrState::Closed => "closed",
    }
}

fn yes_no(flag: bool) -> &'static str {
    if flag {
        "yes"
    } else {
        "no"
    }
}

fn invalid(message: impl Into<String>, hint: impl Into<String>) -> anyhow::Error {
    hinted(fail(Kind::InvalidInput, message), hint)
}

fn indent(text: &str, prefix: &str) -> String {
    text.lines()
        .map(|l| format!("{prefix}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn check_word(state: CheckState) -> &'static str {
    match state {
        CheckState::Success => "success",
        CheckState::Failure => "failure",
        CheckState::Pending => "pending",
        CheckState::Skipped => "skipped",
        CheckState::Cancelled => "cancelled",
        CheckState::Manual => "manual",
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

pub fn view(pr: &PrRef, cfg: &Config) -> Result<Outcome> {
    let view: PrView = match pr.repo.forge {
        Forge::GitHub => github::view(pr)?,
        Forge::Bitbucket => bitbucket::view(pr, &cfg.bitbucket)?,
    };
    let mut text = format!(
        "PR: {}\nForge: {}\nTitle: {}\nStatus: {}    Draft: {}\nAuthor: {}\nHead: {} ({})    Base: {}\n",
        view.url,
        view.forge,
        view.title,
        state_word(view.state),
        yes_no(view.draft),
        view.author.login,
        view.head_sha,
        view.head_branch,
        view.base_branch,
    );
    if !view.body.trim().is_empty() {
        text.push_str(&format!("\n{}\n", view.body.trim_end()));
    }
    Ok(Outcome::new("ship/pr.view@1", "OK", to_value(&view), text))
}

pub fn diff(pr: &PrRef, cfg: &Config, name_only: bool, out: Option<&Path>) -> Result<Outcome> {
    let text = match pr.repo.forge {
        Forge::GitHub => github::diff(pr)?,
        Forge::Bitbucket => bitbucket::diff(pr, &cfg.bitbucket)?,
    };
    let files = diff_files(&text);
    if let Some(path) = out {
        std::fs::write(path, &text).map_err(|e| {
            anyhow::Error::new(e).context(format!("could not write {}", path.display()))
        })?;
    }
    let include = !name_only && out.is_none();
    let mut body = format!("Files: {}\n", files.len());
    for file in &files {
        body.push_str(&format!("  - {} {}\n", file.status, file.path));
    }
    if let Some(path) = out {
        body.push_str(&format!("Out: {}\n", path.display()));
    }
    if include {
        body.push_str(&format!("\n{}\n", text.trim_end()));
    }
    let payload = json!({
        "files": files,
        "diff": include.then_some(text),
        "out": out.map(|p| p.display().to_string()),
    });
    Ok(Outcome::new("ship/pr.diff@1", "OK", payload, body))
}

/// The pull requests of a repository, either forge.
pub fn list_items(repo: &RepoRef, cfg: &Config, query: &ListQuery) -> Result<(Vec<PrItem>, bool)> {
    match repo.forge {
        Forge::GitHub => github::list(repo, query),
        Forge::Bitbucket => bitbucket::list(repo, &cfg.bitbucket, query),
    }
}

pub fn list(repo: &RepoRef, cfg: &Config, query: &ListQuery) -> Result<Outcome> {
    let (items, truncated) = list_items(repo, cfg, query)?;
    let mut text = format!("Repo: {}\nCount: {}\n", repo.slug(), items.len());
    for item in &items {
        text.push_str(&format!(
            "  - #{} {} [{}{}] {} -> {} ({})\n",
            item.number,
            item.title,
            state_word(item.state),
            if item.draft { ", draft" } else { "" },
            item.head_branch,
            item.base_branch,
            item.author.login
        ));
    }
    if truncated {
        text.push_str("Truncated: yes (raise --limit)\n");
    }
    let verdict = if items.is_empty() { "EMPTY" } else { "OK" };
    Ok(Outcome::new(
        "ship/pr.list@1",
        verdict,
        json!({ "items": items, "truncated": truncated }),
        text,
    ))
}

/// The head commit and checks of a PR; `known` is false when the forge has
/// nothing to say about the commit.
fn read_checks(pr: &PrRef, cfg: &Config) -> Result<(String, Vec<Check>, bool, Option<String>)> {
    match pr.repo.forge {
        Forge::GitHub => {
            let (head, checks) = github::checks(pr)?;
            Ok((head, checks, true, None))
        }
        Forge::Bitbucket => {
            let (head, ci) = bitbucket::checks(pr, &cfg.bitbucket)?;
            Ok((head, ci.checks, ci.known, ci.note))
        }
    }
}

pub fn checks(pr: &PrRef, cfg: &Config) -> Result<Outcome> {
    let (head, checks, known, note) = read_checks(pr, cfg)?;
    let summary = ci_from_checks(&checks, &cfg.ci.optional);
    let verdict = if !known {
        "UNKNOWN"
    } else {
        match summary.ci {
            Ci::Failed => "FAILED",
            Ci::Pending => "PENDING",
            Ci::Green => "GREEN",
            Ci::None => "NONE",
            Ci::Unknown => "UNKNOWN",
        }
    };
    let mut text = format!("PR: {}\nHead: {}\nChecks: {}\n", pr.url, head, checks.len());
    for check in &checks {
        text.push_str(&format!("  - {}: {}", check.name, check_word(check.state)));
        if summary.optional.contains(&check.name) {
            text.push_str(" (optional)");
        }
        if let Some(url) = &check.url {
            text.push_str(&format!(" {url}"));
        }
        text.push('\n');
    }
    if !summary.manual.is_empty() {
        text.push_str(&format!(
            "Note: manual steps wait for a person and are not counted: {}\n",
            summary.manual.join(", ")
        ));
    }
    if !summary.optional.is_empty() {
        text.push_str(&format!(
            "Note: optional checks are not counted: {}\n",
            summary.optional.join(", ")
        ));
    }
    if let Some(note) = note {
        text.push_str(&format!("Note: {note}\n"));
    }
    Ok(Outcome::new(
        "ship/pr.checks@1",
        verdict,
        json!({ "head_sha": head, "checks": checks, "manual": summary.manual, "optional": summary.optional }),
        text,
    ))
}

/// Whether `wanted` names `check`, by its name (or part of it) or its run id.
fn check_matches(check: &Check, wanted: &str) -> bool {
    let wanted_lower = wanted.to_ascii_lowercase();
    check.name.to_ascii_lowercase().contains(&wanted_lower)
        || check.run_id.as_deref() == Some(wanted)
}

/// A log and the 1-based lines kept around its first failure.
type CutLog = (LogExcerpt, Option<(usize, usize)>);

/// The raw log of one check; empty when the check has no run of its own.
fn fetch_log(pr: &PrRef, cfg: &Config, c: &Check, lines: usize) -> Result<String> {
    match (&c.run_id, pr.repo.forge) {
        (Some(run), Forge::GitHub) => github::run_log(pr, run),
        (Some(run), Forge::Bitbucket) => bitbucket::pipeline_log(pr, &cfg.bitbucket, run, lines),
        (None, _) => Ok(String::new()),
    }
}

/// A check's log cut down, or a note in its place when it cannot be read.
fn cut_log(pr: &PrRef, cfg: &Config, c: &Check, lines: usize) -> Excerpt {
    match fetch_log(pr, cfg, c, lines) {
        Ok(raw) if raw.trim().is_empty() => whole_excerpt(
            "(no log available for this check: it has no run of its own)",
            0,
        ),
        Ok(raw) => excerpt(&crate::twg::strip_ansi(&raw), lines),
        Err(err) => {
            let why = crate::output::chain_text(&err);
            whole_excerpt(&format!("(could not read the log: {why})"), 0)
        }
    }
}

/// One failed check's log, read and cut down; a note instead when it cannot be read.
fn read_excerpt(pr: &PrRef, cfg: &Config, c: &Check, lines: usize) -> CutLog {
    let e = cut_log(pr, cfg, c, lines);
    let log = LogExcerpt {
        check: c.name.clone(),
        run_id: c.run_id.clone(),
        text: e.text,
        truncated: e.truncated,
        total_lines: e.total_lines,
    };
    (log, e.around)
}

/// A check as `no_match_text` lists it: its name, run id and state.
fn check_listing(c: &Check) -> String {
    match &c.run_id {
        Some(run) => format!("{} (run {run}, {})", c.name, check_word(c.state)),
        None => format!("{} ({})", c.name, check_word(c.state)),
    }
}

/// The text of a `pr logs` answer when `--check` matched no check at all.
fn no_match_text(wanted: &str, checks: &[Check]) -> String {
    let listed: Vec<String> = checks.iter().map(check_listing).collect();
    format!(
        "No check matches `{wanted}`; checks: {}\n",
        listed.join(", ")
    )
}

/// The body section of one log: its heading, the cut notice when cut, then the text.
fn log_section(log: &LogExcerpt, lines: usize, around: Option<(usize, usize)>) -> String {
    let run = log
        .run_id
        .as_ref()
        .map(|r| format!(" (run {r})"))
        .unwrap_or_default();
    let notice = if log.truncated {
        log_notice(log, lines, around)
    } else {
        String::new()
    };
    format!("\n== {}{run} ==\n{notice}{}\n", log.check, log.text)
}

/// The failed checks that `check` selects, their logs and the text that shows them.
fn failed_logs(
    pr: &PrRef,
    cfg: &Config,
    failed: &[&Check],
    lines: usize,
) -> (Vec<LogExcerpt>, String) {
    let mut body = format!("PR: {}\nFailed logs: {}\n", pr.url, failed.len());
    let mut excerpts = Vec::new();
    for c in failed {
        let (log, around) = read_excerpt(pr, cfg, c, lines);
        body.push_str(&log_section(&log, lines, around));
        excerpts.push(log);
    }
    (excerpts, body)
}

/// The failed logs of a pull request (of the checks named by `check`, when given), cut to `lines`.
///
/// # Errors
/// Fails when the checks of the pull request cannot be read.
pub fn logs(pr: &PrRef, cfg: &Config, check: Option<&str>, lines: usize) -> Result<Outcome> {
    let (_, checks, _, _) = read_checks(pr, cfg)?;
    let failed = failed_matching(&checks, check);
    let (excerpts, mut body) = failed_logs(pr, cfg, &failed, lines);
    let unmatched = check.filter(|w| !checks.iter().any(|c| check_matches(c, w)));
    if let Some(wanted) = unmatched {
        body.push_str(&no_match_text(wanted, &checks));
    }
    let data = json!({ "logs": excerpts, "available": unmatched.map(|_| &checks) });
    let verdict = if excerpts.is_empty() { "NONE" } else { "OK" };
    Ok(Outcome::new("ship/pr.logs@1", verdict, data, body))
}

/// The failed or cancelled checks matching `check`, every one when it is `None`.
fn failed_matching<'a>(checks: &'a [Check], check: Option<&str>) -> Vec<&'a Check> {
    let wanted = |c: &&Check| check.is_none_or(|w| check_matches(c, w));
    let failed = |c: &&Check| matches!(c.state, CheckState::Failure | CheckState::Cancelled);
    checks.iter().filter(wanted).filter(failed).collect()
}

/// The failed checks of `checks` that count for the verdict, one per run.
fn failed_runs<'a>(checks: &'a [Check], optional: &[String]) -> Vec<&'a Check> {
    let skipped = ci_from_checks(checks, optional).optional;
    let mut seen: Vec<&str> = Vec::new();
    checks
        .iter()
        .filter(|c| matches!(c.state, CheckState::Failure | CheckState::Cancelled))
        .filter(|c| !skipped.contains(&c.name))
        .filter(|c| match c.run_id.as_deref() {
            Some(run) if seen.contains(&run) => false,
            Some(run) => {
                seen.push(run);
                true
            }
            None => true,
        })
        .collect()
}

/// Start one failed check again; the reason when it cannot be.
fn rerun_check(pr: &PrRef, cfg: &Config, check: &Check) -> std::result::Result<(), String> {
    let Some(run) = check.run_id.as_deref() else {
        return Err("the check has no run of its own to start again".to_string());
    };
    let done = match pr.repo.forge {
        Forge::GitHub => github::rerun_failed(pr, run),
        Forge::Bitbucket => bitbucket::rerun_pipeline(pr, &cfg.bitbucket, run),
    };
    done.map_err(|err| crate::output::first_line(&err))
}

/// Run the failed checks of the head commit again. Verdict `RERUN` when at
/// least one run was started, `NONE` when nothing failed, `NOT_RERUN` when
/// something failed and no run could be started.
pub fn rerun(pr: &PrRef, cfg: &Config) -> Result<Outcome> {
    let (head, checks, _, _) = read_checks(pr, cfg)?;
    let failed = failed_runs(&checks, &cfg.ci.optional);
    let mut started: Vec<Value> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for check in &failed {
        match rerun_check(pr, cfg, check) {
            Ok(()) => started.push(json!({ "check": check.name, "run_id": check.run_id })),
            Err(reason) => skipped.push(json!({ "check": check.name, "reason": reason })),
        }
    }
    let verdict = match (failed.is_empty(), started.is_empty()) {
        (true, _) => "NONE",
        (false, false) => "RERUN",
        (false, true) => "NOT_RERUN",
    };
    let mut text = format!("PR: {}\nHead: {}\nRerun: {}\n", pr.url, head, started.len());
    for entry in started.iter().chain(skipped.iter()) {
        let reason = entry["reason"]
            .as_str()
            .map(|r| format!(" (not rerun: {r})"));
        text.push_str(&format!(
            "  - {}{}\n",
            entry["check"].as_str().unwrap_or_default(),
            reason.unwrap_or_default()
        ));
    }
    Ok(Outcome::new(
        "ship/pr.rerun@1",
        verdict,
        json!({ "head_sha": head, "rerun": started, "skipped": skipped }),
        text,
    ))
}

pub fn comments(pr: &PrRef, cfg: &Config, open_only: bool) -> Result<Outcome> {
    let (mut comments, mut threads, truncated): (Vec<Comment>, Vec<Thread>, bool) =
        match pr.repo.forge {
            Forge::GitHub => github::comments(pr)?,
            Forge::Bitbucket => bitbucket::comments(pr, &cfg.bitbucket)?,
        };
    let total = comments.len();
    if open_only {
        comments.retain(|c| c.resolved != Some(true));
        threads.retain(|t| !t.resolved);
    }
    let hidden = total - comments.len();
    let open = threads.iter().filter(|t| !t.resolved).count();
    let mut text = format!(
        "PR: {}\nComments: {}\nThreads: {} ({} unresolved)\n",
        pr.url,
        comments.len(),
        threads.len(),
        open
    );
    if open_only {
        text.push_str(&format!(
            "Left out: {hidden} comments of resolved threads\n"
        ));
    }
    for c in &comments {
        let mut head = format!("  - #{} [{}] {}", c.id, kind_word(c), c.author.login);
        if let Some(path) = &c.path {
            head.push_str(&format!(" {path}"));
            if let Some(line) = c.line {
                head.push_str(&format!(":{line}"));
            }
        }
        if let Some(thread) = &c.thread_id {
            head.push_str(&format!(" thread={thread}"));
        }
        if let Some(state) = &c.review_state {
            head.push_str(&format!(" {state}"));
        }
        match c.resolved {
            Some(true) => head.push_str(" resolved"),
            Some(false) => head.push_str(" unresolved"),
            None => {}
        }
        text.push_str(&head);
        text.push('\n');
        if !c.body.trim().is_empty() {
            text.push_str(&indent(c.body.trim_end(), "      | "));
            text.push('\n');
        }
    }
    let verdict = if comments.is_empty() { "EMPTY" } else { "OK" };
    Ok(Outcome::new(
        "ship/pr.comments@1",
        verdict,
        json!({
            "comments": comments,
            "threads": threads,
            "truncated": truncated,
            "open_only": open_only,
            "hidden": hidden,
        }),
        text,
    ))
}

fn kind_word(c: &Comment) -> &'static str {
    match c.kind {
        crate::model::CommentKind::General => "general",
        crate::model::CommentKind::Review => "review",
        crate::model::CommentKind::Inline => "inline",
    }
}

pub fn comment(pr: &PrRef, cfg: &Config, new: &NewComment) -> Result<Outcome> {
    if new.body.trim().is_empty() {
        return Err(invalid(
            "the comment body is empty",
            "pass the text with --body-file FILE (or `-` for stdin)",
        ));
    }
    if new.path.is_some() != new.line.is_some() {
        return Err(invalid(
            "an inline comment needs both --path and --line",
            "add the missing flag, or drop both for a general comment",
        ));
    }
    let (id, url) = match pr.repo.forge {
        Forge::GitHub => github::comment(pr, new)?,
        Forge::Bitbucket => bitbucket::comment(pr, &cfg.bitbucket, new)?,
    };
    let text = format!(
        "PR: {}\nComment: {}\nUrl: {}\n",
        pr.url,
        id.as_deref().unwrap_or("-"),
        url.as_deref().unwrap_or("-")
    );
    Ok(Outcome::new(
        "ship/pr.comment@1",
        "POSTED",
        json!({ "id": id, "url": url }),
        text,
    ))
}

pub fn review(pr: &PrRef, cfg: &Config, request: &ReviewRequest) -> Result<Outcome> {
    if request.body.trim().is_empty() && request.comments.is_empty() && !request.approve {
        return Err(invalid(
            "the review has no summary, no inline comments and no approval",
            "pass --body-file FILE, --comments-file FILE.json or --approve",
        ));
    }
    let (posted, folded) = match pr.repo.forge {
        Forge::GitHub => github::review(pr, request)?,
        Forge::Bitbucket => bitbucket::review(
            pr,
            &cfg.bitbucket,
            &request.body,
            &request.comments,
            request.approve,
        )?,
    };
    let verdict = if request.approve {
        "APPROVED"
    } else {
        "POSTED"
    };
    let mut text = format!("PR: {}\nPosted: {}\n", pr.url, posted.len());
    for id in &posted {
        text.push_str(&format!("  - {id}\n"));
    }
    if !folded.is_empty() {
        text.push_str(&format!(
            "Folded into the summary (the forge refused them inline): {}\n",
            folded.len()
        ));
        for d in &folded {
            text.push_str(&format!("  - {}:{}\n", d.path, d.line));
        }
    }
    let folded_json: Vec<Value> = folded
        .iter()
        .map(|d| json!({ "path": d.path, "line": d.line }))
        .collect();
    Ok(Outcome::new(
        "ship/pr.review@1",
        verdict,
        json!({ "posted": posted, "folded": folded_json }),
        text,
    ))
}

pub fn approve(pr: &PrRef, cfg: &Config) -> Result<Outcome> {
    let fresh = match pr.repo.forge {
        Forge::GitHub => github::approve(pr)?,
        Forge::Bitbucket => bitbucket::approve_pr(pr, &cfg.bitbucket)?,
    };
    let verdict = if fresh {
        "APPROVED"
    } else {
        "ALREADY_APPROVED"
    };
    Ok(Outcome::new(
        "ship/pr.approve@1",
        verdict,
        json!({ "url": pr.url }),
        format!("PR: {}\n", pr.url),
    ))
}

pub fn reply(pr: &PrRef, cfg: &Config, thread: &str, body: &str) -> Result<Outcome> {
    if body.trim().is_empty() {
        return Err(invalid(
            "the reply is empty",
            "pass the text with --body-file FILE (or `-` for stdin)",
        ));
    }
    let id = match pr.repo.forge {
        Forge::GitHub => github::reply(pr, thread, body)?,
        Forge::Bitbucket => bitbucket::reply(pr, &cfg.bitbucket, thread, body)?.0,
    };
    Ok(Outcome::new(
        "ship/pr.reply@1",
        "POSTED",
        json!({ "thread": thread, "id": id }),
        format!(
            "PR: {}\nThread: {thread}\nComment: {}\n",
            pr.url,
            id.as_deref().unwrap_or("-")
        ),
    ))
}

pub fn resolve(pr: &PrRef, cfg: &Config, thread: &str) -> Result<Outcome> {
    let fresh = match pr.repo.forge {
        Forge::GitHub => github::resolve(pr, thread)?,
        Forge::Bitbucket => bitbucket::resolve(pr, &cfg.bitbucket, thread)?,
    };
    let verdict = if fresh {
        "RESOLVED"
    } else {
        "ALREADY_RESOLVED"
    };
    Ok(Outcome::new(
        "ship/pr.resolve@1",
        verdict,
        json!({ "thread": thread, "id": Value::Null }),
        format!("PR: {}\nThread: {thread}\n", pr.url),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LgtmVerdict {
    Lgtm,
    HeadMoved,
    OpenThreads,
    NotLgtm,
    NoReview,
}

impl LgtmVerdict {
    fn word(self) -> &'static str {
        match self {
            LgtmVerdict::Lgtm => "LGTM",
            LgtmVerdict::HeadMoved => "HEAD_MOVED",
            LgtmVerdict::OpenThreads => "OPEN_THREADS",
            LgtmVerdict::NotLgtm => "NOT_LGTM",
            LgtmVerdict::NoReview => "NO_REVIEW",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct LgtmCheck {
    pub verdict: LgtmVerdict,
    pub head_sha: String,
    pub reviewed_head: String,
    pub reviewer: String,
    pub summary_id: Option<String>,
    pub summary_at: Option<String>,
    pub summary_verdict: Option<String>,
    pub open_threads: Vec<OpenThread>,
    /// Other accounts that posted a summary; only filled for `NO_REVIEW`.
    pub summaries_by: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OpenThread {
    pub id: String,
    pub path: Option<String>,
}

/// Two commit ids name the same commit when the shorter (at least 7 chars) prefixes the longer.
pub fn same_commit(a: &str, b: &str) -> bool {
    let a = a.trim().to_ascii_lowercase();
    let b = b.trim().to_ascii_lowercase();
    let (short, long) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    short.len() >= 7 && long.starts_with(short.as_str())
}

fn same_author(a: &Person, b: &Person) -> bool {
    a.login.eq_ignore_ascii_case(&b.login) || matches!((&a.id, &b.id), (Some(x), Some(y)) if x == y)
}

fn is_summary(c: &Comment) -> bool {
    c.kind != CommentKind::Inline
        && c.body.lines().map(str::trim).find(|l| !l.is_empty()) == Some("Automatic review.")
}

fn summary_verdict(body: &str) -> Option<String> {
    body.lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("- **Verdict:**"))
        .map(|v| v.trim().to_string())
}

fn is_lgtm_text(v: &str) -> bool {
    let v = v.trim_start_matches(|c: char| c == '`' || c == '*' || c == '_' || c.is_whitespace());
    v.strip_prefix("LGTM")
        .is_some_and(|rest| !rest.chars().next().is_some_and(|c| c.is_alphanumeric()))
}

/// Unresolved inline threads the reviewer opened that are neither `nit:` nor addressed.
pub fn blocking_threads(
    comments: &[Comment],
    threads: &[Thread],
    reviewer: &Person,
) -> Vec<OpenThread> {
    let mut out = Vec::new();
    for t in threads {
        if t.resolved || t.path.is_none() {
            continue;
        }
        let mine: Vec<&Comment> = t
            .comment_ids
            .iter()
            .filter_map(|id| {
                comments
                    .iter()
                    .find(|c| c.thread_id.as_deref() == Some(t.id.as_str()) && &c.id == id)
            })
            .collect();
        let blocking = match mine
            .iter()
            .find(|c| c.in_reply_to.is_none())
            .or_else(|| mine.first())
        {
            None => true,
            Some(root) => {
                let last = mine.iter().fold(None::<&&Comment>, |best, c| {
                    if best.is_none_or(|b| c.created_at >= b.created_at) {
                        Some(c)
                    } else {
                        best
                    }
                });
                let addressed = last.is_some_and(|l| {
                    same_author(&l.author, reviewer) && l.body.trim().starts_with("Addressed")
                });
                same_author(&root.author, reviewer)
                    && !root.body.trim_start().starts_with("nit:")
                    && !addressed
            }
        };
        if blocking {
            out.push(OpenThread {
                id: t.id.clone(),
                path: t.path.clone(),
            });
        }
    }
    out
}

/// Logins, other than the reviewer, that posted an `Automatic review.` summary.
fn other_summary_authors(comments: &[Comment], reviewer: &Person) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in comments {
        if is_summary(c) && !same_author(&c.author, reviewer) && !out.contains(&c.author.login) {
            out.push(c.author.login.clone());
        }
    }
    out
}

pub fn assess_lgtm(
    comments: &[Comment],
    threads: &[Thread],
    reviewer: &Person,
    head: &str,
    reviewed: &str,
) -> LgtmCheck {
    let mut newest: Option<&Comment> = None;
    for c in comments {
        if is_summary(c) && same_author(&c.author, reviewer) {
            // `>=`: a tie goes to the later comment in the list.
            if newest.is_none_or(|n| c.created_at >= n.created_at) {
                newest = Some(c);
            }
        }
    }
    let verdict_text = newest.and_then(|c| summary_verdict(&c.body));
    let open_threads = blocking_threads(comments, threads, reviewer);
    let verdict = match (newest, &verdict_text) {
        (None, _) => LgtmVerdict::NoReview,
        (Some(_), Some(v)) if is_lgtm_text(v) => {
            if !same_commit(head, reviewed) {
                LgtmVerdict::HeadMoved
            } else if !open_threads.is_empty() {
                LgtmVerdict::OpenThreads
            } else {
                LgtmVerdict::Lgtm
            }
        }
        _ => LgtmVerdict::NotLgtm,
    };
    LgtmCheck {
        verdict,
        head_sha: head.to_string(),
        reviewed_head: reviewed.to_string(),
        reviewer: reviewer.login.clone(),
        summary_id: newest.map(|c| c.id.clone()),
        summary_at: newest.and_then(|c| c.created_at.clone()),
        summary_verdict: verdict_text,
        open_threads,
        summaries_by: Vec::new(),
    }
}

pub fn lgtm(pr: &PrRef, cfg: &Config, reviewed: &str, reviewer: Option<&str>) -> Result<Outcome> {
    let view: PrView = match pr.repo.forge {
        Forge::GitHub => github::view(pr)?,
        Forge::Bitbucket => bitbucket::view(pr, &cfg.bitbucket)?,
    };
    let (comments, threads, truncated): (Vec<Comment>, Vec<Thread>, bool) = match pr.repo.forge {
        Forge::GitHub => github::comments(pr)?,
        Forge::Bitbucket => bitbucket::comments(pr, &cfg.bitbucket)?,
    };
    // `--reviewer`, else the signed-in account. Never a summary author picked from the
    // comments: anyone can post one.
    let reviewer = match reviewer {
        Some(login) => Person {
            login: login.to_string(),
            name: None,
            id: None,
        },
        None => match pr.repo.forge {
            Forge::GitHub => github::whoami(&pr.repo)?,
            Forge::Bitbucket => bitbucket::whoami(&cfg.bitbucket)?,
        },
    };
    let mut check = assess_lgtm(&comments, &threads, &reviewer, &view.head_sha, reviewed);
    if check.verdict == LgtmVerdict::NoReview {
        check.summaries_by = other_summary_authors(&comments, &reviewer);
    }
    // Fail closed: the newest summary or a thread may sit on a page that was not read.
    let cut_short = truncated && check.verdict == LgtmVerdict::Lgtm;
    if cut_short {
        check.verdict = LgtmVerdict::NotLgtm;
    }
    let dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".to_string());
    let mut text = format!(
        "PR: {}\nHead: {}    Reviewed: {}\nReviewer: {}\nSummary: {} ({})\nSummary verdict: {}\n",
        pr.url,
        or_dash(&check.head_sha),
        or_dash(&check.reviewed_head),
        or_dash(&check.reviewer),
        dash(&check.summary_id),
        dash(&check.summary_at),
        dash(&check.summary_verdict),
    );
    text.push_str(&format!("Open threads: {}\n", check.open_threads.len()));
    for t in &check.open_threads {
        text.push_str(&format!(
            "  - {} {}\n",
            t.id,
            t.path.as_deref().unwrap_or("-")
        ));
    }
    match check.verdict {
        LgtmVerdict::Lgtm => {}
        LgtmVerdict::HeadMoved => text.push_str(&format!(
            "Note: the PR head {} is not the reviewed head {}\n",
            check.head_sha, check.reviewed_head
        )),
        LgtmVerdict::OpenThreads => text.push_str(&format!(
            "Note: {} unresolved blocking thread(s) opened by the reviewer\n",
            check.open_threads.len()
        )),
        LgtmVerdict::NotLgtm if cut_short => text
            .push_str("Note: comments or threads truncated; the review state cannot be decided\n"),
        LgtmVerdict::NotLgtm => text.push_str("Note: the reviewer's newest summary is not LGTM\n"),
        LgtmVerdict::NoReview => {
            text.push_str("Note: the reviewer has posted no summary on this PR\n");
            if !check.summaries_by.is_empty() {
                text.push_str(&format!(
                    "Note: summaries by: {}; pass --reviewer <login> to use one\n",
                    check.summaries_by.join(", ")
                ));
            }
        }
    }
    let exit = if check.verdict == LgtmVerdict::Lgtm {
        0
    } else {
        4
    };
    Ok(Outcome::new(
        "ship/pr.lgtm@1",
        check.verdict.word(),
        to_value(&check),
        text,
    )
    .exit(exit))
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() {
        "-"
    } else {
        s
    }
}

pub fn close(pr: &PrRef, cfg: &Config) -> Result<Outcome> {
    let closed = match pr.repo.forge {
        Forge::GitHub => github::close(pr)?,
        Forge::Bitbucket => bitbucket::close(pr, &cfg.bitbucket)?,
    };
    let (verdict, exit) = match closed {
        Closed::Now => ("CLOSED", 0),
        Closed::Already => ("ALREADY_CLOSED", 0),
        Closed::Merged => ("MERGED", 4),
    };
    let mut text = format!("PR: {}\n", pr.url);
    if exit == 4 {
        text.push_str("Note: the PR is merged; it cannot be closed\n");
    }
    Ok(Outcome::new("ship/pr.close@1", verdict, json!({ "url": pr.url }), text).exit(exit))
}

/// Point the PR at another base branch. The forge refuses a merged or
/// closed PR; that refusal passes through.
///
/// # Arguments
/// `pr` is the pull request, `cfg` supplies the Bitbucket argv templates, and
/// `base` is the new base (destination) branch.
///
/// # Returns
/// A `RETARGETED` outcome with the PR url and the new base.
///
/// # Errors
/// `InvalidInput` for an empty or option-like `base`; a forge failure, or an
/// unset `bitbucket.dest_args` (exit 5), passes through.
pub fn retarget(pr: &PrRef, cfg: &Config, base: &str) -> Result<Outcome> {
    check_base(base)?;
    match pr.repo.forge {
        Forge::GitHub => github::retarget(pr, base)?,
        Forge::Bitbucket => bitbucket::retarget(pr, &cfg.bitbucket, base)?,
    }
    let text = format!("PR: {}\nBase: {base}\n", pr.url);
    let payload = json!({ "url": pr.url, "base": base });
    Ok(Outcome::new(
        "ship/pr.retarget@1",
        "RETARGETED",
        payload,
        text,
    ))
}

fn check_base(base: &str) -> Result<()> {
    if !base.is_empty() && !base.starts_with('-') {
        return Ok(());
    }
    Err(invalid(
        format!("--base `{base}` is not a branch name"),
        "pass a plain branch name, e.g. `--base main`",
    ))
}

/// New title and/or description for an open PR, already cleaned.
pub struct EditRequest {
    pub title: Option<String>,
    pub body: Option<String>,
}

pub fn edit(pr: &PrRef, cfg: &Config, request: &EditRequest) -> Result<Outcome> {
    if request.title.is_none() && request.body.is_none() {
        return Err(invalid(
            "nothing to change: pass --title or --body-file",
            "run `ship pr edit URL --title \"New title\"`",
        ));
    }
    if request
        .title
        .as_deref()
        .is_some_and(|t| t.trim().is_empty())
    {
        return Err(invalid(
            "the PR title is empty (after dropping attribution lines)",
            "pass a title with --title",
        ));
    }
    if request.body.as_deref().is_some_and(|b| b.trim().is_empty()) {
        return Err(invalid(
            "the PR description is empty (after dropping attribution lines)",
            "pass the text with --body-file FILE (or `-` for stdin)",
        ));
    }
    match pr.repo.forge {
        Forge::GitHub => github::edit(pr, request)?,
        Forge::Bitbucket => bitbucket::edit(pr, &cfg.bitbucket, request)?,
    }
    let mut fields = Vec::new();
    if request.title.is_some() {
        fields.push("title");
    }
    if request.body.is_some() {
        fields.push("body");
    }
    let text = format!("PR: {}\nFields: {}\n", pr.url, fields.join(", "));
    Ok(Outcome::new(
        "ship/pr.edit@1",
        "UPDATED",
        json!({ "url": pr.url, "fields": fields }),
        text,
    ))
}

pub fn whoami(repo: &RepoRef, cfg: &Config) -> Result<Outcome> {
    let person: Person = match repo.forge {
        Forge::GitHub => github::whoami(repo)?,
        Forge::Bitbucket => bitbucket::whoami(&cfg.bitbucket)?,
    };
    let mut payload = json!({ "forge": repo.forge });
    if let (Value::Object(target), Value::Object(fields)) = (&mut payload, to_value(&person)) {
        target.extend(fields);
    }
    let text = format!(
        "Forge: {}\nLogin: {}\nName: {}\nId: {}\n",
        repo.forge,
        person.login,
        person.name.as_deref().unwrap_or("-"),
        person.id.as_deref().unwrap_or("-")
    );
    Ok(Outcome::new("ship/whoami@1", "OK", payload, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_files_read_status_from_the_headers() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@\n-x\n+y\n\
diff --git a/new.rs b/new.rs\nnew file mode 100644\n\
diff --git a/gone.rs b/gone.rs\ndeleted file mode 100644\n\
diff --git a/old.rs b/moved.rs\nsimilarity index 100%\nrename from old.rs\nrename to moved.rs\n";
        let got: Vec<(String, String)> = diff_files(diff)
            .into_iter()
            .map(|f| (f.path, f.status))
            .collect();
        assert_eq!(
            got,
            vec![
                ("src/a.rs".to_string(), "modified".to_string()),
                ("new.rs".to_string(), "added".to_string()),
                ("gone.rs".to_string(), "deleted".to_string()),
                ("moved.rs".to_string(), "renamed".to_string()),
            ]
        );
        assert!(diff_files("").is_empty());
    }

    /// A log of `n` lines with an error on line `at`.
    fn sample_log(n: usize, at: Option<usize>) -> String {
        let line = |i: usize| match at {
            Some(a) if a == i => format!("ERROR line {i}"),
            _ => format!("line {i}"),
        };
        (1..=n).map(line).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn excerpt_keeps_the_failure_and_the_end() {
        let short = excerpt("a\nb", 5);
        assert_eq!(
            (short.text.as_str(), short.truncated, short.total_lines),
            ("a\nb", false, 2)
        );
        assert!(!excerpt("a\nb", 0).truncated);
        for (n, at, lines, around, shown) in [
            (100, None, 10, None, 10),
            (100, Some(95), 10, None, 10),
            (985, Some(300), 40, Some((295, 325)), 72),
        ] {
            let e = excerpt(&sample_log(n, at), lines);
            assert_eq!(
                (e.around, e.text.lines().count(), e.total_lines),
                (around, shown, n)
            );
        }
        let far = excerpt(&sample_log(985, Some(300)), 40);
        assert!(far.text.contains("ERROR line 300"));
        assert!(far.text.contains("... 620 lines omitted ..."));
        assert!(far.text.ends_with("line 985"));
    }

    #[test]
    fn folded_comments_follow_the_summary() {
        let draft = |path: &str, line, body: &str| InlineDraft {
            path: path.into(),
            line,
            side: Default::default(),
            start_line: None,
            body: body.into(),
        };
        assert_eq!(fold_comments("Sum", &[]), "Sum");
        assert_eq!(
            fold_comments("Sum\n", &[draft("a.rs", 1, "x"), draft("b.rs", 2, "y\nz")]),
            "Sum\n\n- a.rs:1 — x\n- b.rs:2 — y\n  z"
        );
        assert_eq!(fold_comments("", &[draft("a.rs", 1, "x")]), "- a.rs:1 — x");
    }

    fn person(login: &str, id: Option<&str>) -> Person {
        Person {
            login: login.to_string(),
            name: None,
            id: id.map(str::to_string),
        }
    }

    fn summary(id: &str, who: &str, at: &str, verdict: &str, kind: CommentKind) -> Comment {
        Comment {
            id: id.to_string(),
            thread_id: None,
            kind,
            author: person(who, None),
            body: format!("Automatic review.\n\n- **Verdict:** {verdict}\n"),
            created_at: Some(at.to_string()),
            path: None,
            line: None,
            side: None,
            review_state: None,
            resolved: None,
            in_reply_to: None,
        }
    }

    const H1: &str = "aaaaaaaaaaaa1111111111111111111111111111";
    const H2: &str = "bbbbbbbbbbbb2222222222222222222222222222";

    fn check(comments: &[Comment], reviewed: &str) -> LgtmVerdict {
        assess_lgtm(comments, &[], &person("me", None), H1, reviewed).verdict
    }

    #[test]
    fn other_summary_authors_lists_each_other_login_once() {
        let c = [
            summary("1", "me", "2026-01-01", "LGTM", CommentKind::General),
            summary("2", "bot", "2026-01-02", "LGTM", CommentKind::Review),
            summary("3", "bot", "2026-01-03", "LGTM", CommentKind::General),
        ];
        assert_eq!(other_summary_authors(&c, &person("me", None)), ["bot"]);
        assert!(other_summary_authors(&[], &person("me", None)).is_empty());
    }

    #[test]
    fn a_newer_lgtm_by_another_login_does_not_override_the_reviewer() {
        let c = [
            summary(
                "1",
                "me",
                "2026-01-01",
                "CHANGES_REQUESTED",
                CommentKind::General,
            ),
            summary("2", "intruder", "2026-01-02", "LGTM", CommentKind::General),
        ];
        assert_eq!(check(&c, H1), LgtmVerdict::NotLgtm);
    }

    #[test]
    fn lgtm_on_the_current_head() {
        let c = [summary(
            "1",
            "me",
            "2026-01-01",
            "LGTM — a few nits",
            CommentKind::Review,
        )];
        assert_eq!(check(&c, H1), LgtmVerdict::Lgtm);
        assert_eq!(check(&c, "aaaaaaaaaaaa"), LgtmVerdict::Lgtm);
    }

    #[test]
    fn lgtm_on_an_older_head_is_head_moved() {
        let c = [summary(
            "1",
            "me",
            "2026-01-01",
            "LGTM",
            CommentKind::General,
        )];
        assert_eq!(check(&c, H2), LgtmVerdict::HeadMoved);
    }

    #[test]
    fn no_summary_is_no_review() {
        assert_eq!(check(&[], H1), LgtmVerdict::NoReview);
        let c = [summary(
            "1",
            "other",
            "2026-01-01",
            "LGTM",
            CommentKind::General,
        )];
        assert_eq!(check(&c, H1), LgtmVerdict::NoReview);
        let c = [summary(
            "1",
            "me",
            "2026-01-01",
            "LGTM",
            CommentKind::Inline,
        )];
        assert_eq!(check(&c, H1), LgtmVerdict::NoReview);
    }

    #[test]
    fn newer_non_lgtm_summary_wins() {
        let c = [
            summary("1", "me", "2026-01-01", "LGTM", CommentKind::General),
            summary(
                "2",
                "me",
                "2026-01-02",
                "CHANGES_REQUESTED",
                CommentKind::General,
            ),
        ];
        assert_eq!(check(&c, H1), LgtmVerdict::NotLgtm);
        let c = [
            summary("2", "me", "2026-01-02", "NEEDS WORK", CommentKind::General),
            summary("1", "me", "2026-01-01", "LGTM", CommentKind::General),
        ];
        assert_eq!(check(&c, H1), LgtmVerdict::NotLgtm);
        let c = [summary(
            "1",
            "me",
            "2026-01-01",
            "LGTMX",
            CommentKind::General,
        )];
        assert_eq!(check(&c, H1), LgtmVerdict::NotLgtm);
    }

    #[test]
    fn markdown_wrapped_verdicts_count() {
        for (v, want) in [
            ("`LGTM`", LgtmVerdict::Lgtm),
            ("**LGTM** — nits", LgtmVerdict::Lgtm),
            (
                "`LGTM — a few nits inline, nothing blocking.`",
                LgtmVerdict::Lgtm,
            ),
            ("`LGTMX`", LgtmVerdict::NotLgtm),
        ] {
            let c = [summary("1", "me", "2026-01-01", v, CommentKind::General)];
            assert_eq!(check(&c, H1), want, "{v}");
        }
    }

    #[test]
    fn author_matches_by_login_case_or_id() {
        let mut c = summary("1", "ME", "2026-01-01", "LGTM", CommentKind::General);
        assert_eq!(check(&[c.clone()], H1), LgtmVerdict::Lgtm);
        c.author = person("nick", Some("7"));
        let r = person("other", Some("7"));
        assert_eq!(
            assess_lgtm(&[c], &[], &r, H1, H1).verdict,
            LgtmVerdict::Lgtm
        );
    }

    #[test]
    fn same_commit_needs_a_long_enough_prefix() {
        assert!(same_commit(H1, "aaaaaaaaaaaa"));
        assert!(same_commit(" AAAAAAA ", H1));
        assert!(!same_commit(H1, "aaaaaa"));
        assert!(!same_commit(H1, H2));
    }

    fn inline(
        id: &str,
        thread: &str,
        who: &str,
        at: &str,
        body: &str,
        reply: Option<&str>,
    ) -> Comment {
        Comment {
            id: id.to_string(),
            thread_id: Some(thread.to_string()),
            kind: CommentKind::Inline,
            author: person(who, None),
            body: body.to_string(),
            created_at: Some(at.to_string()),
            path: Some("src/a.rs".to_string()),
            line: Some(1),
            side: None,
            review_state: None,
            resolved: None,
            in_reply_to: reply.map(str::to_string),
        }
    }

    fn thread(id: &str, path: Option<&str>, resolved: bool, ids: &[&str]) -> Thread {
        Thread {
            id: id.to_string(),
            path: path.map(str::to_string),
            line: Some(1),
            resolved,
            comment_ids: ids.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn with_threads(reviewed: &str, extra: Vec<Comment>, threads: &[Thread]) -> LgtmCheck {
        let mut c = vec![summary(
            "1",
            "me",
            "2026-01-01",
            "LGTM",
            CommentKind::General,
        )];
        c.extend(extra);
        assess_lgtm(&c, threads, &person("me", None), H1, reviewed)
    }

    #[test]
    fn an_unresolved_reviewer_thread_blocks() {
        let r = with_threads(
            H1,
            vec![inline(
                "10",
                "T1",
                "me",
                "2026-01-02",
                "Drops the error.",
                None,
            )],
            &[thread("T1", Some("src/a.rs"), false, &["10"])],
        );
        assert_eq!(r.verdict, LgtmVerdict::OpenThreads);
        assert_eq!(
            r.open_threads,
            vec![OpenThread {
                id: "T1".into(),
                path: Some("src/a.rs".into())
            }]
        );
    }

    #[test]
    fn nit_other_author_resolved_and_pathless_threads_do_not_block() {
        let cases = [
            (
                inline("10", "T1", "me", "2026-01-02", "nit: rename", None),
                thread("T1", Some("a"), false, &["10"]),
            ),
            (
                inline("10", "T1", "bob", "2026-01-02", "Drops it.", None),
                thread("T1", Some("a"), false, &["10"]),
            ),
            (
                inline("10", "T1", "me", "2026-01-02", "Drops it.", None),
                thread("T1", Some("a"), true, &["10"]),
            ),
            (
                inline("10", "T1", "me", "2026-01-02", "Drops it.", None),
                thread("T1", None, false, &["10"]),
            ),
        ];
        for (c, t) in cases {
            let r = with_threads(H1, vec![c], &[t]);
            assert_eq!(r.verdict, LgtmVerdict::Lgtm);
            assert!(r.open_threads.is_empty());
        }
    }

    #[test]
    fn capitalised_nit_still_blocks() {
        let r = with_threads(
            H1,
            vec![inline("10", "T1", "me", "2026-01-02", "Nit: rename", None)],
            &[thread("T1", Some("a"), false, &["10"])],
        );
        assert_eq!(r.verdict, LgtmVerdict::OpenThreads);
    }

    #[test]
    fn an_addressed_thread_does_not_block() {
        let r = with_threads(
            H1,
            vec![
                inline("10", "T1", "me", "2026-01-02", "Drops it.", None),
                inline(
                    "11",
                    "T1",
                    "me",
                    "2026-01-03",
                    "Addressed, thanks.",
                    Some("10"),
                ),
            ],
            &[thread("T1", Some("a"), false, &["10", "11"])],
        );
        assert_eq!(r.verdict, LgtmVerdict::Lgtm);
    }

    #[test]
    fn the_root_is_found_by_in_reply_to() {
        // The reply comes first in the list; the root is the reviewer's, the reply is bob's.
        let r = with_threads(
            H1,
            vec![
                inline("11", "T1", "bob", "2026-01-03", "Fixed.", Some("10")),
                inline("10", "T1", "me", "2026-01-02", "Drops it.", None),
            ],
            &[thread("T1", Some("a"), false, &["11", "10"])],
        );
        assert_eq!(r.verdict, LgtmVerdict::OpenThreads);
    }

    #[test]
    fn an_id_only_author_match_counts() {
        let mut c = inline("10", "T1", "nick", "2026-01-02", "Drops it.", None);
        c.author = person("nick", Some("7"));
        let all = [
            summary("1", "other", "2026-01-01", "LGTM", CommentKind::General),
            c,
        ];
        let mut s = all[0].clone();
        s.author = person("other", Some("7"));
        let r = assess_lgtm(
            &[s, all[1].clone()],
            &[thread("T1", Some("a"), false, &["10"])],
            &person("other", Some("7")),
            H1,
            H1,
        );
        assert_eq!(r.verdict, LgtmVerdict::OpenThreads);
    }

    #[test]
    fn an_inline_thread_without_comments_blocks() {
        let r = with_threads(H1, vec![], &[thread("T1", Some("a"), false, &[])]);
        assert_eq!(r.verdict, LgtmVerdict::OpenThreads);
    }

    #[test]
    fn open_threads_rank_below_the_other_verdicts_but_are_still_listed() {
        let c = inline("10", "T1", "me", "2026-01-02", "Drops it.", None);
        let t = [thread("T1", Some("a"), false, &["10"])];
        let moved = with_threads(H2, vec![c.clone()], &t);
        assert_eq!(moved.verdict, LgtmVerdict::HeadMoved);
        assert_eq!(moved.open_threads.len(), 1);
        let all = [
            summary("1", "me", "2026-01-01", "NEEDS WORK", CommentKind::General),
            c,
        ];
        let r = assess_lgtm(&all, &t, &person("me", None), H1, H1);
        assert_eq!(r.verdict, LgtmVerdict::NotLgtm);
        assert_eq!(r.open_threads.len(), 1);
    }
}
