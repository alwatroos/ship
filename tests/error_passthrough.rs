//! A failing hook's text reaches the caller whole: both streams labelled and
//! clipped, in `error:` and in the `ship/error@1` document, with no guessed hint.

mod common;

use common::{code, json, stderr, write_executable, Sandbox};
use std::path::Path;

/// The odd path every test commits: a space and non-ASCII letters.
const ODD_PATH: &str = "dir ä/file ü.txt";

/// Install the hook `name` in the clone (or in the bare remote when `remote`).
fn install_hook(sb: &Sandbox, remote: bool, name: &str, body: &str) {
    let dir: &Path = if remote {
        &sb.remote
    } else {
        &sb.work.join(".git")
    };
    let hooks = dir.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    write_executable(&hooks.join(name), &format!("#!/bin/sh\n{body}\n"));
}

/// A clone on `feature` with one committed file at the odd path.
fn committed(sb: &Sandbox) {
    sb.git(&sb.work, &["checkout", "-b", "feature"]);
    sb.write(ODD_PATH, "1\n");
    sb.git(&sb.work, &["add", "."]);
    sb.git(&sb.work, &["commit", "-m", "feat: odd"]);
}

#[test]
fn a_pre_push_hook_that_prints_to_stdout_is_shown_labelled() {
    let sb = Sandbox::new();
    committed(&sb);
    install_hook(&sb, false, "pre-push", "echo 'lint says no'\nexit 1");
    let out = sb.ship(&["push"]);
    let err = stderr(&out);
    assert_eq!(code(&out), 1, "{err}");
    assert!(err.contains("pre-push hook may have refused"), "{err}");
    assert!(err.contains("stdout:\nlint says no"), "{err}");
    assert!(err.contains("user's decision only"), "{err}");
    assert!(!err.contains("ship sync"), "{err}");
}

#[test]
fn a_long_hook_stderr_keeps_its_head_and_tail() {
    let sb = Sandbox::new();
    committed(&sb);
    install_hook(
        &sb,
        false,
        "pre-push",
        "seq -f 'hook line %g' 1 80 >&2\nexit 1",
    );
    let err = stderr(&sb.ship(&["push"]));
    for kept in [
        "stderr:\nhook line 1\n",
        "hook line 10\n",
        "lines omitted ...",
        "hook line 80",
    ] {
        assert!(err.contains(kept), "{kept}: {err}");
    }
    assert!(!err.contains("hook line 11\n"), "{err}");
}

#[test]
fn a_pre_commit_hook_failure_shows_the_hook_text() {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["checkout", "-b", "feature"]);
    install_hook(&sb, false, "pre-commit", "echo 'format first' >&2\nexit 1");
    sb.write(ODD_PATH, "1\n");
    let out = sb.ship(&["commit", "-m", "feat: odd", ODD_PATH]);
    let err = stderr(&out);
    assert_eq!(code(&out), 1, "{err}");
    assert!(
        err.contains("pre-commit or commit-msg hook may have refused"),
        "{err}"
    );
    assert!(err.contains("stderr:\nformat first"), "{err}");
}

#[test]
fn json_carries_the_hook_stdout_and_keeps_exit_1() {
    let sb = Sandbox::new();
    committed(&sb);
    install_hook(&sb, false, "pre-push", "echo 'lint says no'\nexit 1");
    let out = sb.ship(&["--json", "push"]);
    let doc = json(&out);
    assert_eq!(code(&out), 1);
    assert_eq!(doc["schema"], "ship/error@1");
    assert_eq!(doc["kind"], "forge_cli_failed");
    assert_eq!(doc["stdout"], "lint says no");
    assert_eq!(doc["exit_code"], 1);
}

#[test]
fn a_remote_hook_decline_keeps_git_s_text_and_gets_no_sync_hint() {
    let sb = Sandbox::new();
    committed(&sb);
    install_hook(
        &sb,
        true,
        "pre-receive",
        "echo 'declined by policy'\nexit 1",
    );
    let out = sb.ship(&["push"]);
    let err = stderr(&out);
    assert_eq!(code(&out), 1, "{err}");
    assert!(err.contains("declined by policy"), "{err}");
    assert!(err.contains("remote rejected"), "{err}");
    assert!(!err.contains("ship sync"), "{err}");
}
