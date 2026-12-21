//! `ship rebase --onto B --from REV`: move the current branch onto a new base
//! after its parent branch was merged (merge commit or squash).
//!
//! The only place `ship` rewrites history and force-pushes. It refuses a dirty
//! tree and the remote's default branch. The push carries an explicit lease on
//! the sha this clone last saw, and only when this branch already contains
//! that sha (or once had it), so a commit someone else pushed to the branch is
//! never overwritten.

use crate::gate::{self, Gate};
use crate::git::{Git, LeasePush, RebaseOutcome};
use crate::output::{fail, hinted, pushed_word, text_field, Kind, Outcome};
use crate::worktree::{check_branch_name, check_not_option, check_remote};
use anyhow::Result;
use serde_json::json;

/// The next command for a refused argument of `ship rebase`.
const HINT: &str = "run `ship rebase --help` for the arguments and examples";

/// What to rebase onto, and from where.
pub struct Request {
    /// The new base branch on `remote` (normally the default branch).
    pub onto: String,
    /// The old parent tip, or the merge base: the commits after it are replayed.
    pub from: String,
    /// The remote that holds `onto` and the branch's pushed copy.
    pub remote: String,
    /// Push the result with a lease; `false` rebases locally only.
    pub push: bool,
    /// The declared base the size gate measures against (only with a budget).
    pub base: Option<String>,
    /// The budget flags; `BudgetArgs::default()` is no gate.
    pub budget: crate::gate::BudgetArgs,
}

impl Request {
    /// The remote-tracking name of the new base.
    fn target(&self) -> String {
        format!("{}/{}", self.remote, self.onto)
    }
}

/// What was true before the rebase ran.
struct Before {
    branch: String,
    head: String,
    /// The remote branch as this clone last saw it; the lease's expectation.
    lease: Option<String>,
}

/// Rebase the current branch onto `<remote>/<onto>` and push it with a lease.
///
/// Pushes whenever the remote branch is not already at the result, so a re-run
/// with the same arguments pushes a branch rebased earlier (a branch that
/// once held `--from` and now holds `<remote>/<onto>` without it is not rebased again).
///
/// # Arguments
/// `git` is the repository of the branch; `request` says where to move it.
///
/// # Returns
/// `REBASED`, `UP_TO_DATE`, `CONFLICT` (exit 3) or `STALE_LEASE` (exit 4).
///
/// # Errors
/// `InvalidInput` for an option-like or unknown `--remote`, `--onto` or
/// `--from`, a `--from` that is not an ancestor of the branch or leaves no
/// commit to move, and an `--onto` that cannot be fetched; `RefusedState` for
/// a dirty tree, the default branch, `--onto` itself checked out, or a remote
/// branch with commits this branch lacks. A detached HEAD, an unreachable
/// remote and any other git failure pass through.
pub fn run(git: &Git, request: &Request) -> Result<Outcome> {
    git.ensure_repo()?;
    check_inputs(git, request)?;
    check_clean(git)?;
    let before = before(git, request)?;
    fetch_onto(git, request)?;
    check_from(git, request, &before.branch)?;
    let outcome = replay(git, request, &before)?;
    finish(git, request, &before, outcome)
}

/// Move the branch onto the target, unless an earlier run already did.
fn replay(git: &Git, request: &Request, before: &Before) -> Result<RebaseOutcome> {
    if already_rebased(git, request, &before.branch)? {
        let sha = before.head.clone();
        return Ok(RebaseOutcome::Rebased { sha });
    }
    git.rebase_onto(&request.target(), &request.from, &before.branch)
}

/// The branch once held `--from` (the old parent tip) and now holds
/// `<remote>/<onto>` without it: an earlier run rebased it, so a re-run only pushes.
fn already_rebased(git: &Git, request: &Request, branch: &str) -> Result<bool> {
    Ok(!git.is_ancestor(&request.from, "HEAD")?
        && git.is_ancestor(&request.target(), "HEAD")?
        && git.has_integrated(branch, &request.from)?)
}

fn check_inputs(git: &Git, request: &Request) -> Result<()> {
    check_not_option("--remote", &request.remote, HINT)?;
    check_remote(git, &request.remote)?;
    check_branch_name(git, "--onto", &request.onto, HINT)?;
    check_not_option("--from", &request.from, HINT)?;
    gate::validate(&request.budget)
}

fn bad_from(from: &str, why: &str) -> anyhow::Error {
    let hint = "pass the old parent branch tip, e.g. `--from $(git rev-parse origin/<parent>)`";
    let message = format!("--from `{from}` {why}");
    hinted(fail(Kind::InvalidInput, message), hint)
}

/// `--from` must name an old parent tip with commits of this branch after it.
fn check_from(git: &Git, request: &Request, branch: &str) -> Result<()> {
    let from = &request.from;
    if git.resolve_commit(from).is_none() {
        return Err(bad_from(from, "is not a commit here"));
    }
    match from_problem(git, request, branch)? {
        Some(why) => Err(bad_from(from, why)),
        None => Ok(()),
    }
}

/// Why `--from` cannot be replayed from, if it cannot.
fn from_problem(git: &Git, request: &Request, branch: &str) -> Result<Option<&'static str>> {
    let from = &request.from;
    Ok(if already_rebased(git, request, branch)? {
        None
    } else if !git.is_ancestor(from, "HEAD")? {
        Some("is not an ancestor of HEAD")
    } else if git.count_between(from, "HEAD")? == 0 {
        Some("leaves no commit of this branch to move")
    } else {
        None
    })
}

fn fetch_onto(git: &Git, request: &Request) -> Result<()> {
    let remote = &request.remote;
    git.fetch(remote, &request.onto).map_err(|err| {
        let hint = format!(
            "check the branch with `git ls-remote --heads {remote}` and pass it with --onto"
        );
        hinted(fail(Kind::InvalidInput, format!("{err:#}")), hint)
    })
}

fn check_clean(git: &Git) -> Result<()> {
    if git.status()?.is_empty() {
        return Ok(());
    }
    Err(hinted(
        fail(
            Kind::RefusedState,
            "the working tree is not clean (changes or untracked files)",
        ),
        "commit the changes with `ship commit`, or stash them, and run it again",
    ))
}

fn before(git: &Git, request: &Request) -> Result<Before> {
    let branch = git.current_branch()?;
    let default = default_branch(git, &request.remote)?;
    check_not_protected(&branch, &[&default, &request.onto])?;
    Ok(Before {
        head: git.head_sha()?,
        lease: lease_of(git, request, &branch)?,
        branch,
    })
}

fn default_branch(git: &Git, remote: &str) -> Result<String> {
    git.default_branch(remote)
        .map_err(|err| hinted(err, "check `git remote -v`; the remote must be reachable"))
}

/// The remote branch as this clone last saw it (read before any fetch), which
/// this branch must contain: else a fetched commit would be overwritten.
fn lease_of(git: &Git, request: &Request, branch: &str) -> Result<Option<String>> {
    let remote = &request.remote;
    let Some(sha) = git.resolve_commit(&format!("refs/remotes/{remote}/{branch}")) else {
        return Ok(None);
    };
    if git.has_integrated(branch, &sha)? {
        return Ok(Some(sha));
    }
    let message = format!("`{remote}/{branch}` has commits that `{branch}` does not contain");
    let hint = format!(
        "if `{branch}` was already rebased, first `git reset --hard` to its pre-rebase tip (`git reflog`); then `git fetch {remote}`, `git merge {remote}/{branch}`, and run `{}`",
        rerun_command(request)
    );
    Err(hinted(fail(Kind::RefusedState, message), hint))
}

fn check_not_protected(branch: &str, protected: &[&str]) -> Result<()> {
    if !protected.contains(&branch) {
        return Ok(());
    }
    Err(hinted(
        fail(
            Kind::RefusedState,
            format!("`{branch}` is the default or target branch; ship rebase never rewrites it"),
        ),
        "check out the child branch first",
    ))
}

fn finish(
    git: &Git,
    request: &Request,
    before: &Before,
    outcome: RebaseOutcome,
) -> Result<Outcome> {
    match outcome {
        RebaseOutcome::Conflict { paths } => {
            Ok(report(request, before, "CONFLICT", &before.head, paths, false).exit(3))
        }
        RebaseOutcome::Rebased { sha } => after_rebase(git, request, before, &sha),
    }
}

/// The branch is at `sha`: push it unless told not to or the remote is there.
fn after_rebase(git: &Git, request: &Request, before: &Before, sha: &str) -> Result<Outcome> {
    let done = |state, pushed| report(request, before, state, sha, Vec::new(), pushed);
    if !request.push {
        return Ok(done(local_state(before, sha), false));
    } else if before.lease.as_deref() == Some(sha) {
        return Ok(done("UP_TO_DATE", false));
    }
    let gate = gate_of(git, request, &before.branch)?;
    let mut out = match push(git, request, before)? {
        LeasePush::Pushed => done("REBASED", true),
        LeasePush::Stale => done("STALE_LEASE", false).exit(4),
    };
    gate.annotate(&mut out.payload);
    Ok(out)
}

/// Holds the rebased branch to the size gate just before the lease push.
///
/// Under `--dry-run` nothing was rebased, so there is nothing to measure: the gate is skipped.
fn gate_of(git: &Git, request: &Request, branch: &str) -> Result<Gate> {
    if let Some(skipped) = gate::dry_run_skip(&request.budget) {
        return Ok(skipped);
    }
    let base = request.base.as_deref();
    gate::check_branch(git, &request.remote, branch, base, &request.budget)
}

/// What a rebase without a push reports: nothing moved, or the branch moved.
fn local_state(before: &Before, sha: &str) -> &'static str {
    if sha == before.head {
        "UP_TO_DATE"
    } else {
        "REBASED"
    }
}

/// Push with the lease; a failed push carries the re-run command.
fn push(git: &Git, request: &Request, before: &Before) -> Result<LeasePush> {
    let result = git.push_with_lease(&request.remote, &before.branch, before.lease.as_deref());
    result.map_err(|err| {
        let again = rerun_command(request);
        hinted(
            err,
            format!("the branch is rebased locally; run `{again}` to push it"),
        )
    })
}

/// The `ship rebase` command that repeats this request, gate flags included;
/// safe after a rebase that already happened, because a branch holding the target only pushes.
fn rerun_command(request: &Request) -> String {
    let (onto, from, remote) = (&request.onto, &request.from, &request.remote);
    format!(
        "ship rebase --onto {onto} --from {from} --remote {remote}{}",
        gate_flags(request)
    )
}

/// The `--base`, `--budget` and `--over-budget` flags the request was given.
fn gate_flags(request: &Request) -> String {
    let budget = &request.budget;
    let flags = [
        request.base.as_ref().map(|b| ("--base", b.clone())),
        budget.budget.map(|n| ("--budget", n.to_string())),
        budget.over_budget.clone().map(|r| ("--over-budget", r)),
    ];
    let pair = |(flag, value): (&str, String)| format!(" {flag} {}", crate::exec::quote(&value));
    flags.into_iter().flatten().map(pair).collect()
}

fn report(
    request: &Request,
    before: &Before,
    state: &'static str,
    head: &str,
    conflicts: Vec<String>,
    pushed: bool,
) -> Outcome {
    let payload = json!({
        "state": state, "branch": before.branch, "onto": request.target(), "from": request.from,
        "previous_head": before.head, "head": head, "conflicts": conflicts, "pushed": pushed, "size": null, "over_budget": null,
    });
    let text = text_of(&payload, &note(state, request, before, &conflicts));
    Outcome::new("ship/rebase@1", state, payload, text)
}

/// The `Key: value` lines of the payload, then the note.
fn text_of(payload: &serde_json::Value, note: &str) -> String {
    let field = |key: &str| text_field(payload, key);
    let pushed = pushed_word(payload);
    format!(
        "Branch: {}\nOnto: {}\nFrom: {}\nHead: {}\nPushed: {pushed}\n{note}",
        field("branch"),
        field("onto"),
        field("from"),
        field("head")
    )
}

fn note(state: &str, request: &Request, before: &Before, conflicts: &[String]) -> String {
    match state {
        "CONFLICT" => {
            let list: String = conflicts.iter().map(|p| format!("  {p}\n")).collect();
            format!("Conflicts (rebase aborted, tree left clean):\n{list}")
        }
        "STALE_LEASE" => stale_note(request, before),
        _ => String::new(),
    }
}

/// How to keep a teammate's commit after a refused lease: merge on the old base.
fn stale_note(request: &Request, before: &Before) -> String {
    let (remote, branch, head) = (&request.remote, &before.branch, &before.head);
    let rerun = rerun_command(request);
    format!(
        "Note: the remote branch moved since this clone last fetched it; nothing remote was overwritten. Rebased locally (was {head}). To keep their commits (if an earlier run rebased it, take the pre-rebase tip from `git reflog` instead): `git reset --hard {head}`, `git fetch {remote}`, `git merge {remote}/{branch}`, then run `{rerun}`\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(base: Option<&str>, budget: Option<u64>) -> Request {
        Request {
            onto: "trunk".into(),
            from: "abc".into(),
            remote: "upstream".into(),
            push: true,
            base: base.map(String::from),
            budget: gate::BudgetArgs {
                budget,
                over_budget: None,
            },
        }
    }

    fn before() -> Before {
        let (branch, head, lease) = ("child".into(), "def".into(), None);
        Before {
            branch,
            head,
            lease,
        }
    }

    #[test]
    fn every_printed_rerun_names_onto_and_remote() {
        let request = request(None, None);
        let stale = note("STALE_LEASE", &request, &before(), &[]);
        for text in [stale, rerun_command(&request)] {
            assert!(text.contains("--onto trunk"), "{text}");
            assert!(text.contains("--remote upstream"), "{text}");
            assert!(
                !text.contains("--budget") && !text.contains("--base"),
                "{text}"
            );
        }
    }

    #[test]
    fn every_printed_rerun_keeps_the_gate_flags() {
        let mut request = request(Some("trunk"), Some(10));
        request.budget.over_budget = Some("it is one move".into());
        let stale = note("STALE_LEASE", &request, &before(), &[]);
        for text in [stale, rerun_command(&request)] {
            assert!(text.contains("--base trunk --budget 10"), "{text}");
            assert!(text.contains("--over-budget 'it is one move'"), "{text}");
        }
    }
}
