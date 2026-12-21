//! End-to-end tests against a throwaway git repository with a local bare
//! remote. Nothing here reaches GitHub or Bitbucket: the forge commands are
//! exercised under `--dry-run`, which prints the `gh`/`twg` command instead
//! of running it.

use std::fs;
use std::process::Command;

mod common;
use common::{
    assert_gate_keys_null, assert_stderr_has, code, json, run, stderr, stdout, write_executable,
    Sandbox,
};

#[test]
fn default_branch_comes_from_the_remote() {
    let sb = Sandbox::new();
    let out = sb.ship(&["default-branch"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "trunk");

    let out = sb.ship(&["--json", "default-branch"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["default_branch"], "trunk");
}

#[test]
fn detect_from_urls_and_from_an_unsupported_remote() {
    let sb = Sandbox::new();
    let out = sb.ship(&["detect", "https://github.com/acme/widgets/pull/42"]);
    assert_eq!(code(&out), 0);
    let text = stdout(&out);
    assert!(text.contains("Forge: github\nTool: gh\n"), "{text}");
    assert!(text.contains("Repo: acme/widgets\nNumber: 42\n"), "{text}");

    let out = sb.ship(&[
        "--json",
        "detect",
        "https://bitbucket.org/team/app/pull-requests/7/overview",
    ]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["forge"], "bitbucket");
    assert_eq!(v["tool"], "twg");
    assert_eq!(v["url"], "https://bitbucket.org/team/app/pull-requests/7");

    let out = sb.ship(&["detect", "https://gitlab.com/a/b/-/merge_requests/1"]);
    assert_eq!(code(&out), 5, "{}", stderr(&out));

    // The sandbox remote is a local path: not a forge, exit 5.
    let out = sb.ship(&["detect"]);
    assert_eq!(code(&out), 5, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("unsupported forge"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn commit_strips_attribution_and_stages_named_paths() {
    let sb = Sandbox::new();
    sb.write("src/lib.rs", "pub fn f() {}\n");
    sb.write("notes.txt", "not staged\n");
    let out = sb.ship(&[
        "commit",
        "-m",
        "feat: add f",
        "-m",
        "Why: because.\n\nCo-Authored-By: Claude <noreply@anthropic.com>\nClaude-Session: https://claude.ai/code/session_1",
        "src/lib.rs",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("COMMIT: "), "{text}");
    let hash = text.lines().next().unwrap().trim_start_matches("COMMIT: ");
    assert!(
        hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit()),
        "{text}"
    );
    assert!(text.contains("Files: 1\n  src/lib.rs"), "{text}");
    assert!(
        stderr(&out).contains("dropped attribution line"),
        "{}",
        stderr(&out)
    );

    let body = sb.git(&sb.work, &["log", "-1", "--format=%B"]);
    assert_eq!(body, "feat: add f\n\nWhy: because.");
    let status = sb.git(&sb.work, &["status", "--porcelain"]);
    assert_eq!(status, "?? notes.txt");
}

#[test]
fn commit_refuses_nothing_staged_and_workspace_paths() {
    let sb = Sandbox::new();
    let out = sb.ship(&["commit", "-m", "empty"]);
    assert_eq!(code(&out), 1);
    assert!(
        stderr(&out).contains("nothing is staged"),
        "{}",
        stderr(&out)
    );

    sb.write(".agent-work/x.md", "x\n");
    let out = sb.ship(&["commit", "-m", "ws", ".agent-work/x.md"]);
    assert_eq!(code(&out), 1);
    assert!(
        stderr(&out).contains("refusing to stage"),
        "{}",
        stderr(&out)
    );

    let out = sb.ship(&[
        "commit",
        "-m",
        "Co-Authored-By: Claude <noreply@anthropic.com>",
        "--allow-empty",
    ]);
    assert_eq!(code(&out), 1);
    assert!(
        stderr(&out).contains("message is empty"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn commit_all_tracked_and_from_file() {
    let sb = Sandbox::new();
    sb.write("README.md", "changed\n");
    sb.write("new.txt", "untracked stays untracked\n");
    let msg = sb.work.join("msg.txt");
    fs::write(
        &msg,
        "docs: tweak readme\n\n🤖 Generated with Claude Code\n",
    )
    .unwrap();
    let out = sb.ship(&["commit", "-F", msg.to_str().unwrap(), "--all-tracked"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        sb.git(&sb.work, &["log", "-1", "--format=%B"]),
        "docs: tweak readme"
    );
    let status = sb.git(&sb.work, &["status", "--porcelain"]);
    assert!(status.contains("?? new.txt"), "{status}");
    assert!(!status.contains("README.md"), "{status}");
}

#[test]
fn push_sets_upstream_and_reaches_the_remote() {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["checkout", "-b", "feature"]);
    sb.write("f.txt", "1\n");
    sb.ship(&["commit", "-m", "feat: f", "f.txt"]);
    let out = sb.ship(&["push"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stdout(&out).starts_with("PUSHED: origin/feature\n"),
        "{}",
        stdout(&out)
    );
    let local = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    let remote = sb.git(&sb.remote, &["rev-parse", "feature"]);
    assert_eq!(local, remote);
    assert_eq!(
        sb.git(
            &sb.work,
            &["rev-parse", "--abbrev-ref", "feature@{upstream}"]
        ),
        "origin/feature"
    );
}

#[test]
fn sync_merges_the_base_and_pushes() {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["checkout", "-b", "feature"]);
    sb.write("f.txt", "feature\n");
    sb.ship(&["commit", "-m", "feat: f", "f.txt"]);
    sb.ship(&["push"]);
    sb.git(&sb.work, &["checkout", "trunk"]);
    sb.write("g.txt", "trunk\n");
    sb.ship(&["commit", "-m", "chore: g", "g.txt"]);
    sb.ship(&["push"]);
    sb.git(&sb.work, &["checkout", "feature"]);

    let out = sb.ship(&["sync"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("STATE: SYNCED\n"), "{text}");
    assert!(text.contains("Base: origin/trunk\n"), "{text}");
    assert!(text.contains("Pushed: yes"), "{text}");
    assert!(sb.work.join("g.txt").exists());
    assert_eq!(
        sb.git(&sb.work, &["rev-parse", "HEAD"]),
        sb.git(&sb.remote, &["rev-parse", "feature"])
    );

    let out = sb.ship(&["sync"]);
    assert_eq!(code(&out), 0);
    assert!(
        stdout(&out).starts_with("STATE: UP_TO_DATE\n"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn sync_conflict_is_aborted_and_exits_3() {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["checkout", "-b", "feature"]);
    sb.write("README.md", "feature\n");
    sb.ship(&["commit", "-m", "feat: readme", "README.md"]);
    sb.git(&sb.work, &["checkout", "trunk"]);
    sb.write("README.md", "trunk\n");
    sb.ship(&["commit", "-m", "docs: readme", "README.md"]);
    sb.ship(&["push"]);
    sb.git(&sb.work, &["checkout", "feature"]);

    let out = sb.ship(&["--json", "sync", "--base", "trunk", "--no-push"]);
    assert_eq!(code(&out), 3, "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["state"], "CONFLICT");
    assert_eq!(v["conflicts"], serde_json::json!(["README.md"]));
    assert!(
        !sb.work.join(".git/MERGE_HEAD").exists(),
        "merge was not aborted"
    );
    assert_eq!(sb.git(&sb.work, &["status", "--porcelain"]), "");
    assert_eq!(
        fs::read_to_string(sb.work.join("README.md")).unwrap(),
        "feature\n"
    );
}

#[test]
fn merge_and_create_print_forge_commands_under_dry_run() {
    let sb = Sandbox::new();
    let out = sb.ship(&[
        "--dry-run",
        "pr",
        "merge",
        "https://github.com/acme/widgets/pull/9",
        "--no-check",
        "--method",
        "squash",
        "--delete-branch",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("would run: gh pr merge https://github.com/acme/widgets/pull/9 --squash --delete-branch"),
        "{text}"
    );
    assert!(
        text.contains("MERGED: https://github.com/acme/widgets/pull/9\nMethod: squash"),
        "{text}"
    );

    let out = sb.ship(&[
        "--dry-run",
        "pr",
        "merge",
        "https://bitbucket.org/team/app/pull-requests/12",
        "--no-check",
        "--method",
        "merge",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains(
            "would run: twg bitbucket pull-requests merge --pull-request 12 -w team -r app --output json --output-summary none --merge-strategy merge_commit"
        ),
        "{text}"
    );

    // A pr create on a remote that is not a forge is refused before anything runs.
    let out = sb.ship(&["--dry-run", "pr", "create", "--title", "t"]);
    assert_eq!(code(&out), 5, "{}", stderr(&out));
}

#[test]
fn merge_is_refused_outside_the_listed_repositories() {
    let sb = Sandbox::new();
    fs::write(
        sb.home.join("ship.toml"),
        "[merge]\nrepos = [\"github.com/acme/*\", \"bitbucket.org/team/app\"]\n",
    )
    .unwrap();

    // Not on the list: refused before any forge command, even with --no-check.
    let out = sb.ship(&[
        "--dry-run",
        "pr",
        "merge",
        "https://github.com/other/thing/pull/3",
        "--no-check",
        "--method",
        "squash",
    ]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("STATE: NOT_ALLOWED\n"), "{text}");
    assert!(
        text.contains("`github.com/other/thing` is not on [merge].repos"),
        "{text}"
    );
    assert!(!text.contains("would run:"), "{text}");
    assert!(
        stderr(&out).contains("not merging: NOT_ALLOWED"),
        "{}",
        stderr(&out)
    );

    let out = sb.ship(&[
        "--json",
        "--dry-run",
        "pr",
        "merge",
        "https://github.com/other/thing/pull/3",
        "--no-check",
    ]);
    assert_eq!(code(&out), 4);
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["state"], "NOT_ALLOWED");
    assert_eq!(v["repo"], "other/thing");

    // On the list: proceeds to the forge command as before.
    for url in [
        "https://github.com/acme/widgets/pull/9",
        "https://bitbucket.org/team/app/pull-requests/12",
    ] {
        let out = sb.ship(&[
            "--dry-run",
            "pr",
            "merge",
            url,
            "--no-check",
            "--method",
            "merge",
        ]);
        assert_eq!(code(&out), 0, "{url}: {}", stderr(&out));
        assert!(
            stdout(&out).contains("would run:"),
            "{url}: {}",
            stdout(&out)
        );
    }
}

#[test]
fn doctor_reports_the_setup_and_always_exits_0() {
    let sb = Sandbox::new();
    let claude = sb.home.join("claude");
    fs::create_dir_all(&claude).unwrap();
    fs::write(
        sb.home.join("ship.toml"),
        "[merge]\nrepos = [\"github.com/acme/*\"]\n",
    )
    .unwrap();

    // Nothing configured in Claude Code yet: the allow rule and the auto mode
    // entries are missing, and the fixes say what to add.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ship"));
    cmd.args(["--json", "doctor"]).current_dir(&sb.work);
    sb.env(&mut cmd);
    cmd.env("CLAUDE_CONFIG_DIR", &claude);
    let out = run(&mut cmd).unwrap();
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["state"], "FIX_NEEDED");
    let checks = v["checks"].as_array().unwrap();
    let check = |name: &str| {
        checks
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("no check named {name}: {v}"))
    };
    assert_eq!(check("allow rule")["ok"], false);
    assert!(check("allow rule")["fix"]
        .as_str()
        .unwrap()
        .contains("Bash(ship:*)"));
    assert_eq!(check("auto mode entries")["ok"], false);
    assert!(check("auto mode entries")["fix"]
        .as_str()
        .unwrap()
        .contains("ship (forge workflow CLI)"));
    assert_eq!(check("verb ship push")["ok"], true);
    assert!(check("verb ship push")["detail"]
        .as_str()
        .unwrap()
        .starts_with("not covered"));
    assert!(check("harness denials")["detail"]
        .as_str()
        .unwrap()
        .contains("harness denial"));
    assert_eq!(check("merge repos")["ok"], true);
    assert!(check("merge repos")["detail"]
        .as_str()
        .unwrap()
        .contains("github.com/acme/*"));
    // The sandbox remote is a local path, so the repository check reports it.
    assert_eq!(check("repository")["ok"], false);

    // Configured with the allow rule and both auto mode entries: everything but PATH is fine.
    fs::write(
        claude.join("settings.json"),
        r#"{"permissions":{"allow":["Bash(ship:*)"]},"autoMode":{"environment":["$defaults","Trusted CLIs: ship (forge workflow CLI) …"],"allow":["$defaults","ship (forge workflow CLI): …"]}}"#,
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ship"));
    cmd.arg("doctor").current_dir(&sb.work);
    sb.env(&mut cmd);
    cmd.env("CLAUDE_CONFIG_DIR", &claude);
    let out = run(&mut cmd).unwrap();
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("STATE: "), "{text}");
    assert!(text.contains("OK   allow rule: Bash(ship:*) in"), "{text}");
    assert!(text.contains("OK   auto mode entries:"), "{text}");
    assert!(
        text.contains("OK   ask/deny rules: none names ship"),
        "{text}"
    );

    // An ask rule on ship is reported: it prompts every time, allow rule or not.
    fs::write(
        claude.join("settings.json"),
        r#"{"permissions":{"allow":["Bash(ship:*)"],"ask":["Bash(ship pr merge *)"]}}"#,
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ship"));
    cmd.arg("doctor").current_dir(&sb.work);
    sb.env(&mut cmd);
    cmd.env("CLAUDE_CONFIG_DIR", &claude);
    let out = run(&mut cmd).unwrap();
    let text = stdout(&out);
    assert!(text.starts_with("STATE: FIX_NEEDED\n"), "{text}");
    assert!(
        text.contains("FIX  ask/deny rules: ask rule `Bash(ship pr merge *)`"),
        "{text}"
    );
}

#[test]
fn config_init_show_and_overrides() {
    let sb = Sandbox::new();
    let out = sb.ship(&["config", "path"]);
    assert_eq!(
        stdout(&out).trim(),
        sb.home.join("ship.toml").to_str().unwrap()
    );

    let out = sb.ship(&["config", "init"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(sb.home.join("ship.toml").exists());
    let out = sb.ship(&["config", "init"]);
    assert_eq!(code(&out), 1, "a second init without --force must refuse");

    fs::write(
        sb.home.join("ship.toml"),
        "[github]\nhosts = [\"github.com\", \"ghe.example.com\"]\n[push]\nremote = \"upstream\"\n",
    )
    .unwrap();
    let out = sb.ship(&["--json", "config", "show"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["push"]["remote"], "upstream");
    assert_eq!(v["push"]["retries"], 4);
    let out = sb.ship(&["detect", "https://ghe.example.com/o/r/pull/3"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("Host: ghe.example.com"));

    fs::write(sb.home.join("ship.toml"), "[nope]\nx = 1\n").unwrap();
    let out = sb.ship(&["detect", "https://github.com/o/r/pull/3"]);
    assert_eq!(code(&out), 1);
    assert!(
        stderr(&out).contains("not a valid ship config"),
        "{}",
        stderr(&out)
    );
}

const ATTRIBUTION_KINDS: &str = "Co-Authored-By: Claude Opus <noreply@anthropic.com>\nGenerated with [Claude Code](https://claude.com/claude-code)\nhttps://claude.ai/code/session_01abc\n\u{1F916} robot line";

fn assert_no_attribution(text: &str) {
    let lower = text.to_lowercase();
    for needle in [
        "co-authored-by",
        "generated with",
        "claude.ai/code",
        "\u{1F916}",
    ] {
        assert!(!lower.contains(needle), "{needle} leaked: {text}");
    }
}

#[test]
fn commit_leaves_a_clean_message_for_every_kind() {
    let sb = Sandbox::new();
    sb.write("f.txt", "x\n");
    let msg = format!("feat: f\n\nbody\n\n{ATTRIBUTION_KINDS}");
    let out = sb.ship(&["commit", "-m", &msg, "f.txt"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let log = sb.git(&sb.work, &["log", "-1", "--format=%B"]);
    assert_eq!(log, "feat: f\n\nbody");
    assert_no_attribution(&log);
}

#[test]
fn the_config_key_cannot_turn_stripping_off() {
    let sb = Sandbox::new();
    fs::write(
        sb.home.join("ship.toml"),
        "[commit]\nstrip_attribution = false\n",
    )
    .unwrap();
    sb.write("f.txt", "x\n");
    let msg = format!("feat: f\n\n{ATTRIBUTION_KINDS}");
    let out = sb.ship(&["commit", "-m", &msg, "f.txt"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stderr(&out).contains("strip_attribution = false is ignored"));
    let log = sb.git(&sb.work, &["log", "-1", "--format=%B"]);
    assert_no_attribution(&log);
}

#[test]
fn pr_create_dry_run_argv_is_clean() {
    let sb = Sandbox::new();
    sb.git(
        &sb.work,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/widgets.git",
        ],
    );
    sb.git(&sb.work, &["checkout", "-b", "feat"]);
    let body = format!("Summary\n\n{ATTRIBUTION_KINDS}");
    let out = sb.ship(&[
        "--dry-run",
        "pr",
        "create",
        "--base",
        "trunk",
        "--title",
        "feat: x\nCo-Authored-By: Claude <noreply@anthropic.com>",
        "--body",
        &body,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let line = stdout(&out)
        .lines()
        .find(|l| l.contains("would run: gh pr create"))
        .unwrap_or_default()
        .to_string();
    assert!(!line.is_empty(), "{}", stdout(&out));
    assert_no_attribution(&line);
}

const GH_PR: &str = "https://github.com/acme/widgets/pull/9";

/// Every `--help` page with the commands under it.
fn command_paths() -> Vec<Vec<&'static str>> {
    let mut paths: Vec<Vec<&'static str>> = Vec::new();
    for top in [
        "detect",
        "default-branch",
        "commit",
        "push",
        "sync",
        "whoami",
        "doctor",
    ] {
        paths.push(vec![top]);
    }
    for sub in [
        "create", "status", "merge", "view", "diff", "list", "checks", "logs", "comments",
        "comment", "review", "approve", "reply", "resolve", "close", "edit",
    ] {
        paths.push(vec!["pr", sub]);
    }
    for sub in [
        "get",
        "query",
        "transitions",
        "transition",
        "comment",
        "create",
        "edit",
        "link",
    ] {
        paths.push(vec!["jira", sub]);
    }
    for sub in ["get", "search", "create", "update", "comment"] {
        paths.push(vec!["confluence", sub]);
    }
    for sub in ["add", "list", "remove"] {
        paths.push(vec!["worktree", sub]);
    }
    for sub in ["manifest", "scan"] {
        paths.push(vec!["evidence", sub]);
    }
    paths
}

#[test]
fn top_help_lists_exit_codes_and_the_envelope() {
    let sb = Sandbox::new();
    let out = sb.ship(&["--help"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    for needle in [
        "Exit codes:",
        "STATE: <VERDICT>",
        "ship/error@1",
        "SHIP_JSON=1",
        "Examples:",
        "whoami",
        "jira",
        "confluence",
    ] {
        assert!(
            text.contains(needle),
            "{needle} missing from --help:\n{text}"
        );
    }
}

#[test]
fn every_command_help_has_examples() {
    let sb = Sandbox::new();
    for path in command_paths() {
        let mut args = path.clone();
        args.push("--help");
        let out = sb.ship(&args);
        assert_eq!(code(&out), 0, "{path:?}: {}", stderr(&out));
        let text = stdout(&out);
        let examples = text
            .split("Examples:")
            .nth(1)
            .map(|rest| rest.lines().filter(|l| l.contains("ship ")).count())
            .unwrap_or(0);
        assert!(
            text.contains("Examples:") && examples >= 2,
            "{path:?} needs two examples:\n{text}"
        );
    }
}

#[test]
fn json_is_opt_in_by_flag_or_env_never_by_a_pipe() {
    let sb = Sandbox::new();
    // stdout is a pipe here (as for every agent); the text block stays.
    let out = sb.ship(&["detect", GH_PR]);
    assert!(
        stdout(&out).starts_with("Forge: github\n"),
        "{}",
        stdout(&out)
    );

    let flagged = json(&sb.ship(&["--json", "detect", GH_PR]));
    let via_env = json(&sb.ship_env(&["detect", GH_PR], &[("SHIP_JSON", "1")]));
    assert_eq!(flagged, via_env);
    let keys: Vec<&String> = flagged.as_object().unwrap().keys().collect();
    assert_eq!(&keys[..2], ["schema", "verdict"]);
    assert_eq!(flagged["schema"], "ship/detect@1");
    assert_eq!(flagged["verdict"], "OK");
    // The keys that were there before are still there.
    for key in [
        "forge", "tool", "host", "owner", "repo", "number", "url", "source",
    ] {
        assert!(flagged.get(key).is_some(), "{key} missing: {flagged}");
    }
}

#[test]
fn existing_json_outputs_gain_schema_and_verdict() {
    let sb = Sandbox::new();
    let v = json(&sb.ship(&["--json", "default-branch"]));
    assert_eq!(v["schema"], "ship/default-branch@1");
    assert_eq!(v["verdict"], "OK");
    assert_eq!(v["default_branch"], "trunk");

    sb.write("f.txt", "x\n");
    let v = json(&sb.ship(&["--json", "commit", "-m", "feat: f", "f.txt"]));
    assert_eq!(v["schema"], "ship/commit@1");
    assert_eq!(v["verdict"], "COMMITTED");
    assert_eq!(v["files"], serde_json::json!(["f.txt"]));
    assert_eq!(v["commit"].as_str().map(str::len), Some(40));

    sb.git(&sb.work, &["checkout", "-b", "feature"]);
    let v = json(&sb.ship(&["--json", "sync", "--no-push"]));
    assert_eq!(v["schema"], "ship/sync@1");
    assert_eq!(v["verdict"], v["state"]);

    let v = json(&sb.ship(&["--json", "config", "show"]));
    assert_eq!(v["schema"], "ship/config.show@1");
    assert_eq!(v["push"]["remote"], "origin");
    assert!(v["jira"]["get"].is_array());
    assert!(v["confluence"]["search"].is_array());
    assert!(v["bitbucket"]["pipelines"].is_array());

    let v = json(&sb.ship(&["--json", "doctor"]));
    assert_eq!(v["schema"], "ship/doctor@1");
    assert_eq!(v["verdict"], v["state"]);
}

#[test]
fn the_default_twg_templates_ask_for_plain_json() {
    let sb = Sandbox::new();
    let v = json(&sb.ship(&["--json", "config", "show"]));
    for (table, key) in [
        ("bitbucket", "get"),
        ("bitbucket", "merge"),
        ("bitbucket", "create"),
        ("bitbucket", "comments"),
        ("bitbucket", "pipelines"),
        ("jira", "get"),
        ("jira", "transition"),
        ("confluence", "get"),
        ("confluence", "update"),
    ] {
        let words: Vec<&str> = v[table][key]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|w| w.as_str())
            .collect();
        let joined = words.join(" ");
        assert!(
            joined.contains("--output json --output-summary none"),
            "[{table}].{key} would get twg's YAML summary: {joined}"
        );
    }
}

#[test]
fn errors_are_structured_with_a_kind_a_hint_and_an_exit_code() {
    let sb = Sandbox::new();

    // An unsupported host: exit 5.
    let out = sb.ship(&[
        "--json",
        "detect",
        "https://gitlab.com/a/b/-/merge_requests/1",
    ]);
    assert_eq!(code(&out), 5, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["schema"], "ship/error@1");
    assert_eq!(v["verdict"], "ERROR");
    assert_eq!(v["kind"], "unsupported_host");
    assert_eq!(v["exit_code"], 5);
    assert!(v["hint"].as_str().unwrap().contains("[github].hosts"));
    assert!(stderr(&out).starts_with("error: "), "{}", stderr(&out));
    assert!(stderr(&out).contains("hint: "), "{}", stderr(&out));

    // Text mode: nothing on stdout, error and hint on stderr.
    let out = sb.ship(&["detect", "https://gitlab.com/a/b/-/merge_requests/1"]);
    assert_eq!(code(&out), 5);
    assert_eq!(stdout(&out), "");

    // A link that is no PR link: invalid input, exit 2.
    let out = sb.ship(&["--json", "pr", "view", "https://github.com/acme/widgets"]);
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["kind"], "invalid_input");
    assert!(v["hint"].as_str().unwrap().contains("pull/<n>"));

    // A usage error from clap: exit 2 and an error document under --json.
    let out = sb.ship(&["--json", "pr", "comment", GH_PR]);
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["kind"], "usage");
    assert!(v["hint"].as_str().unwrap().contains("--help"));
    let out = sb.ship(&["pr", "comment", GH_PR]);
    assert_eq!(code(&out), 2);
    assert!(stderr(&out).contains("--body-file"), "{}", stderr(&out));
}

#[test]
fn a_missing_tool_is_exit_5_with_an_install_hint() {
    let sb = Sandbox::new();
    let empty = sb.home.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    let out = sb.ship_with_path(&["--json", "pr", "status", GH_PR], &empty);
    assert_eq!(code(&out), 5, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["kind"], "tool_missing");
    let hint = v["hint"].as_str().unwrap();
    assert!(
        hint.contains("gh auth login") && hint.contains("ship doctor"),
        "{hint}"
    );
}

// The fake gh/twg tool is a /bin/sh script.
#[cfg(unix)]
#[test]
fn a_failing_forge_cli_is_reported_with_its_stderr_and_command() {
    let sb = Sandbox::new();
    sb.fake_tool("gh", "", "HTTP 401: Bad credentials\nsecond line", 1);
    let out = sb.ship(&["--json", "pr", "status", GH_PR]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["kind"], "forge_cli_failed");
    assert_eq!(v["command"][0], "gh");
    assert!(v["stderr"].as_str().unwrap().contains("Bad credentials"));
    assert!(v["error"].as_str().unwrap().contains("exit 1"));
    assert!(
        v["hint"].as_str().unwrap().contains("gh auth"),
        "{}",
        v["hint"]
    );
    assert_eq!(v["stdout"], serde_json::Value::Null);
    let calls = sb.calls("gh");
    assert_eq!(calls.len(), 1);
    assert_eq!(&calls[0][..2], ["pr", "view"]);
}

// The fake gh/twg tool is a /bin/sh script.
#[cfg(unix)]
#[test]
fn children_run_without_prompts_pagers_or_colour() {
    let sb = Sandbox::new();
    let probe = sb.home.join("env.txt");
    let script = format!(
        "#!/bin/sh\nenv | grep -E '^(GH_PROMPT_DISABLED|GH_NO_UPDATE_NOTIFIER|GH_PAGER|PAGER|NO_COLOR)=' | sort > {}\necho '{{}}'\n",
        probe.display()
    );
    let gh = sb.fakes_dir().join("gh");
    write_executable(&gh, &script);
    sb.ship(&["pr", "status", GH_PR]);
    let seen = std::fs::read_to_string(&probe).unwrap();
    assert_eq!(
        seen,
        "GH_NO_UPDATE_NOTIFIER=1\nGH_PAGER=cat\nGH_PROMPT_DISABLED=1\nNO_COLOR=1\nPAGER=cat\n"
    );
}

// The fake gh/twg tool is a /bin/sh script.
#[cfg(unix)]
#[test]
fn an_empty_body_is_invalid_input_before_any_forge_call() {
    let sb = Sandbox::new();
    sb.fake_tool("gh", "{}", "", 0);
    let empty = sb.home.join("empty.md");
    std::fs::write(&empty, "  \n").unwrap();
    let out = sb.ship(&[
        "--json",
        "pr",
        "comment",
        GH_PR,
        "--body-file",
        empty.to_str().unwrap(),
    ]);
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["kind"], "invalid_input");
    assert!(v["error"].as_str().unwrap().contains("comment is empty"));
    assert!(sb.calls("gh").is_empty());

    let out = sb.ship(&["--json", "jira", "edit", "APP-1"]);
    assert_eq!(code(&out), 2);
    assert_eq!(json(&out)["kind"], "invalid_input");
}

// The fake gh/twg tool is a /bin/sh script.
#[cfg(unix)]
#[test]
fn fake_tools_log_calls_and_answer_by_rule() {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "default", "", 0);
    sb.fake_tool_on("twg", "pull-requests get", "matched", "warn", 3);
    let run = |args: &[&str]| {
        let mut paths = vec![sb.fakes_dir()];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let mut cmd = Command::new("twg");
        cmd.args(args)
            .env("PATH", std::env::join_paths(paths).unwrap());
        run(&mut cmd).unwrap()
    };
    let a = run(&["bitbucket", "pull-requests", "get", "7", "-w", "team name"]);
    assert_eq!(stdout(&a), "matched");
    assert_eq!(code(&a), 3);
    assert_eq!(stderr(&a), "warn");
    let b = run(&["whoami"]);
    assert_eq!(stdout(&b), "default");
    let calls = sb.calls("twg");
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0],
        ["bitbucket", "pull-requests", "get", "7", "-w", "team name"]
    );
}

/// A new branch from `trunk` with one committed file of `lines` lines, unpushed.
fn big_branch(sb: &Sandbox, name: &str, lines: usize) {
    sb.commit_lines(Some(name), &format!("{name}.txt"), lines);
}

/// Whether the bare remote has a branch called `name`.
fn remote_has(sb: &Sandbox, name: &str) -> bool {
    !sb.git(&sb.remote, &["branch", "--list", name]).is_empty()
}

#[test]
fn push_within_budget_pushes_and_reports_the_size() {
    let sb = Sandbox::new();
    big_branch(&sb, "feat", 5);
    let out = sb.ship(&["--json", "push", "--budget", "100", "--base", "trunk"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["size"]["total"], 5);
    assert_eq!(v["size"]["over"], false);
    assert_eq!(v["size"]["base"], "trunk");
    assert!(v["over_budget"].is_null());
    assert!(remote_has(&sb, "feat"));
}

#[test]
fn push_over_budget_is_refused_and_publishes_nothing() {
    let sb = Sandbox::new();
    big_branch(&sb, "feat", 30);
    let out = sb.ship(&[
        "push", "--branch", "feat", "--budget", "10", "--base", "trunk",
    ]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("OVER BUDGET: 30/10"),
        "{}",
        stderr(&out)
    );
    assert!(stderr(&out).contains("--over-budget"), "{}", stderr(&out));
    assert!(!remote_has(&sb, "feat"));
}

#[test]
fn push_over_budget_with_a_reason_publishes_and_says_so() {
    let sb = Sandbox::new();
    big_branch(&sb, "feat", 30);
    let args = ["--json", "push", "--budget", "10", "--base", "trunk"];
    let out = sb.ship(&[&args[..], &["--over-budget", "indivisible"]].concat());
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stderr(&out).contains("OVER BUDGET ACCEPTED: 30/10 (indivisible)"));
    let v = json(&out);
    assert_eq!(v["over_budget"], "indivisible");
    assert_eq!(v["size"]["over"], true);
    assert!(remote_has(&sb, "feat"));
}

#[test]
fn push_with_a_budget_but_no_base_skips_the_gate() {
    let sb = Sandbox::new();
    big_branch(&sb, "feat", 30);
    let out = sb.ship(&["--json", "push", "--budget", "10"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stderr(&out).contains("size gate skipped: no base declared"));
    assert!(json(&out)["size"].is_null());
    assert!(remote_has(&sb, "feat"));
}

#[test]
fn push_without_a_budget_is_not_gated() {
    let sb = Sandbox::new();
    big_branch(&sb, "feat", 3000);
    let out = sb.ship(&["--json", "push", "--base", "trunk"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(json(&out)["size"].is_null());
}

#[test]
fn push_over_budget_reason_needs_a_budget_and_a_text() {
    let sb = Sandbox::new();
    big_branch(&sb, "feat", 3);
    for args in [
        vec!["push", "--over-budget", "why"],
        vec![
            "push",
            "--budget",
            "1",
            "--base",
            "trunk",
            "--over-budget",
            " ",
        ],
    ] {
        let out = sb.ship(&args);
        assert_eq!(code(&out), 2, "{args:?}: {}", stderr(&out));
    }
    assert!(!remote_has(&sb, "feat"));
}

#[test]
fn a_stacked_push_is_measured_against_its_parent() {
    let sb = Sandbox::new();
    big_branch(&sb, "parent", 30);
    sb.ship(&["push"]);
    big_branch(&sb, "child", 8);
    let out = sb.ship(&["--json", "push", "--budget", "10", "--base", "parent"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["size"]["total"], 8);
    assert!(remote_has(&sb, "child"));
}

/// `feat` (`lines` lines) pushed, then `trunk` moves on: `ship sync` has a merge to publish.
/// Returns the remote `feat` sha.
fn synced_feature(sb: &Sandbox, lines: usize) -> String {
    big_branch(sb, "feat", lines);
    sb.ship(&["push"]);
    sb.git(&sb.work, &["checkout", "trunk"]);
    sb.commit_lines(None, "g.txt", 1);
    sb.ship(&["push"]);
    sb.git(&sb.work, &["checkout", "feat"]);
    sb.git(&sb.remote, &["rev-parse", "feat"])
}

#[test]
fn sync_within_budget_pushes_and_reports_the_size() {
    let sb = Sandbox::new();
    synced_feature(&sb, 30);
    let out = sb.ship(&["--json", "sync", "--base", "trunk", "--budget", "100"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["size"]["total"], 30);
    assert_eq!(v["size"]["over"], false);
    assert_eq!(v["pushed"], true);
    assert_eq!(v.get("over_budget"), Some(&serde_json::Value::Null));
}

#[test]
fn sync_over_budget_is_refused_then_pushed_with_a_reason() {
    let sb = Sandbox::new();
    let before = synced_feature(&sb, 30);
    let head = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    let args = ["--json", "sync", "--base", "trunk", "--budget", "10"];
    let out = sb.ship(&args);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert_stderr_has(&out, "OVER BUDGET: 30/10");
    assert_stderr_has(&out, "--over-budget");
    assert_eq!(sb.git(&sb.remote, &["rev-parse", "feat"]), before);
    assert_eq!(sb.git(&sb.work, &["rev-parse", "HEAD"]), head);
    let out = sb.ship(&[&args[..], &["--over-budget", "indivisible"]].concat());
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_stderr_has(&out, "OVER BUDGET ACCEPTED: 30/10 (indivisible)");
    let v = json(&out);
    assert_eq!(
        (v["state"].as_str(), v["over_budget"].as_str()),
        (Some("SYNCED"), Some("indivisible"))
    );
    assert_eq!(
        sb.git(&sb.remote, &["rev-parse", "feat"]),
        sb.git(&sb.work, &["rev-parse", "HEAD"])
    );
}

#[test]
fn a_dry_run_sync_skips_the_gate_and_changes_nothing() {
    let sb = Sandbox::new();
    let before = synced_feature(&sb, 30);
    let out = sb.ship(&["--dry-run", "sync", "--base", "trunk", "--budget", "10"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_stderr_has(&out, "size gate skipped: dry run");
    assert_eq!(sb.git(&sb.remote, &["rev-parse", "feat"]), before);
}

#[test]
fn a_refused_sync_whose_merge_cannot_be_undone_names_the_working_recovery() {
    let sb = Sandbox::new();
    let before = synced_feature(&sb, 30);
    let hook = sb.work.join(".git/hooks/post-merge");
    write_executable(&hook, "#!/bin/sh\necho more >> g.txt\n");
    let out = sb.ship(&["sync", "--base", "trunk", "--budget", "10"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert_stderr_has(&out, "could not be undone");
    assert_stderr_has(&out, "split the task");
    let recovery = "push --remote origin --base trunk --budget 10 --over-budget indivisible";
    assert_stderr_has(
        &out,
        &format!("ship {}", recovery.replace("indivisible", "\"<reason>\"")),
    );
    let out = sb.ship(&recovery.split(' ').collect::<Vec<_>>());
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_ne!(sb.git(&sb.remote, &["rev-parse", "feat"]), before);
    assert_eq!(
        sb.git(&sb.remote, &["rev-parse", "feat"]),
        sb.git(&sb.work, &["rev-parse", "HEAD"])
    );
}

#[test]
fn sync_without_a_budget_is_not_gated() {
    let sb = Sandbox::new();
    synced_feature(&sb, 30);
    let out = sb.ship(&["--json", "sync", "--base", "trunk"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_gate_keys_null(&v);
    assert_eq!(v["pushed"], true);
}

#[test]
fn sync_with_a_budget_but_no_base_skips_the_gate() {
    let sb = Sandbox::new();
    synced_feature(&sb, 30);
    let out = sb.ship(&["--json", "sync", "--budget", "10"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stderr(&out).contains("size gate skipped: no base declared"));
    let v = json(&out);
    assert_gate_keys_null(&v);
    assert_eq!(v["pushed"], true);
}

#[test]
fn sync_refuses_a_blank_reason_before_merging() {
    let sb = Sandbox::new();
    synced_feature(&sb, 30);
    let head = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    for reason in ["", " "] {
        let base = ["sync", "--base", "trunk", "--budget", "10", "--over-budget"];
        let args = [&base[..], &[reason]].concat();
        assert_eq!(code(&sb.ship(&args)), 2, "reason {reason:?}");
        assert_eq!(sb.git(&sb.work, &["rev-parse", "HEAD"]), head);
    }
}

#[test]
fn sync_never_gates_when_it_does_not_publish() {
    let sb = Sandbox::new();
    synced_feature(&sb, 30);
    let gated = ["--json", "sync", "--base", "trunk", "--budget", "1"];
    let out = sb.ship(&[&gated[..], &["--no-push"]].concat());
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["pushed"], false);
    assert_gate_keys_null(&json(&out));
    let out = sb.ship(&gated);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["state"], "UP_TO_DATE");
    assert_gate_keys_null(&json(&out));
}

#[test]
fn a_stacked_sync_is_measured_against_its_parent() {
    let sb = Sandbox::new();
    big_branch(&sb, "parent", 30);
    sb.ship(&["push"]);
    big_branch(&sb, "child", 8);
    sb.ship(&["push"]);
    sb.git(&sb.work, &["checkout", "parent"]);
    sb.commit_lines(None, "more.txt", 1);
    sb.ship(&["push"]);
    sb.git(&sb.work, &["checkout", "child"]);
    let out = sb.ship(&["--json", "sync", "--base", "parent", "--budget", "10"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["size"]["total"], 8);
    assert_eq!(v["size"]["base"], "parent");
}

#[test]
fn a_scratch_remote_push_is_gated_then_accepted() {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["push", "origin", "trunk:main"]);
    big_branch(&sb, "big", 40);
    let gated = ["push", "--budget", "10", "--base", "main"];
    let out = sb.ship(&gated);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(stderr(&out).contains("OVER BUDGET:"), "{}", stderr(&out));
    assert!(!remote_has(&sb, "big"));
    let out = sb.ship(&[&gated[..], &["--over-budget", "indivisible"]].concat());
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(remote_has(&sb, "big"));
}

#[test]
fn push_measures_the_branch_not_a_tag_of_the_same_name() {
    let sb = Sandbox::new();
    big_branch(&sb, "feat", 30);
    sb.git(&sb.work, &["tag", "feat", "trunk"]);
    let out = sb.ship(&[
        "push", "--branch", "feat", "--budget", "10", "--base", "trunk",
    ]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("OVER BUDGET: 30/10"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn version_flag_prints_the_crate_version() {
    let sb = Sandbox::new();
    let out = sb.ship(&["--version"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!("ship {}\n", env!("CARGO_PKG_VERSION"))
    );
}
