//! `ship rebase`, end to end against a throwaway repository and a local bare
//! remote (remote default branch `trunk`). No forge is involved.

mod common;
use common::{assert_gate_keys_null, code, json, stderr, Sandbox};

/// Commit a new file on the branch checked out in `dir`.
fn commit_file(sb: &Sandbox, dir: &std::path::Path, name: &str, content: &str) {
    std::fs::write(dir.join(name), content).unwrap();
    sb.git(dir, &["add", name]);
    sb.git(dir, &["commit", "-m", &format!("add {name}")]);
}

/// A second clone of the remote, the way a teammate or the forge sees it.
fn other_clone(sb: &Sandbox) -> std::path::PathBuf {
    let other = sb.home.join("other");
    if !other.exists() {
        let remote = sb.remote.to_str().unwrap();
        sb.git(&sb.home, &["clone", remote, other.to_str().unwrap()]);
    }
    sb.git(&other, &["fetch", "origin"]);
    other
}

/// `parent` (2 commits) and `child` (2 more) are pushed; then `parent` lands
/// in `trunk` from the second clone, squashed or as a merge commit. The work
/// clone stays on `child`, which has not seen it. Returns the parent's tip.
fn stack(sb: &Sandbox, squash: bool) -> String {
    sb.git(&sb.work, &["checkout", "-b", "parent"]);
    commit_file(sb, &sb.work, "p1", "p1\n");
    commit_file(sb, &sb.work, "p2", "p2\n");
    sb.git(&sb.work, &["push", "-u", "origin", "parent"]);
    let tip = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    sb.git(&sb.work, &["checkout", "-b", "child"]);
    commit_file(sb, &sb.work, "c1", "c1\n");
    commit_file(sb, &sb.work, "c2", "c2\n");
    sb.git(&sb.work, &["push", "-u", "origin", "child"]);
    land_parent(sb, squash);
    tip
}

fn land_parent(sb: &Sandbox, squash: bool) {
    let other = other_clone(sb);
    sb.git(&other, &["checkout", "-B", "trunk", "origin/trunk"]);
    if squash {
        sb.git(&other, &["merge", "--squash", "origin/parent"]);
        sb.git(&other, &["commit", "-m", "parent (squashed)"]);
    } else {
        sb.git(
            &other,
            &["merge", "--no-ff", "-m", "merge parent", "origin/parent"],
        );
    }
    sb.git(&other, &["push", "origin", "trunk"]);
}

fn remote_sha(sb: &Sandbox, branch: &str) -> String {
    let out = sb.git(
        &sb.work,
        &["ls-remote", "origin", &format!("refs/heads/{branch}")],
    );
    out.split_whitespace().next().unwrap().to_string()
}

/// Run `ship --json rebase <args>`; the exit code and the JSON it printed.
fn rebase_json(sb: &Sandbox, args: &[&str]) -> (i32, serde_json::Value) {
    let mut full = vec!["--json", "rebase"];
    full.extend(args);
    let out = sb.ship(&full);
    (code(&out), json(&out))
}

/// A teammate pushes one more commit to `child`; returns its sha.
fn push_theirs(sb: &Sandbox) -> String {
    let other = other_clone(sb);
    sb.git(&other, &["checkout", "-B", "child", "origin/child"]);
    commit_file(sb, &other, "theirs", "theirs\n");
    sb.git(&other, &["push", "origin", "child"]);
    sb.git(&other, &["rev-parse", "HEAD"])
}

/// Trunk edits the parent's `p1` after the squash, as an ordinary follow-up.
fn trunk_edits_p1(sb: &Sandbox) {
    let other = other_clone(sb);
    sb.git(&other, &["checkout", "-B", "trunk", "origin/trunk"]);
    std::fs::write(other.join("p1"), "edited\n").unwrap();
    sb.git(&other, &["commit", "-am", "edit p1"]);
    sb.git(&other, &["push", "origin", "trunk"]);
}

#[test]
fn rebases_the_child_onto_trunk_after_either_kind_of_merge() {
    for squash in [true, false] {
        let sb = Sandbox::new();
        let tip = stack(&sb, squash);
        let trunk = remote_sha(&sb, "trunk");
        let out = sb.ship(&["--json", "rebase", "--onto", "trunk", "--from", &tip]);
        assert_eq!(code(&out), 0, "squash={squash}: {}", stderr(&out));
        let v = json(&out);
        assert_eq!(v["schema"], "ship/rebase@1");
        assert_eq!(v["verdict"], "REBASED");
        assert_eq!(v["pushed"], true);
        assert_eq!(sb.git(&sb.work, &["status", "--porcelain"]), "");
        let own = sb.git(&sb.work, &["log", "--format=%s", "origin/trunk..child"]);
        assert_eq!(own, "add c2\nadd c1", "squash={squash}");
        sb.git(&sb.work, &["fetch", "origin"]);
        assert_eq!(sb.git(&sb.work, &["rev-parse", "origin/child"]), v["head"]);
        sb.git(
            &sb.work,
            &["merge-base", "--is-ancestor", "origin/trunk", "HEAD"],
        );
        assert_eq!(remote_sha(&sb, "trunk"), trunk);
    }
}

#[test]
fn a_stale_lease_is_refused_and_the_remote_branch_is_untouched() {
    let sb = Sandbox::new();
    let tip = stack(&sb, true);
    let theirs = push_theirs(&sb);

    let (exit, v) = rebase_json(&sb, &["--onto", "trunk", "--from", &tip]);
    assert_eq!(exit, 4);
    assert_eq!(v["verdict"], "STALE_LEASE");
    assert_eq!(v["pushed"], false);
    assert_eq!(remote_sha(&sb, "child"), theirs);
}

/// (case, setup, args after `rebase` with `TIP` for the parent tip, exit, kind,
/// a substring of the error: proves which of ship's own checks refused)
type Refusal = (
    &'static str,
    fn(&Sandbox),
    &'static [&'static str],
    i32,
    &'static str,
    &'static str,
);

fn on_trunk_with_a_commit(sb: &Sandbox) {
    sb.git(&sb.work, &["checkout", "trunk"]);
    commit_file(sb, &sb.work, "t1", "t1\n");
}

/// The remote `branch` gets a commit the child never had, then the child merges trunk.
fn sync_with_unrelated_branch(sb: &Sandbox, branch: &str, start: &str) {
    let other = other_clone(sb);
    sb.git(&other, &["checkout", "-B", branch, start]);
    commit_file(sb, &other, "extra", "extra\n");
    sb.git(&other, &["push", "-u", "origin", branch]);
    sb.git(&sb.work, &["fetch", "origin"]);
    sb.git(&sb.work, &["merge", "-m", "sync", "origin/trunk"]);
}

const REFUSALS: [Refusal; 13] = [
    (
        "dirty tree",
        |sb| sb.write("c1", "x\n"),
        &["--onto=trunk", "--from=TIP"],
        4,
        "refused_state",
        "not clean",
    ),
    (
        "default branch",
        on_trunk_with_a_commit,
        &["--onto=trunk", "--from=HEAD~1"],
        4,
        "refused_state",
        "never rewrites",
    ),
    (
        "onto is the branch",
        |_| (),
        &["--onto=child", "--from=TIP"],
        4,
        "refused_state",
        "never rewrites",
    ),
    (
        "not an ancestor",
        |sb| drop(sb.git(&sb.work, &["fetch", "origin"])),
        &["--onto=trunk", "--from=origin/trunk"],
        2,
        "invalid_input",
        "not an ancestor",
    ),
    (
        "synced, from never in the branch",
        |sb| sync_with_unrelated_branch(sb, "parent", "origin/parent"),
        &["--onto=trunk", "--from=origin/parent"],
        2,
        "invalid_input",
        "not an ancestor",
    ),
    (
        "unrelated from, branch holds trunk",
        |sb| sync_with_unrelated_branch(sb, "other", "origin/trunk"),
        &["--onto=trunk", "--from=origin/other"],
        2,
        "invalid_input",
        "not an ancestor",
    ),
    (
        "option-like onto",
        |_| (),
        &["--onto=-x", "--from=TIP"],
        2,
        "invalid_input",
        "looks like an option",
    ),
    (
        "option-like from",
        |_| (),
        &["--onto=trunk", "--from=-x"],
        2,
        "invalid_input",
        "looks like an option",
    ),
    (
        "unresolvable from",
        |_| (),
        &["--onto=trunk", "--from=deadbeef"],
        2,
        "invalid_input",
        "not a commit here",
    ),
    (
        "nothing to replay: HEAD",
        |_| (),
        &["--onto=trunk", "--from=HEAD"],
        2,
        "invalid_input",
        "no commit",
    ),
    (
        "nothing to replay: branch",
        |_| (),
        &["--onto=trunk", "--from=child"],
        2,
        "invalid_input",
        "no commit",
    ),
    (
        "nothing to replay: tracking",
        |_| (),
        &["--onto=trunk", "--from=origin/child"],
        2,
        "invalid_input",
        "no commit",
    ),
    (
        "onto missing on the remote",
        |_| (),
        &["--onto=nosuch", "--from=TIP"],
        2,
        "invalid_input",
        "",
    ),
];

#[test]
fn refuses_what_it_must_not_touch() {
    for (name, setup, args, expected, kind, why) in REFUSALS {
        let sb = Sandbox::new();
        let tip = stack(&sb, true);
        setup(&sb);
        let (head, remote) = (
            sb.git(&sb.work, &["rev-parse", "HEAD"]),
            remote_sha(&sb, "child"),
        );
        let args: Vec<String> = args.iter().map(|a| a.replace("TIP", &tip)).collect();
        let (exit, v) = rebase_json(&sb, &args.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(exit, expected, "{name}: {v}");
        assert_eq!(v["kind"], kind, "{name}: {v}");
        let error = v["error"].as_str().unwrap_or_default();
        assert!(error.contains(why), "{name}: {error}");
        let hint = v["hint"].as_str().unwrap_or_default();
        assert!(
            !hint.contains("worktree") && !hint.contains("--base"),
            "{name}: {hint}"
        );
        assert_eq!(sb.git(&sb.work, &["rev-parse", "HEAD"]), head, "{name}");
        assert_eq!(remote_sha(&sb, "child"), remote, "{name}");
    }
}

#[test]
fn an_option_like_or_unknown_remote_runs_nothing() {
    let sb = Sandbox::new();
    let tip = stack(&sb, true);
    let marker = sb.home.join("pwned");
    let evil = format!("--remote=--upload-pack=touch {};", marker.display());
    for (remote, hint) in [
        (evil.as_str(), "ship rebase"),
        ("--remote=nosuch", "git remote -v"),
    ] {
        let out = sb.ship(&[
            "--json",
            "rebase",
            "--onto=trunk",
            &format!("--from={tip}"),
            remote,
        ]);
        assert_eq!(code(&out), 2, "{remote}: {}", stderr(&out));
        assert_eq!(json(&out)["kind"], "invalid_input");
        assert!(
            json(&out)["hint"].as_str().unwrap().contains(hint),
            "{remote}"
        );
    }
    assert!(!marker.exists());
}

#[test]
fn a_fetched_but_unmerged_remote_commit_is_never_overwritten() {
    let sb = Sandbox::new();
    let tip = stack(&sb, true);
    let theirs = push_theirs(&sb);
    sb.git(&sb.work, &["fetch", "origin"]);

    let out = sb.ship(&["--json", "rebase", "--onto=trunk", &format!("--from={tip}")]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert_eq!(json(&out)["kind"], "refused_state");
    assert_eq!(remote_sha(&sb, "child"), theirs);
}

#[test]
fn a_rebased_branch_that_was_not_pushed_is_pushed_by_a_rerun() {
    for squash in [true, false] {
        let sb = Sandbox::new();
        let tip = stack(&sb, squash);
        let args = ["--onto=trunk", &format!("--from={tip}"), "--no-push"];
        let (exit, v) = rebase_json(&sb, &args);
        assert_eq!(
            (exit, &v["verdict"], &v["pushed"]),
            (0, &"REBASED".into(), &false.into())
        );
        let again = ["--onto=trunk", &format!("--from={tip}")];
        let (exit, v) = rebase_json(&sb, &again);
        assert_eq!(
            (exit, &v["verdict"], &v["pushed"]),
            (0, &"REBASED".into(), &true.into())
        );
        let head = sb.git(&sb.work, &["rev-parse", "HEAD"]);
        assert_eq!(remote_sha(&sb, "child"), head, "squash={squash}");
        assert_eq!(rebase_json(&sb, &again).1["verdict"], "UP_TO_DATE");
    }
}

/// Everything a text-mode `ship rebase` printed.
fn printed(sb: &Sandbox, args: &[&str]) -> (i32, String) {
    let mut full = vec!["rebase"];
    full.extend(args);
    let out = sb.ship(&full);
    let both = [&out.stdout, &out.stderr].map(|b| String::from_utf8_lossy(b).into_owned());
    (code(&out), both.join("\n"))
}

/// The pre-rebase tip, then the output of the run that ends in a refusal (exit 4).
fn refused_run(sb: &Sandbox, args: &[&str], previous: String) -> (String, String) {
    let (exit, text) = printed(sb, args);
    assert_eq!(exit, 4, "{text}");
    (previous, text)
}

/// A teammate pushes, then the first run is refused with `STALE_LEASE`.
fn stale_on_first_run(sb: &Sandbox, tip: &str) -> (String, String) {
    let previous = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    push_theirs(sb);
    refused_run(sb, &["--onto=trunk", &format!("--from={tip}")], previous)
}

/// `--no-push` rebases first; a teammate pushes; the re-run is refused.
fn stale_after_local_rebase(sb: &Sandbox, tip: &str) -> (String, String) {
    let previous = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    let from = format!("--from={tip}");
    assert_eq!(printed(sb, &["--onto=trunk", &from, "--no-push"]).0, 0);
    push_theirs(sb);
    refused_run(sb, &["--onto=trunk", &from], previous)
}

/// As above, but the clone fetched the teammate's commit before the re-run.
fn refused_after_fetch(sb: &Sandbox, tip: &str) -> (String, String) {
    let previous = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    let from = format!("--from={tip}");
    assert_eq!(printed(sb, &["--onto=trunk", &from, "--no-push"]).0, 0);
    push_theirs(sb);
    sb.git(&sb.work, &["fetch", "origin"]);
    refused_run(sb, &["--onto=trunk", &from], previous)
}

/// The `ship rebase ...` command inside the backticks of the printed text,
/// as the arguments after `rebase`.
fn printed_command(text: &str) -> Vec<String> {
    let start = text.find("`ship rebase").expect(text) + 1;
    let len = text[start..].find('`').expect(text);
    let words = text[start..start + len].split_whitespace();
    words.skip(2).map(String::from).collect()
}

/// Follow the printed recovery: back to the pre-rebase tip, merge the remote
/// branch there, then run the command ship printed, word for word.
fn recover(sb: &Sandbox, previous_head: &str, text: &str) {
    sb.git(&sb.work, &["reset", "--hard", previous_head]);
    sb.git(&sb.work, &["fetch", "origin"]);
    sb.git(&sb.work, &["merge", "--no-edit", "origin/child"]);
    let command = printed_command(text);
    let (exit, v) = rebase_json(sb, &command.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!((exit, &v["pushed"]), (0, &true.into()), "{command:?} {v}");
}

type Reach = fn(&Sandbox, &str) -> (String, String);

#[test]
fn the_printed_recovery_keeps_their_commit_and_not_the_parents() {
    let ways: [Reach; 3] = [
        stale_on_first_run,
        stale_after_local_rebase,
        refused_after_fetch,
    ];
    for edit_p1 in [false, true] {
        for (way, reach) in ways.iter().enumerate() {
            let sb = Sandbox::new();
            let tip = stack(&sb, true);
            if edit_p1 {
                trunk_edits_p1(&sb);
            }
            let (previous, text) = reach(&sb, &tip);
            recover(&sb, &previous, &text);
            let log = sb.git(&sb.work, &["log", "--format=%s", "origin/trunk..HEAD"]);
            let case = format!("edit_p1={edit_p1} way={way}");
            assert_eq!(log, "add theirs\nadd c2\nadd c1", "{case}");
            let head = sb.git(&sb.work, &["rev-parse", "HEAD"]);
            assert_eq!(remote_sha(&sb, "child"), head, "{case}");
        }
    }
}

#[test]
fn every_printed_rerun_names_onto_and_remote() {
    let sb = Sandbox::new();
    let tip = stack(&sb, true);
    push_theirs(&sb);
    let out = sb.ship(&["rebase", "--onto=trunk", &format!("--from={tip}")]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let want = format!("ship rebase --onto trunk --from {tip} --remote origin");
    assert!(text.contains(&want), "{text}");
}

#[test]
fn a_branch_never_pushed_is_pushed_and_created() {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["checkout", "-b", "fresh"]);
    commit_file(&sb, &sb.work, "f1", "f1\n");
    let out = sb.ship(&["--json", "rebase", "--onto=trunk", "--from=trunk"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        (json(&out)["verdict"].clone(), json(&out)["pushed"].clone()),
        ("REBASED".into(), true.into())
    );
    assert!(sb
        .git(&sb.work, &["ls-remote", "origin", "refs/heads/fresh"])
        .contains("fresh"));
}

#[test]
fn a_conflict_is_aborted_and_leaves_a_clean_tree() {
    let sb = Sandbox::new();
    let base = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    sb.git(&sb.work, &["checkout", "-b", "child"]);
    sb.write("README.md", "child\n");
    sb.git(&sb.work, &["commit", "-am", "child edit"]);
    sb.git(&sb.work, &["push", "-u", "origin", "child"]);
    let other = other_clone(&sb);
    sb.git(&other, &["checkout", "-B", "trunk", "origin/trunk"]);
    std::fs::write(other.join("README.md"), "trunk\n").unwrap();
    sb.git(&other, &["commit", "-am", "trunk edit"]);
    sb.git(&other, &["push", "origin", "trunk"]);

    let out = sb.ship(&["--json", "rebase", "--onto", "trunk", "--from", &base]);
    assert_eq!(code(&out), 3, "{}", stderr(&out));
    assert_eq!(json(&out)["verdict"], "CONFLICT");
    assert_eq!(json(&out)["conflicts"][0], "README.md");
    assert_eq!(sb.git(&sb.work, &["status", "--porcelain"]), "");
    assert!(!sb.work.join(".git/rebase-merge").exists());
}

#[test]
fn an_unreachable_remote_is_exit_1_not_invalid_input() {
    let sb = Sandbox::new();
    let tip = stack(&sb, true);
    let gone = sb.home.join("gone.git");
    sb.git(&sb.work, &["remote", "add", "gone", gone.to_str().unwrap()]);
    let args = ["--onto=trunk", &format!("--from={tip}"), "--remote=gone"];
    let (exit, v) = rebase_json(&sb, &args);
    assert_eq!((exit, &v["kind"]), (1, &"error".into()), "{v}");
}

/// The `rebase` arguments that move `child` onto `trunk`, plus `extra`.
fn gated_args<'a>(tip: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["--onto=trunk", tip];
    args.extend(extra);
    args
}

#[test]
fn a_rebase_within_budget_pushes_and_reports_the_size() {
    let sb = Sandbox::new();
    let tip = format!("--from={}", stack(&sb, true));
    let (exit, v) = rebase_json(&sb, &gated_args(&tip, &["--budget=10", "--base=trunk"]));
    assert_eq!(
        (exit, &v["verdict"], &v["pushed"]),
        (0, &"REBASED".into(), &true.into())
    );
    assert_eq!(v["size"]["total"], 2);
    assert_eq!(v["size"]["over"], false);
    assert_eq!(v.get("over_budget"), Some(&serde_json::Value::Null));
}

#[test]
fn a_rebase_over_budget_is_refused_then_pushed_with_a_reason() {
    let sb = Sandbox::new();
    let tip = format!("--from={}", stack(&sb, true));
    let before = remote_sha(&sb, "child");
    let args = gated_args(&tip, &["--budget=1", "--base=trunk"]);
    let out = sb.ship(&[&["rebase"][..], &args[..]].concat());
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(stderr(&out).contains("OVER BUDGET: 2/1"));
    assert!(stderr(&out).contains("--over-budget"));
    assert_eq!(remote_sha(&sb, "child"), before);
    let (exit, v) = rebase_json(
        &sb,
        &gated_args(
            &tip,
            &["--budget=1", "--base=trunk", "--over-budget=indivisible"],
        ),
    );
    assert_eq!(exit, 0);
    assert_eq!(v["over_budget"], "indivisible");
    assert_eq!(
        remote_sha(&sb, "child"),
        sb.git(&sb.work, &["rev-parse", "HEAD"])
    );
}

#[test]
fn a_rebase_without_a_budget_is_not_gated() {
    let sb = Sandbox::new();
    let tip = format!("--from={}", stack(&sb, true));
    let (exit, v) = rebase_json(&sb, &gated_args(&tip, &[]));
    assert_eq!(exit, 0);
    assert_gate_keys_null(&v);
    assert_eq!(v["pushed"], true);
}

#[test]
fn a_rebase_with_a_budget_but_no_base_skips_the_gate() {
    let sb = Sandbox::new();
    let tip = format!("--from={}", stack(&sb, true));
    let out = sb.ship(
        &[
            &["--json", "rebase"][..],
            &gated_args(&tip, &["--budget=1"])[..],
        ]
        .concat(),
    );
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stderr(&out).contains("size gate skipped: no base declared"));
    assert_gate_keys_null(&json(&out));
    assert_eq!(json(&out)["pushed"], true);
}

#[test]
fn a_rebase_that_does_not_publish_is_never_gated() {
    let sb = Sandbox::new();
    let tip = format!("--from={}", stack(&sb, true));
    let gated = ["--budget=1", "--base=trunk"];
    let (exit, v) = rebase_json(
        &sb,
        &gated_args(&tip, &[&gated[..], &["--no-push"]].concat()),
    );
    assert_eq!((exit, &v["verdict"]), (0, &"REBASED".into()), "{v}");
    assert_gate_keys_null(&v);
    sb.git(&sb.work, &["push", "--force", "origin", "child"]);
    let (exit, v) = rebase_json(&sb, &gated_args(&tip, &gated));
    assert_eq!((exit, &v["verdict"]), (0, &"UP_TO_DATE".into()), "{v}");
    assert_gate_keys_null(&v);
}

#[test]
fn a_dry_run_rebase_skips_the_gate_and_a_blank_reason_changes_nothing() {
    let sb = Sandbox::new();
    let tip = format!("--from={}", stack(&sb, true));
    let head = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    let args = gated_args(&tip, &["--budget=1", "--base=trunk"]);
    let out = sb.ship(&[&["--dry-run", "rebase"][..], &args[..]].concat());
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("size gate skipped: dry run"),
        "{}",
        stderr(&out)
    );
    let blank = gated_args(&tip, &["--budget=1", "--base=trunk", "--over-budget= "]);
    let out = sb.ship(&[&["rebase"][..], &blank[..]].concat());
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    assert_eq!(sb.git(&sb.work, &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_stacked_rebase_is_measured_against_its_parent() {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["checkout", "-b", "parent"]);
    sb.commit_lines(None, "big", 30);
    sb.git(&sb.work, &["push", "-u", "origin", "parent"]);
    let old_tip = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    sb.git(&sb.work, &["checkout", "-b", "child"]);
    commit_file(&sb, &sb.work, "c1", "c1\n");
    commit_file(&sb, &sb.work, "c2", "c2\n");
    sb.git(&sb.work, &["push", "-u", "origin", "child"]);
    let other = other_clone(&sb);
    sb.git(&other, &["checkout", "-B", "parent", "origin/parent"]);
    commit_file(&sb, &other, "p2", "p2\n");
    sb.git(&other, &["push", "origin", "parent"]);
    let from = format!("--from={old_tip}");
    let args = ["--onto=parent", &from, "--budget=10", "--base=parent"];
    let (exit, v) = rebase_json(&sb, &args);
    assert_eq!(exit, 0, "{v}");
    assert_eq!(v["size"]["total"], 2);
    assert_eq!(v["size"]["base"], "parent");
}
