//! Local git: branch, default branch, staging, commit, push, sync, worktrees.
//!
//! What this module never does: `git add -A`, `commit --amend`, `push
//! --force`, `worktree remove --force`, and `--no-verify` unless the caller
//! passed the explicit opt-in (`--bypass-hooks`). The one history
//! rewrite is `ship rebase`: `rebase_onto` and the explicit-lease
//! `push_with_lease`. A coding agent that needs anything else of that kind is
//! about to do something the repository's conventions forbid.

use crate::config::glob_match;
use crate::exec::{Cmd, CommandFailed};
use crate::output::{chain_text, hinted};
use crate::platform;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

pub struct Git {
    cwd: PathBuf,
}

pub enum SyncOutcome {
    UpToDate,
    Merged { sha: String },
    Conflict { paths: Vec<String> },
}

/// The result of `git rebase --onto`.
pub enum RebaseOutcome {
    /// The branch now ends at `sha` (also the old tip when nothing moved).
    Rebased { sha: String },
    /// The rebase stopped on `paths`; it was aborted and the tree is clean.
    Conflict { paths: Vec<String> },
}

/// The result of a push with an explicit lease.
#[derive(Debug, PartialEq, Eq)]
pub enum LeasePush {
    /// The remote branch now equals the local one.
    Pushed,
    /// The remote branch was not at the expected sha; nothing was sent.
    Stale,
}

/// Whether `err` is a command that exited with `code` (for `--quiet` probes,
/// where exit 1 means "no", not "broken").
fn exited_with(err: &anyhow::Error, code: i32) -> bool {
    err.downcast_ref::<CommandFailed>()
        .is_some_and(|failed| failed.code == Some(code))
}

/// The captured stderr of a failed command, empty for any other error.
fn failure_stderr(err: &anyhow::Error) -> &str {
    err.downcast_ref::<CommandFailed>()
        .map_or("", |failed| failed.stderr.as_str())
}

/// Says why a push is retried, then sleeps `wait` seconds.
fn wait_to_retry(err: &anyhow::Error, wait: u64, attempt: u32, retries: u32) {
    let first = first_line(failure_stderr(err)).to_string();
    eprintln!("push failed ({first}), retrying in {wait}s (attempt {attempt}/{retries})");
    thread::sleep(Duration::from_secs(wait));
}

/// Seconds to wait before retrying a failed push, `None` when it is not retried.
fn retry_wait(err: &anyhow::Error, attempt: u32, retries: u32) -> Option<u64> {
    let transient = err.is::<CommandFailed>() && is_transient(failure_stderr(err));
    (transient && attempt <= retries).then(|| 2u64.pow(attempt))
}

/// The error of a push that is not retried: the rejection with the sync hint
/// when the remote has commits we lack, else git's error under a context that
/// says a hook may have refused it; a network failure gets the plain context.
pub(crate) fn push_error(err: anyhow::Error, bypass_hooks: bool) -> anyhow::Error {
    if err.is::<CommandFailed>() && is_rejected(failure_stderr(&err)) {
        return hinted(
            err.context("git push was rejected: the remote branch has commits this branch lacks"),
            "run `ship sync --base <base>` (or `git pull`), then push again; never force-push",
        );
    }
    if err.is::<CommandFailed>() && is_transient(failure_stderr(&err)) {
        return err.context("git push failed");
    }
    err.context(hook_context("push", "a pre-push hook", bypass_hooks))
}

/// The context of a failed `git commit` / `git push`: it names the hooks that
/// may have refused it unless they were skipped, so the output that follows is
/// read as theirs.
fn hook_context(verb: &str, hooks: &str, bypass_hooks: bool) -> String {
    if bypass_hooks {
        return format!("git {verb} failed");
    }
    format!("git {verb} failed — {hooks} may have refused it; its output and git's follow. Skipping hooks (--bypass-hooks) is the user's decision only")
}

/// The trailer `--bypass-hooks` records in the commit message; git places it
/// in the message's own trailer block, so existing trailers stay readable.
const BYPASS_TRAILER: &str = "Hooks-bypassed: --no-verify, HUSKY=0 (ship commit --bypass-hooks)";

/// The argv after `git` of a commit from stdin; `--no-verify` and the bypass
/// trailer only when `bypass_hooks`.
fn commit_args(allow_empty: bool, bypass_hooks: bool) -> Vec<&'static str> {
    let mut args = vec!["commit", "-F", "-"];
    if allow_empty {
        args.push("--allow-empty");
    }
    if bypass_hooks {
        args.extend(["--no-verify", "--trailer", BYPASS_TRAILER]);
    }
    args
}

/// The argv after `git` of a plain push; `--no-verify` only when `bypass_hooks`.
fn push_args<'a>(remote: &'a str, branch: &'a str, bypass_hooks: bool) -> Vec<&'a str> {
    let mut args = vec!["push", "-u"];
    if bypass_hooks {
        args.push("--no-verify");
    }
    args.extend([remote, branch]);
    args
}

/// The argv of a lease push: `--force-with-lease=<branch>:<expected>`. With no
/// `expected` the remote branch must not exist. Never `--force`, never a bare
/// `--force-with-lease` (which trusts whatever the last fetch saw).
///
/// # Arguments
/// `remote` is the remote to push to; `branch` the local branch, pushed under
/// the same name; `expected` the sha the remote branch must be at, `None` for
/// "must not exist".
///
/// # Returns
/// The argv after `git`: `push -u --force-with-lease=<branch>:<expected> <remote> <branch>`.
pub fn lease_push_args(remote: &str, branch: &str, expected: Option<&str>) -> Vec<String> {
    let lease = format!("--force-with-lease={branch}:{}", expected.unwrap_or(""));
    ["push", "-u", lease.as_str(), remote, branch]
        .map(String::from)
        .to_vec()
}

/// The exit code of a command that ran and failed.
fn exit_code(err: &anyhow::Error) -> Option<i32> {
    err.downcast_ref::<CommandFailed>().and_then(|f| f.code)
}

/// `(name, url)` pairs from `git config --get-regexp` lines `remote.<name>.url <url>`.
fn parse_remote_urls(out: &str) -> Vec<(String, String)> {
    out.lines()
        .filter_map(|line| {
            let (key, url) = line.split_once(' ')?;
            let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
            Some((name.to_string(), url.to_string()))
        })
        .collect()
}

/// One file of `git diff --numstat`: lines added and deleted (0 for a binary file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumstatEntry {
    pub path: String,
    pub added: u64,
    pub deleted: u64,
}

/// Basename globs of generated files that never count toward a diff's size.
const EXCLUDED: [&str; 6] = [
    "*.lock",
    "*-lock.*",
    "*.lock.*",
    "go.sum",
    "*.snap",
    "*.generated.*",
];

/// Splits a `-z` numstat field `A\tD\tPATH` (a `-` count, binary, is 0); `None`
/// when it has no two tabs.
fn split_counts(field: &str) -> Option<(u64, u64, &str)> {
    let mut parts = field.splitn(3, '\t');
    let (added, deleted) = (parts.next()?, parts.next()?);
    Some((
        added.parse().unwrap_or(0),
        deleted.parse().unwrap_or(0),
        parts.next()?,
    ))
}

/// The next entry of `-z` numstat `fields`: `A\tD\tPATH`, or `A\tD\t` followed
/// by the old and the new path of a rename (the new one is kept). A malformed
/// field is skipped.
fn next_entry<'a>(fields: &mut impl Iterator<Item = &'a str>) -> Option<NumstatEntry> {
    let (added, deleted, path) = fields.find_map(split_counts)?;
    let path = match path {
        "" => fields.nth(1)?,
        path => path,
    };
    let path = path.to_string();
    Some(NumstatEntry {
        path,
        added,
        deleted,
    })
}

/// Every entry of `out`, the stdout of `git diff --numstat -z`, nothing
/// filtered; paths are never quoted and a rename yields its new path.
pub fn parse_numstat(out: &str) -> Vec<NumstatEntry> {
    let mut fields = out.split('\0').filter(|f| !f.is_empty());
    std::iter::from_fn(|| next_entry(&mut fields)).collect()
}

impl NumstatEntry {
    /// Added plus deleted lines.
    pub fn lines(&self) -> u64 {
        self.added + self.deleted
    }
}

/// Whether the basename of `path` matches one of the `EXCLUDED` globs.
pub fn excluded(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    EXCLUDED.iter().any(|glob| glob_match(glob, name))
}

/// Added plus deleted lines of the entries that are not `excluded`.
pub fn total(entries: &[NumstatEntry]) -> u64 {
    let counted = entries.iter().filter(|e| !excluded(&e.path));
    counted.map(NumstatEntry::lines).sum()
}

/// Whether `err` is `git ls-remote --exit-code` finding no matching ref (exit 2).
fn is_no_match(err: &anyhow::Error) -> bool {
    err.downcast_ref::<CommandFailed>()
        .is_some_and(|f| f.code == Some(2))
}

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
}

impl Git {
    pub fn new(cwd: impl AsRef<Path>) -> Self {
        Git {
            cwd: cwd.as_ref().to_path_buf(),
        }
    }

    fn cmd(&self, args: &[&str]) -> Cmd {
        Cmd::new(std::iter::once("git").chain(args.iter().copied())).cwd(&self.cwd)
    }

    /// A git command that runs hooks; `bypass_hooks` also sets `HUSKY=0`.
    fn hooked(&self, args: &[&str], bypass_hooks: bool) -> Cmd {
        let cmd = self.cmd(args);
        if bypass_hooks {
            cmd.env("HUSKY", "0")
        } else {
            cmd
        }
    }

    /// Run a read-only git command, trimmed stdout.
    fn read(&self, args: &[&str]) -> Result<String> {
        Ok(self.cmd(args).output()?.stdout.trim().to_string())
    }

    pub fn ensure_repo(&self) -> Result<()> {
        self.toplevel()?;
        Ok(())
    }

    /// The root of the working tree `cwd` is in.
    pub fn toplevel(&self) -> Result<PathBuf> {
        let top = self
            .read(&["rev-parse", "--show-toplevel"])
            .with_context(|| format!("{} is not inside a git repository", self.cwd.display()))?;
        Ok(native(&top))
    }

    pub fn current_branch(&self) -> Result<String> {
        let name = self.read(&["rev-parse", "--abbrev-ref", "HEAD"])?;
        if name == "HEAD" {
            bail!("HEAD is detached — check out a branch first");
        }
        Ok(name)
    }

    pub fn head_sha(&self) -> Result<String> {
        self.read(&["rev-parse", "HEAD"])
    }

    pub fn remote_url(&self, remote: &str) -> Result<String> {
        self.read(&["remote", "get-url", remote])
            .with_context(|| format!("remote `{remote}` is not configured"))
    }

    /// The configured remotes as `(name, url)`, the URLs as written in the
    /// config: `git remote get-url` would apply `insteadOf`.
    ///
    /// # Errors
    /// A `git config` failure other than "no remote is configured".
    pub fn remote_urls(&self) -> Result<Vec<(String, String)>> {
        match self.read(&["config", "--get-regexp", r"^remote\..*\.url$"]) {
            Ok(out) => Ok(parse_remote_urls(&out)),
            Err(err) if exit_code(&err) == Some(1) => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }

    /// `git merge-tree --write-tree <base> <head>`: a trial merge that
    /// touches no ref and no working tree (git 2.38 or later).
    ///
    /// # Returns
    /// `(0, stdout)` for a clean merge, `(1, stdout)` for conflicts.
    ///
    /// # Errors
    /// Any other failure: an unknown revision, a git that is too old. Git
    /// also exits 1 for an unknown revision, with nothing on stdout, so exit
    /// 1 counts as conflicts only when stdout has the merge result.
    pub fn merge_tree(&self, base: &str, head: &str) -> Result<(i32, String)> {
        match self
            .cmd(&["merge-tree", "--write-tree", base, head])
            .output()
        {
            Ok(out) => Ok((0, out.stdout)),
            Err(err) => match err.downcast_ref::<CommandFailed>() {
                Some(failed) if failed.code == Some(1) && !failed.stdout.is_empty() => {
                    Ok((1, failed.stdout.clone()))
                }
                _ => Err(err),
            },
        }
    }

    /// The remote's default branch, asked of the remote itself — never a
    /// guess at `main` or `master`.
    pub fn default_branch(&self, remote: &str) -> Result<String> {
        if let Ok(out) = self.read(&["ls-remote", "--symref", remote, "HEAD"]) {
            if let Some(branch) = parse_symref(&out) {
                return Ok(branch);
            }
        }
        // Cross-check only: the local copy of origin/HEAD is often missing
        // or stale, but when the remote cannot be reached it is all there is.
        if let Ok(full) = self.read(&[
            "symbolic-ref",
            "--short",
            &format!("refs/remotes/{remote}/HEAD"),
        ]) {
            if let Some(branch) = full.strip_prefix(&format!("{remote}/")) {
                return Ok(branch.to_string());
            }
        }
        bail!("could not determine the default branch of `{remote}` (and this tool never guesses `main`) — pass --base")
    }

    pub fn stage(&self, paths: &[String]) -> Result<()> {
        let mut args = vec!["add", "--"];
        args.extend(paths.iter().map(String::as_str));
        self.cmd(&args).mutating().output()?;
        Ok(())
    }

    /// Stage every modified or deleted tracked file (`git add -u`); untracked
    /// files have to be named.
    pub fn stage_tracked(&self) -> Result<()> {
        self.cmd(&["add", "-u"]).mutating().output()?;
        Ok(())
    }

    pub fn staged_files(&self) -> Result<Vec<String>> {
        let out = self.read(&["diff", "--cached", "--name-only"])?;
        Ok(out.lines().map(str::to_string).collect())
    }

    /// Commit the index with `message`.
    ///
    /// # Arguments
    /// `allow_empty` permits a commit with no changes; `bypass_hooks` adds
    /// `--no-verify` and `HUSKY=0`, only on the caller's explicit opt-in.
    ///
    /// # Returns
    /// The new commit's sha (a placeholder under `--dry-run`).
    ///
    /// # Errors
    /// `git commit failed` (naming the hooks that may have refused it unless
    /// `bypass_hooks`) when git exits non-zero.
    pub fn commit(&self, message: &str, allow_empty: bool, bypass_hooks: bool) -> Result<String> {
        // A final newline keeps `--trailer` off the last line under
        // `commit.cleanup=verbatim`.
        let text = format!("{}\n", message.trim_end_matches('\n'));
        self.hooked(&commit_args(allow_empty, bypass_hooks), bypass_hooks)
            .mutating()
            .output_with_stdin(Some(&text))
            .context(hook_context(
                "commit",
                "a pre-commit or commit-msg hook",
                bypass_hooks,
            ))?;
        self.head_or_dry_run()
    }

    /// `git push -u <remote> <branch>`, retried on network failures.
    ///
    /// # Arguments
    /// `remote` and `branch` name what is pushed; `retries` is how often a
    /// transient failure is retried with 2^n seconds backoff; `bypass_hooks`
    /// adds `--no-verify` and `HUSKY=0`, only on the caller's explicit opt-in.
    ///
    /// # Errors
    /// A rejected push (with the `ship sync` hint), a non-transient failure
    /// (with the hook context), or a transient one that outlasted `retries`.
    pub fn push(&self, remote: &str, branch: &str, retries: u32, bypass_hooks: bool) -> Result<()> {
        let args = push_args(remote, branch, bypass_hooks);
        let mut attempt = 0;
        loop {
            let Err(err) = self.hooked(&args, bypass_hooks).mutating().output() else {
                return Ok(());
            };
            attempt += 1;
            let Some(wait) = retry_wait(&err, attempt, retries) else {
                return Err(push_error(err, bypass_hooks));
            };
            wait_to_retry(&err, wait, attempt, retries);
        }
    }

    /// `git push -u` with an explicit lease on `branch`: refused (`Stale`) when
    /// the remote branch is not at `expected`. The only force push in `ship`.
    ///
    /// # Arguments
    /// `remote` is the remote to push to, `branch` the local branch pushed under
    /// the same name; `expected` is the sha the remote branch must be at, `None`
    /// meaning it must not exist yet.
    ///
    /// # Errors
    /// Any push failure other than a stale lease (network, rejected hook).
    pub fn push_with_lease(
        &self,
        remote: &str,
        branch: &str,
        expected: Option<&str>,
    ) -> Result<LeasePush> {
        let args = lease_push_args(remote, branch, expected);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match self.cmd(&args).mutating().output() {
            Ok(_) => Ok(LeasePush::Pushed),
            Err(err) if is_stale_lease(&err) => Ok(LeasePush::Stale),
            Err(err) => Err(err),
        }
    }

    /// Whether `ancestor` is an ancestor of `rev` (a commit is its own).
    ///
    /// # Errors
    /// Any `git merge-base` failure other than exit 1 (an unknown revision).
    pub fn is_ancestor(&self, ancestor: &str, rev: &str) -> Result<bool> {
        match self
            .cmd(&["merge-base", "--is-ancestor", ancestor, rev])
            .output()
        {
            Ok(_) => Ok(true),
            Err(err) => match err.downcast_ref::<CommandFailed>() {
                Some(failed) if failed.code == Some(1) => Ok(false),
                _ => Err(err),
            },
        }
    }

    /// How many commits `rev` has that `base` has not (`rev-list --count`).
    ///
    /// # Errors
    /// An unknown revision.
    pub fn count_between(&self, base: &str, rev: &str) -> Result<usize> {
        let range = format!("{base}..{rev}");
        self.read(&["rev-list", "--count", &range])?
            .parse()
            .context("git rev-list --count printed no number")
    }

    /// The files `rev` changes net against the merge base with `<remote>/<base>`
    /// (`git diff --numstat -z <remote>/<base>...<rev>`, three dots).
    ///
    /// # Errors
    /// An unknown remote branch or revision.
    pub fn numstat(&self, remote: &str, base: &str, rev: &str) -> Result<Vec<NumstatEntry>> {
        let range = format!("{remote}/{base}...{rev}");
        Ok(parse_numstat(&self.read(&[
            "diff",
            "--numstat",
            "-z",
            &range,
        ])?))
    }

    /// Whether `commit` is in the history of `branch`, or of any tip the branch
    /// had before (its reflog): the check of git's `--force-if-includes`.
    ///
    /// # Errors
    /// An unknown `commit`.
    pub fn has_integrated(&self, branch: &str, commit: &str) -> Result<bool> {
        let reference = format!("refs/heads/{branch}");
        let log = self.read(&["reflog", "--format=%H", &reference]);
        let past = log.unwrap_or_default();
        if self.is_ancestor(commit, &reference)? {
            return Ok(true);
        }
        Ok(past
            .lines()
            .any(|tip| self.is_ancestor(commit, tip).unwrap_or(false)))
    }

    pub fn fetch(&self, remote: &str, branch: &str) -> Result<()> {
        self.cmd(&["fetch", remote, branch])
            .mutating()
            .output()
            .with_context(|| format!("could not fetch `{branch}` from `{remote}`"))?;
        Ok(())
    }

    /// Fetches `branch` of `remote` into `refs/remotes/<remote>/<branch>`
    /// whatever the remote's configured refspec says (a single-branch clone
    /// would otherwise leave that ref stale or missing).
    ///
    /// # Errors
    /// The fetch fails; the error is git's own `CommandFailed`.
    pub fn fetch_tracking(&self, remote: &str, branch: &str) -> Result<()> {
        let spec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        self.cmd(&["fetch", remote, &spec]).mutating().output()?;
        Ok(())
    }

    /// Whether `remote` has `refs/heads/<branch>`; `None` when it cannot be
    /// asked (unreachable). Decided by `ls-remote --exit-code` (2 = no match),
    /// never by git's translatable messages.
    pub fn remote_has_branch(&self, remote: &str, branch: &str) -> Option<bool> {
        let head = format!("refs/heads/{branch}");
        match self
            .cmd(&["ls-remote", "--exit-code", "--heads", remote, &head])
            .output()
        {
            Ok(out) => Some(
                out.stdout
                    .lines()
                    .any(|l| l.split('\t').nth(1) == Some(head.as_str())),
            ),
            Err(e) if is_no_match(&e) => Some(false),
            Err(_) => None,
        }
    }

    /// `git fetch <remote>`: everything the remote's refspec covers.
    pub fn fetch_remote(&self, remote: &str) -> Result<()> {
        self.cmd(&["fetch", remote])
            .mutating()
            .output()
            .with_context(|| format!("could not fetch from `{remote}`"))?;
        Ok(())
    }

    /// The repository's shared git directory: the same from every worktree.
    pub fn common_dir(&self) -> Result<PathBuf> {
        let dir = self.read(&["rev-parse", "--git-common-dir"])?;
        let dir = self.cwd.join(dir);
        platform::canonical(&dir).with_context(|| format!("resolving {}", dir.display()))
    }

    /// The root of the main working tree, from any worktree of the repository.
    pub fn main_root(&self) -> Result<PathBuf> {
        let common = self.common_dir()?;
        if common.file_name().is_some_and(|name| name == ".git") {
            if let Some(root) = common.parent() {
                return Ok(root.to_path_buf());
            }
        }
        // A submodule keeps its git directory elsewhere; git lists the main
        // worktree first.
        match self.worktrees()?.into_iter().next() {
            Some(main) if !main.bare => Ok(main.path),
            _ => bail!("{} has no main working tree", common.display()),
        }
    }

    pub fn worktrees(&self) -> Result<Vec<Worktree>> {
        Ok(parse_worktrees(&self.read(&[
            "worktree",
            "list",
            "--porcelain",
        ])?))
    }

    /// Whether git ignores `path`, relative to `cwd`.
    pub fn is_ignored(&self, path: &str) -> Result<bool> {
        match self.cmd(&["check-ignore", "-q", path]).output() {
            Ok(_) => Ok(true),
            Err(err) => match err.downcast_ref::<CommandFailed>() {
                Some(failed) if failed.code == Some(1) => Ok(false),
                _ => Err(err),
            },
        }
    }

    /// The commit `rev` names here, if it does.
    pub fn resolve_commit(&self, rev: &str) -> Option<String> {
        let spec = format!("{rev}^{{commit}}");
        let err = match self.read(&["rev-parse", "--verify", "--quiet", &spec]) {
            Ok(sha) => return Some(sha),
            Err(err) => err,
        };
        if !exited_with(&err, 1) {
            eprintln!("note: could not resolve `{rev}`: {}", chain_text(&err));
        }
        None
    }

    pub fn has_branch(&self, name: &str) -> bool {
        let reference = format!("refs/heads/{name}");
        self.read(&["show-ref", "--verify", "--quiet", &reference])
            .is_ok()
    }

    /// Whether `name` is a legal branch name (a refspec such as `a:b` is not).
    pub fn is_branch_name(&self, name: &str) -> bool {
        let reference = format!("refs/heads/{name}");
        self.read(&["check-ref-format", &reference]).is_ok()
    }

    /// `git status --porcelain`: empty when the tree is clean.
    pub fn status(&self) -> Result<String> {
        self.read(&["status", "--porcelain"])
    }

    /// A new worktree at `path` on a new branch started from `start`.
    pub fn worktree_add_branch(&self, path: &Path, branch: &str, start: &str) -> Result<()> {
        let path = path.to_string_lossy();
        self.cmd(&["worktree", "add", &path, "-b", branch, start])
            .mutating()
            .output()
            .with_context(|| format!("could not add a worktree at {path}"))?;
        Ok(())
    }

    /// A new worktree at `path` with `commit` checked out, on no branch.
    pub fn worktree_add_detached(&self, path: &Path, commit: &str) -> Result<()> {
        let path = path.to_string_lossy();
        self.cmd(&["worktree", "add", "--detach", &path, commit])
            .mutating()
            .output()
            .with_context(|| format!("could not add a worktree at {path}"))?;
        Ok(())
    }

    /// `git worktree remove`, which refuses a dirty or locked tree.
    pub fn worktree_remove(&self, path: &Path) -> Result<()> {
        let path = path.to_string_lossy();
        self.cmd(&["worktree", "remove", &path])
            .mutating()
            .output()
            .with_context(|| format!("could not remove the worktree at {path}"))?;
        Ok(())
    }

    pub fn worktree_prune(&self) -> Result<()> {
        self.cmd(&["worktree", "prune"]).mutating().output()?;
        Ok(())
    }

    /// `git rebase --onto <onto> <from> <branch>`: replay the commits after
    /// `from` onto `onto`. A conflict is aborted and reported, never left in
    /// the tree.
    ///
    /// # Errors
    /// A rebase failure that is not a conflict, or a failed `rebase --abort`.
    pub fn rebase_onto(&self, onto: &str, from: &str, branch: &str) -> Result<RebaseOutcome> {
        let args = ["rebase", "--onto", onto, from, branch];
        match self.cmd(&args).mutating().output() {
            Ok(_) => Ok(RebaseOutcome::Rebased {
                sha: self.head_or_dry_run()?,
            }),
            Err(err) => Ok(RebaseOutcome::Conflict {
                paths: self.abort_conflicted("rebase", err)?,
            }),
        }
    }

    /// The sha of HEAD; under `--dry-run`, where nothing moved, `(dry run)`.
    fn head_or_dry_run(&self) -> Result<String> {
        if crate::exec::dry_run() {
            return Ok("(dry run)".to_string());
        }
        self.head_sha()
    }

    /// After a failed `merge` or `rebase` (`verb`): the conflicted paths once
    /// the operation is aborted; any other failure is `err` itself.
    fn abort_conflicted(&self, verb: &str, err: anyhow::Error) -> Result<Vec<String>> {
        let out = self
            .read(&["diff", "--name-only", "--diff-filter=U"])
            .unwrap_or_default();
        if out.is_empty() {
            return Err(err);
        }
        self.cmd(&[verb, "--abort"])
            .mutating()
            .output()
            .with_context(|| {
                format!("the {verb} conflicted and `git {verb} --abort` failed too")
            })?;
        Ok(out.lines().map(str::to_string).collect())
    }

    /// Undoes the merge just made (back to `ORIG_HEAD`), keeping uncommitted work.
    ///
    /// # Errors
    /// A failed `git reset --keep`.
    pub fn undo_merge(&self) -> Result<()> {
        let args = ["reset", "--keep", "ORIG_HEAD"];
        self.cmd(&args).mutating().output().map(|_| ())
    }

    /// Merge `<remote>/<base>` into the checked-out branch with a merge
    /// commit. A conflict is aborted and reported, never left in the tree.
    pub fn merge_base(&self, remote: &str, base: &str) -> Result<SyncOutcome> {
        let target = format!("{remote}/{base}");
        let args = ["merge", "--no-edit", target.as_str()];
        match self.cmd(&args).mutating().output() {
            Ok(out) if is_up_to_date(&out.stdout) => Ok(SyncOutcome::UpToDate),
            Ok(_) => Ok(SyncOutcome::Merged {
                sha: self.head_or_dry_run()?,
            }),
            Err(err) => Ok(SyncOutcome::Conflict {
                paths: self.abort_conflicted("merge", err)?,
            }),
        }
    }
}

/// Whether `git merge` said there was nothing to merge (never under `--dry-run`).
fn is_up_to_date(stdout: &str) -> bool {
    !crate::exec::dry_run() && stdout.contains("Already up to date")
}

/// Whether a failed push was refused because the lease no longer held.
fn is_stale_lease(err: &anyhow::Error) -> bool {
    err.downcast_ref::<CommandFailed>()
        .is_some_and(|failed| failed.text().contains("stale info"))
}

fn parse_symref(ls_remote: &str) -> Option<String> {
    ls_remote.lines().find_map(|line| {
        let rest = line.strip_prefix("ref: refs/heads/")?;
        let (branch, target) = rest.split_once('\t')?;
        (target.trim() == "HEAD").then(|| branch.to_string())
    })
}

/// A path git reported (forward slashes on Windows) in the platform's own separators.
fn native(reported: &str) -> PathBuf {
    Path::new(reported).components().collect()
}

/// `git worktree list --porcelain`: blocks of `key value` lines, separated by
/// an empty line.
fn parse_worktrees(porcelain: &str) -> Vec<Worktree> {
    let mut items: Vec<Worktree> = Vec::new();
    for line in porcelain.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key == "worktree" {
            items.push(Worktree {
                path: native(value),
                ..Worktree::default()
            });
            continue;
        }
        let Some(item) = items.last_mut() else {
            continue;
        };
        match key {
            "HEAD" => item.head = Some(value.to_string()),
            "branch" => {
                item.branch = Some(value.trim_start_matches("refs/heads/").to_string());
            }
            "detached" => item.detached = true,
            "bare" => item.bare = true,
            "locked" => item.locked = true,
            _ => {}
        }
    }
    items
}

fn first_line(text: &str) -> &str {
    text.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
}

/// A push failure worth retrying: the network, not the repository. Only the
/// first non-empty line of `stderr` counts, so a hook that prints `502` further
/// down does not look like a network error.
pub fn is_transient(stderr: &str) -> bool {
    let lower = first_line(stderr).to_ascii_lowercase();
    [
        "could not resolve host",
        "unable to access",
        "connection reset",
        "connection refused",
        "connection timed out",
        "operation timed out",
        "timed out",
        "early eof",
        "rpc failed",
        "the remote end hung up unexpectedly",
        "ssl_read",
        "network is unreachable",
        "temporary failure",
        "returned error: 50",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// The remote has commits the branch lacks — a retry cannot help. A
/// `[remote rejected]` line is a hook's or the server's decline, not this.
pub fn is_rejected(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("non-fast-forward") || lower.contains("fetch first")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_push_failure_is_not_labelled_as_a_hook() {
        let err = anyhow::Error::new(CommandFailed {
            command: "git push".into(),
            argv: vec!["git".into(), "push".into()],
            code: Some(128),
            stdout: String::new(),
            stderr: "fatal: Could not resolve host: github.com".into(),
        });
        let text = format!("{:#}", push_error(err, false));
        assert!(!text.contains("hook"), "{text}");
    }

    #[test]
    fn excluded_matches_the_basename_only() {
        let cases = [
            ("Cargo.lock", true),
            ("a/b/yarn.lock", true),
            ("package-lock.json", true),
            ("Gemfile.lock.bak", true),
            ("go.sum", true),
            ("x/y.snap", true),
            ("api.generated.ts", true),
            ("Cargo.toml", false),
            ("lockfile.rs", false),
            ("src/lock/x.rs", false),
        ];
        for (path, want) in cases {
            assert_eq!(excluded(path), want, "{path}");
        }
    }

    #[test]
    fn numstat_z_fields_parse_binary_renames_and_odd_names() {
        let cases = [
            ("3\t1\tsrc/a.rs\x00", "src/a.rs", 3, 1),
            ("-\t-\tlogo.png\x00", "logo.png", 0, 0),
            ("2\t2\t\x00old.rs\x00new.rs\x00", "new.rs", 2, 2),
            ("1\t0\t\x00a{b.rs\x00c}d.rs\x00", "c}d.rs", 1, 0),
            ("1\t0\t\x00k{/z.rs\x00k}/z.rs\x00", "k}/z.rs", 1, 0),
            ("1\t0\t\x00q/{a}/g.rs\x00q/b/g.rs\x00", "q/b/g.rs", 1, 0),
            (
                "1\t0\t\x00src/x{1/f.rs\x00src/y}/f.rs\x00",
                "src/y}/f.rs",
                1,
                0,
            ),
            ("1\t0\t\x00m/n.rs\x00m{2}/n.rs\x00", "m{2}/n.rs", 1, 0),
            ("1\t0\t\x00 \x00  \x00", "  ", 1, 0),
            ("1\t0\t\x00 \x00a.rs\x00", "a.rs", 1, 0),
            ("1\t0\t\x00a.rs\x00 \x00", " ", 1, 0),
            ("1\t0\t \x00", " ", 1, 0),
            (
                "1\t0\tdir-\u{142}/a => b.rs\x00",
                "dir-\u{142}/a => b.rs",
                1,
                0,
            ),
        ];
        for (out, path, added, deleted) in cases {
            let want = NumstatEntry {
                path: path.to_string(),
                added,
                deleted,
            };
            assert_eq!(parse_numstat(out), [want], "{out:?}");
        }
        assert!(parse_numstat("noise\x001 2\x00").is_empty());
        let two = parse_numstat("0\t0\t\x00 \x00  \x002\t0\tctl/x.rs\x00");
        assert_eq!((two.len(), total(&two)), (2, 2));
    }

    #[test]
    fn total_skips_excluded_files_even_under_quote_worthy_paths() {
        let out = "5\t5\tsrc/a.rs\x00900\t100\tCargo.lock\x001\t0\tb.snap\x00\
                   500\t0\tdir-\u{142}/yarn.lock\x0050\t0\tsub\"q/Cargo.lock\x00";
        assert_eq!(total(&parse_numstat(out)), 10);
    }

    #[test]
    fn bypass_hooks_adds_no_verify_only_when_opted_in() {
        assert!(!commit_args(false, false).contains(&"--no-verify"));
        assert!(commit_args(true, true).contains(&"--no-verify"));
        assert!(!commit_args(true, false).contains(&"--trailer"));
        assert_eq!(
            push_args("origin", "feat", false),
            ["push", "-u", "origin", "feat"]
        );
        assert_eq!(
            push_args("origin", "feat", true),
            ["push", "-u", "--no-verify", "origin", "feat"]
        );
    }

    /// The trailers git reads from `message`.
    fn trailers_of(message: &str) -> String {
        let mut cmd = std::process::Command::new("git");
        cmd.args(["interpret-trailers", "--parse"]);
        no_user_config(&mut cmd);
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), message.as_bytes()).unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    }

    const TRAILER_MESSAGES: [&str; 8] = [
        "fix: a",
        "fix: a\n\nbody text",
        "fix: a\n\nCo-authored-by: J <j@x.io>\n  continued",
        "fix: a\n\n(cherry picked from commit abc)\nSigned-off-by: A <a@x.io>",
        "fix: a\n \nRefs: ABC-1",
        "fix: a\n\nRefs:ABC-1",
        "fix: a\n\t\nCo-authored-by: J <j@x.io>",
        "fix: a\n\nBREAKING CHANGE: x",
    ];

    /// Commit `message` with the bypass note; the trailers must be the
    /// message's own plus the note, and the subject must stay untouched.
    fn assert_bypass_commit(git: &Git, message: &str) {
        git.commit(message, true, true).unwrap();
        let got = trailers_of(&git.read(&["log", "-1", "--format=%B"]).unwrap());
        let want = trailers_of(message);
        assert_eq!(got, format!("{want}{BYPASS_TRAILER}\n"), "{message:?}");
        let subject = git.read(&["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(subject.trim_end(), "fix: a", "{message:?}");
    }

    /// Inner half of the trailer test; run isolated by the outer test.
    #[test]
    #[ignore = "run by bypass_commit_keeps_every_existing_trailer"]
    fn bypass_commit_trailers_inner() {
        let dir = tempfile::tempdir().unwrap();
        isolated_git(dir.path(), &["init", "-q"]);
        isolated_git(dir.path(), &["config", "user.name", "t"]);
        isolated_git(dir.path(), &["config", "user.email", "t@e"]);
        let git = Git::new(dir.path());
        for cleanup in ["default", "verbatim"] {
            isolated_git(dir.path(), &["config", "commit.cleanup", cleanup]);
            for message in TRAILER_MESSAGES {
                assert_bypass_commit(&git, message);
            }
        }
    }

    #[test]
    fn bypass_commit_keeps_every_existing_trailer() {
        let test = "git::tests::bypass_commit_trailers_inner";
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["--ignored", "--exact", test]);
        no_user_config(&mut cmd);
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
    }

    #[test]
    fn hooked_sets_husky_only_when_bypassing() {
        let git = Git::new(".");
        for (bypass, want) in [(false, ""), (true, "0")] {
            let cmd = git.hooked(&["status"], bypass);
            assert_eq!(cmd.env_value("HUSKY"), want, "bypass {bypass}");
        }
    }

    #[test]
    fn lease_push_args_name_the_expected_sha_and_never_force() {
        assert_eq!(
            lease_push_args("origin", "feat", Some("abc")),
            [
                "push",
                "-u",
                "--force-with-lease=feat:abc",
                "origin",
                "feat"
            ]
        );
        let none = lease_push_args("origin", "feat", None);
        assert_eq!(none[2], "--force-with-lease=feat:");
        for arg in none {
            assert!(arg != "--force" && arg != "--force-with-lease", "{arg}");
        }
    }

    #[test]
    fn remote_url_lines_parse_to_name_and_raw_url() {
        let out = "remote.origin.url git@bitbucket.org:team/app.git\nremote.my.fork.url https://x/y\nremote.origin.pushurl z\n";
        assert_eq!(
            parse_remote_urls(out),
            [
                (
                    "origin".to_string(),
                    "git@bitbucket.org:team/app.git".to_string()
                ),
                ("my.fork".to_string(), "https://x/y".to_string()),
            ]
        );
    }

    #[test]
    fn merge_tree_of_an_unknown_revision_is_an_error_not_a_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        git.cmd(&["init", "-q"]).output().unwrap();
        let err = git.merge_tree("refs/nope/a", "refs/nope/b").unwrap_err();
        assert!(
            crate::output::command_reason(&err).contains("not something we can merge"),
            "{err:#}"
        );
    }

    /// An empty git config file (`/dev/null` does not exist on Windows).
    fn empty_config() -> PathBuf {
        let file = std::env::temp_dir().join("ship-test-empty.gitconfig");
        std::fs::write(&file, "").expect("writing the empty git config");
        file
    }

    /// Keep the developer's global and system git config (signing, hooks,
    /// templates) out of a test's git processes.
    fn no_user_config(cmd: &mut std::process::Command) {
        cmd.env("GIT_CONFIG_GLOBAL", empty_config())
            .env("GIT_CONFIG_NOSYSTEM", "1");
    }

    /// Run git in `dir` with no inherited repository variables.
    fn isolated_git(dir: &std::path::Path, args: &[&str]) {
        let mut cmd = std::process::Command::new("git");
        cmd.args(args).current_dir(dir);
        for key in crate::exec::REPO_ENV {
            cmd.env_remove(key);
        }
        no_user_config(&mut cmd);
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// An outer repo in `dir` with one commit and a linked worktree `wt`;
    /// returns the worktree's admin directory (what a hook sees as `GIT_DIR`).
    fn outer_repo_with_worktree(dir: &std::path::Path) -> std::path::PathBuf {
        let outer = dir.join("outer");
        std::fs::create_dir(&outer).unwrap();
        isolated_git(&outer, &["init", "-q"]);
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "commit",
            "--allow-empty",
            "-m",
            "x",
        ];
        isolated_git(&outer, &commit);
        isolated_git(&outer, &["worktree", "add", "-q", "../wt"]);
        outer.join(".git/worktrees/wt")
    }

    #[test]
    fn git_init_ignores_a_worktree_git_dir_inherited_from_a_hook() {
        let dir = tempfile::tempdir().unwrap();
        let admin = outer_repo_with_worktree(dir.path());
        let config = dir.path().join("outer/.git/config");
        let before = std::fs::read(&config).unwrap();
        let test = "git::tests::merge_tree_of_an_unknown_revision_is_an_error_not_a_conflict";
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", test])
            .env("GIT_DIR", &admin)
            .env("GIT_INDEX_FILE", admin.join("index"));
        no_user_config(&mut cmd);
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
        assert_eq!(std::fs::read(&config).unwrap(), before, "config rewritten");
    }

    #[test]
    fn symref_parsing() {
        let out = "ref: refs/heads/develop\tHEAD\n0123abc\tHEAD\n";
        assert_eq!(parse_symref(out).as_deref(), Some("develop"));
        assert_eq!(parse_symref("0123abc\tHEAD\n"), None);
    }

    #[test]
    fn worktree_list_parsing() {
        let out = "worktree /repo\nHEAD aaa\nbranch refs/heads/feature/x\n\n\
                   worktree /repo/.agent-work/worktrees/a b\nHEAD bbb\ndetached\nlocked why not\n\n\
                   worktree /bare\nbare\n";
        let items = parse_worktrees(out);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].branch.as_deref(), Some("feature/x"));
        assert!(!items[0].detached && !items[0].locked);
        assert_eq!(
            items[1].path,
            PathBuf::from("/repo/.agent-work/worktrees/a b")
        );
        assert_eq!(items[1].head.as_deref(), Some("bbb"));
        assert!(items[1].detached && items[1].locked);
        assert_eq!(items[1].branch, None);
        assert!(items[2].bare);
    }

    #[test]
    fn transient_vs_rejected() {
        assert!(is_transient(
            "fatal: unable to access 'https://x': Could not resolve host: github.com"
        ));
        assert!(is_transient(
            "error: RPC failed; curl 56 OpenSSL SSL_read: Connection reset by peer"
        ));
        assert!(!is_transient(
            "error: failed to push some refs to 'x'\n ! [rejected] main -> main (non-fast-forward)"
        ));
        assert!(is_rejected("! [rejected] main -> main (fetch first)"));
        assert!(is_rejected("! [rejected] main -> main (non-fast-forward)"));
        assert!(!is_rejected("Could not resolve host"));
        assert!(!is_rejected(
            " ! [remote rejected] main -> main (pre-receive hook declined)"
        ));
        assert!(!is_rejected(" ! [rejected] main -> main (hook declined)"));
        assert!(is_transient(
            "fatal: unable to access 'x': The requested URL returned error: 503"
        ));
        assert!(!is_transient("running checks\nstatus 502 in the log"));
        assert!(!is_transient("502"));
    }
}
