//! `ship pr logs` against a fake `gh`: a long log, a failed fetch, an unmatched `--check`.

// The fake gh/twg are /bin/sh scripts.
#![cfg(unix)]

use std::fs;

mod common;
use common::{code, json, stdout, Sandbox};

const GH: &str = "https://github.com/acme/widgets/pull/9";

/// A sandbox whose `gh` reports one failed check (run 222) and answers `run view` as given.
fn sandbox(log: &str, log_stderr: &str, log_exit: i32) -> Sandbox {
    let sb = Sandbox::new();
    let checks = fs::read_to_string(format!(
        "{}/tests/fixtures/gh/pr/checks.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    sb.fake_tool("gh", "{}", "", 0);
    sb.fake_tool_on("gh", "headRefOid,statusCheckRollup", &checks, "", 0);
    sb.fake_tool_on("gh", "run view 222", log, log_stderr, log_exit);
    sb
}

/// A log of `n` lines whose first failure is line `at`.
fn long_log(n: usize, at: usize) -> String {
    let lines: Vec<String> = (1..=n)
        .map(|i| match i == at {
            true => format!("FAILED: assertion at step {i}"),
            false => format!("step {i} ok"),
        })
        .collect();
    lines.join("\n") + "\n"
}

#[test]
fn a_long_log_shows_the_failure_without_raising_lines() {
    let sb = sandbox(&long_log(985, 300), "", 0);
    let out = sb.ship(&["pr", "logs", GH]);
    let text = stdout(&out);
    assert_eq!(code(&out), 0, "{text}");
    let notice = "(log: 985 lines; showing lines 295-325 around the first failure and the last 200; more with --lines)";
    assert!(
        text.contains(&format!("== test (run 222) ==\n{notice}")),
        "{text}"
    );
    assert!(text.contains("FAILED: assertion at step 300"), "{text}");
    assert!(text.contains("... 460 lines omitted ..."), "{text}");
    assert!(text.trim_end().ends_with("step 985 ok"), "{text}");
    let v = json(&sb.ship(&["--json", "pr", "logs", GH]));
    assert_eq!(v["logs"][0]["total_lines"], 985);
    assert!(v["available"].is_null());
}

#[test]
fn a_failed_fetch_keeps_every_line_of_the_error() {
    let sb = sandbox(
        "",
        "run 222 not found\nHTTP 404: Not Found\ntry again later",
        1,
    );
    let v = json(&sb.ship(&["--json", "pr", "logs", GH]));
    let text = v["logs"][0]["text"].as_str().unwrap();
    for part in [
        "could not read the log",
        "run 222 not found",
        "HTTP 404: Not Found",
        "try again later",
    ] {
        assert!(text.contains(part), "{text}");
    }
}

#[test]
fn a_check_that_matches_nothing_lists_the_checks() {
    let sb = sandbox("", "", 0);
    let out = sb.ship(&["pr", "logs", GH, "--check", "nope"]);
    let text = stdout(&out);
    assert_eq!(code(&out), 0, "{text}");
    assert!(
        text.contains("No check matches `nope`; checks: build (run 111, "),
        "{text}"
    );
    assert!(text.contains("test (run 222, "), "{text}");
    let v = json(&sb.ship(&["--json", "pr", "logs", GH, "--check", "nope"]));
    assert_eq!(v["verdict"], "NONE");
    assert_eq!(v["available"][1]["run_id"], "222");
}
