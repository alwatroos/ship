//! The sandbox must not obey repository variables inherited from a git hook:
//! run under the `GIT_DIR` of an outer linked worktree, it may not touch it.
mod common;

use common::{run, Sandbox};
use std::process::Command;

/// Runs inside the outer test's re-exec, with a worktree's `GIT_DIR` set.
#[test]
#[ignore = "re-executed by sandbox_ignores_inherited_worktree_git_dir"]
fn sandbox_inner() {
    let sb = Sandbox::new();
    sb.write("a.txt", "a\n");
    sb.git(&sb.work, &["add", "a.txt"]);
    sb.git(&sb.work, &["commit", "-m", "a"]);
    assert!(sb.ship(&["push"]).status.success());
    assert!(sb.ship(&["size"]).status.success());
}

/// The outer repository's config bytes and object-store summary.
fn outer_state(outer: &Sandbox) -> (Vec<u8>, String) {
    let config = std::fs::read(outer.work.join(".git/config")).unwrap();
    (config, outer.git(&outer.work, &["count-objects", "-v"]))
}

#[test]
fn sandbox_ignores_inherited_worktree_git_dir() {
    let outer = Sandbox::new();
    let wt = outer.home.join("wt");
    outer.git(
        &outer.work,
        &["worktree", "add", "-q", wt.to_str().unwrap()],
    );
    let admin = outer.work.join(".git/worktrees/wt");
    let before = outer_state(&outer);
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "sandbox_inner", "--ignored"])
        .env("GIT_DIR", &admin)
        .env("GIT_INDEX_FILE", admin.join("index"))
        .env("GIT_WORK_TREE", &wt)
        .env("GIT_COMMON_DIR", outer.work.join(".git"))
        .env("GIT_OBJECT_DIRECTORY", outer.work.join(".git/objects"));
    let out = run(&mut cmd).unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{stdout}"
    );
    assert_eq!(outer_state(&outer), before, "outer repository changed");
}
