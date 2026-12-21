//! `ship size`, end to end against a throwaway repository and a local bare
//! remote (default branch `trunk`).

mod common;
use common::{code, json, stderr, stdout, Sandbox};
use std::path::Path;

/// Commit a file of `lines` lines on the branch checked out in `dir`.
fn commit_lines(sb: &Sandbox, dir: &Path, name: &str, lines: usize) {
    std::fs::write(dir.join(name), "x\n".repeat(lines)).unwrap();
    sb.git(dir, &["add", name]);
    sb.git(dir, &["commit", "-m", &format!("add {name}")]);
}

/// A new branch from `trunk` with one file of `lines` lines, unpushed.
fn branch(sb: &Sandbox, name: &str, lines: usize) {
    sb.git(&sb.work, &["checkout", "-b", name]);
    commit_lines(sb, &sb.work, &format!("{name}.txt"), lines);
}

fn total(sb: &Sandbox, args: &[&str]) -> u64 {
    let mut full = vec!["--json", "size"];
    full.extend(args);
    let out = sb.ship(&full);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    json(&out)["total"].as_u64().unwrap()
}

#[test]
fn within_budget_prints_the_exact_count() {
    let sb = Sandbox::new();
    branch(&sb, "feat", 40);
    let out = sb.ship(&["size"]);
    assert_eq!(code(&out), 0);
    let text = stdout(&out);
    assert!(text.contains("STATE: WITHIN_BUDGET"), "{text}");
    assert!(text.contains("diff: 40/1000"), "{text}");
    assert_eq!(total(&sb, &[]), 40);
}

#[test]
fn over_budget_exits_4_and_a_large_budget_exits_0() {
    let sb = Sandbox::new();
    branch(&sb, "feat", 200);
    let out = sb.ship(&["size", "--budget", "10"]);
    assert_eq!(code(&out), 4);
    assert!(
        stderr(&out).contains("OVER BUDGET: 200/10"),
        "{}",
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("STATE: OVER_BUDGET"),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out).contains("  - feat.txt 200"),
        "{}",
        stdout(&out)
    );
    assert_eq!(code(&sb.ship(&["size", "--budget", "100000"])), 0);
}

#[test]
fn json_over_budget_prints_only_the_error() {
    let sb = Sandbox::new();
    branch(&sb, "feat", 200);
    let out = sb.ship(&["--json", "size", "--budget", "10"]);
    assert_eq!(code(&out), 4);
    let doc = json(&out);
    assert_eq!(doc["schema"], "ship/error@1");
    assert_eq!(doc["kind"], "refused_state");
}

#[test]
fn the_report_lists_at_most_five_largest_files() {
    let sb = Sandbox::new();
    branch(&sb, "feat", 1);
    for n in 1..=6 {
        commit_lines(&sb, &sb.work, &format!("f{n}.txt"), n + 1);
    }
    let text = stdout(&sb.ship(&["size"]));
    assert_eq!(text.matches("\n  - ").count(), 5, "{text}");
    assert!(!text.contains("feat.txt"), "{text}");
}

#[test]
fn lockfiles_and_snapshots_add_nothing() {
    let sb = Sandbox::new();
    branch(&sb, "feat", 7);
    commit_lines(&sb, &sb.work, "Cargo.lock", 500);
    commit_lines(&sb, &sb.work, "x.snap", 500);
    assert_eq!(total(&sb, &[]), 7);
}

#[test]
fn lockfiles_under_non_ascii_and_quoted_paths_add_nothing() {
    let sb = Sandbox::new();
    branch(&sb, "feat", 1);
    std::fs::create_dir(sb.work.join("dir-\u{142}")).unwrap();
    commit_lines(&sb, &sb.work, "dir-\u{142}/yarn.lock", 500);
    // `"` is not a valid Windows file name character.
    #[cfg(unix)]
    {
        std::fs::create_dir(sb.work.join("sub\"q")).unwrap();
        commit_lines(&sb, &sb.work, "sub\"q/Cargo.lock", 50);
    }
    commit_lines(&sb, &sb.work, "\u{17c}.rs", 7);
    let out = sb.ship(&["--json", "size"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["total"], 8);
    let paths: Vec<String> = json(&out)["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect();
    assert!(paths.contains(&"\u{17c}.rs".to_string()), "{paths:?}");
}

#[test]
fn renames_with_braces_report_the_new_path() {
    let sb = Sandbox::new();
    std::fs::create_dir_all(sb.work.join("src/x{1")).unwrap();
    commit_lines(&sb, &sb.work, "src/x{1/f.rs", 20);
    sb.git(&sb.work, &["push", "origin", "HEAD:trunk"]);
    sb.git(&sb.work, &["checkout", "-b", "feat"]);
    std::fs::create_dir_all(sb.work.join("src/y}")).unwrap();
    sb.git(&sb.work, &["mv", "src/x{1/f.rs", "src/y}/f.rs"]);
    sb.git(&sb.work, &["commit", "-m", "move"]);
    let out = sb.ship(&["--json", "size"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["files"][0]["path"], "src/y}/f.rs");
}

#[test]
fn a_trunk_commit_pushed_after_branching_does_not_count() {
    let sb = Sandbox::new();
    branch(&sb, "feat", 5);
    sb.git(&sb.work, &["checkout", "trunk"]);
    commit_lines(&sb, &sb.work, "later.txt", 300);
    sb.git(&sb.work, &["push", "origin", "trunk"]);
    sb.git(&sb.work, &["checkout", "feat"]);
    assert_eq!(total(&sb, &[]), 5);
}

/// `parent` (30 lines) pushed, then `child` (8 lines) on top of it.
fn stack(sb: &Sandbox) {
    branch(sb, "parent", 30);
    sb.git(&sb.work, &["push", "-u", "origin", "parent"]);
    branch(sb, "child", 8);
}

#[test]
fn a_pushed_parent_base_counts_only_the_child() {
    let sb = Sandbox::new();
    stack(&sb);
    assert_eq!(total(&sb, &["--base", "parent"]), 8);
}

#[test]
fn a_deleted_parent_falls_back_to_trunk_with_a_warning() {
    let sb = Sandbox::new();
    stack(&sb);
    sb.git(&sb.remote, &["branch", "-D", "parent"]);
    let out = sb.ship(&["--json", "size", "--base", "parent"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stderr(&out).contains("warning:"), "{}", stderr(&out));
    assert!(stderr(&out).contains("measuring against `origin/trunk`"));
    assert_eq!(json(&out)["total"], 38);
}

#[test]
fn an_unreachable_remote_keeps_the_local_base() {
    let sb = Sandbox::new();
    stack(&sb);
    sb.git(&sb.work, &["remote", "set-url", "origin", "/nonexistent/x"]);
    let out = sb.ship(&["--json", "size", "--base", "parent"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["base"], "parent");
    assert_eq!(json(&out)["total"], 8);
}

#[test]
fn a_tail_matching_remote_ref_is_not_the_base() {
    let sb = Sandbox::new();
    stack(&sb);
    sb.git(&sb.remote, &["branch", "x/refs/heads/parent", "parent"]);
    sb.git(&sb.remote, &["branch", "-D", "parent"]);
    let out = sb.ship(&["--json", "size", "--base", "parent"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stderr(&out).contains("warning:"), "{}", stderr(&out));
    assert_eq!(json(&out)["total"], 38);
}

#[test]
fn an_unknown_remote_is_invalid_input() {
    let sb = Sandbox::new();
    let out = sb.ship(&["size", "--remote", "nosuch", "--base", "trunk"]);
    assert_eq!(code(&out), 2);
    assert!(stderr(&out).contains("does not exist"), "{}", stderr(&out));
}
