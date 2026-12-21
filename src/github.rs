//! GitHub through the `gh` CLI — the user's own login, never a token of ours.

use crate::config::Config;
use crate::exec::{self, Cmd};
use crate::forge::{PrRef, RepoRef};
use crate::message::{contains_attribution, strip_attribution};
use crate::model::{
    Check, CheckState, Comment, CommentKind, InlineDraft, ListQuery, NewComment, Person, PrItem,
    PrView, ReviewRequest, Side, Thread,
};
use crate::output::{chain_text, fail, hinted, Kind};
use crate::pr::{fold_comments, Closed, CreateRequest, EditRequest, MergeResult, Method};
use crate::status::{ci_from_checks, Ci, CiSummary, Mergeable, PrState, PrStatus, Review, Verdict};
use anyhow::{bail, Context, Result};
use regex::Regex;
use serde_json::{json, Value};

const VIEW_FIELDS: &str = "number,title,state,isDraft,mergeable,mergeStateStatus,headRefName,baseRefName,headRefOid,reviewDecision,statusCheckRollup";

/// `OWNER/REPO`, or `HOST/OWNER/REPO` for a GitHub Enterprise host.
fn repo_arg(repo: &RepoRef) -> String {
    if repo.host.eq_ignore_ascii_case("github.com") {
        repo.slug()
    } else {
        format!("{}/{}", repo.host, repo.slug())
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn status(pr: &PrRef, optional: &[String]) -> Result<PrStatus> {
    let out = Cmd::new(["gh", "pr", "view", &pr.url, "--json", VIEW_FIELDS])
        .output()
        .context("could not read the pull request with gh")?;
    let data: Value =
        serde_json::from_str(&out.stdout).context("gh pr view did not return JSON")?;
    Ok(from_view(pr, &data, optional))
}

pub fn from_view(pr: &PrRef, data: &Value, optional: &[String]) -> PrStatus {
    let state = match str_field(data, "state") {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => PrState::Open,
    };
    let mergeable = match str_field(data, "mergeable") {
        "MERGEABLE" => Mergeable::Yes,
        "CONFLICTING" => Mergeable::Conflicting,
        _ => Mergeable::Unknown,
    };
    let review = match str_field(data, "reviewDecision") {
        "APPROVED" => Review::Approved,
        "CHANGES_REQUESTED" => Review::ChangesRequested,
        "REVIEW_REQUIRED" => Review::Required,
        _ => Review::None,
    };
    let rollup = data
        .get("statusCheckRollup")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let summary = summarize_checks(&rollup, optional);
    let merge_state = str_field(data, "mergeStateStatus");
    let mut status = PrStatus {
        forge: pr.repo.forge,
        url: pr.url.clone(),
        number: data
            .get("number")
            .and_then(Value::as_u64)
            .unwrap_or(pr.number),
        title: str_field(data, "title").to_string(),
        state,
        draft: data
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        head_branch: str_field(data, "headRefName").to_string(),
        base_branch: str_field(data, "baseRefName").to_string(),
        head_sha: str_field(data, "headRefOid").to_string(),
        ci: Ci::None,
        ci_failed: Vec::new(),
        ci_pending: Vec::new(),
        ci_manual: Vec::new(),
        ci_optional: Vec::new(),
        review,
        mergeable,
        merge_state: (!merge_state.is_empty()).then(|| merge_state.to_string()),
        verdict: Verdict::Ready,
        reasons: Vec::new(),
    };
    status.set_ci(summary);
    status.assess();
    status
}

/// Fold `statusCheckRollup` (check runs and commit statuses) into one CI
/// state, through the same rules as every other forge.
pub fn summarize_checks(rollup: &[Value], optional: &[String]) -> CiSummary {
    ci_from_checks(&checks_from(rollup), optional)
}

fn allowed_methods(repo: &RepoRef) -> Result<Vec<Method>> {
    let out = Cmd::new([
        "gh",
        "repo",
        "view",
        &repo_arg(repo),
        "--json",
        "mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed",
    ])
    .output()
    .context("could not read the repository's merge settings with gh")?;
    let data: Value =
        serde_json::from_str(&out.stdout).context("gh repo view did not return JSON")?;
    let flag = |key: &str| data.get(key).and_then(Value::as_bool).unwrap_or(false);
    let mut methods = Vec::new();
    if flag("squashMergeAllowed") {
        methods.push(Method::Squash);
    }
    if flag("mergeCommitAllowed") {
        methods.push(Method::Merge);
    }
    if flag("rebaseMergeAllowed") {
        methods.push(Method::Rebase);
    }
    Ok(methods)
}

/// The requested method if the repository allows it, else the first of the
/// configured preference order it allows.
pub fn choose_method(
    requested: Option<Method>,
    allowed: &[Method],
    preference: &[String],
) -> Result<Method> {
    if let Some(method) = requested {
        if allowed.contains(&method) {
            return Ok(method);
        }
        bail!(
            "the repository does not allow `{method}` merges (allowed: {})",
            allowed
                .iter()
                .map(|m| m.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    preference
        .iter()
        .filter_map(|name| Method::parse(name))
        .find(|m| allowed.contains(m))
        .with_context(|| {
            format!(
                "none of the preferred merge methods is allowed here (allowed: {})",
                allowed
                    .iter()
                    .map(|m| m.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

/// What to pass as `--body` so the merge or squash commit carries no AI
/// attribution. `view` is `gh pr view --json number,title,body,commits`.
/// `Ok(None)` keeps the forge default; an `Err` is a refusal.
pub fn merge_body(method: Method, view: &Value) -> Result<Option<String>> {
    let title = str_field(view, "title");
    let body = str_field(view, "body");
    let commits: Vec<String> = view
        .get("commits")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|c| {
                    format!(
                        "{}\n\n{}",
                        str_field(c, "messageHeadline"),
                        str_field(c, "messageBody")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let commits_dirty = commits.iter().any(|m| contains_attribution(m));
    let body_dirty = contains_attribution(body);
    if contains_attribution(title) {
        bail!("PR title carries AI attribution — fix the title before merging");
    }
    if !commits_dirty && !body_dirty {
        return Ok(None);
    }
    let fallback = |body: &str| {
        let (clean, _) = strip_attribution(body);
        if clean.trim().is_empty() {
            title.to_string()
        } else {
            clean
        }
    };
    match method {
        Method::Squash => {
            let (joined, _) = strip_attribution(&commits.join("\n\n"));
            if joined.trim().is_empty() {
                Ok(Some(fallback(body)))
            } else {
                Ok(Some(joined))
            }
        }
        _ if commits_dirty => {
            bail!("a commit on the branch carries AI attribution; `--method squash` drops it")
        }
        Method::Merge => Ok(Some(fallback(body))),
        Method::Rebase => Ok(None),
    }
}

pub fn merge(
    pr: &PrRef,
    cfg: &Config,
    requested: Option<Method>,
    delete_branch: bool,
) -> Result<MergeResult> {
    let method = match (requested, exec::dry_run()) {
        // Under --dry-run with an explicit method there is nothing to look up.
        (Some(method), true) => method,
        _ => choose_method(
            requested,
            &allowed_methods(&pr.repo)?,
            &cfg.github.merge_methods,
        )?,
    };
    let body = if exec::dry_run() {
        None
    } else {
        let out = Cmd::new([
            "gh",
            "pr",
            "view",
            &pr.url,
            "--json",
            "number,title,body,commits",
        ])
        .output()
        .context("could not read the pull request's merge message with gh")?;
        let view: Value =
            serde_json::from_str(&out.stdout).context("gh pr view did not return JSON")?;
        merge_body(method, &view)?
    };
    let flag = format!("--{}", method.as_str());
    let mut argv = vec!["gh", "pr", "merge", &pr.url, &flag];
    if let Some(body) = &body {
        argv.push("--body");
        argv.push(body);
    }
    if delete_branch {
        argv.push("--delete-branch");
    }
    Cmd::new(argv)
        .mutating()
        .output()
        .context("gh pr merge failed")?;
    let merge_commit = if exec::dry_run() {
        None
    } else {
        merge_commit_of(&pr.url)
    };
    Ok(MergeResult {
        url: pr.url.clone(),
        method: method.to_string(),
        merge_commit,
    })
}

pub fn create(repo: &RepoRef, request: &CreateRequest) -> Result<String> {
    let repo_arg = repo_arg(repo);
    let mut argv = vec![
        "gh",
        "pr",
        "create",
        "--repo",
        &repo_arg,
        "--title",
        &request.title,
        "--body",
        &request.body,
        "--base",
        &request.base,
        "--head",
        &request.head,
    ];
    if request.draft {
        argv.push("--draft");
    }
    let out = Cmd::new(argv)
        .mutating()
        .output()
        .context("gh pr create failed")?;
    if exec::dry_run() {
        return Ok("(dry run)".to_string());
    }
    out.stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with("https://"))
        .map(str::to_string)
        .context("gh pr create printed no URL")
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

const PR_FIELDS: &str = "number,title,body,state,isDraft,author,headRefName,baseRefName,headRefOid,createdAt,updatedAt,url";
const ITEM_FIELDS: &str = "number,title,state,isDraft,author,headRefName,baseRefName,url";

fn gh_json(argv: Vec<String>, what: &str) -> Result<Value> {
    let out = Cmd::new(argv)
        .output()
        .with_context(|| format!("could not {what} with gh"))?;
    serde_json::from_str(out.stdout.trim())
        .with_context(|| format!("gh did not return JSON when asked to {what}"))
}

fn pr_view_json(pr: &PrRef, fields: &str, what: &str) -> Result<Value> {
    gh_json(
        vec![
            "gh".into(),
            "pr".into(),
            "view".into(),
            pr.url.clone(),
            "--json".into(),
            fields.into(),
        ],
        what,
    )
}

fn person(author: &Value) -> Person {
    let login = str_field(author, "login");
    Person {
        login: if login.is_empty() { "ghost" } else { login }.to_string(),
        name: Some(str_field(author, "name"))
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        id: Some(str_field(author, "id"))
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    }
}

fn opt(value: &Value, key: &str) -> Option<String> {
    Some(str_field(value, key))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn pr_state(value: &Value) -> PrState {
    match str_field(value, "state") {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => PrState::Open,
    }
}

/// The pull request in the shape `pr view` prints.
pub fn view_from(pr: &PrRef, data: &Value) -> PrView {
    PrView {
        forge: pr.repo.forge,
        url: opt(data, "url").unwrap_or_else(|| pr.url.clone()),
        number: data
            .get("number")
            .and_then(Value::as_u64)
            .unwrap_or(pr.number),
        title: str_field(data, "title").to_string(),
        body: str_field(data, "body").to_string(),
        state: pr_state(data),
        draft: data
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        author: person(data.get("author").unwrap_or(&Value::Null)),
        head_branch: str_field(data, "headRefName").to_string(),
        base_branch: str_field(data, "baseRefName").to_string(),
        head_sha: str_field(data, "headRefOid").to_string(),
        created_at: opt(data, "createdAt"),
        updated_at: opt(data, "updatedAt"),
    }
}

pub fn view(pr: &PrRef) -> Result<PrView> {
    let data = pr_view_json(pr, PR_FIELDS, "read the pull request")?;
    Ok(view_from(pr, &data))
}

pub fn diff(pr: &PrRef) -> Result<String> {
    let out = Cmd::new(["gh", "pr", "diff", &pr.url])
        .output()
        .context("could not read the diff with gh")?;
    Ok(out.stdout)
}

pub fn item_from(data: &Value) -> PrItem {
    PrItem {
        url: str_field(data, "url").to_string(),
        number: data.get("number").and_then(Value::as_u64).unwrap_or(0),
        title: str_field(data, "title").to_string(),
        state: pr_state(data),
        draft: data
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        head_branch: str_field(data, "headRefName").to_string(),
        base_branch: str_field(data, "baseRefName").to_string(),
        author: person(data.get("author").unwrap_or(&Value::Null)),
    }
}

pub fn list(repo: &RepoRef, query: &ListQuery) -> Result<(Vec<PrItem>, bool)> {
    let repo_arg = repo_arg(repo);
    let fetch = (query.limit + 1).to_string();
    let mut argv: Vec<String> = [
        "gh",
        "pr",
        "list",
        "--repo",
        &repo_arg,
        "--state",
        query.state.as_str(),
        "--limit",
        &fetch,
        "--json",
        ITEM_FIELDS,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(head) = &query.head {
        argv.extend(["--head".to_string(), head.clone()]);
    }
    if let Some(base) = &query.base {
        argv.extend(["--base".to_string(), base.clone()]);
    }
    let data = gh_json(argv, "list the pull requests")?;
    let mut items: Vec<PrItem> = data
        .as_array()
        .map(|list| list.iter().map(item_from).collect())
        .unwrap_or_default();
    let truncated = items.len() > query.limit;
    items.truncate(query.limit);
    Ok((items, truncated))
}

fn run_id_of(url: &str) -> Option<String> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"/actions/runs/(\d+)").expect("run id pattern"));
    re.captures(url).map(|c| c[1].to_string())
}

/// `statusCheckRollup` as checks: check runs and commit statuses.
pub fn checks_from(rollup: &[Value]) -> Vec<Check> {
    rollup
        .iter()
        .map(|check| {
            let name = ["name", "context", "workflowName"]
                .iter()
                .map(|k| str_field(check, k))
                .find(|s| !s.is_empty())
                .unwrap_or("unnamed")
                .to_string();
            let url = opt(check, "detailsUrl").or_else(|| opt(check, "targetUrl"));
            let state = match str_field(check, "__typename") {
                "StatusContext" => match str_field(check, "state") {
                    "SUCCESS" => CheckState::Success,
                    "PENDING" | "EXPECTED" => CheckState::Pending,
                    _ => CheckState::Failure,
                },
                // A run waiting for a deployment approval (`WAITING`) or for
                // a person to act (`ACTION_REQUIRED`) waits for a person.
                _ => match str_field(check, "status") {
                    "WAITING" => CheckState::Manual,
                    "COMPLETED" => match str_field(check, "conclusion") {
                        "SUCCESS" | "NEUTRAL" => CheckState::Success,
                        "SKIPPED" => CheckState::Skipped,
                        "CANCELLED" => CheckState::Cancelled,
                        "ACTION_REQUIRED" => CheckState::Manual,
                        _ => CheckState::Failure,
                    },
                    _ => CheckState::Pending,
                },
            };
            Check {
                name,
                state,
                run_id: url.as_deref().and_then(run_id_of),
                url,
            }
        })
        .collect()
}

/// The head commit and its checks.
pub fn checks(pr: &PrRef) -> Result<(String, Vec<Check>)> {
    let data = pr_view_json(pr, "headRefOid,statusCheckRollup", "read the checks")?;
    let rollup = data
        .get("statusCheckRollup")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok((
        str_field(&data, "headRefOid").to_string(),
        checks_from(&rollup),
    ))
}

/// The failed log of one workflow run.
pub fn run_log(pr: &PrRef, run_id: &str) -> Result<String> {
    let repo = repo_arg(&pr.repo);
    let out = Cmd::new(["gh", "run", "view", run_id, "--repo", &repo, "--log-failed"])
        .output()
        .context("could not read the run log with gh (a run still in progress, or a check from an external CI, has no log here)")?;
    Ok(out.stdout)
}

/// The merge commit of a merged pull request; a note, and `None`, when gh cannot say.
fn merge_commit_of(url: &str) -> Option<String> {
    let out = Cmd::new(["gh", "pr", "view", url, "--json", "mergeCommit"]).output();
    let out = out.inspect_err(|e| eprintln!("note: no merge commit: {}", chain_text(e)));
    let value = serde_json::from_str::<Value>(&out.ok()?.stdout).ok()?;
    let oid = value.pointer("/mergeCommit/oid")?.as_str()?;
    Some(oid.to_string())
}

/// Run the failed jobs of one workflow run again.
pub fn rerun_failed(pr: &PrRef, run_id: &str) -> Result<()> {
    let repo = repo_arg(&pr.repo);
    Cmd::new(["gh", "run", "rerun", run_id, "--repo", &repo, "--failed"])
        .mutating()
        .output()
        .context("gh run rerun --failed failed")?;
    Ok(())
}

/// A number from the fragment of a comment URL (`#issuecomment-123`).
fn id_from_url(url: &str, prefix: &str) -> Option<String> {
    url.split_once(&format!("#{prefix}-"))
        .map(|(_, id)| {
            id.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .filter(|id| !id.is_empty())
}

/// General comments and review bodies of `gh pr view --json comments,reviews`.
/// A review with no body and no verdict worth keeping is only the container of
/// its inline comments and is left out.
pub fn conversation_from(data: &Value) -> Vec<Comment> {
    let mut out = Vec::new();
    for c in data
        .get("comments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let id = id_from_url(str_field(c, "url"), "issuecomment")
            .or_else(|| opt(c, "id"))
            .unwrap_or_default();
        out.push(Comment {
            id,
            thread_id: None,
            kind: CommentKind::General,
            author: person(c.get("author").unwrap_or(&Value::Null)),
            body: str_field(c, "body").to_string(),
            created_at: opt(c, "createdAt"),
            path: None,
            line: None,
            side: None,
            review_state: None,
            resolved: None,
            in_reply_to: None,
        });
    }
    for r in data
        .get("reviews")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let state = str_field(r, "state");
        let body = str_field(r, "body");
        if body.trim().is_empty() && !matches!(state, "APPROVED" | "CHANGES_REQUESTED") {
            continue;
        }
        let id = id_from_url(str_field(r, "url"), "pullrequestreview")
            .or_else(|| opt(r, "id"))
            .unwrap_or_default();
        out.push(Comment {
            id,
            thread_id: None,
            kind: CommentKind::Review,
            author: person(r.get("author").unwrap_or(&Value::Null)),
            body: body.to_string(),
            created_at: opt(r, "submittedAt"),
            path: None,
            line: None,
            side: None,
            review_state: Some(state.to_string()),
            resolved: None,
            in_reply_to: None,
        });
    }
    out
}

const THREADS_QUERY: &str = "query($owner:String!,$name:String!,$number:Int!,$cursor:String){repository(owner:$owner,name:$name){pullRequest(number:$number){reviewThreads(first:100,after:$cursor){pageInfo{hasNextPage endCursor} nodes{id isResolved path line originalLine diffSide comments(first:100){pageInfo{hasNextPage} nodes{id databaseId body createdAt author{login} path line originalLine replyTo{databaseId}}}}}}}}";

/// Review threads (GraphQL nodes) as inline comments and threads.
pub fn threads_from(nodes: &[Value]) -> (Vec<Comment>, Vec<Thread>) {
    let mut comments = Vec::new();
    let mut threads = Vec::new();
    for node in nodes {
        let thread_id = str_field(node, "id").to_string();
        let resolved = node
            .get("isResolved")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let line_of = |v: &Value| {
            v.get("line")
                .and_then(Value::as_u64)
                .or_else(|| v.get("originalLine").and_then(Value::as_u64))
        };
        let side_of = |v: &Value| match str_field(v, "diffSide") {
            "LEFT" => Some(Side::Left),
            "RIGHT" => Some(Side::Right),
            _ => None,
        };
        let mut ids = Vec::new();
        for c in node
            .pointer("/comments/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let id = c
                .get("databaseId")
                .and_then(Value::as_u64)
                .map(|n| n.to_string())
                .or_else(|| opt(c, "id"))
                .unwrap_or_default();
            ids.push(id.clone());
            comments.push(Comment {
                id,
                thread_id: Some(thread_id.clone()),
                kind: CommentKind::Inline,
                author: person(c.get("author").unwrap_or(&Value::Null)),
                body: str_field(c, "body").to_string(),
                created_at: opt(c, "createdAt"),
                path: opt(c, "path").or_else(|| opt(node, "path")),
                line: line_of(c).or_else(|| line_of(node)),
                side: side_of(c).or_else(|| side_of(node)),
                review_state: None,
                resolved: Some(resolved),
                in_reply_to: c
                    .pointer("/replyTo/databaseId")
                    .and_then(Value::as_u64)
                    .map(|n| n.to_string()),
            });
        }
        threads.push(Thread {
            id: thread_id,
            path: opt(node, "path"),
            line: line_of(node),
            resolved,
            comment_ids: ids,
        });
    }
    (comments, threads)
}

/// Every comment, review and review thread of a PR, read to the last page.
pub fn comments(pr: &PrRef) -> Result<(Vec<Comment>, Vec<Thread>, bool)> {
    let data = pr_view_json(pr, "comments,reviews", "read the comments")?;
    let mut all = conversation_from(&data);
    let mut nodes: Vec<Value> = Vec::new();
    let mut cursor = Value::Null;
    let mut truncated = false;
    let mut finished = false;
    for _ in 0..50 {
        let reply = graphql(
            &pr.repo,
            THREADS_QUERY,
            json!({
                "owner": pr.repo.owner,
                "name": pr.repo.repo,
                "number": pr.number,
                "cursor": cursor,
            }),
            false,
        )?;
        let threads = reply.pointer("/data/repository/pullRequest/reviewThreads");
        let mut thread_cut = false;
        if let Some(page) = threads
            .and_then(|t| t.get("nodes"))
            .and_then(Value::as_array)
        {
            thread_cut = page.iter().any(|n| {
                n.pointer("/comments/pageInfo/hasNextPage")
                    .and_then(Value::as_bool)
                    == Some(true)
            });
            nodes.extend(page.iter().cloned());
        }
        let more = threads
            .and_then(|t| t.pointer("/pageInfo/hasNextPage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        truncated = truncated || thread_cut;
        if !more {
            finished = true;
            break;
        }
        match threads
            .and_then(|t| t.pointer("/pageInfo/endCursor"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            Some(next) => cursor = Value::String(next.to_string()),
            // More pages exist but there is no cursor to fetch them.
            None => {
                truncated = true;
                finished = true;
                break;
            }
        }
    }
    // The page cap ended the loop with more pages still to read.
    if !finished {
        truncated = true;
    }
    let (inline, threads) = threads_from(&nodes);
    all.extend(inline);
    Ok((all, threads, truncated))
}

pub fn whoami(repo: &RepoRef) -> Result<Person> {
    let data = api(repo, None, "user", None, false)?;
    Ok(Person {
        login: str_field(&data, "login").to_string(),
        name: opt(&data, "name"),
        id: data
            .get("id")
            .and_then(Value::as_u64)
            .map(|n| n.to_string()),
    })
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// `gh api`, with the JSON body on stdin so it never shows up in a process list.
fn api(
    repo: &RepoRef,
    method: Option<&str>,
    path: &str,
    body: Option<&Value>,
    mutating: bool,
) -> Result<Value> {
    let mut argv: Vec<String> = vec!["gh".into(), "api".into()];
    if !repo.host.eq_ignore_ascii_case("github.com") {
        argv.extend(["--hostname".to_string(), repo.host.clone()]);
    }
    if let Some(method) = method {
        argv.extend(["--method".to_string(), method.to_string()]);
    }
    argv.push(path.to_string());
    if body.is_some() {
        argv.extend(["--input".to_string(), "-".to_string()]);
    }
    let cmd = if mutating {
        Cmd::new(argv).mutating()
    } else {
        Cmd::new(argv)
    };
    let stdin = body.map(Value::to_string);
    let out = cmd
        .output_with_stdin(stdin.as_deref())
        .with_context(|| format!("could not call the GitHub API ({path}) with gh"))?;
    if out.stdout.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(out.stdout.trim())
        .with_context(|| format!("gh api {path} did not return JSON"))
}

fn graphql(repo: &RepoRef, query: &str, variables: Value, mutating: bool) -> Result<Value> {
    let body = json!({ "query": query, "variables": variables });
    let reply = api(repo, Some("POST"), "graphql", Some(&body), mutating)?;
    if let Some(errors) = reply.get("errors").and_then(Value::as_array) {
        let text: Vec<&str> = errors
            .iter()
            .filter_map(|e| e.get("message").and_then(Value::as_str))
            .collect();
        bail!("GitHub GraphQL error: {}", text.join("; "));
    }
    Ok(reply)
}

fn pulls_path(pr: &PrRef, tail: &str) -> String {
    format!("repos/{}/pulls/{}/{tail}", pr.repo.slug(), pr.number)
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Left => "LEFT",
        Side::Right => "RIGHT",
    }
}

/// An inline comment as the REST API takes it (without `commit_id`).
pub fn inline_json(
    path: &str,
    line: u64,
    side: Side,
    start_line: Option<u64>,
    body: &str,
) -> Value {
    let mut v = json!({ "path": path, "line": line, "side": side_name(side), "body": body });
    if let Some(start) = start_line.filter(|s| *s < line) {
        v["start_line"] = json!(start);
        v["start_side"] = json!(side_name(side));
    }
    v
}

fn id_of(reply: &Value) -> Option<String> {
    reply
        .get("id")
        .and_then(Value::as_u64)
        .map(|n| n.to_string())
}

/// Post a general comment (through `gh pr comment`) or an inline one.
pub fn comment(pr: &PrRef, new: &NewComment) -> Result<(Option<String>, Option<String>)> {
    if let (Some(path), Some(line)) = (&new.path, new.line) {
        let head = pr_view_json(pr, "headRefOid", "read the head commit")?;
        let mut body = inline_json(path, line, new.side, new.start_line, &new.body);
        body["commit_id"] = json!(str_field(&head, "headRefOid"));
        let reply = api(
            &pr.repo,
            Some("POST"),
            &pulls_path(pr, "comments"),
            Some(&body),
            true,
        )?;
        return Ok((id_of(&reply), opt(&reply, "html_url")));
    }
    let out = Cmd::new(["gh", "pr", "comment", &pr.url, "--body-file", "-"])
        .mutating()
        .output_with_stdin(Some(&new.body))
        .context("gh pr comment failed")?;
    let url = out
        .stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with("https://"))
        .map(str::to_string);
    let id = url.as_deref().and_then(|u| id_from_url(u, "issuecomment"));
    Ok((id, url))
}

/// The request body of a review. With `fold` every inline comment moves into
/// the summary as `- path:line — text`.
pub fn review_json(head_sha: &str, review: &ReviewRequest, fold: bool) -> Value {
    let event = if review.approve { "APPROVE" } else { "COMMENT" };
    let mut body = json!({ "commit_id": head_sha, "event": event });
    if fold {
        body["body"] = json!(fold_comments(&review.body, &review.comments));
    } else {
        body["body"] = json!(review.body);
        body["comments"] = Value::Array(
            review
                .comments
                .iter()
                .map(|c| inline_json(&c.path, c.line, c.side, c.start_line, &c.body))
                .collect(),
        );
    }
    body
}

/// One review with its inline comments. When GitHub answers 422 (a line that
/// is not in the diff), it is sent again with every inline comment folded into
/// the summary; those are returned as the second value.
pub fn review(pr: &PrRef, review: &ReviewRequest) -> Result<(Vec<String>, Vec<InlineDraft>)> {
    let head = pr_view_json(pr, "headRefOid", "read the head commit")?;
    let head = str_field(&head, "headRefOid");
    let path = pulls_path(pr, "reviews");
    let first = api(
        &pr.repo,
        Some("POST"),
        &path,
        Some(&review_json(head, review, false)),
        true,
    );
    match first {
        Ok(reply) => Ok((id_of(&reply).into_iter().collect(), Vec::new())),
        Err(err) if !review.comments.is_empty() && is_unprocessable(&err) => {
            let reply = api(
                &pr.repo,
                Some("POST"),
                &path,
                Some(&review_json(head, review, true)),
                true,
            )
            .map_err(|second| second.context(format!("the review was rejected first: {err:#}")))?;
            Ok((id_of(&reply).into_iter().collect(), review.comments.clone()))
        }
        Err(err) => Err(err),
    }
}

fn is_unprocessable(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<exec::CommandFailed>()
            .is_some_and(|f| f.text().contains("422"))
    })
}

/// Whether the signed-in user's last verdict on the head commit is an approval.
pub fn approved_by(view: &Value, login: &str) -> bool {
    let head = str_field(view, "headRefOid");
    view.get("reviews")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| r.pointer("/author/login").and_then(Value::as_str) == Some(login))
        .filter(|r| r.pointer("/commit/oid").and_then(Value::as_str) == Some(head))
        .rfind(|r| {
            matches!(
                str_field(r, "state"),
                "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"
            )
        })
        .is_some_and(|r| str_field(r, "state") == "APPROVED")
}

/// Approve; false when the user's last review on the head was an approval.
pub fn approve(pr: &PrRef) -> Result<bool> {
    let view = pr_view_json(pr, "headRefOid,reviews", "read the reviews")?;
    let me = whoami(&pr.repo)?;
    if approved_by(&view, &me.login) {
        return Ok(false);
    }
    Cmd::new(["gh", "pr", "review", &pr.url, "--approve"])
        .mutating()
        .output()
        .context("gh pr review --approve failed")?;
    Ok(true)
}

const REPLY_MUTATION: &str = "mutation($thread:ID!,$body:String!){addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$thread,body:$body}){comment{id databaseId url}}}";
const RESOLVE_MUTATION: &str =
    "mutation($thread:ID!){resolveReviewThread(input:{threadId:$thread}){thread{id isResolved}}}";
const THREAD_QUERY: &str =
    "query($thread:ID!){node(id:$thread){... on PullRequestReviewThread{id isResolved}}}";

pub fn reply(pr: &PrRef, thread: &str, body: &str) -> Result<Option<String>> {
    let reply = graphql(
        &pr.repo,
        REPLY_MUTATION,
        json!({ "thread": thread, "body": body }),
        true,
    )?;
    Ok(reply
        .pointer("/data/addPullRequestReviewThreadReply/comment/databaseId")
        .and_then(Value::as_u64)
        .map(|n| n.to_string()))
}

/// Resolve a review thread; false when it was resolved already.
pub fn resolve(pr: &PrRef, thread: &str) -> Result<bool> {
    let state = graphql(&pr.repo, THREAD_QUERY, json!({ "thread": thread }), false)?;
    match state
        .pointer("/data/node/isResolved")
        .and_then(Value::as_bool)
    {
        Some(true) => return Ok(false),
        Some(false) => {}
        None => {
            return Err(hinted(
                fail(
                    Kind::InvalidInput,
                    format!("`{thread}` is not a review thread id of this repository"),
                ),
                format!("ship pr comments {}", pr.url),
            ))
        }
    }
    graphql(
        &pr.repo,
        RESOLVE_MUTATION,
        json!({ "thread": thread }),
        true,
    )?;
    Ok(true)
}

pub fn edit(pr: &PrRef, request: &EditRequest) -> Result<()> {
    let mut argv = vec![
        "gh".to_string(),
        "pr".to_string(),
        "edit".to_string(),
        pr.url.clone(),
    ];
    if let Some(title) = &request.title {
        argv.push("--title".to_string());
        argv.push(title.clone());
    }
    if request.body.is_some() {
        argv.push("--body-file".to_string());
        argv.push("-".to_string());
    }
    Cmd::new(argv)
        .mutating()
        .output_with_stdin(request.body.as_deref())
        .context("gh pr edit failed")?;
    Ok(())
}

/// The argv that points a PR at another base branch (`gh pr edit --base`).
///
/// # Arguments
/// `pr` is the pull request, `base` the new base branch.
pub fn retarget_argv(pr: &PrRef, base: &str) -> Vec<String> {
    ["gh", "pr", "edit", pr.url.as_str(), "--base", base]
        .map(String::from)
        .to_vec()
}

/// Change the base branch of the PR.
///
/// # Arguments
/// As `retarget_argv`.
///
/// # Errors
/// `gh pr edit` failing, for instance on a merged or closed PR.
pub fn retarget(pr: &PrRef, base: &str) -> Result<()> {
    Cmd::new(retarget_argv(pr, base))
        .mutating()
        .output()
        .context("gh pr edit --base failed")?;
    Ok(())
}

pub fn close(pr: &PrRef) -> Result<Closed> {
    let view = pr_view_json(pr, "state", "read the pull request")?;
    match pr_state(&view) {
        PrState::Merged => return Ok(Closed::Merged),
        PrState::Closed => return Ok(Closed::Already),
        PrState::Open => {}
    }
    Cmd::new(["gh", "pr", "close", &pr.url])
        .mutating()
        .output()
        .context("gh pr close failed")?;
    Ok(Closed::Now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::{Forge, Hosts};
    use serde_json::json;

    fn pr() -> PrRef {
        crate::forge::parse_pr_url("https://github.com/acme/widgets/pull/9", &Hosts::default())
            .unwrap()
    }

    #[test]
    fn retarget_argv_is_gh_pr_edit_base() {
        assert_eq!(
            retarget_argv(&pr(), "main"),
            [
                "gh",
                "pr",
                "edit",
                "https://github.com/acme/widgets/pull/9",
                "--base",
                "main"
            ]
        );
    }

    #[test]
    fn view_maps_to_status() {
        let data = json!({
            "number": 9, "title": "Add thing", "state": "OPEN", "isDraft": false,
            "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "headRefName": "feat", "baseRefName": "main", "headRefOid": "abc",
            "reviewDecision": "APPROVED",
            "statusCheckRollup": [
                {"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS"},
                {"__typename": "StatusContext", "context": "ci/lint", "state": "SUCCESS"}
            ]
        });
        let s = from_view(&pr(), &data, &[]);
        assert_eq!(s.verdict, Verdict::Ready);
        assert_eq!(s.ci, Ci::Green);
        assert_eq!(s.review, Review::Approved);
        assert_eq!(s.forge, Forge::GitHub);
    }

    #[test]
    fn failing_and_pending_checks() {
        let rollup = vec![
            json!({"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "FAILURE"}),
            json!({"__typename": "CheckRun", "name": "test", "status": "IN_PROGRESS", "conclusion": null}),
            json!({"__typename": "CheckRun", "name": "lint", "status": "COMPLETED", "conclusion": "SKIPPED"}),
            json!({"__typename": "StatusContext", "context": "deploy", "state": "PENDING"}),
        ];
        let s = summarize_checks(&rollup, &[]);
        assert_eq!(s.ci, Ci::Failed);
        assert_eq!(s.failed, vec!["build"]);
        assert_eq!(s.pending, vec!["test", "deploy"]);

        assert_eq!(summarize_checks(&rollup[1..2], &[]).ci, Ci::Pending);
        assert_eq!(summarize_checks(&[], &[]).ci, Ci::None);
    }

    #[test]
    fn approval_waits_are_manual_not_pending() {
        let rollup = vec![
            json!({"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS"}),
            json!({"__typename": "CheckRun", "name": "deploy-prod", "status": "WAITING", "conclusion": null}),
            json!({"__typename": "CheckRun", "name": "sign-off", "status": "COMPLETED", "conclusion": "ACTION_REQUIRED"}),
        ];
        let states: Vec<CheckState> = checks_from(&rollup).iter().map(|c| c.state).collect();
        assert_eq!(
            states,
            vec![CheckState::Success, CheckState::Manual, CheckState::Manual]
        );
        let s = summarize_checks(&rollup, &[]);
        assert_eq!(s.ci, Ci::Green);
        assert_eq!(s.manual, vec!["deploy-prod", "sign-off"]);
    }

    #[test]
    fn optional_patterns_reach_the_github_status() {
        let data = json!({
            "state": "OPEN", "mergeable": "MERGEABLE", "mergeStateStatus": "UNSTABLE",
            "statusCheckRollup": [
                {"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS"},
                {"__typename": "CheckRun", "name": "perf (optional)", "status": "QUEUED", "conclusion": null}
            ]
        });
        assert_eq!(from_view(&pr(), &data, &[]).verdict, Verdict::CiPending);
        let s = from_view(&pr(), &data, &["perf*".to_string()]);
        assert_eq!(s.verdict, Verdict::Ready);
        assert_eq!(s.ci_optional, vec!["perf (optional)"]);
    }

    #[test]
    fn a_blocked_head_with_a_manual_check_is_not_mergeable() {
        let data = json!({
            "state": "OPEN", "mergeable": "MERGEABLE", "mergeStateStatus": "BLOCKED",
            "statusCheckRollup": [
                {"__typename": "CheckRun", "name": "deploy", "status": "WAITING"}
            ]
        });
        assert_eq!(from_view(&pr(), &data, &[]).verdict, Verdict::NotMergeable);
    }

    #[test]
    fn merged_and_draft() {
        let merged = from_view(&pr(), &json!({"state": "MERGED"}), &[]);
        assert_eq!(merged.verdict, Verdict::Merged);
        let draft = from_view(&pr(), &json!({"state": "OPEN", "isDraft": true}), &[]);
        assert_eq!(draft.verdict, Verdict::NotMergeable);
        let conflict = from_view(
            &pr(),
            &json!({"state": "OPEN", "mergeable": "CONFLICTING"}),
            &[],
        );
        assert_eq!(conflict.verdict, Verdict::Conflict);
    }

    #[test]
    fn method_choice() {
        let pref = vec![
            "squash".to_string(),
            "merge".to_string(),
            "rebase".to_string(),
        ];
        assert_eq!(
            choose_method(None, &[Method::Merge, Method::Rebase], &pref).unwrap(),
            Method::Merge
        );
        assert_eq!(
            choose_method(Some(Method::Rebase), &[Method::Rebase], &pref).unwrap(),
            Method::Rebase
        );
        assert!(choose_method(Some(Method::Squash), &[Method::Merge], &pref).is_err());
        assert!(choose_method(None, &[], &pref).is_err());
    }

    fn view(title: &str, body: &str, commits: &[(&str, &str)]) -> Value {
        json!({
            "title": title, "body": body,
            "commits": commits.iter()
                .map(|(h, b)| json!({"messageHeadline": h, "messageBody": b}))
                .collect::<Vec<_>>()
        })
    }

    const CO: &str = "Co-Authored-By: Claude <noreply@anthropic.com>";

    #[test]
    fn merge_body_keeps_the_default_when_clean() {
        let v = view("t", "body", &[("feat: a", "why")]);
        for m in [Method::Squash, Method::Merge, Method::Rebase] {
            assert_eq!(merge_body(m, &v).unwrap(), None);
        }
    }

    #[test]
    fn merge_body_refuses_a_dirty_title() {
        let v = view("\u{1F916} t", "body", &[("a", "")]);
        assert!(merge_body(Method::Squash, &v).is_err());
    }

    #[test]
    fn merge_body_squash_strips_commit_messages() {
        let v = view("t", "b", &[("feat: a", CO), ("fix: b", "detail")]);
        let got = merge_body(Method::Squash, &v).unwrap().unwrap();
        assert_eq!(got, "feat: a\n\nfix: b\n\ndetail");
        assert!(!contains_attribution(&got));
    }

    #[test]
    fn merge_body_squash_falls_back_to_body_then_title() {
        let v = view("the title", "clean body", &[(CO, "")]);
        assert_eq!(
            merge_body(Method::Squash, &v).unwrap().unwrap(),
            "clean body"
        );
        let v = view("the title", CO, &[(CO, "")]);
        assert_eq!(
            merge_body(Method::Squash, &v).unwrap().unwrap(),
            "the title"
        );
    }

    #[test]
    fn merge_body_merge_and_rebase_refuse_dirty_commits() {
        let v = view("t", "b", &[("feat: a", CO)]);
        assert!(merge_body(Method::Merge, &v).is_err());
        assert!(merge_body(Method::Rebase, &v).is_err());
    }

    #[test]
    fn merge_body_dirty_body_only() {
        let v = view("t", &format!("summary\n\n{CO}"), &[("feat: a", "")]);
        assert_eq!(merge_body(Method::Merge, &v).unwrap().unwrap(), "summary");
        assert_eq!(merge_body(Method::Rebase, &v).unwrap(), None);
        let v = view("t", CO, &[("feat: a", "")]);
        assert_eq!(merge_body(Method::Merge, &v).unwrap().unwrap(), "t");
    }

    #[test]
    fn enterprise_repo_argument() {
        let ghe = RepoRef {
            forge: Forge::GitHub,
            host: "ghe.example.com".into(),
            owner: "o".into(),
            repo: "r".into(),
        };
        assert_eq!(repo_arg(&ghe), "ghe.example.com/o/r");
        assert_eq!(repo_arg(&pr().repo), "acme/widgets");
    }

    const CHECKS: &str = include_str!("../tests/fixtures/gh/pr/checks.json");
    const CONVERSATION: &str = include_str!("../tests/fixtures/gh/pr/conversation.json");
    const THREADS: &str = include_str!("../tests/fixtures/gh/pr/threads.json");
    const VIEW: &str = include_str!("../tests/fixtures/gh/pr/view.json");
    const APPROVED: &str = include_str!("../tests/fixtures/gh/pr/approved.json");

    fn fx(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn view_maps_to_the_shared_view() {
        let v = view_from(&pr(), &fx(VIEW));
        assert_eq!(v.number, 9);
        assert_eq!(v.state, PrState::Open);
        assert_eq!(v.author.login, "alice");
        assert_eq!(v.head_branch, "feat");
        assert_eq!(v.head_sha, "aaaaaaaaaaaa1111111111111111111111111111");
        assert_eq!(v.body, "Body text");
    }

    #[test]
    fn rollup_becomes_checks_with_run_ids() {
        let data = fx(CHECKS);
        let checks = checks_from(data["statusCheckRollup"].as_array().unwrap());
        let got: Vec<(&str, CheckState, Option<&str>)> = checks
            .iter()
            .map(|c| (c.name.as_str(), c.state, c.run_id.as_deref()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("build", CheckState::Success, Some("111")),
                ("test", CheckState::Failure, Some("222")),
                ("lint", CheckState::Pending, Some("333")),
                ("ci/external", CheckState::Success, None),
            ]
        );
        let rollup = [
            json!({"__typename": "CheckRun", "name": "a", "status": "COMPLETED", "conclusion": "SKIPPED"}),
            json!({"__typename": "CheckRun", "name": "b", "status": "COMPLETED", "conclusion": "CANCELLED"}),
        ];
        let states: Vec<CheckState> = checks_from(&rollup).iter().map(|c| c.state).collect();
        assert_eq!(states, vec![CheckState::Skipped, CheckState::Cancelled]);
    }

    #[test]
    fn conversation_keeps_bodies_and_verdict_reviews_only() {
        let comments = conversation_from(&fx(CONVERSATION));
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[0].id, "5001");
        assert_eq!(comments[0].kind, CommentKind::General);
        assert_eq!(comments[1].kind, CommentKind::Review);
        assert_eq!(
            comments[1].review_state.as_deref(),
            Some("CHANGES_REQUESTED")
        );
    }

    #[test]
    fn threads_become_inline_comments_and_threads() {
        let data = fx(THREADS);
        let nodes = data
            .pointer("/data/repository/pullRequest/reviewThreads/nodes")
            .and_then(Value::as_array)
            .unwrap();
        let (comments, threads) = threads_from(nodes);
        assert_eq!(comments.len(), 3);
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].comment_ids, vec!["7001", "7002"]);
        assert!(!threads[0].resolved);
        assert!(threads[1].resolved);
        assert_eq!(comments[1].in_reply_to.as_deref(), Some("7001"));
        assert_eq!(comments[0].side, Some(Side::Right));
        assert_eq!(comments[0].line, Some(12));
        assert_eq!(comments[2].resolved, Some(true));
    }

    #[test]
    fn approval_counts_only_on_the_current_head() {
        let view = fx(APPROVED);
        assert!(approved_by(&view, "me"));
        assert!(!approved_by(&view, "someone"));
        let mut moved = view.clone();
        moved["headRefOid"] = json!("newer");
        assert!(!approved_by(&moved, "me"));
    }

    #[test]
    fn review_body_is_inline_or_folded() {
        let request = ReviewRequest {
            body: "Summary".into(),
            comments: vec![InlineDraft {
                path: "a.rs".into(),
                line: 5,
                side: Side::Left,
                start_line: Some(3),
                body: "why?".into(),
            }],
            approve: false,
        };
        let inline = review_json("abc", &request, false);
        assert_eq!(inline["event"], "COMMENT");
        assert_eq!(inline["commit_id"], "abc");
        assert_eq!(inline["comments"][0]["side"], "LEFT");
        assert_eq!(inline["comments"][0]["start_line"], 3);
        let folded = review_json("abc", &request, true);
        assert!(folded.get("comments").is_none());
        assert_eq!(folded["body"], "Summary\n\n- a.rs:5 — why?");
    }

    #[test]
    fn a_single_line_comment_has_no_start_line() {
        let v = inline_json("a.rs", 5, Side::Right, Some(5), "x");
        assert!(v.get("start_line").is_none());
        assert_eq!(v["side"], "RIGHT");
    }
}
