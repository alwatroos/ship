//! The local mergeability check: a trial merge with `git merge-tree` in the
//! clone `ship` runs in, for when Bitbucket cannot tell.

use crate::exec::{self, CommandFailed};
use crate::forge::{parse_remote_url, Hosts, RepoRef};
use crate::git::Git;
use crate::output::command_reason;
use crate::status::Mergeable;

/// What the local check found, and why it could not tell when it could not.
pub struct MergeRead {
    pub mergeable: Mergeable,
    /// The conflicting paths, when the merge conflicts.
    pub files: Vec<String>,
    /// The remote the answer came from, or why there is none.
    pub note: Option<String>,
}

fn unknown(why: String) -> MergeRead {
    MergeRead {
        mergeable: Mergeable::Unknown,
        files: Vec::new(),
        note: Some(format!("mergeability unknown: {why}")),
    }
}

/// Whether `url` names `repo` (same host, owner and repository, ignoring case).
fn names_repo(url: &str, repo: &RepoRef) -> bool {
    let hosts = Hosts {
        github: Vec::new(),
        bitbucket: vec![repo.host.clone()],
    };
    parse_remote_url(url, &hosts).is_ok_and(|found| {
        found.host.eq_ignore_ascii_case(&repo.host)
            && found.owner.eq_ignore_ascii_case(&repo.owner)
            && found.repo.eq_ignore_ascii_case(&repo.repo)
    })
}

/// The remote of `remotes` (`(name, url)`) that points at `repo`, `origin` first.
pub fn find_remote(remotes: &[(String, String)], repo: &RepoRef) -> Option<String> {
    let mut found = remotes.iter().filter(|(_, url)| names_repo(url, repo));
    let first = found.next()?;
    let origin = remotes
        .iter()
        .find(|(name, url)| name == "origin" && names_repo(url, repo));
    Some(origin.unwrap_or(first).0.clone())
}

/// Reads `git merge-tree` output: `(mergeable, conflicting paths)`, or `None`
/// when the exit code or the text does not say.
///
/// # Arguments
/// `code` is the exit code (0 clean, 1 conflicts); `stdout` the output, whose
/// stage lines `<mode> <oid> <stage>\t<path>` name the conflicting files.
pub fn parse_merge_tree(code: i32, stdout: &str) -> Option<(Mergeable, Vec<String>)> {
    match code {
        0 => Some((Mergeable::Yes, Vec::new())),
        1 if stdout.lines().any(|l| l.starts_with("CONFLICT (")) => {
            let mut files: Vec<String> = Vec::new();
            for path in stdout.lines().filter_map(stage_path) {
                if !files.contains(&path) {
                    files.push(path);
                }
            }
            Some((Mergeable::Conflicting, files))
        }
        _ => None,
    }
}

/// The path of a `<mode> <oid> <stage>\t<path>` line.
fn stage_path(line: &str) -> Option<String> {
    let (info, path) = line.split_once('\t')?;
    let mut fields = info.split(' ');
    let (mode, oid, stage) = (fields.next()?, fields.next()?, fields.next()?);
    let numeric = mode.chars().all(|c| c.is_ascii_digit()) && stage.len() == 1;
    (numeric && !oid.is_empty() && fields.next().is_none()).then(|| path.to_string())
}

/// Fetches both branches from `remote`; the reason when one fetch fails.
fn fetch_both(git: &Git, remote: &str, head: &str, base: &str) -> Result<(), String> {
    for branch in [base, head] {
        git.fetch_tracking(remote, branch).map_err(|err| {
            format!(
                "could not fetch {branch} from {remote}: {}",
                command_reason(&err)
            )
        })?;
    }
    Ok(())
}

/// Whether the fetched `remote/head` is the PR's head commit `head_sha`
/// (full, or the 12-char prefix Bitbucket reports); the reason when not.
fn check_head(git: &Git, remote: &str, head: &str, head_sha: &str) -> Result<(), String> {
    let tip = git.resolve_commit(&format!("refs/remotes/{remote}/{head}"));
    match tip {
        Some(tip) if !head_sha.is_empty() && tip.starts_with(head_sha) => Ok(()),
        _ => Err(format!(
            "the PR head {} is not {remote}/{head} (a fork, or the branch moved)",
            if head_sha.is_empty() {
                "(none reported)"
            } else {
                head_sha
            }
        )),
    }
}

/// The answer of a local trial merge, with where it came from.
fn checked(remote: &str, (mergeable, files): (Mergeable, Vec<String>)) -> MergeRead {
    let note = format!("mergeability checked locally with git merge-tree (remote {remote})");
    MergeRead {
        mergeable,
        files,
        note: Some(note),
    }
}

/// Trial-merges the fetched `head` into `base` of `remote`.
fn trial_merge(git: &Git, remote: &str, head: &str, base: &str) -> MergeRead {
    let base_ref = format!("refs/remotes/{remote}/{base}");
    let head_ref = format!("refs/remotes/{remote}/{head}");
    let tried = git.merge_tree(&base_ref, &head_ref);
    match tried.map(|(code, out)| parse_merge_tree(code, &out)) {
        Ok(Some(found)) => checked(remote, found),
        Ok(None) => unknown("git merge-tree printed output ship cannot read".to_string()),
        Err(err) => unknown(merge_tree_failure(&err)),
    }
}

/// Git's own reason for a failed `merge-tree`, with the version hint only
/// when git does not know `--write-tree`.
fn merge_tree_failure(err: &anyhow::Error) -> String {
    let old = err.downcast_ref::<CommandFailed>().is_some_and(|failed| {
        ["unknown option", "usage:", "--write-tree"]
            .iter()
            .any(|m| failed.text().contains(m))
    });
    let hint = if old {
        " (needs git 2.38 or later)"
    } else {
        ""
    };
    format!("git merge-tree failed: {}{hint}", command_reason(err))
}

/// Fetches both branches, checks the head is the PR's, then trial-merges.
fn merge_in(git: &Git, remote: &str, head: &str, base: &str, head_sha: &str) -> MergeRead {
    let ready =
        fetch_both(git, remote, head, base).and_then(|()| check_head(git, remote, head, head_sha));
    match ready {
        Ok(()) => trial_merge(git, remote, head, base),
        Err(why) => unknown(why),
    }
}

/// Whether the PR's head merges into its base, tried in the current clone.
///
/// # Arguments
/// `repo` is the PR's repository; `head` and `base` its source and
/// destination branch names; `head_sha` the PR's head commit (full or the
/// 12-char prefix), which the fetched `head` must be.
///
/// # Returns
/// The verdict, or `Unknown` with the reason in `note` (no clone of `repo`
/// here, a failed fetch, a head that is not the PR's such as a fork, a git
/// without `merge-tree --write-tree`, `--dry-run`).
pub fn local(repo: &RepoRef, head: &str, base: &str, head_sha: &str) -> MergeRead {
    if exec::dry_run() {
        return unknown("dry run".to_string());
    }
    let git = Git::new(".");
    let remotes = git.remote_urls().unwrap_or_default();
    match find_remote(&remotes, repo) {
        Some(remote) => merge_in(&git, &remote, head, base, head_sha),
        None => unknown(format!(
            "no clone of {}/{}/{} here (run ship from one to check with git merge-tree)",
            repo.host, repo.owner, repo.repo
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::Forge;

    fn repo() -> RepoRef {
        RepoRef {
            forge: Forge::Bitbucket,
            host: "bitbucket.org".into(),
            owner: "Team".into(),
            repo: "app".into(),
        }
    }

    #[test]
    fn the_git_version_hint_shows_only_when_git_does_not_know_write_tree() {
        let failed = |code: i32, stderr: &str| -> anyhow::Error {
            CommandFailed {
                command: "git merge-tree".into(),
                argv: Vec::new(),
                code: Some(code),
                stdout: String::new(),
                stderr: stderr.into(),
            }
            .into()
        };
        for (code, stderr, hint) in [
            (128, "fatal: unknown rev --write-tree", true),
            (129, "error: unknown option `write-tree'", true),
            (129, "usage: git merge-tree [<options>]", true),
            (128, "fatal: refusing to merge unrelated histories", false),
            (1, "merge-tree: x - not something we can merge", false),
        ] {
            let text = merge_tree_failure(&failed(code, stderr));
            assert_eq!(text.contains("(needs git 2.38 or later)"), hint, "{text}");
            assert!(text.starts_with("git merge-tree failed: "), "{text}");
        }
    }

    fn remotes(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(n, u)| (n.to_string(), u.to_string()))
            .collect()
    }

    #[test]
    fn merge_tree_output_maps_to_a_verdict() {
        let stages = "tree1\n100644 aaa 1\tREADME.md\n100644 bbb 2\tREADME.md\n100644 ccc 3\tREADME.md\n\nAuto-merging README.md\nCONFLICT (content): Merge conflict in README.md\n";
        for (code, out, want) in [
            (0, "tree1\n", Some((Mergeable::Yes, vec![]))),
            (
                1,
                stages,
                Some((Mergeable::Conflicting, vec!["README.md".to_string()])),
            ),
            (1, "tree1\n", None),
            (128, "fatal: unknown option\n", None),
        ] {
            assert_eq!(parse_merge_tree(code, out), want, "exit {code}");
        }
    }

    #[test]
    fn remote_matching_prefers_origin_and_ignores_spelling_and_case() {
        let other = ("up", "git@bitbucket.org:team/app.git");
        for (items, want) in [
            (
                vec![other, ("origin", "https://u@bitbucket.org/TEAM/App.git")],
                Some("origin"),
            ),
            (vec![other], Some("up")),
            (
                vec![("origin", "https://bitbucket.org/team/other.git")],
                None,
            ),
            (vec![("origin", "https://github.com/team/app.git")], None),
            (vec![("origin", "/some/path")], None),
        ] {
            assert_eq!(find_remote(&remotes(&items), &repo()).as_deref(), want);
        }
    }
}
