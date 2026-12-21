//! Bitbucket Cloud through the Atlassian TWG CLI (`twg`), the user's own
//! login. The commands are templates from the config (see `config.rs`), so a
//! flag that differs in another twg release is a config edit, not a rebuild.

use crate::config::{expand, require, BitbucketConfig};
use crate::exec;
use crate::forge::{PrRef, RepoRef};
use crate::git::Git;
use crate::mergecheck::{self, MergeRead};
use crate::message::contains_attribution;
use crate::model::{
    Check, CheckState, Comment, CommentKind, InlineDraft, ListQuery, ListState, NewComment, Person,
    PrItem, PrView, Side, Thread,
};
use crate::output::{fail, hinted, Kind};
use crate::pr::{Closed, CreateRequest, EditRequest, MergeResult, Method, NotMerged};
use crate::status::{ci_from_checks, Ci, Mergeable, PrState, PrStatus, Review, Verdict};
use crate::twg;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::HashMap;

fn str_at<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value.pointer(pointer).and_then(Value::as_str).unwrap_or("")
}

fn opt_at(value: &Value, pointer: &str) -> Option<String> {
    Some(str_at(value, pointer))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// An id that twg prints as a number or as a string.
fn id_string(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn id_vars(pr: &PrRef) -> [(&'static str, String); 3] {
    [
        ("id", pr.number.to_string()),
        ("workspace", pr.repo.owner.clone()),
        ("repo", pr.repo.repo.clone()),
    ]
}

fn repo_vars(repo: &RepoRef) -> [(&'static str, String); 2] {
    [
        ("workspace", repo.owner.clone()),
        ("repo", repo.repo.clone()),
    ]
}

fn as_refs<'a>(vars: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    vars.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

/// The pull-request object, as twg prints it.
fn read_pr(pr: &PrRef, cfg: &BitbucketConfig, what: &str) -> Result<Value> {
    let vars = id_vars(pr);
    twg::run_json(expand(&cfg.get, &as_refs(&vars))?, what)
}

/// The CI result of a head commit and where it came from.
pub struct CiRead {
    pub checks: Vec<Check>,
    /// False when there is nothing to say about the commit (no pipeline, no
    /// configured source): the CI state is then unknown, not "none".
    pub known: bool,
    pub note: Option<String>,
}

/// The pull request as it stands: PR object, CI result, mergeability.
///
/// # Arguments
/// `pr` is the pull request, `cfg` the twg templates, `optional` the check
/// patterns that never block.
///
/// # Errors
/// Reading the pull request fails; a failed CI or mergeability read is a
/// note in `reasons` instead.
pub fn status(pr: &PrRef, cfg: &BitbucketConfig, optional: &[String]) -> Result<PrStatus> {
    let data = read_pr(pr, cfg, "read the pull request")?;
    let mut status = from_get(pr, &data);
    let (head, head_note) = expand_locally(std::mem::take(&mut status.head_sha));
    status.head_sha = head;
    let note = apply_ci(&mut status, pr, cfg, optional);
    let merge = apply_mergeability(&mut status, pr, cfg);
    status.assess();
    status.reasons.extend(merge);
    status.reasons.extend(note.into_iter().chain(head_note));
    Ok(status)
}

/// Sets the CI result of `status`; the note says why it is not known. A CI
/// read that fails never fails the status: the merge checks of Bitbucket
/// decide, and the reason is in the notes.
fn apply_ci(
    status: &mut PrStatus,
    pr: &PrRef,
    cfg: &BitbucketConfig,
    optional: &[String],
) -> Option<String> {
    match read_ci(pr, cfg, &status.head_branch, &status.head_sha) {
        Ok(ci) if ci.known => {
            status.set_ci(ci_from_checks(&ci.checks, optional));
            None
        }
        Ok(ci) => ci.note,
        Err(err) => Some(ci_failure(&err)),
    }
}

/// The note for a failed CI read, with the cause twg gave.
fn ci_failure(err: &anyhow::Error) -> String {
    format!(
        "could not read the CI result: {}",
        crate::output::command_reason(err)
    )
}

/// Sets `status.mergeable` of an open PR from Bitbucket, else from a local
/// trial merge; returns the reasons to add once the status is assessed. Other
/// states keep `Unknown` and read nothing.
fn apply_mergeability(status: &mut PrStatus, pr: &PrRef, cfg: &BitbucketConfig) -> Vec<String> {
    if status.state != PrState::Open {
        return Vec::new();
    }
    let (api, failure) = match read_mergeability(pr, cfg) {
        Ok(found) => (found.map(api_read), None),
        Err(err) => (None, Some(api_failure(&err))),
    };
    let read = api.unwrap_or_else(|| local_read(status, pr));
    status.mergeable = read.mergeable;
    failure.into_iter().chain(merge_reasons(read)).collect()
}

/// The local trial merge of the PR `status` describes.
fn local_read(status: &PrStatus, pr: &PrRef) -> MergeRead {
    let (head, base) = (&status.head_branch, &status.base_branch);
    mergecheck::local(&pr.repo, head, base, &status.head_sha)
}

/// The note for a failed Bitbucket read, with the cause twg gave.
fn api_failure(err: &anyhow::Error) -> String {
    format!(
        "could not read the mergeability from Bitbucket: {}",
        crate::output::command_reason(err)
    )
}

/// Bitbucket's answer as a `MergeRead` with no note.
fn api_read((mergeable, files): (Mergeable, Vec<String>)) -> MergeRead {
    MergeRead {
        mergeable,
        files,
        note: None,
    }
}

/// The reasons a mergeability read adds: the conflicting files, then where
/// the answer came from or why there is none.
fn merge_reasons(read: MergeRead) -> Vec<String> {
    let files = (read.mergeable == Mergeable::Conflicting && !read.files.is_empty())
        .then(|| format!("conflicting files: {}", read.files.join(", ")));
    files.into_iter().chain(read.note).collect()
}

/// Bitbucket's own answer: the files of `pr` that conflict with its
/// destination.
///
/// # Arguments
/// `pr` is the pull request; `cfg` holds the `mergeability` template.
///
/// # Returns
/// `None` when the template is empty or the reply cannot tell.
///
/// # Errors
/// The template does not expand or the twg call fails.
pub fn read_mergeability(
    pr: &PrRef,
    cfg: &BitbucketConfig,
) -> Result<Option<(Mergeable, Vec<String>)>> {
    if cfg.mergeability.is_empty() {
        return Ok(None);
    }
    let vars = id_vars(pr);
    let argv = expand(&cfg.mergeability, &as_refs(&vars))?;
    let data = twg::run_json(argv, "read the mergeability")?;
    Ok(mergeable_from_api(&data))
}

/// Maps the reply of `twg bitbucket pull-requests conflicts`, a list of
/// `{path, scenario, message}`: an empty list is clean, entries with a path
/// conflict.
///
/// # Arguments
/// `data` is the parsed reply.
///
/// # Returns
/// `None` for any other shape (an object, prose, entries without a path).
pub fn mergeable_from_api(data: &Value) -> Option<(Mergeable, Vec<String>)> {
    let entries = data.as_array()?;
    let mut files: Vec<String> = entries
        .iter()
        .filter_map(|entry| opt_at(entry, "/path"))
        .collect();
    files.sort();
    files.dedup();
    match (entries.is_empty(), files.is_empty()) {
        (true, _) => Some((Mergeable::Yes, files)),
        (false, false) => Some((Mergeable::Conflicting, files)),
        (false, true) => None,
    }
}

/// The CI result of `sha`: commit statuses when `[bitbucket].statuses` is
/// set, otherwise the newest pipeline per trigger on the source branch.
pub fn read_ci(pr: &PrRef, cfg: &BitbucketConfig, branch: &str, sha: &str) -> Result<CiRead> {
    if !cfg.statuses.is_empty() && !sha.is_empty() {
        let mut vars = id_vars(pr).to_vec();
        vars.push(("sha", sha.to_string()));
        let data = twg::run_json(
            expand(&cfg.statuses, &as_refs(&vars))?,
            "read the commit statuses",
        )?;
        return Ok(CiRead {
            checks: checks_from_statuses(&data),
            known: true,
            note: None,
        });
    }
    if cfg.pipelines.is_empty() {
        return Ok(CiRead {
            checks: Vec::new(),
            known: false,
            note: Some("no CI source configured ([bitbucket].pipelines)".to_string()),
        });
    }
    if branch.is_empty() {
        return Ok(CiRead {
            checks: Vec::new(),
            known: false,
            note: Some("the PR reports no source branch to look pipelines up by".to_string()),
        });
    }
    let mut vars = id_vars(pr).to_vec();
    vars.push(("head", branch.to_string()));
    let data = twg::run_json(
        expand(&cfg.pipelines, &as_refs(&vars))?,
        "read the pipelines",
    )?;
    let (pipelines, _) = twg::items(&data);
    let mut checks = checks_from_pipelines(&pr.repo, &pipelines, sha);
    for check in checks.iter_mut() {
        if check.state == CheckState::Pending && waits_for_a_person(pr, cfg, check) {
            check.state = CheckState::Manual;
        }
    }
    if checks.is_empty() {
        return Ok(CiRead {
            checks,
            known: false,
            note: Some(format!("no pipeline found for commit {sha} on {branch}")),
        });
    }
    Ok(CiRead {
        checks,
        known: true,
        note: None,
    })
}

/// Does a pending pipeline wait only for a person — the automatic steps all
/// passed and the next one is manual? Read from its steps through
/// `[bitbucket].pipeline_steps`; any error or an unrecognisable reply is a
/// "no", so the pipeline stays pending and the status never fails here.
fn waits_for_a_person(pr: &PrRef, cfg: &BitbucketConfig, check: &Check) -> bool {
    let Some(run_id) = check.run_id.as_deref() else {
        return false;
    };
    if cfg.pipeline_steps.is_empty() {
        return false;
    }
    let mut vars = id_vars(pr).to_vec();
    vars.push(("run_id", run_id.to_string()));
    let Ok(argv) = expand(&cfg.pipeline_steps, &as_refs(&vars)) else {
        return false;
    };
    match twg::run_json(argv, "read the pipeline steps") {
        Ok(data) => steps_wait_for_a_person(&data),
        Err(err) => {
            eprintln!(
                "note: could not read the pipeline steps: {}",
                crate::output::chain_text(&err)
            );
            false
        }
    }
}

/// The step objects of a pipeline reply, in order, wherever twg nests them:
/// an object typed `pipeline_step`, or one with a `state` and a `trigger`
/// that is not the pipeline itself (which has a `build_number`).
pub fn pipeline_steps(data: &Value) -> Vec<&Value> {
    fn walk<'a>(value: &'a Value, out: &mut Vec<&'a Value>) {
        match value {
            Value::Object(map) => {
                let typed = str_at(value, "/type");
                let step = typed == "pipeline_step"
                    || (map.contains_key("state")
                        && map.contains_key("trigger")
                        && !map.contains_key("build_number")
                        && typed != "pipeline");
                if step {
                    out.push(value);
                } else {
                    map.values().for_each(|inner| walk(inner, out));
                }
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(data, &mut out);
    out
}

/// True when, in step order, nothing runs, nothing failed, and the first
/// step not started is manual (`trigger.type` naming `manual`); the steps
/// after it wait behind it.
pub fn steps_wait_for_a_person(data: &Value) -> bool {
    let mut behind_manual = false;
    for step in pipeline_steps(data) {
        let manual = str_at(step, "/trigger/type")
            .to_ascii_lowercase()
            .contains("manual");
        match str_at(step, "/state/name") {
            "COMPLETED" => match str_at(step, "/state/result/name") {
                "SUCCESSFUL" => {}
                "NOT_RUN" if manual => behind_manual = true,
                "NOT_RUN" => {}
                _ => return false,
            },
            "PENDING" | "PAUSED" | "HALTED" | "" if manual || behind_manual => behind_manual = true,
            _ => return false,
        }
    }
    behind_manual
}

/// A pipeline's state as a check state. A pipeline paused on a manual step
/// (`PAUSED`, or `IN_PROGRESS` in its `PAUSED` stage) waits for a person.
pub fn pipeline_state(pipeline: &Value) -> CheckState {
    if str_at(pipeline, "/state/stage/name") == "PAUSED" {
        return CheckState::Manual;
    }
    match str_at(pipeline, "/state/name") {
        "COMPLETED" => match str_at(pipeline, "/state/result/name") {
            "SUCCESSFUL" => CheckState::Success,
            "STOPPED" => CheckState::Cancelled,
            _ => CheckState::Failure,
        },
        "PAUSED" => CheckState::Manual,
        "PENDING" | "IN_PROGRESS" | "RUNNING" => CheckState::Pending,
        "HALTED" => CheckState::Cancelled,
        _ => CheckState::Failure,
    }
}

/// Both hashes are hex. The pull request's hash is normally expanded to the
/// full hash, but may still be twg's 12-char prefix (the pipeline's is always
/// full), so this matches by prefix both ways.
fn same_commit(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a.starts_with(b) || b.starts_with(a))
}

/// The newest pipeline per trigger (selector) that ran on `head_sha`, newest
/// first, as checks.
pub fn checks_from_pipelines(repo: &RepoRef, pipelines: &[Value], head_sha: &str) -> Vec<Check> {
    let mut newest: HashMap<String, &Value> = HashMap::new();
    for pipeline in pipelines {
        if !same_commit(str_at(pipeline, "/target/commit/hash"), head_sha) {
            continue;
        }
        let key = format!(
            "{}|{}",
            str_at(pipeline, "/target/selector/type"),
            str_at(pipeline, "/target/selector/pattern")
        );
        let build = |p: &Value| p.get("build_number").and_then(Value::as_u64).unwrap_or(0);
        match newest.get(&key) {
            Some(seen) if build(seen) >= build(pipeline) => {}
            _ => {
                newest.insert(key, pipeline);
            }
        }
    }
    let mut chosen: Vec<&Value> = newest.into_values().collect();
    chosen.sort_by_key(|p| std::cmp::Reverse(p.get("build_number").and_then(Value::as_u64)));
    chosen
        .into_iter()
        .map(|p| {
            let build = p.get("build_number").and_then(Value::as_u64);
            let pattern = str_at(p, "/target/selector/pattern");
            let label = if pattern.is_empty() {
                "pipeline"
            } else {
                pattern
            };
            Check {
                name: match build {
                    Some(n) => format!("{label} #{n}"),
                    None => label.to_string(),
                },
                state: pipeline_state(p),
                url: build.map(|n| {
                    format!(
                        "https://{}/{}/pipelines/results/{n}",
                        repo.host,
                        repo.slug()
                    )
                }),
                run_id: build.map(|n| n.to_string()),
            }
        })
        .collect()
}

/// Commit statuses (`SUCCESSFUL | FAILED | INPROGRESS | STOPPED`) as checks.
pub fn checks_from_statuses(data: &Value) -> Vec<Check> {
    let (items, _) = twg::items(data);
    items
        .iter()
        .map(|item| {
            let name = ["/name", "/key"]
                .iter()
                .map(|p| str_at(item, p))
                .find(|s| !s.is_empty())
                .unwrap_or("unnamed")
                .to_string();
            let state = match str_at(item, "/state") {
                "SUCCESSFUL" => CheckState::Success,
                "INPROGRESS" | "PENDING" => CheckState::Pending,
                "STOPPED" => CheckState::Cancelled,
                _ => CheckState::Failure,
            };
            Check {
                name,
                state,
                url: opt_at(item, "/url"),
                run_id: None,
            }
        })
        .collect()
}

/// The checks of a PR's head commit. `known` is false when Bitbucket has
/// nothing to say about it.
pub fn checks(pr: &PrRef, cfg: &BitbucketConfig) -> Result<(String, CiRead)> {
    if cfg.statuses.is_empty() {
        require(&cfg.pipelines, "bitbucket.pipelines")?;
    }
    let data = read_pr(pr, cfg, "read the pull request")?;
    let view = from_get(pr, &data);
    let (head, note) = expand_locally(view.head_sha);
    if let Some(note) = note {
        eprintln!("warning: {note}");
    }
    let ci = read_ci(pr, cfg, &view.head_branch, &head)?;
    Ok((head, ci))
}

/// The failed steps' logs of one pipeline, as text.
pub fn pipeline_log(
    pr: &PrRef,
    cfg: &BitbucketConfig,
    run_id: &str,
    lines: usize,
) -> Result<String> {
    require(&cfg.pipeline_logs, "bitbucket.pipeline_logs")?;
    let mut vars = id_vars(pr).to_vec();
    vars.push(("run_id", run_id.to_string()));
    vars.push(("lines", lines.to_string()));
    let data = twg::run_json(
        expand(&cfg.pipeline_logs, &as_refs(&vars))?,
        "read the pipeline logs",
    )?;
    let mut parts = Vec::new();
    collect_log_text(&data, &mut parts);
    if parts.is_empty() {
        return Ok(serde_json::to_string_pretty(&data).unwrap_or_default());
    }
    Ok(parts.join("\n"))
}

/// Run the failed steps of one pipeline again.
pub fn rerun_pipeline(pr: &PrRef, cfg: &BitbucketConfig, run_id: &str) -> Result<()> {
    require(&cfg.pipeline_rerun, "bitbucket.pipeline_rerun")?;
    let mut vars = id_vars(pr).to_vec();
    vars.push(("run_id", run_id.to_string()));
    twg::run_json_mut(
        expand(&cfg.pipeline_rerun, &as_refs(&vars))?,
        "rerun the failed pipeline steps",
    )?;
    Ok(())
}

/// The log strings in a pipeline reply, whatever the nesting.
fn collect_log_text(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                match (key.as_str(), inner) {
                    ("log" | "logs" | "output" | "text" | "content", Value::String(s)) => {
                        out.push(twg::strip_ansi(s))
                    }
                    ("log" | "logs" | "output" | "text" | "content", Value::Array(lines))
                        if lines.iter().all(Value::is_string) =>
                    {
                        out.push(
                            lines
                                .iter()
                                .filter_map(Value::as_str)
                                .map(twg::strip_ansi)
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                    }
                    _ => collect_log_text(inner, out),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_log_text(item, out)),
        _ => {}
    }
}

fn pr_state(data: &Value) -> PrState {
    match str_at(data, "/state") {
        "MERGED" => PrState::Merged,
        "DECLINED" | "SUPERSEDED" => PrState::Closed,
        _ => PrState::Open,
    }
}

fn person(user: &Value) -> Person {
    let display = str_at(user, "/display_name");
    let nickname = str_at(user, "/nickname");
    let login = if !nickname.is_empty() {
        nickname
    } else if !display.is_empty() {
        display
    } else {
        "unknown"
    };
    Person {
        login: login.to_string(),
        name: Some(display).filter(|s| !s.is_empty()).map(str::to_string),
        id: opt_at(user, "/account_id").or_else(|| opt_at(user, "/uuid")),
    }
}

/// The pull request in the shape `pr view` prints.
pub fn from_view(pr: &PrRef, data: &Value) -> PrView {
    let body = [str_at(data, "/description"), str_at(data, "/summary/raw")]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    PrView {
        forge: pr.repo.forge,
        url: pr.url.clone(),
        number: data.get("id").and_then(Value::as_u64).unwrap_or(pr.number),
        title: str_at(data, "/title").to_string(),
        body,
        state: pr_state(data),
        draft: data.get("draft").and_then(Value::as_bool).unwrap_or(false),
        author: person(data.get("author").unwrap_or(&Value::Null)),
        head_branch: str_at(data, "/source/branch/name").to_string(),
        base_branch: str_at(data, "/destination/branch/name").to_string(),
        head_sha: head_hash(data),
        created_at: opt_at(data, "/created_on"),
        updated_at: opt_at(data, "/updated_on"),
    }
}

pub fn view(pr: &PrRef, cfg: &BitbucketConfig) -> Result<PrView> {
    let data = read_pr(pr, cfg, "read the pull request")?;
    let mut view = from_view(pr, &data);
    let (head, note) = expand_locally(std::mem::take(&mut view.head_sha));
    view.head_sha = head;
    if let Some(note) = note {
        eprintln!("warning: {note}");
    }
    Ok(view)
}

/// 40 lowercase-or-uppercase hex chars.
fn is_full_hash(s: &str) -> bool {
    s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// The full hash in a PR reply that `prefix` abbreviates: the first 40-hex value
/// starting with `prefix` among `/_commits/*/hash`, then `/_statuses/*/commit/hash`.
/// `prefix` already full -> Some(prefix). Empty prefix -> None.
pub(crate) fn full_hash_in(data: &Value, prefix: &str) -> Option<String> {
    if prefix.is_empty() {
        return None;
    }
    if is_full_hash(prefix) {
        return Some(prefix.to_string());
    }
    let find = |list: &str, pointer: &str| -> Option<String> {
        data.get(list)?
            .as_array()?
            .iter()
            .filter_map(|item| item.pointer(pointer).and_then(Value::as_str))
            .find(|h| is_full_hash(h) && h.starts_with(prefix))
            .map(str::to_string)
    };
    find("_commits", "/hash").or_else(|| find("_statuses", "/commit/hash"))
}

/// The head hash of a PR reply, expanded from the reply when it can be.
fn head_hash(data: &Value) -> String {
    let prefix = str_at(data, "/source/commit/hash");
    full_hash_in(data, prefix).unwrap_or_else(|| prefix.to_string())
}

/// `sha` unchanged when full or empty; else expanded with `Git::new(".").resolve_commit(sha)`,
/// accepted only if full and `starts_with(sha)`. Else (sha, Some(note)).
fn expand_locally(sha: String) -> (String, Option<String>) {
    expand_with(sha, "head", |s| Git::new(".").resolve_commit(s))
}

fn expand_with(
    sha: String,
    what: &str,
    resolve: impl Fn(&str) -> Option<String>,
) -> (String, Option<String>) {
    if sha.is_empty() || is_full_hash(&sha) {
        return (sha, None);
    }
    match resolve(&sha) {
        Some(full) if is_full_hash(&full) && full.starts_with(&sha) => (full, None),
        _ => {
            let note = format!(
                "{what} commit {sha} is the 12-char prefix Bitbucket reports; the full hash is in neither the PR reply nor the local repository (fetch the PR branch to resolve it)"
            );
            (sha, Some(note))
        }
    }
}

/// One entry of `pull-requests query`.
pub fn from_item(repo: &RepoRef, data: &Value) -> PrItem {
    let number = data.get("id").and_then(Value::as_u64).unwrap_or(0);
    PrItem {
        url: opt_at(data, "/links/html/href").unwrap_or_else(|| repo.pr_url(number)),
        number,
        title: str_at(data, "/title").to_string(),
        state: pr_state(data),
        draft: data.get("draft").and_then(Value::as_bool).unwrap_or(false),
        head_branch: str_at(data, "/source/branch/name").to_string(),
        base_branch: str_at(data, "/destination/branch/name").to_string(),
        author: person(data.get("author").unwrap_or(&Value::Null)),
    }
}

pub fn list(
    repo: &RepoRef,
    cfg: &BitbucketConfig,
    query: &ListQuery,
) -> Result<(Vec<PrItem>, bool)> {
    require(&cfg.list, "bitbucket.list")?;
    let states: &[&str] = match query.state {
        ListState::Open => &["OPEN"],
        ListState::Merged => &["MERGED"],
        ListState::Closed => &["DECLINED", "SUPERSEDED"],
        ListState::All => &["OPEN", "MERGED", "DECLINED", "SUPERSEDED"],
    };
    let repo_vars = repo_vars(repo);
    let fetch = (query.limit + 1).to_string();
    let mut items: Vec<PrItem> = Vec::new();
    for state in states {
        let mut argv = expand(&cfg.list, &as_refs(&repo_vars))?;
        if !cfg.list_state_args.is_empty() {
            argv.extend(expand(&cfg.list_state_args, &[("state", state)])?);
        }
        if let (Some(head), false) = (&query.head, cfg.list_head_args.is_empty()) {
            argv.extend(expand(&cfg.list_head_args, &[("head", head)])?);
        }
        if let (Some(base), false) = (&query.base, cfg.list_base_args.is_empty()) {
            argv.extend(expand(&cfg.list_base_args, &[("base", base)])?);
        }
        if !cfg.list_limit_args.is_empty() {
            argv.extend(expand(&cfg.list_limit_args, &[("limit", &fetch)])?);
        }
        let data = twg::run_json(argv, "list the pull requests")?;
        let (entries, _) = twg::items(&data);
        items.extend(entries.iter().map(|e| from_item(repo, e)));
    }
    items.sort_by_key(|i| std::cmp::Reverse(i.number));
    let truncated = items.len() > query.limit;
    items.truncate(query.limit);
    Ok((items, truncated))
}

pub fn diff(pr: &PrRef, cfg: &BitbucketConfig) -> Result<String> {
    require(&cfg.diff, "bitbucket.diff")?;
    let vars = id_vars(pr);
    twg::run_text(expand(&cfg.diff, &as_refs(&vars))?, "read the diff")
}

/// Comments and threads of a pull request. A comment's thread is its root: the
/// comment whose `parent` chain ends. Threads are the inline roots and every
/// root that has replies; a root with a `resolution` resolves its thread.
pub fn from_comments(values: &[Value]) -> (Vec<Comment>, Vec<Thread>) {
    let live: Vec<&Value> = values
        .iter()
        .filter(|v| v.get("deleted").and_then(Value::as_bool) != Some(true))
        .collect();
    let by_id: HashMap<String, &Value> = live
        .iter()
        .filter_map(|v| id_string(v.get("id")?).map(|id| (id, *v)))
        .collect();
    let parent_of = |v: &Value| v.pointer("/parent/id").and_then(id_string);
    let root_of = |start: &Value| -> String {
        let mut current = start.get("id").and_then(id_string).unwrap_or_default();
        for _ in 0..100 {
            let next = by_id.get(&current).and_then(|v| parent_of(v));
            match next {
                Some(parent) if by_id.contains_key(&parent) => current = parent,
                _ => break,
            }
        }
        current
    };
    let mut replies: HashMap<String, usize> = HashMap::new();
    for v in &live {
        let root = root_of(v);
        if Some(&root) != v.get("id").and_then(id_string).as_ref() {
            *replies.entry(root).or_default() += 1;
        }
    }
    let is_inline = |v: &Value| v.get("inline").map(|i| !i.is_null()).unwrap_or(false);
    let threaded = |root: &str| {
        by_id
            .get(root)
            .map(|v| is_inline(v) || replies.contains_key(root))
            .unwrap_or(false)
    };

    let mut comments = Vec::new();
    let mut threads: Vec<Thread> = Vec::new();
    for v in &live {
        let Some(id) = v.get("id").and_then(id_string) else {
            continue;
        };
        let root = root_of(v);
        let root_value = by_id.get(&root).copied().unwrap_or(v);
        let in_thread = threaded(&root);
        let resolved = in_thread.then(|| {
            root_value
                .get("resolution")
                .map(|r| !r.is_null())
                .unwrap_or(false)
        });
        let anchor = if is_inline(v) { *v } else { root_value };
        let inline = is_inline(anchor);
        let to = anchor.pointer("/inline/to").and_then(Value::as_u64);
        let from = anchor.pointer("/inline/from").and_then(Value::as_u64);
        comments.push(Comment {
            id: id.clone(),
            thread_id: in_thread.then(|| root.clone()),
            kind: if inline {
                CommentKind::Inline
            } else {
                CommentKind::General
            },
            author: person(v.get("user").unwrap_or(&Value::Null)),
            body: str_at(v, "/content/raw").to_string(),
            created_at: opt_at(v, "/created_on"),
            path: inline.then(|| opt_at(anchor, "/inline/path")).flatten(),
            line: if inline { to.or(from) } else { None },
            side: inline.then(|| {
                if to.is_some() {
                    Side::Right
                } else {
                    Side::Left
                }
            }),
            review_state: None,
            resolved,
            in_reply_to: parent_of(v).filter(|p| by_id.contains_key(p)),
        });
        if in_thread {
            match threads.iter_mut().find(|t| t.id == root) {
                Some(thread) => thread.comment_ids.push(id),
                None => threads.push(Thread {
                    id: root.clone(),
                    path: opt_at(root_value, "/inline/path"),
                    line: root_value
                        .pointer("/inline/to")
                        .and_then(Value::as_u64)
                        .or_else(|| root_value.pointer("/inline/from").and_then(Value::as_u64)),
                    resolved: resolved.unwrap_or(false),
                    comment_ids: vec![id],
                }),
            }
        }
    }
    (comments, threads)
}

/// Every comment of a PR, read to the last page.
pub fn comments(pr: &PrRef, cfg: &BitbucketConfig) -> Result<(Vec<Comment>, Vec<Thread>, bool)> {
    require(&cfg.comments, "bitbucket.comments")?;
    let vars = id_vars(pr);
    let mut argv = expand(&cfg.comments, &as_refs(&vars))?;
    argv.extend(cfg.all_pages_args.iter().cloned());
    let data = twg::run_json(argv, "read the pull request comments")?;
    let (values, truncated) = twg::items(&data);
    let (comments, threads) = from_comments(&values);
    Ok((comments, threads, truncated))
}

/// The id and link of a comment twg just created.
fn posted(data: &Value) -> (Option<String>, Option<String>) {
    (
        data.get("id").and_then(id_string),
        opt_at(data, "/links/html/href"),
    )
}

fn post(
    pr: &PrRef,
    cfg: &BitbucketConfig,
    body: &str,
    inline: Option<(&str, u64)>,
    reply_to: Option<&str>,
) -> Result<(Option<String>, Option<String>)> {
    require(&cfg.comment, "bitbucket.comment")?;
    let mut vars = id_vars(pr).to_vec();
    vars.push(("body", body.to_string()));
    let mut argv = expand(&cfg.comment, &as_refs(&vars))?;
    if let Some((path, line)) = inline {
        require(&cfg.inline_args, "bitbucket.inline_args")?;
        argv.extend(expand(
            &cfg.inline_args,
            &[("path", path), ("line", &line.to_string())],
        )?);
    }
    if let Some(thread) = reply_to {
        require(&cfg.reply_args, "bitbucket.reply_args")?;
        argv.extend(expand(&cfg.reply_args, &[("thread", thread)])?);
    }
    let data = twg::run_json_mut(argv, "post the comment")?;
    Ok(posted(&data))
}

/// Post a general or inline comment. `side` and `start_line` have no twg
/// flag in the default templates; an inline comment lands on `line`.
pub fn comment(
    pr: &PrRef,
    cfg: &BitbucketConfig,
    new: &NewComment,
) -> Result<(Option<String>, Option<String>)> {
    let inline = match (&new.path, new.line) {
        (Some(path), Some(line)) => Some((path.as_str(), line)),
        _ => None,
    };
    post(pr, cfg, &new.body, inline, None)
}

pub fn reply(
    pr: &PrRef,
    cfg: &BitbucketConfig,
    thread: &str,
    body: &str,
) -> Result<(Option<String>, Option<String>)> {
    post(pr, cfg, body, None, Some(thread))
}

/// A review: each inline comment on its own (a failed one is folded into the
/// summary), then the summary, then the approval. Returns the posted comment
/// ids and the comments that had to be folded.
pub fn review(
    pr: &PrRef,
    cfg: &BitbucketConfig,
    body: &str,
    drafts: &[InlineDraft],
    approve: bool,
) -> Result<(Vec<String>, Vec<InlineDraft>)> {
    let mut ids = Vec::new();
    let mut folded = Vec::new();
    for draft in drafts {
        match post(pr, cfg, &draft.body, Some((&draft.path, draft.line)), None) {
            Ok((id, _)) => ids.extend(id),
            Err(err) => {
                eprintln!(
                    "inline comment on {}:{} failed, folded into the summary: {}",
                    draft.path,
                    draft.line,
                    crate::output::chain_text(&err)
                        .lines()
                        .next()
                        .unwrap_or("unknown error")
                );
                folded.push(draft.clone());
            }
        }
    }
    let summary = crate::pr::fold_comments(body, &folded);
    if !summary.trim().is_empty() {
        let (id, _) = post(pr, cfg, &summary, None, None)?;
        ids.extend(id);
    }
    if approve {
        approve_pr(pr, cfg)?;
    }
    Ok((ids, folded))
}

/// Approve; false when the user had approved it already.
pub fn approve_pr(pr: &PrRef, cfg: &BitbucketConfig) -> Result<bool> {
    require(&cfg.approve, "bitbucket.approve")?;
    let vars = id_vars(pr);
    match twg::run_json_mut(
        expand(&cfg.approve, &as_refs(&vars))?,
        "approve the pull request",
    ) {
        Ok(_) => Ok(true),
        Err(err)
            if crate::output::chain_text(&err)
                .to_ascii_lowercase()
                .contains("already approved") =>
        {
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

/// Resolve a comment thread; false when it was resolved already.
pub fn resolve(pr: &PrRef, cfg: &BitbucketConfig, thread: &str) -> Result<bool> {
    require(&cfg.resolve, "bitbucket.resolve")?;
    if let Ok((_, threads, _)) = comments(pr, cfg) {
        match threads.iter().find(|t| t.id == thread) {
            Some(found) if found.resolved => return Ok(false),
            Some(_) => {}
            None => {
                return Err(hinted(
                    fail(
                        Kind::InvalidInput,
                        format!(
                            "pull request {} has no comment thread `{thread}`",
                            pr.number
                        ),
                    ),
                    format!("ship pr comments {}", pr.url),
                ))
            }
        }
    }
    let mut vars = id_vars(pr).to_vec();
    vars.push(("thread", thread.to_string()));
    twg::run_json_mut(expand(&cfg.resolve, &as_refs(&vars))?, "resolve the thread")?;
    Ok(true)
}

pub fn edit(pr: &PrRef, cfg: &BitbucketConfig, request: &EditRequest) -> Result<()> {
    require(&cfg.edit, "bitbucket.edit")?;
    let vars = id_vars(pr);
    let mut argv = expand(&cfg.edit, &as_refs(&vars))?;
    if let Some(title) = &request.title {
        argv.extend(expand(&cfg.title_args, &[("title", title.as_str())])?);
    }
    if let Some(body) = &request.body {
        argv.extend(expand(&cfg.body_args, &[("body", body.as_str())])?);
    }
    twg::run_json_mut(argv, "update the pull request")?;
    Ok(())
}

/// The twg argv that changes the destination branch: `edit` + `dest_args`.
///
/// # Arguments
/// `pr` is the pull request, `cfg` the argv templates, `base` the new destination.
///
/// # Errors
/// Exit 5 when `edit` or `dest_args` is empty in the configuration.
pub fn retarget_argv(pr: &PrRef, cfg: &BitbucketConfig, base: &str) -> Result<Vec<String>> {
    require(&cfg.edit, "bitbucket.edit")?;
    require(&cfg.dest_args, "bitbucket.dest_args")?;
    let vars = id_vars(pr);
    let mut argv = expand(&cfg.edit, &as_refs(&vars))?;
    argv.extend(expand(&cfg.dest_args, &[("base", base)])?);
    Ok(argv)
}

/// Change the destination branch of the PR.
///
/// # Arguments
/// As `retarget_argv`.
///
/// # Errors
/// Those of `retarget_argv`, or `twg` failing (for instance on a merged PR).
pub fn retarget(pr: &PrRef, cfg: &BitbucketConfig, base: &str) -> Result<()> {
    let argv = retarget_argv(pr, cfg, base)?;
    twg::run_json_mut(argv, "change the destination branch")?;
    Ok(())
}

pub fn close(pr: &PrRef, cfg: &BitbucketConfig) -> Result<Closed> {
    require(&cfg.decline, "bitbucket.decline")?;
    let data = read_pr(pr, cfg, "read the pull request")?;
    match pr_state(&data) {
        PrState::Merged => return Ok(Closed::Merged),
        PrState::Closed => return Ok(Closed::Already),
        PrState::Open => {}
    }
    let vars = id_vars(pr);
    twg::run_json_mut(
        expand(&cfg.decline, &as_refs(&vars))?,
        "decline the pull request",
    )?;
    Ok(Closed::Now)
}

pub fn whoami(cfg: &BitbucketConfig) -> Result<Person> {
    require(&cfg.whoami, "bitbucket.whoami")?;
    let data = twg::run_json(cfg.whoami.clone(), "read the signed-in user")?;
    let login = ["/nickname", "/name", "/display_name"]
        .iter()
        .map(|p| str_at(&data, p))
        .find(|s| !s.is_empty())
        .unwrap_or("unknown");
    Ok(Person {
        login: login.to_string(),
        name: ["/name", "/display_name"]
            .iter()
            .map(|p| str_at(&data, p))
            .find(|s| !s.is_empty())
            .map(str::to_string),
        id: opt_at(&data, "/accountId").or_else(|| opt_at(&data, "/account_id")),
    })
}

/// Map the Bitbucket pull-request object (the REST shape twg prints).
pub fn from_get(pr: &PrRef, data: &Value) -> PrStatus {
    let state = pr_state(data);
    let participants = data
        .get("participants")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut review = Review::None;
    for participant in &participants {
        let changes = str_at(participant, "/state") == "changes_requested";
        let approved = participant
            .get("approved")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || str_at(participant, "/state") == "approved";
        if changes {
            review = Review::ChangesRequested;
            break;
        }
        if approved {
            review = Review::Approved;
        }
    }
    let mut status = PrStatus {
        forge: pr.repo.forge,
        url: pr.url.clone(),
        number: data.get("id").and_then(Value::as_u64).unwrap_or(pr.number),
        title: str_at(data, "/title").to_string(),
        state,
        draft: data.get("draft").and_then(Value::as_bool).unwrap_or(false),
        head_branch: str_at(data, "/source/branch/name").to_string(),
        base_branch: str_at(data, "/destination/branch/name").to_string(),
        head_sha: head_hash(data),
        ci: Ci::Unknown,
        ci_failed: Vec::new(),
        ci_pending: Vec::new(),
        ci_manual: Vec::new(),
        ci_optional: Vec::new(),
        review,
        // Set by `status`: this reply says nothing about conflicts.
        mergeable: Mergeable::Unknown,
        merge_state: None,
        verdict: Verdict::Ready,
        reasons: Vec::new(),
    };
    status.assess();
    status
}

/// Which part of the pull request (title, description) carries AI
/// attribution, if any: the text Bitbucket would put in the merge commit.
pub fn attribution_in_pr(data: &Value) -> Option<String> {
    [
        ("title", "/title"),
        ("description", "/description"),
        ("description", "/summary/raw"),
    ]
    .iter()
    .find(|(_, pointer)| contains_attribution(str_at(data, pointer)))
    .map(|(name, _)| name.to_string())
}

/// Whether Bitbucket shows the pull request as merged, asked twice a moment
/// apart. A read that fails proves nothing, so it counts as merged: only a
/// pull request that is readably not merged overrules twg.
fn shown_as_merged(pr: &PrRef, cfg: &BitbucketConfig) -> bool {
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
        match read_pr(pr, cfg, "check that the pull request is merged") {
            Ok(data) if pr_state(&data) != PrState::Merged => {}
            _ => return true,
        }
    }
    false
}

pub fn merge(
    pr: &PrRef,
    cfg: &BitbucketConfig,
    method: Option<Method>,
    delete_branch: bool,
) -> Result<MergeResult> {
    let vars = id_vars(pr);
    if !exec::dry_run() {
        let data = read_pr(pr, cfg, "read the pull request's merge message")?;
        if let Some(part) = attribution_in_pr(&data) {
            bail!("the PR {part} carries AI attribution — fix it before merging");
        }
    }
    let mut argv = expand(&cfg.merge, &as_refs(&vars))?;
    if let Some(method) = method {
        let strategy = cfg.strategies.get(method.as_str()).with_context(|| {
            format!("no bitbucket strategy configured for `{method}` ([bitbucket].strategies)")
        })?;
        argv.extend(expand(&cfg.merge_strategy_args, &[("strategy", strategy)])?);
    }
    if delete_branch {
        argv.extend(cfg.close_source_branch_args.iter().cloned());
    }
    // twg exiting 0 is not proof of a merge (it has printed success for a pull
    // request Bitbucket left open): the reply must say MERGED, or the pull
    // request itself must.
    let reply = match twg::run_json_mut(argv, "merge the pull request") {
        Ok(merged) => Some(merged),
        Err(err) if err.downcast_ref::<twg::BadOutput>().is_some() => {
            eprintln!("note: the merge reply could not be read: {err}");
            None
        }
        Err(err) => return Err(err),
    };
    let said_merged = reply
        .as_ref()
        .is_some_and(|r| str_at(r, "/state") == "MERGED");
    if !exec::dry_run() && !said_merged && !shown_as_merged(pr, cfg) {
        return Err(NotMerged {
            url: pr.url.clone(),
        }
        .into());
    }
    let merge_commit = reply.as_ref().and_then(|merged| {
        opt_at(merged, "/merge_commit/hash").map(|h| {
            let h = full_hash_in(merged, &h).unwrap_or(h);
            let (h, note) = expand_with(h, "merge", |s| Git::new(".").resolve_commit(s));
            if let Some(note) = note {
                eprintln!("warning: {note}");
            }
            h
        })
    });
    Ok(MergeResult {
        url: pr.url.clone(),
        method: method
            .map(|m| m.to_string())
            .unwrap_or_else(|| "repository default".to_string()),
        merge_commit,
    })
}

pub fn create(repo: &RepoRef, cfg: &BitbucketConfig, request: &CreateRequest) -> Result<String> {
    let vars = [
        ("workspace", repo.owner.as_str()),
        ("repo", repo.repo.as_str()),
        ("title", request.title.as_str()),
        ("body", request.body.as_str()),
        ("head", request.head.as_str()),
        ("base", request.base.as_str()),
    ];
    let mut argv = expand(&cfg.create, &vars)?;
    if request.draft {
        if cfg.draft_args.is_empty() {
            bail!(
                "this configuration has no `draft_args` for bitbucket — drop --draft or set them"
            );
        }
        argv.extend(cfg.draft_args.iter().cloned());
    }
    let data = twg::run_json_mut(argv, "create the pull request")?;
    if exec::dry_run() {
        return Ok("(dry run)".to_string());
    }
    if let Some(url) = opt_at(&data, "/links/html/href") {
        return Ok(url);
    }
    if let Some(id) = data.get("id").and_then(Value::as_u64) {
        return Ok(repo.pr_url(id));
    }
    Err(anyhow::anyhow!(
        "twg created the pull request but printed no URL or id: {data}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::Hosts;
    use serde_json::json;

    fn pr() -> PrRef {
        crate::forge::parse_pr_url(
            "https://bitbucket.org/team/app/pull-requests/12",
            &Hosts::default(),
        )
        .unwrap()
    }

    #[test]
    fn retarget_argv_appends_dest_to_edit() {
        let mut cfg = BitbucketConfig::default();
        let argv = retarget_argv(&pr(), &cfg, "main").unwrap();
        assert_eq!(
            argv.join(" "),
            "twg bitbucket pull-requests update --pull-request 12 -w team -r app --output json --output-summary none --dest main"
        );
        cfg.dest_args.clear();
        let err = retarget_argv(&pr(), &cfg, "main").unwrap_err();
        assert_eq!(crate::output::classify(&err).exit_code(), 5);
    }

    #[test]
    fn the_conflicts_reply_maps_to_a_mergeability() {
        let conflict = json!([
            {"path": "b.md", "scenario": "content", "message": "File modified in both source and destination"},
            {"path": "a.md", "scenario": "content", "message": "x"},
            {"path": "a.md", "scenario": "content", "message": "x"},
        ]);
        for (reply, want) in [
            (
                conflict,
                Some((
                    Mergeable::Conflicting,
                    vec!["a.md".to_string(), "b.md".to_string()],
                )),
            ),
            (json!([]), Some((Mergeable::Yes, vec![]))),
            (json!([{"scenario": "content"}]), None),
            (json!({}), None),
            (json!("Merged. Have a nice day."), None),
        ] {
            assert_eq!(mergeable_from_api(&reply), want, "{reply}");
        }
    }

    #[test]
    fn get_maps_to_status() {
        let data = json!({
            "id": 12, "title": "Fix", "state": "OPEN", "draft": false,
            "source": {"branch": {"name": "fix"}, "commit": {"hash": "deadbeef"}},
            "destination": {"branch": {"name": "develop"}},
            "participants": [
                {"role": "REVIEWER", "approved": true, "state": "approved"},
                {"role": "PARTICIPANT", "approved": false, "state": null}
            ]
        });
        let s = from_get(&pr(), &data);
        assert_eq!(s.verdict, Verdict::Ready);
        assert_eq!(s.review, Review::Approved);
        assert_eq!(s.head_branch, "fix");
        assert_eq!(s.base_branch, "develop");
        assert_eq!(s.ci, Ci::Unknown);
        assert_eq!(s.reasons.len(), 2);
    }

    #[test]
    fn changes_requested_and_declined() {
        let changes = json!({"state": "OPEN", "participants": [{"approved": true}, {"state": "changes_requested"}]});
        assert_eq!(from_get(&pr(), &changes).verdict, Verdict::ReviewOpen);
        let declined = json!({"state": "DECLINED"});
        assert_eq!(from_get(&pr(), &declined).verdict, Verdict::Closed);
    }

    #[test]
    fn attribution_in_pr_names_the_dirty_part() {
        let co = "Co-Authored-By: Claude <noreply@anthropic.com>";
        assert_eq!(
            attribution_in_pr(&json!({"title": "t", "description": "d"})),
            None
        );
        assert_eq!(
            attribution_in_pr(&json!({"title": "\u{1F916} t"})),
            Some("title".to_string())
        );
        assert_eq!(
            attribution_in_pr(&json!({"title": "t", "description": format!("d\n{co}")})),
            Some("description".to_string())
        );
        assert_eq!(
            attribution_in_pr(&json!({"title": "t", "summary": {"raw": co}})),
            Some("description".to_string())
        );
    }

    const LIVE_PR: &str = include_str!("../tests/fixtures/live/pr_get.json");
    const LIVE_PIPELINES: &str = include_str!("../tests/fixtures/live/pipelines.json");
    const LIVE_COMMENTS: &str = include_str!("../tests/fixtures/live/pr_comments.json");
    const COMMENTS: &str = include_str!("../tests/fixtures/twg/pr/comments.json");

    fn live(text: &str) -> Value {
        twg::parse_output(text).unwrap()
    }

    #[test]
    fn live_pr_maps_to_a_view() {
        let v = from_view(&pr(), &live(LIVE_PR));
        assert_eq!(v.number, 1057);
        assert_eq!(v.state, PrState::Merged);
        assert_eq!(v.head_branch, "APP-2223-example");
        // The redaction numbered prefixes and full hashes separately, so no
        // `_commits` entry starts with `000000000005`: the prefix stays.
        assert_eq!(v.head_sha, "000000000005");
        assert_eq!(v.author.login, "Person 1");
        assert!(v.created_at.is_some());
    }

    #[test]
    fn live_pipelines_match_the_twelve_char_head_by_prefix() {
        let data = live(LIVE_PIPELINES);
        let (items, _) = twg::items(&data);
        // The redaction numbered the hashes, so the 12-char prefix of the live
        // PR (`000000000005`) is not the prefix of the pipeline's; a real
        // prefix is used here.
        let checks = checks_from_pipelines(&pr().repo, &items, "000000000000");
        // Newest per trigger: three different triggers in the capture.
        let got: Vec<(&str, CheckState)> =
            checks.iter().map(|c| (c.name.as_str(), c.state)).collect();
        assert_eq!(
            got,
            vec![
                ("Example text #10668", CheckState::Success),
                ("Example text #10667", CheckState::Pending),
                ("pipeline #10666", CheckState::Pending)
            ]
        );
        assert_eq!(checks[0].run_id.as_deref(), Some("10668"));
        assert_eq!(
            checks[0].url.as_deref(),
            Some("https://bitbucket.org/team/app/pipelines/results/10668")
        );
        assert!(checks_from_pipelines(&pr().repo, &items, "ffffffffffff").is_empty());
        assert!(checks_from_pipelines(&pr().repo, &items, "").is_empty());
    }

    const FULL_A: &str = "aaaaaaaaaaaa1111111111111111111111111111";
    const FULL_B: &str = "bbbbbbbbbbbb2222222222222222222222222222";

    #[test]
    fn full_hash_in_reads_commits_then_statuses() {
        let commits = json!({"_commits": [{"hash": FULL_B}, {"hash": FULL_A}]});
        assert_eq!(
            full_hash_in(&commits, "aaaaaaaaaaaa").as_deref(),
            Some(FULL_A)
        );
        let statuses = json!({"_commits": [], "_statuses": [{"commit": {"hash": FULL_A}}]});
        assert_eq!(
            full_hash_in(&statuses, "aaaaaaaaaaaa").as_deref(),
            Some(FULL_A)
        );
        assert_eq!(full_hash_in(&commits, "cccccccccccc"), None);
        assert_eq!(full_hash_in(&commits, ""), None);
        assert_eq!(full_hash_in(&json!({}), FULL_A).as_deref(), Some(FULL_A));
        // A short value in the list is not a full hash.
        assert_eq!(
            full_hash_in(
                &json!({"_commits": [{"hash": "aaaaaaaaaaaa"}]}),
                "aaaaaaaaaaaa"
            ),
            None
        );
    }

    #[test]
    fn views_carry_the_full_head_hash() {
        let data = json!({"id": 12, "source": {"commit": {"hash": "aaaaaaaaaaaa"}},
            "_commits": [{"hash": FULL_A}]});
        assert_eq!(from_view(&pr(), &data).head_sha, FULL_A);
        assert_eq!(from_get(&pr(), &data).head_sha, FULL_A);
    }

    #[test]
    fn expand_with_accepts_only_a_full_matching_hash() {
        let (h, n) = expand_with("aaaaaaaaaaaa".into(), "head", |_| Some(FULL_A.into()));
        assert_eq!((h.as_str(), n), (FULL_A, None));
        let (h, n) = expand_with("aaaaaaaaaaaa".into(), "head", |_| Some(FULL_B.into()));
        assert_eq!(h, "aaaaaaaaaaaa");
        assert!(n
            .unwrap()
            .starts_with("head commit aaaaaaaaaaaa is the 12-char prefix"));
        let (h, n) = expand_with("aaaaaaaaaaaa".into(), "merge", |_| None);
        assert_eq!(h, "aaaaaaaaaaaa");
        assert!(n.unwrap().starts_with("merge commit"));
        assert_eq!(
            expand_with(String::new(), "head", |_| None),
            (String::new(), None)
        );
    }

    #[test]
    fn a_full_head_still_matches_the_pipeline_and_so_does_the_prefix() {
        let pipelines = vec![
            json!({"build_number": 1, "target": {"commit": {"hash": FULL_A}}, "state": {"name": "COMPLETED", "result": {"name": "SUCCESSFUL"}}}),
        ];
        assert_eq!(
            checks_from_pipelines(&pr().repo, &pipelines, FULL_A).len(),
            1
        );
        assert_eq!(
            checks_from_pipelines(&pr().repo, &pipelines, "aaaaaaaaaaaa").len(),
            1
        );
        assert!(checks_from_pipelines(&pr().repo, &pipelines, FULL_B).is_empty());
    }

    #[test]
    fn pipeline_states() {
        let state = |name: &str, result: Option<&str>| {
            let mut v = json!({"state": {"name": name}});
            if let Some(r) = result {
                v["state"]["result"] = json!({"name": r});
            }
            pipeline_state(&v)
        };
        assert_eq!(state("PENDING", None), CheckState::Pending);
        assert_eq!(state("IN_PROGRESS", None), CheckState::Pending);
        assert_eq!(state("COMPLETED", Some("SUCCESSFUL")), CheckState::Success);
        assert_eq!(state("COMPLETED", Some("FAILED")), CheckState::Failure);
        assert_eq!(state("COMPLETED", Some("ERROR")), CheckState::Failure);
        assert_eq!(state("COMPLETED", Some("STOPPED")), CheckState::Cancelled);
    }

    #[test]
    fn statuses_become_checks() {
        let data = json!({"values": [
            {"key": "build", "state": "SUCCESSFUL"},
            {"name": "deploy", "state": "INPROGRESS"},
            {"key": "lint", "state": "FAILED"}
        ]});
        let checks = checks_from_statuses(&data);
        let s = ci_from_checks(&checks, &[]);
        assert_eq!(s.ci, Ci::Failed);
        assert_eq!(s.failed, vec!["lint"]);
        assert_eq!(s.pending, vec!["deploy"]);
        assert_eq!(ci_from_checks(&[], &[]).ci, Ci::None);
    }

    #[test]
    fn a_paused_pipeline_waits_for_a_person() {
        let paused = json!({"state": {"name": "IN_PROGRESS", "type": "pipeline_state_in_progress",
            "stage": {"name": "PAUSED", "type": "pipeline_state_in_progress_paused"}}});
        assert_eq!(pipeline_state(&paused), CheckState::Manual);
        assert_eq!(
            pipeline_state(&json!({"state": {"name": "PAUSED"}})),
            CheckState::Manual
        );
        let running = json!({"state": {"name": "IN_PROGRESS", "stage": {"name": "RUNNING"}}});
        assert_eq!(pipeline_state(&running), CheckState::Pending);
    }

    const STEPS_MANUAL: &str = include_str!("../tests/fixtures/twg/pr/pipeline_steps_manual.json");

    #[test]
    fn steps_tell_a_manual_step_from_a_running_one() {
        let data = live(STEPS_MANUAL);
        // The pipeline object itself is not a step.
        assert_eq!(pipeline_steps(&data).len(), 4);
        assert!(steps_wait_for_a_person(&data));

        let step = |state: Value, trigger: &str| json!({"type": "pipeline_step", "state": state, "trigger": {"type": trigger}});
        let ok = json!({"name": "COMPLETED", "result": {"name": "SUCCESSFUL"}});
        let pending = json!({"name": "PENDING"});
        let auto = "pipeline_step_trigger_automatic";
        let manual = "pipeline_step_trigger_manual";
        let steps = |s: Vec<Value>| json!({"steps": s});
        // Still running.
        assert!(!steps_wait_for_a_person(&steps(vec![
            step(ok.clone(), auto),
            step(json!({"name": "IN_PROGRESS"}), auto),
            step(pending.clone(), manual),
        ])));
        // An automatic step not started before any manual one: still queued.
        assert!(!steps_wait_for_a_person(&steps(vec![
            step(pending.clone(), auto),
            step(pending.clone(), manual),
        ])));
        // A failed step: not a manual wait, the pipeline's own state decides.
        assert!(!steps_wait_for_a_person(&steps(vec![
            step(
                json!({"name": "COMPLETED", "result": {"name": "FAILED"}}),
                auto
            ),
            step(pending.clone(), manual),
        ])));
        // No manual step at all.
        assert!(!steps_wait_for_a_person(&steps(vec![step(
            ok.clone(),
            auto
        )])));
        // Unrecognisable reply.
        assert!(!steps_wait_for_a_person(&json!({"message": "x"})));
    }

    #[test]
    fn live_comment_is_a_general_comment() {
        let values = twg::items(&live(LIVE_COMMENTS)).0;
        let (comments, threads) = from_comments(&values);
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].kind, CommentKind::General);
        assert_eq!(comments[0].id, "890600886");
        assert_eq!(comments[0].author.login, "Person 1");
        assert!(threads.is_empty());
    }

    #[test]
    fn replies_join_the_root_thread_and_resolution_is_inherited() {
        let values = twg::items(&live(COMMENTS)).0;
        let (comments, threads) = from_comments(&values);
        // The deleted comment is dropped.
        assert_eq!(comments.len(), 4);
        assert_eq!(comments[2].thread_id.as_deref(), Some("102"));
        assert_eq!(comments[2].in_reply_to.as_deref(), Some("102"));
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].comment_ids, vec!["102", "103"]);
        assert!(!threads[0].resolved);
        assert!(threads[1].resolved);
        assert_eq!(comments[1].line, Some(12));
        assert_eq!(comments[1].side, Some(Side::Right));
    }

    #[test]
    fn a_reply_to_a_general_comment_makes_it_a_thread() {
        let values = vec![
            json!({"id": 1, "content": {"raw": "a"}}),
            json!({"id": 2, "content": {"raw": "b"}, "parent": {"id": 1}}),
        ];
        let (comments, threads) = from_comments(&values);
        assert_eq!(comments[0].kind, CommentKind::General);
        assert_eq!(comments[1].thread_id.as_deref(), Some("1"));
        assert_eq!(threads.len(), 1);
    }

    #[test]
    fn whoami_shape_is_account_id_and_nickname() {
        let id = |v: &Value| {
            v.pointer("/accountId")
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let data = json!({"accountId": "1:2", "nickname": "me", "name": "Me M"});
        assert_eq!(id(&data).as_deref(), Some("1:2"));
    }
}
