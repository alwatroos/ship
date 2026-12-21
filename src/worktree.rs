//! Agent worktrees under `<main root>/.agent-work/worktrees/<ID>`: one call
//! instead of fetch, exclude and `git worktree add`.
//!
//! Every path comes from the main working tree, so a call from inside another
//! worktree lands in the same place. Nothing here forces: a dirty or locked
//! tree is refused, a branch is never deleted.

use crate::exec::{self, CommandFailed};
use crate::git::{Git, Worktree};
use crate::output::{fail, hinted, Kind, Outcome};
use crate::platform;
use anyhow::{Context, Error, Result};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The hand-off workspace, as a line of `info/exclude`.
const WORKSPACE: &str = ".agent-work/";
const WORKTREES: [&str; 2] = [".agent-work", "worktrees"];
/// The next command for a refused argument of `ship worktree add`.
const ADD_HINT: &str = "run `ship worktree add --help` for the arguments and examples";

/// What a new worktree starts from.
pub enum Start {
    /// A new branch off `<remote>/<base>`; no base means the default branch.
    Branch { name: String, base: Option<String> },
    /// A commit, checked out detached.
    At(String),
}

fn check_id(id: &str) -> Result<()> {
    let legal = !id.is_empty()
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if legal {
        return Ok(());
    }
    Err(hinted(
        fail(Kind::InvalidInput, format!("`{id}` is not a worktree id")),
        "use letters, digits, `.`, `_` and `-` only, e.g. `ship worktree add APP-1 --branch feature/app-1`",
    ))
}

/// Refuse a value that starts with `-`: it reaches git as an argument and
/// would be read as an option (`--force`, `--upload-pack=…`).
///
/// # Arguments
/// `flag` names the option for the message, `value` is what the caller passed,
/// `hint` is the next command to run.
///
/// # Errors
/// `InvalidInput` when `value` looks like an option.
pub(crate) fn check_not_option(flag: &str, value: &str, hint: &str) -> Result<()> {
    if !value.starts_with('-') {
        return Ok(());
    }
    Err(hinted(
        fail(
            Kind::InvalidInput,
            format!("{flag} `{value}` looks like an option"),
        ),
        hint,
    ))
}

/// Refuse a value that is not a plain branch name (an option, a refspec).
///
/// # Arguments
/// As `check_not_option`, plus `git` to ask git whether `value` is a legal name.
///
/// # Errors
/// `InvalidInput` when `value` looks like an option or is not a branch name.
pub(crate) fn check_branch_name(git: &Git, flag: &str, value: &str, hint: &str) -> Result<()> {
    check_not_option(flag, value, hint)?;
    if git.is_branch_name(value) {
        return Ok(());
    }
    Err(hinted(
        fail(
            Kind::InvalidInput,
            format!("{flag} `{value}` is not a branch name"),
        ),
        hint,
    ))
}

/// Refuse a remote that is not configured here.
///
/// # Arguments
/// `git` is the repository; `remote` is the remote name to look up.
///
/// # Errors
/// `InvalidInput`, with the `git remote -v` hint, when `remote` is unknown.
pub(crate) fn check_remote(git: &Git, remote: &str) -> Result<()> {
    git.remote_url(remote).map(drop).map_err(|err| {
        hinted(
            fail(Kind::InvalidInput, format!("{err:#}")),
            "run `git remote -v` for the configured remotes and pass one with --remote",
        )
    })
}

fn normalized(path: &Path) -> PathBuf {
    platform::canonical(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Where ship keeps the worktrees of the repository rooted at `root`.
fn worktrees_dir(root: &Path) -> PathBuf {
    WORKTREES
        .iter()
        .fold(root.to_path_buf(), |dir, part| dir.join(part))
}

fn worktree_path(root: &Path, id: &str) -> PathBuf {
    worktrees_dir(root).join(id)
}

fn registered(git: &Git, path: &Path) -> Result<Option<Worktree>> {
    let wanted = normalized(path);
    Ok(git
        .worktrees()?
        .into_iter()
        .find(|tree| normalized(&tree.path) == wanted))
}

/// Keep `.agent-work/` out of `git status` for every worktree of the
/// repository, unless something already does.
fn ensure_excluded(common_dir: &Path, root: &Git) -> Result<()> {
    let file = common_dir.join("info").join("exclude");
    let text = match fs::read(&file) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err).with_context(|| format!("reading {}", file.display())),
    };
    if text.lines().any(|line| line.trim() == WORKSPACE) || root.is_ignored(WORKSPACE)? {
        return Ok(());
    }
    if exec::dry_run() {
        println!("would append: {WORKSPACE} to {}", file.display());
        return Ok(());
    }
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let separator = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .and_then(|mut f| writeln!(f, "{separator}{WORKSPACE}"))
        .with_context(|| format!("writing {}", file.display()))
}

/// The fields `add` reports.
struct Added<'a> {
    id: &'a str,
    path: &'a Path,
    branch: Option<&'a str>,
    base: Option<&'a str>,
    head: Option<&'a str>,
    detached: bool,
}

fn added(verdict: &str, tree: Added) -> Outcome {
    let path = tree.path.display().to_string();
    let mut text = format!("Id: {}\nPath: {path}\n", tree.id);
    if let Some(branch) = tree.branch {
        text.push_str(&format!("Branch: {branch}\n"));
    }
    if let Some(base) = tree.base {
        text.push_str(&format!("Base: {base}\n"));
    }
    if let Some(head) = tree.head {
        text.push_str(&format!("Head: {head}\n"));
    }
    text.push_str(&format!(
        "Detached: {}",
        if tree.detached { "yes" } else { "no" }
    ));
    Outcome::new(
        "ship/worktree.add@1",
        verdict,
        json!({
            "id": tree.id, "path": path, "branch": tree.branch, "base": tree.base,
            "head": tree.head, "detached": tree.detached
        }),
        text,
    )
}

pub fn add(git: &Git, id: &str, start: &Start, remote: &str) -> Result<Outcome> {
    check_id(id)?;
    check_not_option("--remote", remote, ADD_HINT)?;
    match start {
        Start::Branch { name, base } => {
            check_branch_name(git, "--branch", name, ADD_HINT)?;
            if let Some(base) = base {
                check_branch_name(git, "--base", base, ADD_HINT)?;
            }
        }
        Start::At(commit) => check_not_option("--at", commit, ADD_HINT)?,
    }
    git.ensure_repo()?;
    let root = git.main_root()?;
    let path = worktree_path(&root, id);

    if let Some(tree) = registered(git, &path)? {
        if !tree.path.exists() {
            return Err(hinted(
                fail(
                    Kind::RefusedState,
                    format!("{} is registered but its directory is gone", path.display()),
                ),
                format!("run `ship worktree remove {id}`, then add it again"),
            ));
        }
        return Ok(added(
            "EXISTS",
            Added {
                id,
                path: &path,
                branch: tree.branch.as_deref(),
                base: None,
                head: tree.head.as_deref(),
                detached: tree.detached,
            },
        ));
    }
    let occupied = path.exists()
        && fs::read_dir(&path)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(true);
    if occupied {
        return Err(hinted(
            fail(
                Kind::RefusedState,
                format!("{} exists and is not a worktree", path.display()),
            ),
            format!(
                "look at it with `ls -la {}`, move it away, or pick another id",
                path.display()
            ),
        ));
    }

    let root_git = Git::new(&root);
    let common_dir = git.common_dir()?;
    match start {
        Start::Branch { name, base } => {
            if git.has_branch(name) {
                return Err(hinted(
                    fail(
                        Kind::RefusedState,
                        format!("branch `{name}` already exists"),
                    ),
                    format!("pick another --branch, or pin it with `ship worktree add {id} --at {name}`"),
                ));
            }
            check_remote(git, remote)?;
            let base = match base {
                Some(base) => base.clone(),
                None => git.default_branch(remote)?,
            };
            git.fetch(remote, &base).map_err(|err| {
                hinted(
                    err,
                    format!("check the branch with `git ls-remote --heads {remote}` and pass it with --base"),
                )
            })?;
            ensure_excluded(&common_dir, &root_git)?;
            // The full ref: a local branch called `origin/main` must not win.
            let tracking = format!("refs/remotes/{remote}/{base}");
            git.worktree_add_branch(&path, name, &tracking)?;
            let head = created_head(&path, git, &tracking)?;
            Ok(added(
                "CREATED",
                Added {
                    id,
                    path: &path,
                    branch: Some(name),
                    base: Some(&base),
                    head: head.as_deref(),
                    detached: false,
                },
            ))
        }
        Start::At(commit) => {
            if git.resolve_commit(commit).is_none() {
                check_remote(git, remote)?;
                git.fetch_remote(remote)?;
                if !exec::dry_run() && git.resolve_commit(commit).is_none() {
                    return Err(hinted(
                        fail(
                            Kind::NotFound,
                            format!("commit `{commit}` is neither here nor on `{remote}`"),
                        ),
                        "check the sha with `git log --all --oneline`",
                    ));
                }
            }
            ensure_excluded(&common_dir, &root_git)?;
            git.worktree_add_detached(&path, commit)?;
            let head = created_head(&path, git, commit)?;
            Ok(added(
                "CREATED",
                Added {
                    id,
                    path: &path,
                    branch: None,
                    base: None,
                    head: head.as_deref(),
                    detached: true,
                },
            ))
        }
    }
}

/// The new worktree's HEAD; under `--dry-run`, what it would be as far as
/// this clone knows.
fn created_head(path: &Path, git: &Git, start: &str) -> Result<Option<String>> {
    if exec::dry_run() {
        return Ok(git.resolve_commit(start));
    }
    Git::new(path).head_sha().map(Some)
}

pub fn list(git: &Git) -> Result<Outcome> {
    git.ensure_repo()?;
    let parent = normalized(&worktrees_dir(&git.main_root()?));
    let mut items: Vec<(String, Worktree)> = git
        .worktrees()?
        .into_iter()
        .filter_map(|tree| {
            let path = normalized(&tree.path);
            let id = path.file_name()?.to_string_lossy().into_owned();
            (path.parent() == Some(parent.as_path())).then_some((id, tree))
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));

    let mut text = format!("Worktrees: {}\n", items.len());
    for (id, tree) in &items {
        let on = tree.branch.as_deref().unwrap_or("(detached)");
        text.push_str(&format!(
            "  - {id} {on} {}\n",
            tree.head.as_deref().unwrap_or("-")
        ));
    }
    let payload: Vec<Value> = items
        .iter()
        .map(|(id, tree)| {
            json!({
                "id": id, "path": tree.path.display().to_string(), "branch": tree.branch,
                "head": tree.head, "detached": tree.detached
            })
        })
        .collect();
    let verdict = if items.is_empty() { "EMPTY" } else { "OK" };
    Ok(Outcome::new(
        "ship/worktree.list@1",
        verdict,
        json!({ "items": payload }),
        text,
    ))
}

fn refused_removal(path: &Path, why: &str) -> Error {
    let path = path.display();
    hinted(
        fail(Kind::RefusedState, format!("{path} {why}")),
        format!(
            "see what is there with `git -C {path} status --short`, keep or clean it (a lock: `git worktree unlock {path}`), then retry; ship never forces this"
        ),
    )
}

/// Git's own refusal, for what the checks before the call could not see: a
/// tree that changed since, or one with submodules.
fn is_refusal(err: &Error) -> bool {
    err.chain()
        .filter_map(|cause| cause.downcast_ref::<CommandFailed>())
        .any(|failed| {
            let text = failed.text();
            ["modified or untracked", "locked", "submodule"]
                .iter()
                .any(|needle| text.contains(needle))
        })
}

pub fn remove(git: &Git, id: &str) -> Result<Outcome> {
    check_id(id)?;
    git.ensure_repo()?;
    let root = git.main_root()?;
    let path = worktree_path(&root, id);
    let shown = path.display().to_string();
    let outcome = |verdict: &str, branch: Option<&str>| {
        let mut text = format!("Id: {id}\nPath: {shown}");
        if let Some(branch) = branch {
            text.push_str(&format!("\nBranch: {branch} (kept)"));
        }
        Outcome::new(
            "ship/worktree.remove@1",
            verdict,
            json!({ "id": id, "path": shown, "branch": branch }),
            text,
        )
    };

    let Some(tree) = registered(git, &path)? else {
        return Ok(outcome("ALREADY_REMOVED", None));
    };
    if tree.locked {
        return Err(refused_removal(&tree.path, "is locked"));
    }
    if tree.path.exists() && !Git::new(&tree.path).status()?.is_empty() {
        return Err(refused_removal(
            &tree.path,
            "has modified or untracked files",
        ));
    }
    // From the main root: the caller may be standing in this very worktree.
    let root_git = Git::new(&root);
    root_git.worktree_remove(&tree.path).map_err(|err| {
        if is_refusal(&err) {
            refused_removal(&tree.path, "cannot be removed without --force")
        } else {
            err
        }
    })?;
    root_git.worktree_prune()?;
    Ok(outcome("REMOVED", tree.branch.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        for good in ["a", "APP-1", "exp_1.2", "..a", "-x"] {
            assert!(check_id(good).is_ok(), "{good}");
        }
        for bad in ["", ".", "..", "a/b", "a b", "a\n", "é"] {
            assert!(check_id(bad).is_err(), "{bad:?}");
        }
    }
}
