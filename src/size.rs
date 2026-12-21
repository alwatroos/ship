//! `ship size`: the net size of a branch against its base, and the budget it is held to.

use crate::config::Config;
use crate::git::{excluded, total, Git, NumstatEntry};
use crate::output::{emit_value, fail, hinted, Kind};
use anyhow::Result;
use serde_json::json;

/// Changed lines a branch may carry before it is over budget.
pub const DEFAULT_BUDGET: u64 = 1000;

pub(crate) const HINT: &str = "split the task into more pull requests (at delivery), spill the follow-up to a new task (in a review round)";

/// The counted files of a diff, largest first.
pub struct Measure {
    pub total: u64,
    pub files: Vec<NumstatEntry>,
}

/// A measured size held against its budget.
pub struct Verdict {
    pub total: u64,
    pub budget: u64,
    pub over: bool,
}

impl Verdict {
    fn new(total: u64, budget: u64) -> Verdict {
        Verdict {
            total,
            budget,
            over: total > budget,
        }
    }

    /// The refusal for a diff over budget (exit 4).
    ///
    /// # Arguments
    /// `remote` and `base` name what the diff was measured against.
    pub fn refusal(&self, remote: &str, base: &str) -> anyhow::Error {
        self.refusal_with(remote, base, HINT)
    }

    /// The refusal for a diff over budget (exit 4), with a caller's `hint`.
    ///
    /// # Arguments
    /// `remote` and `base` name what the diff was measured against; `hint` is the
    /// next step shown to the user.
    ///
    /// # Returns
    /// A `refused_state` error (exit 4) carrying the measured and allowed sizes.
    pub fn refusal_with(&self, remote: &str, base: &str, hint: &str) -> anyhow::Error {
        let msg = format!(
            "OVER BUDGET: {}/{} changed lines against {remote}/{base}",
            self.total, self.budget
        );
        hinted(fail(Kind::RefusedState, msg), hint)
    }
}

/// Says whether `<remote>/<branch>` exists: a branch the remote reports gone
/// is not tracked even when a stale local ref remains; a remote that cannot be
/// asked (offline) falls back to the local ref.
fn tracked(git: &Git, remote: &str, branch: &str) -> bool {
    if git.remote_has_branch(remote, branch) == Some(false) {
        return false;
    }
    if let Err(err) = git.fetch_tracking(remote, branch) {
        crate::output::note(
            &format!("could not fetch `{remote}/{branch}`, using the local ref"),
            &err,
        );
    }
    git.resolve_commit(&format!("{remote}/{branch}")).is_some()
}

/// The default branch of `remote`, or `None` after a note saying why not.
fn default_or_note(git: &Git, remote: &str) -> Option<String> {
    let found = git.default_branch(remote);
    let what = format!("could not find the default branch of `{remote}`");
    found.map_err(|err| crate::output::note(&what, &err)).ok()
}

/// The default branch in place of a declared `base` that is gone, if it exists.
fn fallback(git: &Git, remote: &str, base: &str) -> Option<String> {
    let default = default_or_note(git, remote)?;
    if !tracked(git, remote, &default) {
        return None;
    }
    eprintln!("warning: `{remote}/{base}` does not exist (parent merged and deleted?); measuring against `{remote}/{default}`");
    Some(default)
}

/// The branch to measure against: `declared`, else the remote's default.
/// A declared base that is gone (parent merged and deleted) falls back to the
/// default branch with a warning.
///
/// # Errors
/// No base that exists on `remote` (`invalid_input`, exit 2).
pub fn resolve_base(git: &Git, remote: &str, declared: Option<&str>) -> Result<String> {
    let base = match declared {
        Some(base) => base.to_string(),
        None => git.default_branch(remote)?,
    };
    if tracked(git, remote, &base) {
        return Ok(base);
    }
    if let Some(default) = declared.and_then(|_| fallback(git, remote, &base)) {
        return Ok(default);
    }
    let msg = format!("no base to measure against: `{remote}/{base}` does not exist");
    let hint = format!("pass --base <branch> that exists on {remote}");
    Err(hinted(fail(Kind::InvalidInput, msg), hint))
}

/// The counted files `rev` changes net against `<remote>/<base>`, largest first.
///
/// # Errors
/// An unknown remote branch or revision.
pub fn measure(git: &Git, remote: &str, base: &str, rev: &str) -> Result<Measure> {
    let mut files = git.numstat(remote, base, rev)?;
    let total = total(&files);
    files.retain(|e| !excluded(&e.path));
    files.sort_by(|a, b| (b.lines(), &a.path).cmp(&(a.lines(), &b.path)));
    Ok(Measure { total, files })
}

/// The size of `rev` against `<remote>/<base>` held against `budget`.
///
/// # Errors
/// As `measure`.
pub fn verdict(git: &Git, remote: &str, base: &str, rev: &str, budget: u64) -> Result<Verdict> {
    Ok(Verdict::new(measure(git, remote, base, rev)?.total, budget))
}

fn print_text(v: &Verdict, files: &[NumstatEntry]) {
    let state = if v.over {
        "OVER_BUDGET"
    } else {
        "WITHIN_BUDGET"
    };
    println!("STATE: {state}\ndiff: {}/{}\nlargest:", v.total, v.budget);
    for e in files.iter().take(5) {
        println!("  - {} {}", e.path, e.lines());
    }
}

fn print_json(v: &Verdict, remote: &str, base: &str, files: &[NumstatEntry]) {
    let files: Vec<_> = files
        .iter()
        .map(|e| json!({ "path": e.path, "lines": e.lines() }))
        .collect();
    let payload = json!({
        "remote": remote, "base": base, "total": v.total,
        "budget": v.budget, "over": v.over, "files": files,
    });
    emit_value("ship/size@1", "WITHIN_BUDGET", payload);
}

/// Prints the report (text, or JSON when within budget) and refuses when over.
fn report(v: &Verdict, remote: &str, base: &str, files: &[NumstatEntry], json: bool) -> Result<u8> {
    if !json {
        print_text(v, files);
    } else if !v.over {
        print_json(v, remote, base, files);
    }
    match v.over {
        true => Err(v.refusal(remote, base)),
        false => Ok(0),
    }
}

/// `ship size`: print the size of the branch against its base; over budget is
/// the refusal (exit 4), and under `--json` only that error is printed.
///
/// # Arguments
/// `base` is the declared base (default: the remote's default branch), `remote`
/// defaults to `cfg.push.remote`, `budget` to `DEFAULT_BUDGET`, and `json`
/// emits `ship/size@1` instead of text.
///
/// # Returns
/// `0` when the branch is within budget.
///
/// # Errors
/// Not a repository, no base (exit 2) or over budget (exit 4).
pub fn run(
    git: &Git,
    cfg: &Config,
    base: Option<String>,
    remote: Option<String>,
    budget: Option<u64>,
    json: bool,
) -> Result<u8> {
    git.ensure_repo()?;
    let remote = remote.unwrap_or_else(|| cfg.push.remote.clone());
    let base = resolve_base(git, &remote, base.as_deref())?;
    let m = measure(git, &remote, &base, "HEAD")?;
    let v = Verdict::new(m.total, budget.unwrap_or(DEFAULT_BUDGET));
    report(&v, &remote, &base, &m.files, json)
}
