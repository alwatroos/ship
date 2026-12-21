//! `ship worktree`, end to end against a throwaway repository and a local
//! bare remote.

use std::fs;
use std::path::{Path, PathBuf};

mod common;
use common::{code, json, stderr, stdout, Sandbox};

fn tree_path(sb: &Sandbox, id: &str) -> PathBuf {
    fs::canonicalize(&sb.work)
        .unwrap()
        .join(".agent-work/worktrees")
        .join(id)
}

fn exclude(sb: &Sandbox) -> PathBuf {
    sb.work.join(".git/info/exclude")
}

fn exclude_lines(sb: &Sandbox) -> usize {
    fs::read_to_string(exclude(sb))
        .unwrap_or_default()
        .lines()
        .filter(|l| *l == ".agent-work/")
        .count()
}

/// Land a commit on the remote's `branch` that the working clone has not seen.
fn advance_remote(sb: &Sandbox, branch: &str) -> String {
    let other = sb.home.join("other");
    if !other.exists() {
        sb.git(
            &sb.home,
            &[
                "clone",
                sb.remote.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
    }
    sb.git(&other, &["fetch", "origin"]);
    sb.git(&other, &["checkout", "-B", branch, "origin/trunk"]);
    sb.git(&other, &["commit", "--allow-empty", "-m", "remote work"]);
    sb.git(&other, &["push", "origin", branch]);
    sb.git(&other, &["rev-parse", "HEAD"])
}

fn commit_locally(sb: &Sandbox, name: &str) -> String {
    sb.write(name, "local\n");
    sb.git(&sb.work, &["add", name]);
    sb.git(&sb.work, &["commit", "-m", "local work"]);
    sb.git(&sb.work, &["rev-parse", "HEAD"])
}

fn add(sb: &Sandbox, id: &str, branch: &str) -> serde_json::Value {
    let out = sb.ship(&["--json", "worktree", "add", id, "--branch", branch]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    json(&out)
}

#[test]
fn add_branches_from_the_fetched_remote_default_and_is_idempotent() {
    let sb = Sandbox::new();
    let local = commit_locally(&sb, "unpushed.txt");
    let tip = advance_remote(&sb, "trunk");

    let v = add(&sb, "APP-1", "feature/app-1");
    let path = tree_path(&sb, "APP-1");
    assert_eq!(v["schema"], "ship/worktree.add@1");
    assert_eq!(v["verdict"], "CREATED");
    assert_eq!(v["id"], "APP-1");
    assert_eq!(v["path"], path.display().to_string());
    assert_eq!(v["branch"], "feature/app-1");
    assert_eq!(v["base"], "trunk");
    assert_eq!(v["head"], tip.as_str());
    assert_eq!(v["detached"], false);
    assert_ne!(tip, local);
    assert_eq!(
        sb.git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "feature/app-1"
    );
    assert!(!path.join("unpushed.txt").exists());
    assert_eq!(exclude_lines(&sb), 1);
    assert_eq!(sb.git(&sb.work, &["status", "--porcelain"]), "");

    // Asked again, nothing moves, even with the remote ahead.
    advance_remote(&sb, "trunk");
    let before = sb.git(&sb.work, &["rev-parse", "origin/trunk"]);
    let v = add(&sb, "APP-1", "feature/app-1");
    assert_eq!(v["verdict"], "EXISTS");
    assert_eq!(v["branch"], "feature/app-1");
    assert_eq!(v["base"], serde_json::Value::Null);
    assert_eq!(v["head"], tip.as_str());
    assert_eq!(sb.git(&sb.work, &["rev-parse", "origin/trunk"]), before);

    let v = add(&sb, "APP-2", "feature/app-2");
    assert_eq!(v["verdict"], "CREATED");
    assert_eq!(exclude_lines(&sb), 1, "the exclude line is written once");
}

#[test]
fn add_text_block_and_explicit_base() {
    let sb = Sandbox::new();
    let tip = advance_remote(&sb, "develop");
    let out = sb.ship(&[
        "worktree", "add", "x", "--branch", "topic", "--base", "develop",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("STATE: CREATED\nId: x\nPath: "), "{text}");
    assert!(text.contains("\nBranch: topic\nBase: develop\n"), "{text}");
    assert!(text.contains(&format!("\nHead: {tip}\n")), "{text}");
    assert!(text.ends_with("Detached: no\n"), "{text}");
}

#[test]
fn a_local_branch_named_like_the_remote_one_does_not_win() {
    let sb = Sandbox::new();
    let tip = sb.git(&sb.work, &["rev-parse", "origin/trunk"]);
    sb.git(&sb.work, &["checkout", "-b", "shadow"]);
    let local = commit_locally(&sb, "shadow.txt");
    sb.git(&sb.work, &["branch", "origin/trunk", &local]);
    let v = add(&sb, "x", "topic");
    assert_eq!(v["head"], tip.as_str());
}

#[test]
fn an_exclude_file_without_a_final_newline_stays_intact() {
    let sb = Sandbox::new();
    fs::write(exclude(&sb), "scratch.txt").unwrap();
    add(&sb, "x", "topic");
    assert_eq!(
        fs::read_to_string(exclude(&sb)).unwrap(),
        "scratch.txt\n.agent-work/\n"
    );
}

#[test]
fn an_ignored_workspace_is_not_excluded_again() {
    let sb = Sandbox::new();
    sb.write(".gitignore", ".agent-work/\n");
    sb.git(&sb.work, &["add", ".gitignore"]);
    sb.git(&sb.work, &["commit", "-m", "ignore"]);
    add(&sb, "x", "topic");
    assert_eq!(exclude_lines(&sb), 0);
}

#[test]
fn add_at_pins_a_detached_commit() {
    let sb = Sandbox::new();
    let first = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    commit_locally(&sb, "later.txt");
    let branches = sb.git(&sb.work, &["branch", "--list"]);

    let out = sb.ship(&["--json", "worktree", "add", "pin", "--at", &first]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "CREATED");
    assert_eq!(v["branch"], serde_json::Value::Null);
    assert_eq!(v["base"], serde_json::Value::Null);
    assert_eq!(v["head"], first.as_str());
    assert_eq!(v["detached"], true);
    let path = tree_path(&sb, "pin");
    assert_eq!(sb.git(&path, &["rev-parse", "HEAD"]), first);
    assert_eq!(exclude_lines(&sb), 1);
    let now = sb.git(&sb.work, &["branch", "--list"]);
    assert_eq!(
        now.lines().filter(|l| !l.contains("(HEAD")).count(),
        branches.lines().count(),
        "no branch created: {now}"
    );

    let again = json(&sb.ship(&["--json", "worktree", "add", "pin", "--at", &first]));
    assert_eq!(again["verdict"], "EXISTS");
    assert_eq!(again["detached"], true);
}

#[test]
fn add_at_fetches_a_commit_it_does_not_have_and_reports_an_unknown_one() {
    let sb = Sandbox::new();
    let tip = advance_remote(&sb, "elsewhere");
    let out = sb.ship(&["--json", "worktree", "add", "pin", "--at", &tip]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["head"], tip.as_str());

    let unknown = "0123456789012345678901234567890123456789";
    let out = sb.ship(&["--json", "worktree", "add", "nope", "--at", unknown]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    assert_eq!(json(&out)["kind"], "not_found");
    assert!(!tree_path(&sb, "nope").exists());
}

#[test]
fn add_from_inside_a_worktree_lands_under_the_main_root() {
    let sb = Sandbox::new();
    add(&sb, "one", "topic-one");
    let inside = tree_path(&sb, "one");
    let dir = inside.to_str().unwrap();

    let out = sb.ship(&[
        "--json",
        "-C",
        dir,
        "worktree",
        "add",
        "two",
        "--branch",
        "topic-two",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["path"], tree_path(&sb, "two").display().to_string());
    assert!(tree_path(&sb, "two").join("README.md").exists());
    assert!(!inside.join(".agent-work").exists());
    assert_eq!(exclude_lines(&sb), 1);

    // `--at HEAD` means the caller's HEAD, not the main worktree's.
    fs::write(inside.join("n.txt"), "n").unwrap();
    sb.git(&inside, &["add", "n.txt"]);
    sb.git(&inside, &["commit", "-m", "in the worktree"]);
    let head = sb.git(&inside, &["rev-parse", "HEAD"]);
    let v = json(&sb.ship(&[
        "--json", "-C", dir, "worktree", "add", "pin", "--at", "HEAD",
    ]));
    assert_eq!(v["head"], head.as_str());

    let v = json(&sb.ship(&["--json", "-C", dir, "worktree", "list"]));
    assert_eq!(v["items"].as_array().unwrap().len(), 3);
}

#[test]
fn bad_input_is_exit_2() {
    let sb = Sandbox::new();
    for id in [".", "..", "a/b", "a b", "../x"] {
        let out = sb.ship(&["--json", "worktree", "add", id, "--branch", "topic"]);
        assert_eq!(code(&out), 2, "{id}: {}", stderr(&out));
        assert_eq!(json(&out)["kind"], "invalid_input", "{id}");
        let out = sb.ship(&["worktree", "remove", id]);
        assert_eq!(code(&out), 2, "{id}: {}", stderr(&out));
    }
    for args in [
        vec!["worktree", "add", "x"],
        vec!["worktree", "add", "x", "--branch", "a", "--at", "HEAD"],
        vec!["worktree", "add", "x", "--at", "HEAD", "--base", "trunk"],
        vec!["worktree", "add", "x", "--at=--force"],
        vec!["worktree", "add", "x", "--branch=--force"],
        vec!["worktree", "add", "x", "--branch", "a..b"],
        vec![
            "worktree",
            "add",
            "x",
            "--branch",
            "a",
            "--base=+trunk:trunk",
        ],
        vec![
            "worktree",
            "add",
            "x",
            "--branch",
            "a",
            "--remote=--upload-pack=x",
        ],
        vec![
            "worktree", "add", "x", "--branch", "a", "--remote", "nowhere",
        ],
    ] {
        let out = sb.ship(&args);
        assert_eq!(code(&out), 2, "{args:?}: {}", stderr(&out));
    }
    assert!(!sb.work.join(".agent-work").exists());
}

#[test]
fn add_refuses_what_it_would_have_to_overwrite() {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["branch", "taken"]);
    let out = sb.ship(&["--json", "worktree", "add", "x", "--branch", "taken"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert_eq!(json(&out)["kind"], "refused_state");

    sb.write(".agent-work/worktrees/y/note.txt", "keep me\n");
    let out = sb.ship(&["--json", "worktree", "add", "y", "--branch", "topic"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(sb.work.join(".agent-work/worktrees/y/note.txt").exists());
}

#[test]
fn a_registered_tree_whose_directory_is_gone_is_not_reported_as_existing() {
    let sb = Sandbox::new();
    add(&sb, "x", "topic");
    fs::remove_dir_all(tree_path(&sb, "x")).unwrap();
    let out = sb.ship(&["--json", "worktree", "add", "x", "--branch", "topic"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(json(&out)["hint"]
        .as_str()
        .unwrap()
        .contains("ship worktree remove x"));
    let out = sb.ship(&["--json", "worktree", "remove", "x"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["verdict"], "REMOVED");
}

#[test]
fn remove_takes_a_clean_tree_and_keeps_its_branch() {
    let sb = Sandbox::new();
    add(&sb, "x", "topic");
    let out = sb.ship(&["--json", "worktree", "remove", "x"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["schema"], "ship/worktree.remove@1");
    assert_eq!(v["verdict"], "REMOVED");
    assert_eq!(v["branch"], "topic");
    assert!(!tree_path(&sb, "x").exists());
    assert_eq!(sb.git(&sb.work, &["branch", "--list", "topic"]), "topic");

    let out = sb.ship(&["worktree", "remove", "x"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).starts_with("STATE: ALREADY_REMOVED\n"));
}

#[test]
fn remove_works_from_inside_the_tree_it_removes() {
    let sb = Sandbox::new();
    add(&sb, "x", "topic");
    let path = tree_path(&sb, "x");
    let out = sb.ship(&["-C", path.to_str().unwrap(), "worktree", "remove", "x"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(!path.exists());
}

fn assert_refused(sb: &Sandbox, path: &Path) {
    let out = sb.ship(&["--json", "worktree", "remove", "x"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["kind"], "refused_state");
    let hint = v["hint"].as_str().unwrap();
    assert!(
        hint.contains(&format!("git -C {} status --short", path.display())),
        "{hint}"
    );
    assert!(path.join("README.md").exists());
}

#[test]
fn remove_refuses_a_dirty_or_locked_tree_and_leaves_it() {
    let sb = Sandbox::new();
    add(&sb, "x", "topic");
    let path = tree_path(&sb, "x");
    fs::write(path.join("wip.txt"), "wip\n").unwrap();
    assert_refused(&sb, &path);
    assert!(path.join("wip.txt").exists());

    // The dry run tells the same story.
    let out = sb.ship(&["--dry-run", "worktree", "remove", "x"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));

    fs::remove_file(path.join("wip.txt")).unwrap();
    sb.git(
        &sb.work,
        &[
            "worktree",
            "lock",
            path.to_str().unwrap(),
            "--reason",
            "busy",
        ],
    );
    assert_refused(&sb, &path);
}

#[test]
fn list_shows_only_the_agent_worktrees() {
    let sb = Sandbox::new();
    let out = sb.ship(&["--json", "worktree", "list"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["schema"], "ship/worktree.list@1");
    assert_eq!(v["verdict"], "EMPTY");
    assert_eq!(v["items"], serde_json::json!([]));

    let first = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    add(&sb, "b", "topic");
    assert_eq!(code(&sb.ship(&["worktree", "add", "a", "--at", &first])), 0);
    let outside = sb.home.join("outside");
    sb.git(
        &sb.work,
        &["worktree", "add", "--detach", outside.to_str().unwrap()],
    );

    let v = json(&sb.ship(&["--json", "worktree", "list"]));
    assert_eq!(v["verdict"], "OK");
    assert_eq!(
        v["items"],
        serde_json::json!([
            {"id": "a", "path": tree_path(&sb, "a").display().to_string(),
             "branch": null, "head": first, "detached": true},
            {"id": "b", "path": tree_path(&sb, "b").display().to_string(),
             "branch": "topic", "head": first, "detached": false},
        ])
    );
    let text = stdout(&sb.ship(&["worktree", "list"]));
    assert!(text.starts_with("STATE: OK\nWorktrees: 2\n"), "{text}");
    assert!(
        text.contains(&format!("  - a (detached) {first}\n")),
        "{text}"
    );
}

#[test]
fn dry_run_changes_nothing() {
    let sb = Sandbox::new();
    fs::write(exclude(&sb), "keep\n").unwrap();
    let tracking = sb.git(&sb.work, &["rev-parse", "origin/trunk"]);
    let tip = advance_remote(&sb, "trunk");

    let out = sb.ship(&["--dry-run", "worktree", "add", "x", "--branch", "topic"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("would run: git fetch origin trunk\n"),
        "{text}"
    );
    assert!(text.contains("would append: .agent-work/ to "), "{text}");
    assert!(text.contains("would run: git worktree add "), "{text}");
    assert!(text.contains("STATE: CREATED\n"), "{text}");
    assert!(!sb.work.join(".agent-work").exists());
    assert_eq!(fs::read_to_string(exclude(&sb)).unwrap(), "keep\n");
    assert_eq!(sb.git(&sb.work, &["branch", "--list", "topic"]), "");
    assert_eq!(sb.git(&sb.work, &["rev-parse", "origin/trunk"]), tracking);

    // A commit that is not here: the fetch is only announced.
    let out = sb.ship(&["--dry-run", "worktree", "add", "y", "--at", &tip]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("would run: git fetch origin\n"));
    assert_eq!(sb.git(&sb.work, &["rev-parse", "origin/trunk"]), tracking);
    assert!(!sb.work.join(".agent-work").exists());

    add(&sb, "z", "real");
    let lines = exclude_lines(&sb);
    let out = sb.ship(&["--dry-run", "worktree", "remove", "z"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("would run: git worktree remove "), "{text}");
    assert!(text.contains("would run: git worktree prune\n"), "{text}");
    assert!(tree_path(&sb, "z").join("README.md").exists());
    assert_eq!(exclude_lines(&sb), lines);
}
