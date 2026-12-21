//! `ship` — forge-aware commit, push and merge for coding agents.
//!
//! One binary a harness can allow-list once (`Bash(ship:*)`), instead of a
//! prompt for every `git push`, `gh pr merge` and `twg … merge`. GitHub goes
//! through `gh`, Bitbucket through `twg`; which one is decided by the PR link
//! or the origin remote, never guessed.

mod bitbucket;
mod config;
mod confluence;
mod doctor;
mod evidence;
mod exec;
mod forge;
mod gate;
mod git;
mod github;
mod jira;
mod mergecheck;
mod message;
mod model;
mod output;
mod platform;
mod pr;
mod rebase;
mod size;
mod status;
mod twg;
mod worktree;

use anyhow::{bail, Context, Error, Result};
use clap::error::ErrorKind as ClapKind;
use clap::{ArgGroup, Args, Parser, Subcommand};
use config::Config;
use forge::{parse_pr_url, parse_remote_url, Forge, PrRef, RepoRef};
use gate::Gate;
use git::{Git, SyncOutcome};
use model::{
    IssueEdit, ListQuery, ListState, NewComment, NewIssue, NewPage, PageEdit, ReviewRequest, Side,
};
use output::{emit, emit_value, fail, hinted, pushed_word, text_field, Hinted, Kind};
use pr::{CreateOutcome, CreateRequest, Method};
use serde_json::{json, Value};
use status::Verdict;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

/// Forge-aware commands for coding agents: commit, push, pull requests, Jira
/// and Confluence behind one interface.
///
/// GitHub goes through `gh`, Bitbucket through `twg`; the PR link or the
/// origin remote decides which, never a guess. Jira and Confluence go through
/// `twg`. Nothing rewrites history except `ship rebase`, which pushes with
/// `--force-with-lease` only: no amend, no other rebase or force-push. Git
/// hooks run on every commit and push; `--bypass-hooks` on `ship commit` and
/// `ship push` is the only way to pass `--no-verify` (and `HUSKY=0`), never a default. Nothing prompts.
///
/// `pr merge` merges only in the repositories listed under [merge].repos in
/// the config (any, when the list is empty) and only on a READY verdict.
///
/// Exit codes: 0 done · 1 error · 2 usage or invalid input · 3 merge conflict ·
/// 4 not mergeable or refused state (CI, review, draft, branch protection,
/// repository not on [merge].repos, a diff over the size budget: `ship size`) · 5 unsupported forge, operation or missing CLI.
///
/// Output: text mode starts with `STATE: <VERDICT>` and then `Key: value`
/// lines. With `--json` (or SHIP_JSON=1) stdout is one JSON object whose first
/// keys are `schema` (`ship/<group>.<cmd>@1`) and `verdict`. An error under
/// `--json` is `ship/error@1` on stdout: `kind`, `error`, `hint` (the next
/// command to run), `command`, `exit_code`, `stderr`, `stdout` (both clipped
/// like the text output, `null` when empty). A non-TTY stdout does not switch
/// JSON on.
#[derive(Parser)]
#[command(
    name = "ship",
    version,
    about,
    verbatim_doc_comment,
    after_long_help = "Examples:\n  ship pr status https://github.com/acme/widgets/pull/9\n  ship --json pr checks https://bitbucket.org/team/app/pull-requests/12\n  ship jira get APP-1 --comments\n  ship doctor"
)]
struct Cli {
    /// Run as if started in DIR (like `git -C`).
    #[arg(short = 'C', global = true, value_name = "DIR")]
    dir: Option<PathBuf>,
    /// Print JSON instead of the text block (also: SHIP_JSON=1).
    #[arg(
        long,
        global = true,
        env = "SHIP_JSON",
        value_parser = clap::builder::FalseyValueParser::new()
    )]
    json: bool,
    /// Print the mutating commands instead of running them.
    #[arg(long, global = true)]
    dry_run: bool,
    /// Echo every command to stderr.
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Which forge a PR link, or the remote, belongs to.
    #[command(
        after_long_help = "Examples:\n  ship detect https://bitbucket.org/team/app/pull-requests/7\n  ship --json detect --remote upstream"
    )]
    Detect {
        /// A pull-request URL. Without one the remote decides.
        target: Option<String>,
        /// The remote to inspect (default: [push].remote, normally origin).
        #[arg(long)]
        remote: Option<String>,
    },
    /// The remote's default branch, asked of the remote — never a guessed `main`.
    #[command(
        after_long_help = "Examples:\n  ship default-branch\n  ship --json default-branch --remote upstream"
    )]
    DefaultBranch {
        #[arg(long)]
        remote: Option<String>,
    },
    /// Stage the named paths and commit. AI/agent attribution lines are dropped.
    #[command(
        after_long_help = "Examples:\n  ship commit -m \"fix: handle empty input\" src/lib.rs\n  ship commit -F msg.txt --all-tracked"
    )]
    Commit(CommitArgs),
    /// `git push -u <remote> <branch>`, retried on network errors, never forced.
    #[command(
        after_long_help = "Examples:\n  ship push\n  ship push --branch feature --retries 2\n  ship push --budget 1000 --base main"
    )]
    Push(PushArgs),
    /// Merge the base branch into the current branch with a merge commit, then push.
    ///
    /// A conflict is aborted, listed, and exits 3 — the tree is left clean.
    #[command(
        after_long_help = "Examples:\n  ship sync\n  ship sync --base develop --no-push\n  ship sync --base main --budget 1000"
    )]
    Sync(SyncArgs),
    /// Move the current branch onto a new base after its parent was merged, then push with a lease.
    ///
    /// Runs `git rebase --onto <remote>/<onto> <from>`, then `git push
    /// --force-with-lease=<branch>:<sha this clone last saw>`: the only force
    /// push in ship. Verdicts: REBASED (0); UP_TO_DATE (0, nothing to move or
    /// push); CONFLICT (3, rebase aborted, tree left clean); STALE_LEASE (4,
    /// rebased locally, push refused, nothing remote overwritten). Re-running
    /// the same command pushes a branch an earlier run rebased. A dirty tree,
    /// the remote's default branch, `--onto` checked out, or a remote branch with
    /// commits this branch lacks is refused (4); a `--from` that is not an
    /// ancestor of the branch or leaves no commit to move is invalid input (2).
    #[command(
        after_long_help = "Examples:\n  ship rebase --onto main --from $(git rev-parse origin/feature/parent)\n  ship --dry-run rebase --onto main --from 1a2b3c4 --no-push\n  ship rebase --onto main --from 1a2b3c4 --budget 1000 --base main"
    )]
    Rebase(RebaseArgs),
    /// Count the changed lines of this branch against its base; exit 4 over the budget.
    ///
    /// Net `git diff --numstat <remote>/<base>...HEAD`, added plus deleted,
    /// without lockfiles, snapshots and generated files. Read-only.
    #[command(
        after_long_help = "Examples:\n  ship size\n  ship size --base feature/parent --budget 600"
    )]
    Size {
        /// The base branch (default: the remote's default branch).
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        remote: Option<String>,
        /// Changed lines allowed (default: 1000).
        #[arg(long)]
        budget: Option<u64>,
    },
    /// Pull requests: create, view, status, checks, comments, review, merge, close, retarget.
    Pr {
        #[command(subcommand)]
        command: PrCommand,
    },
    /// The authenticated user on the forge of a link (or of the origin remote).
    #[command(
        after_long_help = "Examples:\n  ship whoami\n  ship --json whoami https://github.com/acme/widgets/pull/9"
    )]
    Whoami {
        /// A PR or repository URL. Without one the origin remote decides.
        target: Option<String>,
    },
    /// Jira work items through twg: get, query, transition, comment, create, edit, link.
    Jira {
        #[command(subcommand)]
        command: JiraCommand,
    },
    /// Confluence pages through twg: get, search, create, update, comment.
    Confluence {
        #[command(subcommand)]
        command: ConfluenceCommand,
    },
    /// Agent worktrees under .agent-work/worktrees/: add, list, remove.
    Worktree {
        #[command(subcommand)]
        command: WorktreeCommand,
    },
    /// Read-only checks for experiment records and outgoing text: manifest, scan, step, gate.
    Evidence {
        #[command(subcommand)]
        command: EvidenceCommand,
    },
    /// The configuration file (~/.config/ship/config.toml).
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Check that `ship` runs unprompted here: PATH, gh/twg, the Claude Code
    /// allow rule and auto mode entries, [merge].repos. Read-only, always exits 0.
    #[command(after_long_help = "Examples:\n  ship doctor\n  ship --json doctor")]
    Doctor,
}

#[derive(Args)]
struct CommitArgs {
    /// The message. Repeat for more paragraphs, like git.
    #[arg(short = 'm', long = "message", required_unless_present = "file")]
    message: Vec<String>,
    /// Read the message from a file (`-` for stdin).
    #[arg(short = 'F', long = "file", conflicts_with = "message")]
    file: Option<PathBuf>,
    /// Stage every modified or deleted tracked file (`git add -u`); untracked files still have to be named.
    #[arg(long)]
    all_tracked: bool,
    /// Commit even with nothing staged.
    #[arg(long)]
    allow_empty: bool,
    /// Pass `--no-verify` to git and set `HUSKY=0`, and record the bypass in the commit message. Only for a hook failure the change did not cause.
    #[arg(long)]
    bypass_hooks: bool,
    /// Paths to stage (`git add -- <path>…`). Never `-A`.
    #[arg(value_name = "PATH")]
    paths: Vec<String>,
}

#[derive(Subcommand)]
enum PrCommand {
    /// Open a pull request for the current branch on the remote's forge.
    ///
    /// Verdict CREATED, or EXISTS when an open PR for the same head and base is already there.
    #[command(
        after_long_help = "Examples:\n  ship pr create --title \"feat: add x\" --body-file body.md\n  ship pr create --title \"wip\" --base develop --draft"
    )]
    Create(CreateArgs),
    /// Change the PR's title and/or description; attribution is stripped as in create. Verdict UPDATED.
    #[command(
        after_long_help = "Examples:\n  ship pr edit https://github.com/acme/widgets/pull/9 --title \"fix: handle empty payload\"\n  ship --dry-run pr edit https://bitbucket.org/team/app/pull-requests/12 --title \"feat: x\" --body-file body.md"
    )]
    Edit {
        url: String,
        /// The new title.
        #[arg(long)]
        title: Option<String>,
        /// The new description (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        body_file: Option<PathBuf>,
    },
    /// The PR's CI, review and mergeability, with a verdict. Always exits 0.
    #[command(
        after_long_help = "Examples:\n  ship pr status https://github.com/acme/widgets/pull/9\n  ship pr status https://bitbucket.org/team/app/pull-requests/12 --wait --timeout 1800"
    )]
    Status {
        url: String,
        /// Wait for pending checks to finish first.
        #[arg(long)]
        wait: bool,
        /// Give up waiting after this many seconds.
        #[arg(long, default_value_t = 3600)]
        timeout: u64,
        /// Seconds between polls while waiting.
        #[arg(long, default_value_t = 30)]
        interval: u64,
        /// A check name (`*` glob, case ignored) that never blocks; adds to [ci].optional. Repeatable.
        #[arg(long = "optional-check", value_name = "PATTERN")]
        optional_check: Vec<String>,
    },
    /// Merge the PR once its verdict is READY, in a repository [merge].repos allows.
    /// Exits 3 on a conflict, 4 when not mergeable or not allowed.
    #[command(
        after_long_help = "Examples:\n  ship pr merge https://github.com/acme/widgets/pull/9 --method squash --delete-branch\n  ship pr merge https://bitbucket.org/team/app/pull-requests/12 --wait"
    )]
    Merge {
        url: String,
        /// Merge method; default: the first of [github].merge_methods the repository allows (Bitbucket: the repository default).
        #[arg(long, value_enum)]
        method: Option<Method>,
        /// Delete (GitHub) / close (Bitbucket) the source branch after merging.
        #[arg(long)]
        delete_branch: bool,
        /// Wait for pending checks before deciding.
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value_t = 3600)]
        timeout: u64,
        #[arg(long, default_value_t = 30)]
        interval: u64,
        /// Skip the readiness check and merge unconditionally.
        #[arg(long)]
        no_check: bool,
        /// A check name (`*` glob, case ignored) that never blocks; adds to [ci].optional. Repeatable.
        #[arg(long = "optional-check", value_name = "PATTERN")]
        optional_check: Vec<String>,
    },
    /// One PR: title, description, state, branches, head commit, author.
    #[command(
        after_long_help = "Examples:\n  ship pr view https://github.com/acme/widgets/pull/9\n  ship --json pr view https://bitbucket.org/team/app/pull-requests/12"
    )]
    View { url: String },
    /// The PR's diff and the files it touches.
    #[command(
        after_long_help = "Examples:\n  ship pr diff https://github.com/acme/widgets/pull/9 --name-only\n  ship pr diff https://bitbucket.org/team/app/pull-requests/12 --out /tmp/pr.diff"
    )]
    Diff {
        url: String,
        /// List the files only; leave the diff text out.
        #[arg(long)]
        name_only: bool,
        /// Write the diff to this file instead of printing it.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Pull requests of a repository. Verdict OK, or EMPTY.
    #[command(
        after_long_help = "Examples:\n  ship pr list --state open\n  ship pr list --repo https://github.com/acme/widgets --head feature --base main --limit 5"
    )]
    List {
        /// A repository URL (default: the origin remote).
        #[arg(long, value_name = "URL")]
        repo: Option<String>,
        /// Only PRs from this source branch.
        #[arg(long)]
        head: Option<String>,
        /// Only PRs into this branch.
        #[arg(long)]
        base: Option<String>,
        #[arg(long, value_enum, default_value_t = ListState::Open)]
        state: ListState,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// CI checks of the head commit. Verdict GREEN, FAILED, PENDING, NONE or UNKNOWN; always exits 0.
    #[command(
        after_long_help = "Examples:\n  ship pr checks https://github.com/acme/widgets/pull/9\n  ship --json pr checks https://bitbucket.org/team/app/pull-requests/12"
    )]
    Checks {
        url: String,
        /// A check name (`*` glob, case ignored) that never blocks; adds to [ci].optional. Repeatable.
        #[arg(long = "optional-check", value_name = "PATTERN")]
        optional_check: Vec<String>,
    },
    /// The failed checks' logs: the lines around the first failure plus the tail. Verdict OK, or NONE when nothing failed.
    #[command(
        after_long_help = "Examples:\n  ship pr logs https://github.com/acme/widgets/pull/9\n  ship pr logs https://github.com/acme/widgets/pull/9 --check build --lines 80"
    )]
    Logs {
        url: String,
        /// Only the check with this name (or part of it), or this run id.
        #[arg(long, value_name = "NAME")]
        check: Option<String>,
        /// Lines kept from the end of each log; the lines around the first failure come on top.
        #[arg(long, default_value_t = 200)]
        lines: usize,
    },
    /// Run the failed checks of the head commit again. Verdict RERUN, NONE when nothing failed, or NOT_RERUN. Always exits 0.
    #[command(
        after_long_help = "Examples:\n  ship pr rerun https://github.com/acme/widgets/pull/9\n  ship --json pr rerun https://bitbucket.org/team/app/pull-requests/12"
    )]
    Rerun { url: String },
    /// Every comment and review thread of the PR, read to the last page; with --open, without the resolved threads. Verdict OK, or EMPTY.
    #[command(
        after_long_help = "Examples:\n  ship pr comments https://github.com/acme/widgets/pull/9\n  ship --json pr comments https://bitbucket.org/team/app/pull-requests/12 --open"
    )]
    Comments {
        url: String,
        /// Leave out the resolved threads and their comments; `hidden` counts what was left out.
        #[arg(long)]
        open: bool,
    },
    /// Whether the reviewer's newest summary is LGTM on the current head. Verdict LGTM (exit 0), HEAD_MOVED, OPEN_THREADS, NOT_LGTM or NO_REVIEW (exit 4).
    #[command(
        after_long_help = "Examples:\n  ship pr lgtm https://github.com/acme/widgets/pull/9 --head 1a2b3c4\n  ship --json pr lgtm https://bitbucket.org/team/app/pull-requests/12 --head 1a2b3c4d5e6f"
    )]
    Lgtm {
        url: String,
        /// The head the caller saw LGTM on.
        #[arg(long, value_name = "SHA")]
        head: String,
        /// Whose summaries count (default: the signed-in user).
        #[arg(long, value_name = "LOGIN")]
        reviewer: Option<String>,
    },
    /// Post one comment, general or inline. Verdict POSTED.
    #[command(
        after_long_help = "Examples:\n  ship pr comment https://github.com/acme/widgets/pull/9 --body-file note.md\n  ship pr comment https://github.com/acme/widgets/pull/9 --body-file - --path src/lib.rs --line 12"
    )]
    Comment {
        url: String,
        /// The comment text (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
        /// Make it an inline comment on this file (needs --line).
        #[arg(long, requires = "line")]
        path: Option<String>,
        /// The line of an inline comment (the end of a range).
        #[arg(long, requires = "path")]
        line: Option<u64>,
        /// The side of the diff the line is on.
        #[arg(long, value_enum, default_value_t = Side::Right)]
        side: Side,
        /// The first line of a multi-line inline comment.
        #[arg(long, requires = "line")]
        start_line: Option<u64>,
    },
    /// A review: a summary and inline comments in one go, optionally approving. Verdict POSTED, or APPROVED.
    ///
    /// COMMENTS_FILE is a JSON array of {"path", "line", "side"?, "start_line"?, "body"}. A
    /// comment the forge refuses to anchor is folded into the summary and listed under `folded`.
    #[command(
        after_long_help = "Examples:\n  ship pr review https://github.com/acme/widgets/pull/9 --body-file summary.md --comments-file inline.json\n  ship pr review https://bitbucket.org/team/app/pull-requests/12 --body-file summary.md --approve"
    )]
    Review {
        url: String,
        /// The summary text (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
        /// A JSON file with the inline comments.
        #[arg(long, value_name = "FILE")]
        comments_file: Option<PathBuf>,
        /// Approve the PR as part of the review.
        #[arg(long)]
        approve: bool,
    },
    /// Approve the PR. Verdict APPROVED, or ALREADY_APPROVED.
    #[command(
        after_long_help = "Examples:\n  ship pr approve https://github.com/acme/widgets/pull/9\n  ship --json pr approve https://bitbucket.org/team/app/pull-requests/12"
    )]
    Approve { url: String },
    /// Reply in a review thread. Verdict POSTED.
    #[command(
        after_long_help = "Examples:\n  ship pr reply https://github.com/acme/widgets/pull/9 --thread PRRT_abc --body-file reply.md\n  ship pr reply https://bitbucket.org/team/app/pull-requests/12 --thread 890600886 --body-file reply.md"
    )]
    Reply {
        url: String,
        /// The thread id from `ship pr comments`.
        #[arg(long)]
        thread: String,
        /// The reply text (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
    },
    /// Resolve a review thread. Verdict RESOLVED, or ALREADY_RESOLVED.
    #[command(
        after_long_help = "Examples:\n  ship pr resolve https://github.com/acme/widgets/pull/9 --thread PRRT_abc\n  ship pr resolve https://bitbucket.org/team/app/pull-requests/12 --thread 890600886"
    )]
    Resolve {
        url: String,
        /// The thread id from `ship pr comments`.
        #[arg(long)]
        thread: String,
    },
    /// Close (GitHub) or decline (Bitbucket) the PR without merging. Verdict CLOSED, or ALREADY_CLOSED; a merged PR is MERGED, exit 4.
    #[command(
        after_long_help = "Examples:\n  ship pr close https://github.com/acme/widgets/pull/9\n  ship --dry-run pr close https://bitbucket.org/team/app/pull-requests/12"
    )]
    Close { url: String },
    /// Change the PR's base (GitHub) or destination (Bitbucket) branch. Verdict RETARGETED.
    #[command(
        after_long_help = "Examples:\n  ship pr retarget https://github.com/acme/widgets/pull/9 --base main\n  ship --dry-run pr retarget https://bitbucket.org/team/app/pull-requests/12 --base main"
    )]
    Retarget {
        url: String,
        /// The new base branch.
        #[arg(long)]
        base: String,
    },
}

/// Run `ship rebase`: the remote defaults to the configured push remote.
fn rebase_command(git: &Git, cfg: &Config, args: RebaseArgs, json: bool) -> Result<u8> {
    let remote = args.remote.unwrap_or_else(|| cfg.push.remote.clone());
    let request = rebase::Request {
        onto: args.onto,
        from: args.from,
        remote,
        push: !args.no_push,
        base: args.base,
        budget: args.gate,
    };
    run_outcome(rebase::run(git, &request), json)
}

/// Arguments of `ship sync`.
#[derive(Args)]
struct SyncArgs {
    /// The base branch (default: the remote's default branch); also the size gate's base.
    #[arg(long)]
    base: Option<String>,
    #[arg(long)]
    remote: Option<String>,
    /// Merge only; do not push the result.
    #[arg(long)]
    no_push: bool,
    #[command(flatten)]
    gate: gate::BudgetArgs,
}

/// Arguments of `ship rebase`.
#[derive(Args)]
struct RebaseArgs {
    /// The new base branch on the remote (usually the default branch).
    #[arg(long)]
    onto: String,
    /// The old parent branch tip (or merge base): the commits after it are replayed.
    #[arg(long)]
    from: String,
    /// The remote that holds the new base (default: the configured push remote).
    #[arg(long)]
    remote: Option<String>,
    /// Rebase only; do not push the result.
    #[arg(long)]
    no_push: bool,
    /// Base the size gate measures against (only with --budget).
    #[arg(long)]
    base: Option<String>,
    #[command(flatten)]
    gate: gate::BudgetArgs,
}

#[derive(Subcommand)]
enum JiraCommand {
    /// One work item. KEY may be a browse URL.
    #[command(
        after_long_help = "Examples:\n  ship jira get APP-1\n  ship --json jira get https://team.atlassian.net/browse/APP-1 --comments"
    )]
    Get {
        key: String,
        /// Include the comments.
        #[arg(long)]
        comments: bool,
    },
    /// Work items matching a JQL query. Verdict OK, or EMPTY.
    #[command(
        after_long_help = "Examples:\n  ship jira query --jql \"project = APP AND status = 'In Review'\"\n  ship --json jira query --jql \"assignee = currentUser()\" --limit 10"
    )]
    Query {
        #[arg(long, value_name = "JQL")]
        jql: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// The transitions a work item can take now.
    #[command(
        after_long_help = "Examples:\n  ship jira transitions APP-1\n  ship --json jira transitions APP-1"
    )]
    Transitions { key: String },
    /// Move a work item to a status, by name. Verdict TRANSITIONED, or UNCHANGED when it is there already.
    #[command(
        after_long_help = "Examples:\n  ship jira transition APP-1 --to \"In Review\"\n  ship --dry-run jira transition APP-1 --to Done"
    )]
    Transition {
        key: String,
        /// The transition or status name, as `ship jira transitions` lists it.
        #[arg(long, value_name = "NAME")]
        to: String,
    },
    /// Comment on a work item. Verdict POSTED.
    #[command(
        after_long_help = "Examples:\n  ship jira comment APP-1 --body-file note.md\n  echo done | ship jira comment APP-1 --body-file -"
    )]
    Comment {
        key: String,
        /// The comment, Markdown (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
    },
    /// Create a work item. Verdict CREATED.
    #[command(
        after_long_help = "Examples:\n  ship jira create --project APP --type Task --summary \"Fix the build\"\n  ship jira create --project APP --type Sub-task --summary \"Tests\" --parent APP-1 --description-file d.md"
    )]
    Create {
        #[arg(long)]
        project: String,
        #[arg(long = "type", value_name = "TYPE")]
        issue_type: String,
        #[arg(long)]
        summary: String,
        /// The description, Markdown (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        description_file: Option<PathBuf>,
        #[arg(long, value_name = "KEY")]
        parent: Option<String>,
    },
    /// Change the summary or description. Verdict UPDATED.
    #[command(
        after_long_help = "Examples:\n  ship jira edit APP-1 --summary \"New title\"\n  ship jira edit APP-1 --description-file d.md"
    )]
    Edit {
        key: String,
        #[arg(long)]
        summary: Option<String>,
        /// The description, Markdown (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        description_file: Option<PathBuf>,
    },
    /// Link two work items. Verdict LINKED, or ALREADY_LINKED.
    #[command(
        after_long_help = "Examples:\n  ship jira link APP-1 --to APP-2 --type Blocks\n  ship --dry-run jira link APP-1 --to APP-3 --type Relates"
    )]
    Link {
        key: String,
        #[arg(long, value_name = "KEY")]
        to: String,
        /// The link type name, e.g. Blocks, Relates, Duplicate.
        #[arg(long = "type", value_name = "TYPE")]
        link_type: String,
    },
}

#[derive(Subcommand)]
enum ConfluenceCommand {
    /// One page, with its body. ID may be a page URL.
    #[command(
        after_long_help = "Examples:\n  ship confluence get 1001\n  ship --json confluence get https://team.atlassian.net/wiki/spaces/ENG/pages/1001/Title --body-format md"
    )]
    Get {
        id: String,
        /// Body format: md or html.
        #[arg(long, value_name = "FORMAT")]
        body_format: Option<String>,
    },
    /// Search with CQL. Verdict OK, or EMPTY.
    #[command(
        after_long_help = "Examples:\n  ship confluence search --cql \"type = page AND space = ENG\"\n  ship --json confluence search --cql \"title ~ 'runbook'\" --limit 5"
    )]
    Search {
        #[arg(long, value_name = "CQL")]
        cql: String,
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },
    /// Create a page. Verdict CREATED.
    #[command(
        after_long_help = "Examples:\n  ship confluence create --space ENG --title Runbook --body-file runbook.md\n  ship confluence create --space ENG --title Child --body-file c.html --format html --parent 1001"
    )]
    Create {
        /// The space key.
        #[arg(long)]
        space: String,
        #[arg(long)]
        title: String,
        /// The page body (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
        #[arg(long, default_value = "md", value_name = "FORMAT")]
        format: String,
        /// The parent page id.
        #[arg(long)]
        parent: Option<String>,
    },
    /// Replace a page's title and body. Verdict UPDATED.
    #[command(
        after_long_help = "Examples:\n  ship confluence update 1001 --title Runbook --body-file runbook.md\n  ship confluence update 1001 --title Runbook --body-file r.html --format html --version 3"
    )]
    Update {
        id: String,
        #[arg(long)]
        title: String,
        /// The page body (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
        #[arg(long, default_value = "md", value_name = "FORMAT")]
        format: String,
        /// The version the edit starts from (default: the current one).
        #[arg(long)]
        version: Option<u64>,
    },
    /// Add a footer comment to a page. Verdict POSTED.
    #[command(
        after_long_help = "Examples:\n  ship confluence comment 1001 --body-file note.md\n  ship confluence comment https://team.atlassian.net/wiki/spaces/ENG/pages/1001/Title --body-file note.md"
    )]
    Comment {
        /// The page id or link.
        id: String,
        /// The comment (`-` for stdin).
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
        #[arg(long, default_value = "md", value_name = "FORMAT")]
        format: String,
    },
}

#[derive(Subcommand)]
enum WorktreeCommand {
    /// A worktree at <main root>/.agent-work/worktrees/<ID>, on a new branch off the
    /// fetched remote base (--branch) or detached at a commit (--at).
    ///
    /// Verdict CREATED, or EXISTS when that path is already a worktree: then nothing
    /// changes and the payload describes what is there, whatever was asked for.
    #[command(
        after_long_help = "Examples:\n  ship worktree add APP-1 --branch feature/app-1\n  ship worktree add APP-1 --branch feature/app-1 --base develop\n  ship worktree add baseline --at 1a2b3c4"
    )]
    Add(WorktreeAddArgs),
    /// The worktrees under .agent-work/worktrees/. Verdict OK, or EMPTY.
    #[command(after_long_help = "Examples:\n  ship worktree list\n  ship --json worktree list")]
    List,
    /// Remove a clean worktree, never with --force; its branch stays.
    /// Verdict REMOVED, or ALREADY_REMOVED; a dirty or locked tree exits 4.
    #[command(
        after_long_help = "Examples:\n  ship worktree remove APP-1\n  ship --dry-run worktree remove APP-1"
    )]
    Remove {
        /// The worktree's id, as `ship worktree list` shows it.
        id: String,
    },
}

#[derive(Args)]
#[command(group(ArgGroup::new("start").required(true).args(["branch", "at"])))]
struct WorktreeAddArgs {
    /// The directory name: letters, digits, `.`, `_`, `-`.
    id: String,
    /// Create this branch from <remote>/<base>, freshly fetched.
    #[arg(long)]
    branch: Option<String>,
    /// Check out this commit detached; fetched once when it is not here yet.
    #[arg(long, value_name = "COMMIT")]
    at: Option<String>,
    /// The base branch (default: the remote's default branch).
    #[arg(long, conflicts_with = "at")]
    base: Option<String>,
    #[arg(long)]
    remote: Option<String>,
}

#[derive(Subcommand)]
enum EvidenceCommand {
    /// Size, line count and sha256 of every file under DIR, and one digest over them.
    /// Symlinks are not followed. Verdict OK, or EMPTY.
    ///
    /// Text mode prints the totals only; --json and --out also carry `files`.
    #[command(
        after_long_help = "Examples:\n  ship evidence manifest results/\n  ship evidence manifest results/ --out results/manifest.json\n  ship --json evidence manifest results/"
    )]
    Manifest {
        #[arg(value_name = "DIR")]
        target: PathBuf,
        /// Write the JSON document to FILE, which the walk leaves out.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Find likely secrets in files or directories. Reports path, line and rule, never
    /// the value. Verdict CLEAN, or FOUND; always exits 0.
    #[command(
        after_long_help = "Examples:\n  ship evidence scan results/\n  ship --json evidence scan notes.md logs/"
    )]
    Scan {
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
    },
    /// Block outgoing text: secrets, local paths, .agent-work, AI attribution, internal hosts
    /// with --public. Reports path, line and rule, never the value. Verdict CLEAN (exit 0) or
    /// BLOCKED (exit 4).
    #[command(
        after_long_help = "Examples:\n  ship evidence gate comment-1.md\n  ship evidence gate comment-1.md --public --allow-host status.acme.internal\n  ship --json evidence gate comment-1.md comment-2.md"
    )]
    Gate {
        #[arg(required = true, value_name = "FILE")]
        paths: Vec<PathBuf>,
        /// The target is readable outside the organisation: internal hosts block too.
        #[arg(long)]
        public: bool,
        /// A host the user named, never flagged as internal (repeatable); harmless without --public.
        #[arg(long = "allow-host", value_name = "HOST")]
        allow_host: Vec<String>,
    },
    /// Judge one experiment step from its exit code and its `.out`/`.err` files: evaluate
    /// the step's `Abort if` and scan both files for secrets. Never runs the step, never
    /// prints the output. Verdict CONTINUE, ABORT or SECRET; always exits 0.
    #[command(
        after_long_help = "Examples:\n  ship evidence step --exit 0 --out raw/a/1.out --err raw/a/1.err --abort-if 'exit != 0 or out contains \"AccessDenied\"'\n  ship --json evidence step --exit 1 --out o.txt --err e.txt --abort-if none"
    )]
    Step {
        /// The step's exit code.
        #[arg(long)]
        exit: i32,
        /// The file the step's stdout went to.
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        /// The file the step's stderr went to.
        #[arg(long, value_name = "FILE")]
        err: PathBuf,
        /// The step's `Abort if` expression (grammar in docs/ship.md).
        #[arg(long = "abort-if", value_name = "EXPR", allow_hyphen_values = true)]
        abort_if: String,
    },
}

#[derive(Args)]
struct PushArgs {
    /// Branch to push (default: the current one).
    #[arg(long)]
    branch: Option<String>,
    #[arg(long)]
    remote: Option<String>,
    /// Retries on a network failure (default: [push].retries).
    #[arg(long)]
    retries: Option<u32>,
    /// Base the size gate measures against (only with --budget).
    #[arg(long)]
    base: Option<String>,
    /// Pass `--no-verify` to git and set `HUSKY=0`. Only for a hook failure the change did not cause.
    #[arg(long)]
    bypass_hooks: bool,
    #[command(flatten)]
    gate: gate::BudgetArgs,
}

#[derive(Args)]
struct CreateArgs {
    #[arg(long)]
    title: String,
    #[arg(long, conflicts_with = "body_file")]
    body: Option<String>,
    /// Read the description from a file (`-` for stdin).
    #[arg(long)]
    body_file: Option<PathBuf>,
    /// Target branch (default: the remote's default branch).
    #[arg(long)]
    base: Option<String>,
    /// Source branch (default: the current one).
    #[arg(long)]
    head: Option<String>,
    #[arg(long)]
    draft: bool,
    #[arg(long)]
    remote: Option<String>,
    #[command(flatten)]
    gate: gate::BudgetArgs,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// The effective configuration.
    Show,
    /// Write the default configuration file (with comments) if none exists.
    Init {
        #[arg(long)]
        force: bool,
    },
    /// Where the configuration is read from.
    Path,
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => return usage_error(err, &raw),
    };
    exec::set_verbose(cli.verbose);
    exec::set_dry_run(cli.dry_run);
    let json = cli.json;
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(err) => ExitCode::from(output::emit_error(&err, json, &raw)),
    }
}

/// A command line clap refused: help and version print as clap does; any
/// other error is exit 2, and `ship/error@1` on stdout under `--json`.
fn usage_error(err: clap::Error, raw: &[String]) -> ExitCode {
    let plain = matches!(err.kind(), ClapKind::DisplayHelp | ClapKind::DisplayVersion);
    let json = raw.iter().any(|a| a == "--json")
        || matches!(
            std::env::var("SHIP_JSON").ok().as_deref(),
            Some("1" | "true" | "yes" | "on")
        );
    if plain || !json {
        err.exit();
    }
    let rendered = err.render().to_string();
    let first = rendered
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("usage error")
        .trim_start_matches("error: ")
        .to_string();
    let wrapped = hinted(
        fail(Kind::Usage, first),
        "run `ship --help`, or `ship <command> --help` for the arguments and examples",
    );
    ExitCode::from(output::emit_error(&wrapped, true, raw))
}

/// The pull request a URL names; a link that is not a PR link is invalid input.
fn parse_pr(url: &str, cfg: &Config) -> Result<PrRef> {
    parse_pr_url(url, &cfg.hosts()).map_err(|err| {
        if output::classify(&err) == Kind::Failed {
            hinted(
                fail(Kind::InvalidInput, format!("{err:#}")),
                "pass the pull-request link, e.g. https://github.com/<owner>/<repo>/pull/<n> or https://bitbucket.org/<workspace>/<repo>/pull-requests/<n>",
            )
        } else {
            err
        }
    })
}

/// The repository a link (PR or repository URL) names; without one, the
/// origin remote's.
fn repo_of(target: Option<&str>, git: &Git, cfg: &Config) -> Result<RepoRef> {
    match target {
        Some(url) => match parse_pr_url(url, &cfg.hosts()) {
            Ok(pr) => Ok(pr.repo),
            Err(_) => parse_remote_url(url, &cfg.hosts()),
        },
        None => {
            git.ensure_repo()?;
            parse_remote_url(&git.remote_url(&cfg.push.remote)?, &cfg.hosts())
        }
    }
}

/// Text from a file, `-` meaning stdin; an empty text is invalid input.
fn body_from(path: &PathBuf, what: &str) -> Result<String> {
    let text = read_text(path)?;
    if text.trim().is_empty() {
        return Err(hinted(
            fail(Kind::InvalidInput, format!("the {what} is empty")),
            format!(
                "write the {what} to a file and pass it with --body-file FILE (or `-` for stdin)"
            ),
        ));
    }
    Ok(text)
}

/// A body file twg can read: stdin (`-`) is copied to a private temporary
/// file that is deleted when the returned guard is dropped, so keep it alive
/// until the twg call has returned.
fn file_for_twg(path: &PathBuf) -> Result<(PathBuf, Option<tempfile::NamedTempFile>)> {
    if path.as_os_str() != "-" {
        return Ok((path.clone(), None));
    }
    let text = read_text(path)?;
    let mut tmp = tempfile::Builder::new()
        .prefix("ship-body-")
        .suffix(".txt")
        .tempfile()
        .context("creating a temporary body file")?;
    std::io::Write::write_all(&mut tmp, text.as_bytes())
        .with_context(|| format!("writing {}", tmp.path().display()))?;
    Ok((tmp.path().to_path_buf(), Some(tmp)))
}

fn run_outcome(outcome: Result<output::Outcome>, json: bool) -> Result<u8> {
    let outcome = outcome?;
    emit(&outcome, json);
    Ok(outcome.exit)
}

fn run(cli: Cli) -> Result<u8> {
    let cfg = config::load()?;
    let dir = match cli.dir {
        Some(dir) => dir,
        None => std::env::current_dir().context("no working directory")?,
    };
    let git = Git::new(&dir);
    let json = cli.json;

    match cli.command {
        Command::Detect { target, remote } => detect(&git, &cfg, target, remote, json),
        Command::DefaultBranch { remote } => {
            git.ensure_repo()?;
            let remote = remote.unwrap_or_else(|| cfg.push.remote.clone());
            let branch = git.default_branch(&remote)?;
            if json {
                emit_value(
                    "ship/default-branch@1",
                    "OK",
                    json!({ "remote": remote, "default_branch": branch }),
                );
            } else {
                println!("{branch}");
            }
            Ok(0)
        }
        Command::Commit(args) => commit(&git, &cfg, args, json),
        Command::Push(args) => push(&git, &cfg, args, json),
        Command::Sync(args) => sync(&git, &cfg, args, json),
        Command::Rebase(args) => rebase_command(&git, &cfg, args, json),
        Command::Size {
            base,
            remote,
            budget,
        } => size::run(&git, &cfg, base, remote, budget, json),
        Command::Pr { command } => pr_command(&git, &cfg, command, json),
        Command::Whoami { target } => {
            let repo = repo_of(target.as_deref(), &git, &cfg)?;
            run_outcome(pr::whoami(&repo, &cfg), json)
        }
        Command::Jira { command } => jira_command(&cfg, command, json),
        Command::Confluence { command } => confluence_command(&cfg, command, json),
        Command::Worktree { command } => worktree_command(&git, &cfg, command, json),
        Command::Evidence { command } => evidence_command(&dir, command, json),
        Command::Config { command } => config_command(&cfg, command, json),
        Command::Doctor => {
            let report = doctor::run(&git, &cfg);
            if json {
                let state = report.state;
                emit_value(
                    "ship/doctor@1",
                    state,
                    serde_json::to_value(&report).expect("report serialises"),
                );
            } else {
                print!("{}", report.render());
            }
            Ok(0)
        }
    }
}

fn pr_command(git: &Git, cfg: &Config, command: PrCommand, json: bool) -> Result<u8> {
    match command {
        PrCommand::Create(args) => pr_create(git, cfg, args, json),
        PrCommand::Edit {
            url,
            title,
            body_file,
        } => pr_edit(cfg, url, title, body_file, json),
        PrCommand::Status {
            url,
            wait,
            timeout,
            interval,
            optional_check,
        } => {
            let cfg = &with_optional(cfg, optional_check);
            let pr = parse_pr(&url, cfg)?;
            let status = pr_status(&pr, cfg, wait, timeout, interval)?;
            print_status(&status, json, "ship/pr.status@1");
            Ok(0)
        }
        PrCommand::Merge {
            url,
            method,
            delete_branch,
            wait,
            timeout,
            interval,
            no_check,
            optional_check,
        } => pr_merge(
            &with_optional(cfg, optional_check),
            &url,
            method,
            delete_branch,
            wait,
            timeout,
            interval,
            no_check,
            json,
        ),
        PrCommand::View { url } => run_outcome(pr::view(&parse_pr(&url, cfg)?, cfg), json),
        PrCommand::Diff {
            url,
            name_only,
            out,
        } => run_outcome(
            pr::diff(&parse_pr(&url, cfg)?, cfg, name_only, out.as_deref()),
            json,
        ),
        PrCommand::List {
            repo,
            head,
            base,
            state,
            limit,
        } => {
            let repo = repo_of(repo.as_deref(), git, cfg)?;
            let query = ListQuery {
                head,
                base,
                state,
                limit,
            };
            run_outcome(pr::list(&repo, cfg, &query), json)
        }
        PrCommand::Checks {
            url,
            optional_check,
        } => {
            let cfg = &with_optional(cfg, optional_check);
            run_outcome(pr::checks(&parse_pr(&url, cfg)?, cfg), json)
        }
        PrCommand::Logs { url, check, lines } => run_outcome(
            pr::logs(&parse_pr(&url, cfg)?, cfg, check.as_deref(), lines),
            json,
        ),
        PrCommand::Rerun { url } => run_outcome(pr::rerun(&parse_pr(&url, cfg)?, cfg), json),
        PrCommand::Comments { url, open } => {
            run_outcome(pr::comments(&parse_pr(&url, cfg)?, cfg, open), json)
        }
        PrCommand::Lgtm {
            url,
            head,
            reviewer,
        } => run_outcome(
            pr::lgtm(&parse_pr(&url, cfg)?, cfg, &head, reviewer.as_deref()),
            json,
        ),
        PrCommand::Comment {
            url,
            body_file,
            path,
            line,
            side,
            start_line,
        } => {
            let pr = parse_pr(&url, cfg)?;
            let new = NewComment {
                body: body_from(&body_file, "comment")?,
                path,
                line,
                side,
                start_line,
            };
            run_outcome(pr::comment(&pr, cfg, &new), json)
        }
        PrCommand::Review {
            url,
            body_file,
            comments_file,
            approve,
        } => {
            let pr = parse_pr(&url, cfg)?;
            let comments = match &comments_file {
                Some(file) => {
                    let text = read_text(file)?;
                    serde_json::from_str(&text).map_err(|err| {
                        hinted(
                            fail(
                                Kind::InvalidInput,
                                format!("{} is not a JSON array of inline comments: {err}", file.display()),
                            ),
                            "write [{\"path\": \"src/a.rs\", \"line\": 12, \"body\": \"...\"}] (optional \"side\": \"left\"|\"right\", \"start_line\")",
                        )
                    })?
                }
                None => Vec::new(),
            };
            let review = ReviewRequest {
                body: body_from(&body_file, "review summary")?,
                comments,
                approve,
            };
            run_outcome(pr::review(&pr, cfg, &review), json)
        }
        PrCommand::Approve { url } => run_outcome(pr::approve(&parse_pr(&url, cfg)?, cfg), json),
        PrCommand::Reply {
            url,
            thread,
            body_file,
        } => {
            let pr = parse_pr(&url, cfg)?;
            let body = body_from(&body_file, "reply")?;
            run_outcome(pr::reply(&pr, cfg, &thread, &body), json)
        }
        PrCommand::Resolve { url, thread } => {
            run_outcome(pr::resolve(&parse_pr(&url, cfg)?, cfg, &thread), json)
        }
        PrCommand::Retarget { url, base } => {
            run_outcome(pr::retarget(&parse_pr(&url, cfg)?, cfg, &base), json)
        }
        PrCommand::Close { url } => run_outcome(pr::close(&parse_pr(&url, cfg)?, cfg), json),
    }
}

fn pr_edit(
    cfg: &Config,
    url: String,
    title: Option<String>,
    body_file: Option<PathBuf>,
    json: bool,
) -> Result<u8> {
    let pr = parse_pr(&url, cfg)?;
    let body = optional_text(&body_file, "description")?;
    if title.is_some() || body.is_some() {
        note_strip_override(cfg);
    }
    let mut removed = Vec::new();
    let title = title.map(|t| {
        let (clean, dropped) = message::clean_pr_title(&t);
        removed.extend(dropped);
        clean
    });
    let body = body.map(|b| {
        let (clean, dropped) = message::strip_attribution(&b);
        removed.extend(dropped);
        clean
    });
    for line in &removed {
        eprintln!("dropped attribution line from the title or description: {line}");
    }
    let request = pr::EditRequest { title, body };
    run_outcome(pr::edit(&pr, cfg, &request), json)
}

fn optional_text(file: &Option<PathBuf>, what: &str) -> Result<Option<String>> {
    file.as_ref().map(|f| body_from(f, what)).transpose()
}

fn jira_command(cfg: &Config, command: JiraCommand, json: bool) -> Result<u8> {
    let outcome = match command {
        JiraCommand::Get { key, comments } => jira::get(cfg, &key, comments),
        JiraCommand::Query { jql, limit } => jira::query(cfg, &jql, limit),
        JiraCommand::Transitions { key } => jira::transitions(cfg, &key),
        JiraCommand::Transition { key, to } => jira::transition(cfg, &key, &to),
        JiraCommand::Comment { key, body_file } => {
            let body = body_from(&body_file, "comment")?;
            jira::comment(cfg, &key, &body)
        }
        JiraCommand::Create {
            project,
            issue_type,
            summary,
            description_file,
            parent,
        } => {
            let issue = NewIssue {
                project,
                issue_type,
                summary,
                description: optional_text(&description_file, "description")?,
                parent,
            };
            jira::create(cfg, &issue)
        }
        JiraCommand::Edit {
            key,
            summary,
            description_file,
        } => {
            let edit = IssueEdit {
                summary,
                description: optional_text(&description_file, "description")?,
            };
            if edit.summary.is_none() && edit.description.is_none() {
                return Err(hinted(
                    fail(
                        Kind::InvalidInput,
                        "nothing to change: pass --summary or --description-file",
                    ),
                    "run `ship jira edit KEY --summary \"New title\"`",
                ));
            }
            jira::edit(cfg, &key, &edit)
        }
        JiraCommand::Link { key, to, link_type } => jira::link(cfg, &key, &to, &link_type),
    };
    run_outcome(outcome, json)
}

fn confluence_command(cfg: &Config, command: ConfluenceCommand, json: bool) -> Result<u8> {
    let outcome = match command {
        ConfluenceCommand::Get { id, body_format } => {
            confluence::get(cfg, &id, body_format.as_deref())
        }
        ConfluenceCommand::Search { cql, limit } => confluence::search(cfg, &cql, limit),
        ConfluenceCommand::Create {
            space,
            title,
            body_file,
            format,
            parent,
        } => {
            let (body_path, _guard) = file_for_twg(&body_file)?;
            let page = NewPage {
                space,
                title,
                body_file: body_path,
                format,
                parent,
            };
            confluence::create(cfg, &page)
        }
        ConfluenceCommand::Update {
            id,
            title,
            body_file,
            format,
            version,
        } => {
            let (body_path, _guard) = file_for_twg(&body_file)?;
            let edit = PageEdit {
                title,
                body_file: body_path,
                format,
                version,
            };
            confluence::update(cfg, &id, &edit)
        }
        ConfluenceCommand::Comment {
            id,
            body_file,
            format,
        } => {
            let (body_path, _guard) = file_for_twg(&body_file)?;
            confluence::comment(cfg, &id, &body_path, &format)
        }
    };
    run_outcome(outcome, json)
}

fn worktree_command(git: &Git, cfg: &Config, command: WorktreeCommand, json: bool) -> Result<u8> {
    let outcome = match command {
        WorktreeCommand::Add(args) => {
            let start = match (args.branch, args.at) {
                (Some(name), _) => worktree::Start::Branch {
                    name,
                    base: args.base,
                },
                (None, Some(commit)) => worktree::Start::At(commit),
                (None, None) => unreachable!("clap requires --branch or --at"),
            };
            let remote = args.remote.unwrap_or_else(|| cfg.push.remote.clone());
            worktree::add(git, &args.id, &start, &remote)
        }
        WorktreeCommand::List => worktree::list(git),
        WorktreeCommand::Remove { id } => worktree::remove(git, &id),
    };
    run_outcome(outcome, json)
}

fn evidence_command(dir: &Path, command: EvidenceCommand, json: bool) -> Result<u8> {
    let outcome = match command {
        EvidenceCommand::Manifest { target, out } => {
            evidence::manifest(dir, &target, out.as_deref())
        }
        EvidenceCommand::Scan { paths } => evidence::scan(dir, &paths),
        EvidenceCommand::Gate {
            paths,
            public,
            allow_host,
        } => evidence::gate(dir, &paths, public, &allow_host),
        EvidenceCommand::Step {
            exit,
            out,
            err,
            abort_if,
        } => evidence::step(dir, exit, &out, &err, &abort_if),
    };
    run_outcome(outcome, json)
}

fn detect(
    git: &Git,
    cfg: &Config,
    target: Option<String>,
    remote: Option<String>,
    json: bool,
) -> Result<u8> {
    let hosts = cfg.hosts();
    let (repo, number, url, source): (RepoRef, Option<u64>, Option<String>, String) = match target {
        Some(target) => {
            let pr = parse_pr_url(&target, &hosts)?;
            (pr.repo, Some(pr.number), Some(pr.url), "url".to_string())
        }
        None => {
            git.ensure_repo()?;
            let remote = remote.unwrap_or_else(|| cfg.push.remote.clone());
            let remote_url = git.remote_url(&remote)?;
            (
                parse_remote_url(&remote_url, &hosts)?,
                None,
                None,
                format!("remote {remote} ({remote_url})"),
            )
        }
    };
    if json {
        emit_value(
            "ship/detect@1",
            "OK",
            json!({
                "forge": repo.forge, "tool": repo.forge.tool(), "host": repo.host,
                "owner": repo.owner, "repo": repo.repo, "number": number, "url": url, "source": source
            }),
        );
    } else {
        println!(
            "Forge: {}\nTool: {}\nHost: {}\nRepo: {}",
            repo.forge,
            repo.forge.tool(),
            repo.host,
            repo.slug()
        );
        if let Some(n) = number {
            println!("Number: {n}");
        }
        if let Some(u) = url {
            println!("URL: {u}");
        }
        println!("Source: {source}");
    }
    Ok(0)
}

fn read_text(path: &PathBuf) -> Result<String> {
    if path.as_os_str() == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("reading stdin")?;
        Ok(text)
    } else {
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
    }
}

/// Paths the agents' hand-off workspace lives in; never part of a commit.
const NEVER_STAGE: &[&str] = &[".agent-work/"];

/// The `[commit].strip_attribution` key is still parsed but does nothing.
fn note_strip_override(cfg: &Config) {
    if !cfg.commit.strip_attribution {
        eprintln!(
            "note: [commit].strip_attribution = false is ignored — attribution is always stripped"
        );
    }
}

/// Refuses any named path under a never-staged prefix.
fn refuse_never_stage(paths: &[String]) -> Result<()> {
    for path in paths {
        let normalized = path.trim_start_matches("./");
        if NEVER_STAGE
            .iter()
            .any(|prefix| normalized.starts_with(prefix))
        {
            bail!(
                "refusing to stage `{path}`: {} is hand-off workspace, never committed",
                NEVER_STAGE.join(", ")
            );
        }
    }
    Ok(())
}

/// Stages what the commit asked for and returns the staged files, refusing a
/// never-staged file or an empty commit.
fn stage_requested(git: &Git, args: &CommitArgs) -> Result<Vec<String>> {
    if !args.paths.is_empty() {
        git.stage(&args.paths)?;
    }
    if args.all_tracked {
        git.stage_tracked()?;
    }
    let staged = git.staged_files()?;
    refuse_staged_never(&staged)?;
    ensure_something_staged(&staged, args)?;
    Ok(staged)
}

/// Refuses a commit when a never-staged file is in the index.
fn refuse_staged_never(staged: &[String]) -> Result<()> {
    match staged
        .iter()
        .find(|f| NEVER_STAGE.iter().any(|prefix| f.starts_with(prefix)))
    {
        Some(bad) => bail!(
            "`{bad}` is staged but never committed — run `git restore --staged -- {bad}` first"
        ),
        None => Ok(()),
    }
}

/// Refuses an empty commit unless `--allow-empty` (or a dry run) says otherwise.
fn ensure_something_staged(staged: &[String], args: &CommitArgs) -> Result<()> {
    if !staged.is_empty() || args.allow_empty || exec::dry_run() {
        return Ok(());
    }
    if args.paths.is_empty() && !args.all_tracked {
        bail!("nothing is staged — name the paths to commit, or pass --all-tracked");
    }
    bail!("nothing to commit — the named paths have no changes");
}

/// Prints the outcome of a commit, as `ship/commit@1` under `--json`.
fn print_committed(sha: &str, branch: &str, staged: &[String], removed: &[String], json: bool) {
    if json {
        emit_value(
            "ship/commit@1",
            "COMMITTED",
            json!({ "commit": sha, "branch": branch, "files": staged, "dropped_attribution": removed }),
        );
        return;
    }
    println!("COMMIT: {sha}\nBranch: {branch}\nFiles: {}", staged.len());
    for f in staged {
        println!("  {f}");
    }
}

/// The commit message from `-F` or `-m`, attribution-free and validated, plus the dropped lines.
///
/// # Errors
/// When the file is unreadable or the message has no subject line.
fn commit_message(cfg: &Config, args: &CommitArgs) -> Result<(String, Vec<String>)> {
    let raw = match &args.file {
        Some(path) => read_text(path)?,
        None => args.message.join("\n\n"),
    };
    note_strip_override(cfg);
    let (text, removed) = message::strip_attribution(&raw);
    for line in &removed {
        eprintln!("dropped attribution line: {line}");
    }
    message::validate(&text)?;
    Ok((text, removed))
}

/// `ship commit`: stages the named paths, then commits with an attribution-free message.
fn commit(git: &Git, cfg: &Config, args: CommitArgs, json: bool) -> Result<u8> {
    git.ensure_repo()?;
    let (text, removed) = commit_message(cfg, &args)?;
    refuse_never_stage(&args.paths)?;
    let staged = stage_requested(git, &args)?;
    let sha = git.commit(&text, args.allow_empty, args.bypass_hooks)?;
    let branch = git.current_branch().unwrap_or_default();
    print_committed(&sha, &branch, &staged, &removed, json);
    Ok(0)
}

/// Prints the outcome of a sync, as `ship/sync@1` under `--json`.
fn print_synced(remote: &str, mut payload: serde_json::Value, gate: &Gate, json: bool) {
    gate.annotate(&mut payload);
    match json {
        true => emit_value("ship/sync@1", &text_field(&payload, "state"), payload),
        false => print_synced_text(remote, &payload),
    }
}

/// The conflicted paths of a conflicted sync, one per line.
fn print_conflicts(payload: &serde_json::Value) {
    if payload["state"] != "CONFLICT" {
        return;
    }
    println!("Conflicts (merge aborted, tree left clean):");
    for path in payload["conflicts"].as_array().into_iter().flatten() {
        println!("  {}", path.as_str().unwrap_or_default());
    }
}

/// The plain-text report of a sync.
fn print_synced_text(remote: &str, payload: &serde_json::Value) {
    let state = text_field(payload, "state");
    let head = format!("STATE: {state}\nBranch: {}", text_field(payload, "branch"));
    println!("{head}\nBase: {remote}/{}", text_field(payload, "base"));
    if let Some(sha) = payload["merge_commit"].as_str() {
        println!("Merge commit: {sha}");
    }
    println!("Pushed: {}", pushed_word(payload));
    print_conflicts(payload);
}

/// The branch to merge into: the declared base, else the remote's default branch.
fn sync_base(git: &Git, remote: &str, branch: &str, declared: Option<&str>) -> Result<String> {
    let base = match declared {
        Some(b) => b.to_string(),
        None => git.default_branch(remote)?,
    };
    if base == branch {
        bail!("`{branch}` is the base branch itself — check out the PR branch first");
    }
    Ok(base)
}

/// Fetches and merges the base: the state, the merge commit and the conflicted paths.
fn sync_merge(
    git: &Git,
    remote: &str,
    base: &str,
) -> Result<(&'static str, Option<String>, Vec<String>)> {
    git.fetch(remote, base)?;
    Ok(match git.merge_base(remote, base)? {
        SyncOutcome::UpToDate => ("UP_TO_DATE", None, Vec::new()),
        SyncOutcome::Merged { sha } => ("SYNCED", Some(sha), Vec::new()),
        SyncOutcome::Conflict { paths } => ("CONFLICT", None, paths),
    })
}

/// Holds the merged branch to the size gate; refused, the merge is undone so the
/// same sync with `--over-budget` merges again and publishes.
fn sync_gate(git: &Git, target: (&str, &str), args: &SyncArgs) -> Result<Gate> {
    if let Some(skipped) = gate::dry_run_skip(&args.gate) {
        return Ok(skipped);
    }
    let (remote, branch) = target;
    let base = args.base.as_deref();
    gate::check_branch(git, remote, branch, base, &args.gate).map_err(|err| {
        match git.undo_merge() {
            Ok(()) => err,
            Err(undo) => not_undone(err, &undo, remote, args),
        }
    })
}

/// The over-budget refusal with its own hint kept, plus the recovery for a merge
/// that could not be undone; any other error passes through unchanged.
fn not_undone(err: Error, undo: &Error, remote: &str, args: &SyncArgs) -> Error {
    let Some(own) = err
        .downcast_ref::<Hinted>()
        .filter(|_| is_over_budget(&err))
    else {
        return err;
    };
    let hint = format!(
        "{}; the merge could not be undone ({undo:#}); publish it with `{}`, or run `git reset --keep ORIG_HEAD` and sync again",
        own.hint,
        push_recovery(remote, args)
    );
    hinted(err, hint)
}

/// The `ship push` that publishes what the sync merged, to the sync's own remote.
fn push_recovery(remote: &str, args: &SyncArgs) -> String {
    let base = args
        .base
        .as_deref()
        .map(|b| format!(" --base {}", exec::quote(b)));
    let budget = args.gate.budget.unwrap_or_default();
    format!(
        "ship push --remote {}{} --budget {budget} --over-budget \"<reason>\"",
        exec::quote(remote),
        base.unwrap_or_default()
    )
}

/// Whether the error is the size gate's refusal.
fn is_over_budget(err: &Error) -> bool {
    err.to_string().starts_with("OVER BUDGET")
}

/// Gates the merged branch, then pushes it; nothing happens unless `publish`.
fn sync_publish(
    git: &Git,
    cfg: &Config,
    args: &SyncArgs,
    target: (&str, &str),
    publish: bool,
) -> Result<Gate> {
    if !publish {
        return Ok(Gate::Off);
    }
    let gate = sync_gate(git, target, args)?;
    git.push(target.0, target.1, cfg.push.retries, false)?;
    Ok(gate)
}

/// `ship sync`: merge the base, hold the result to the size gate, then push it.
fn sync(git: &Git, cfg: &Config, args: SyncArgs, json: bool) -> Result<u8> {
    git.ensure_repo()?;
    gate::validate(&args.gate)?;
    let remote = remote_or_default(cfg, &args.remote);
    let branch = git.current_branch()?;
    let base = sync_base(git, &remote, &branch, args.base.as_deref())?;
    let (state, merge_commit, conflicts) = sync_merge(git, &remote, &base)?;
    let publish = state == "SYNCED" && !args.no_push;
    let gate = sync_publish(git, cfg, &args, (&remote, &branch), publish)?;
    let payload = json!({ "state": state, "branch": branch, "base": base, "merge_commit": merge_commit, "conflicts": conflicts, "pushed": publish });
    print_synced(&remote, payload, &gate, json);
    Ok(if state == "CONFLICT" { 3 } else { 0 })
}

/// The config with this call's `--optional-check` patterns added to
/// `[ci].optional`.
fn with_optional(cfg: &Config, patterns: Vec<String>) -> Config {
    let mut cfg = cfg.clone();
    cfg.ci.optional.extend(patterns);
    cfg
}

fn pr_status(
    pr: &PrRef,
    cfg: &Config,
    wait: bool,
    timeout: u64,
    interval: u64,
) -> Result<status::PrStatus> {
    if wait {
        pr::wait_for_checks(
            pr,
            cfg,
            Duration::from_secs(timeout),
            Duration::from_secs(interval.max(1)),
        )
    } else {
        pr::status(pr, cfg)
    }
}

fn print_status(status: &status::PrStatus, json: bool, schema: &str) {
    if json {
        emit_value(
            schema,
            &status.verdict.to_string(),
            serde_json::to_value(status).expect("status serialises"),
        );
    } else {
        print!("{}", status.render());
    }
}

#[allow(clippy::too_many_arguments)]
fn pr_merge(
    cfg: &Config,
    url: &str,
    method: Option<Method>,
    delete_branch: bool,
    wait: bool,
    timeout: u64,
    interval: u64,
    no_check: bool,
    json: bool,
) -> Result<u8> {
    let pr = parse_pr(url, cfg)?;
    if !cfg.merge.allows(&pr.repo) {
        // Refused before the forge is asked: the user scoped unattended
        // merges to the repositories on the list, and this is not one.
        let config_path = config::path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "the ship config".to_string());
        let note = format!(
            "`{}/{}` is not on [merge].repos in {config_path} — ship merges only in the repositories listed there (add it, or a pattern such as `{}/{}/*`)",
            pr.repo.host,
            pr.repo.slug(),
            pr.repo.host,
            pr.repo.owner
        );
        if json {
            emit_value(
                "ship/pr.merge@1",
                "NOT_ALLOWED",
                json!({ "state": "NOT_ALLOWED", "url": pr.url, "host": pr.repo.host, "repo": pr.repo.slug(), "note": note }),
            );
        } else {
            println!("STATE: NOT_ALLOWED\nPR: {}\nNote: {note}", pr.url);
        }
        eprintln!("not merging: NOT_ALLOWED");
        return Ok(4);
    }
    if !no_check {
        let status = pr_status(&pr, cfg, wait, timeout, interval)?;
        if status.verdict != Verdict::Ready {
            print_status(&status, json, "ship/pr.merge@1");
            if status.verdict == Verdict::Merged {
                return Ok(0);
            }
            eprintln!("not merging: {}", status.verdict);
            return Ok(status.verdict.exit_code() as u8);
        }
    }
    let result = match pr::merge(&pr, cfg, method, delete_branch) {
        Ok(result) => result,
        Err(err) if err.downcast_ref::<pr::NotMerged>().is_some() => {
            let note = format!("{err}: it may be waiting in the merge queue; otherwise merge it by hand, or look at what the forge refuses");
            if json {
                emit_value(
                    "ship/pr.merge@1",
                    "NOT_MERGED",
                    json!({ "state": "NOT_MERGED", "url": pr.url, "note": note }),
                );
            } else {
                println!("STATE: NOT_MERGED\nPR: {}\nNote: {note}", pr.url);
            }
            eprintln!("not merging: NOT_MERGED");
            return Ok(4);
        }
        Err(err) => return Err(err),
    };
    if json {
        emit_value(
            "ship/pr.merge@1",
            "MERGED",
            serde_json::to_value(&result).expect("result serialises"),
        );
    } else {
        println!("MERGED: {}\nMethod: {}", result.url, result.method);
        if let Some(sha) = &result.merge_commit {
            println!("Merge commit: {sha}");
        }
    }
    Ok(0)
}

/// Prints the outcome of a push, as `ship/push@1` under `--json`.
fn print_pushed(remote: &str, branch: &str, head: &str, gate: &Gate, json: bool) {
    if !json {
        println!("PUSHED: {remote}/{branch}\nHead: {head}");
        return;
    }
    let payload = json!({
        "pushed": true, "remote": remote, "branch": branch, "head": head,
        "size": gate.size_json(), "over_budget": gate.over_budget_json(),
    });
    emit_value("ship/push@1", "PUSHED", payload);
}

/// The remote named on the command line, else the configured one.
fn remote_or_default(cfg: &Config, named: &Option<String>) -> String {
    named.clone().unwrap_or_else(|| cfg.push.remote.clone())
}

/// Holds the branch about to be pushed to the size gate.
fn push_gate(git: &Git, remote: &str, branch: &str, args: &PushArgs) -> Result<Gate> {
    gate::check_branch(git, remote, branch, args.base.as_deref(), &args.gate)
}

/// The branch to push: the named one, else the checked-out branch.
fn target_branch(git: &Git, args: &PushArgs) -> Result<String> {
    match &args.branch {
        Some(b) => Ok(b.clone()),
        None => git.current_branch(),
    }
}

/// `ship push`: the size gate, then `git push -u` of the branch.
fn push(git: &Git, cfg: &Config, args: PushArgs, json: bool) -> Result<u8> {
    git.ensure_repo()?;
    let remote = remote_or_default(cfg, &args.remote);
    let branch = target_branch(git, &args)?;
    let gate = push_gate(git, &remote, &branch, &args)?;
    let retries = args.retries.unwrap_or(cfg.push.retries);
    git.push(&remote, &branch, retries, args.bypass_hooks)?;
    let head = git.head_sha().unwrap_or_else(|err| {
        output::note("could not read HEAD after the push", &err);
        String::new()
    });
    print_pushed(&remote, &branch, &head, &gate, json);
    Ok(0)
}

/// The title and body of a new pull request, cleaned of attribution lines.
fn clean_text(cfg: &Config, args: &CreateArgs) -> Result<(String, String)> {
    let body = match (&args.body, &args.body_file) {
        (Some(body), _) => body.clone(),
        (None, Some(path)) => read_text(path)?,
        (None, None) => String::new(),
    };
    note_strip_override(cfg);
    let (title, body, removed) = message::clean_pr(&args.title, &body)?;
    for line in &removed {
        eprintln!("dropped attribution line from the title or description: {line}");
    }
    Ok((title, body))
}

/// The request to create a pull request from `(head, base)`, the budget line last in the body.
fn pr_request(
    cfg: &Config,
    args: &CreateArgs,
    gate: &Gate,
    (head, base): (String, String),
) -> Result<CreateRequest> {
    let (title, body) = clean_text(cfg, args)?;
    Ok(CreateRequest {
        title,
        body: gate.append_to(&body),
        base,
        head,
        draft: args.draft,
    })
}

/// The `ship/pr.create@1` payload.
fn created_json(forge: Forge, request: &CreateRequest, url: &str, gate: &Gate) -> Value {
    json!({
        "url": url, "forge": forge, "head": request.head, "base": request.base,
        "draft": request.draft, "size": gate.size_json(), "over_budget": gate.over_budget_json(),
    })
}

/// The head, base and draft line of a created pull request.
fn created_summary(req: &CreateRequest) -> String {
    let draft = if req.draft { "yes" } else { "no" };
    format!("Head: {}    Base: {}    Draft: {draft}", req.head, req.base)
}

/// Prints the created pull request as `ship/pr.create@1` or as text.
fn print_created(forge: Forge, req: &CreateRequest, made: &CreateOutcome, gate: &Gate, json: bool) {
    if json {
        let state = if made.existed { "EXISTS" } else { "CREATED" };
        let doc = created_json(forge, req, &made.url, gate);
        return emit_value("ship/pr.create@1", state, doc);
    }
    println!("PR: {}\nForge: {forge}\n{}", made.url, created_summary(req));
}

/// The head and base of a new pull request; they must differ.
fn pr_ends(git: &Git, remote: &str, args: &CreateArgs) -> Result<(String, String)> {
    let head = match &args.head {
        Some(h) => h.clone(),
        None => git.current_branch()?,
    };
    let base = match &args.base {
        Some(b) => b.clone(),
        None => git.default_branch(remote)?,
    };
    if head == base {
        bail!("head and base are both `{head}` — push a feature branch first");
    }
    Ok((head, base))
}

/// Holds the head branch of a new pull request to the size gate.
fn create_gate(git: &Git, remote: &str, ends: (&str, &str), args: &CreateArgs) -> Result<Gate> {
    gate::check_branch(git, remote, ends.0, Some(ends.1), &args.gate)
}

fn pr_create(git: &Git, cfg: &Config, args: CreateArgs, json: bool) -> Result<u8> {
    git.ensure_repo()?;
    let remote = remote_or_default(cfg, &args.remote);
    let repo = parse_remote_url(&git.remote_url(&remote)?, &cfg.hosts())?;
    let ends = pr_ends(git, &remote, &args)?;
    let gate = create_gate(git, &remote, (&ends.0, &ends.1), &args)?;
    let request = pr_request(cfg, &args, &gate, ends)?;
    let created = pr::create(&repo, cfg, &request)?;
    print_created(repo.forge, &request, &created, &gate, json);
    Ok(0)
}

fn config_command(cfg: &Config, command: ConfigCommand, json: bool) -> Result<u8> {
    match command {
        ConfigCommand::Path => {
            println!("{}", config::path()?.display());
        }
        ConfigCommand::Show => {
            if json {
                emit_value("ship/config.show@1", "OK", serde_json::to_value(cfg)?);
            } else {
                print!("{}", toml::to_string_pretty(cfg)?);
            }
        }
        ConfigCommand::Init { force } => {
            let path = config::path()?;
            if path.exists() && !force {
                bail!("{} exists — pass --force to overwrite it", path.display());
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            std::fs::write(&path, config::default_toml())
                .with_context(|| format!("writing {}", path.display()))?;
            println!("wrote {}", path.display());
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::CommandFailed;

    /// The words of `line`, split the way a shell would for `'…'` quoting.
    fn split_quoted(line: &str) -> Vec<String> {
        let mut words: Vec<String> = Vec::new();
        let (mut quoted, mut open) = (false, false);
        for c in line.chars() {
            if c == ' ' && !quoted {
                open = false;
            } else {
                quote_step(&mut words, &mut quoted, &mut open, c);
            }
        }
        words
    }

    /// Adds `c` to the open word (starting one if none), toggling quoting on `'`.
    fn quote_step(words: &mut Vec<String>, quoted: &mut bool, open: &mut bool, c: char) {
        if !std::mem::replace(open, true) {
            words.push(String::new());
        }
        match c {
            '\'' => *quoted = !*quoted,
            _ => words.last_mut().expect("a word is open").push(c),
        }
    }

    /// Every backticked `ship …` command in `hint`, as the argv after `ship`.
    fn ship_commands(hint: &str) -> Vec<Vec<String>> {
        hint.split('`')
            .skip(1)
            .step_by(2)
            .filter(|cmd| cmd.starts_with("ship "))
            .map(|cmd| split_quoted(cmd)[1..].to_vec())
            .collect()
    }

    fn failed(argv: &[&str], stderr: &str) -> anyhow::Error {
        let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
        anyhow::Error::new(CommandFailed {
            command: exec::render(&argv),
            argv,
            code: Some(1),
            stdout: String::new(),
            stderr: stderr.into(),
        })
    }

    fn raw(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|a| a.to_string()).collect()
    }

    /// Failures paired with the argv the user typed, each yielding a `ship` hint.
    fn hint_cases() -> Vec<(anyhow::Error, Vec<String>)> {
        let view = || failed(&["gh", "pr", "view"], "boom");
        let rejected = failed(&["git", "push"], "! [rejected] (non-fast-forward)");
        vec![
            (
                view(),
                raw(&["pr", "view", "https://github.com/o/r/pull/1"]),
            ),
            (view(), raw(&["commit", "-m", "it's a b", "--json"])),
            (view(), raw(&["--json", "pr", "view", "x y"])),
            (git::push_error(rejected, false), raw(&["push"])),
        ]
    }

    fn twg_hint_cases() -> Vec<(anyhow::Error, Vec<String>)> {
        let bad = twg::BadOutput {
            what: "read the pull request".into(),
            reason: "no JSON".into(),
            stdout: "x".into(),
            stderr: String::new(),
        };
        let args = raw(&["pr", "view", "https://bitbucket.org/o/r/pull-requests/1"]);
        vec![(anyhow::Error::new(bad), args)]
    }

    #[test]
    fn every_hint_ship_builds_parses_with_its_own_parser() {
        for (err, args) in hint_cases().into_iter().chain(twg_hint_cases()) {
            let (doc, _) = output::error_json(&err, &args);
            let hint = doc["hint"].as_str().unwrap();
            let commands = ship_commands(hint);
            assert!(!commands.is_empty(), "{hint}");
            for argv in commands {
                let full = std::iter::once("ship".to_string()).chain(argv.clone());
                assert!(Cli::try_parse_from(full).is_ok(), "{hint}: {argv:?}");
            }
        }
    }
}
