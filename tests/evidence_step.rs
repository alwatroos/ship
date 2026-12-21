//! `ship evidence step`, end to end. The secret here is synthetic and
//! assembled at run time.

use std::fs;

mod common;
use common::{code, json, stderr, stdout, Sandbox};

fn step(sb: &Sandbox, exit: &str, abort_if: &str) -> serde_json::Value {
    let out = sb.ship(&[
        "--json",
        "evidence",
        "step",
        "--exit",
        exit,
        "--out",
        "raw/a/1.out",
        "--err",
        "raw/a/1.err",
        "--abort-if",
        abort_if,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    json(&out)
}

fn files(sb: &Sandbox, out: &str, err: &str) {
    sb.write("raw/a/1.out", out);
    sb.write("raw/a/1.err", err);
}

#[test]
fn exit_code_abort() {
    let sb = Sandbox::new();
    files(&sb, "fine\n", "");
    let v = step(&sb, "3", "exit != 0");
    assert_eq!(v["schema"], "ship/evidence.step@1");
    assert_eq!(v["verdict"], "ABORT");
    assert_eq!(v["condition"], "exit != 0");
    assert_eq!(v["exit"], 3);
    assert_eq!(v["abort_if"], "exit != 0");
}

#[test]
fn implicit_abort_on_a_failing_exit() {
    let sb = Sandbox::new();
    files(&sb, "", "");
    let v = step(&sb, "1", "none");
    assert_eq!(v["verdict"], "ABORT");
    assert_eq!(v["condition"], "exit != 0 (implicit)");
}

#[test]
fn pattern_abort() {
    let sb = Sandbox::new();
    files(&sb, "ok\n", "warn\nAccess Denied for user\n");
    let v = step(
        &sb,
        "0",
        r#"out contains "nope" or err matches "Access ?Denied""#,
    );
    assert_eq!(v["verdict"], "ABORT");
    assert_eq!(v["condition"], r#"err matches "Access ?Denied""#);
}

#[test]
fn count_abort_shows_the_count_in_text() {
    let sb = Sandbox::new();
    files(&sb, "ERROR a\nERROR b\nok\nERROR c\n", "");
    let v = step(&sb, "0", r#"count out "ERROR" > 2"#);
    assert_eq!(v["verdict"], "ABORT");
    let out = sb.ship(&[
        "evidence",
        "step",
        "--exit",
        "0",
        "--out",
        "raw/a/1.out",
        "--err",
        "raw/a/1.err",
        "--abort-if",
        r#"count out "ERROR" > 2"#,
    ]);
    let shown = stdout(&out);
    assert!(shown.starts_with("STATE: ABORT\n"), "{shown}");
    assert!(
        shown.contains("Condition: count out \"ERROR\" > 2 (count 3)\n"),
        "{shown}"
    );
}

#[test]
fn no_abort_continues_and_an_allowed_exit_is_fine() {
    let sb = Sandbox::new();
    files(&sb, "fine\n", "note\n");
    let v = step(&sb, "0", r#"out contains "boom""#);
    assert_eq!(v["verdict"], "CONTINUE");
    assert_eq!(v["condition"], serde_json::Value::Null);
    let v = step(&sb, "1", "exit > 1");
    assert_eq!(v["verdict"], "CONTINUE");
}

#[test]
fn a_secret_wins_and_is_never_printed() {
    let sb = Sandbox::new();
    let value = ["AK", "IAQWERTYUIOPASDFGH"].concat();
    let line = format!("key {value} here");
    files(&sb, &format!("first\n{line}\n"), "");
    let args = [
        "evidence",
        "step",
        "--exit",
        "1",
        "--out",
        "raw/a/1.out",
        "--err",
        "raw/a/1.err",
        "--abort-if",
        "none",
    ];
    let text = sb.ship(&args);
    let shown = stdout(&text);
    assert!(shown.starts_with("STATE: SECRET\n"), "{shown}");
    assert!(
        shown.contains("  - raw/a/1.out:2 aws_access_key\n"),
        "{shown}"
    );
    let mut json_args = vec!["--json"];
    json_args.extend(args);
    let out = sb.ship(&json_args);
    let v = json(&out);
    assert_eq!(v["verdict"], "SECRET");
    assert_eq!(
        v["findings"][0],
        serde_json::json!({"path": "raw/a/1.out", "line": 2, "rule": "aws_access_key"})
    );
    for doc in [stdout(&out), stderr(&out), shown, stderr(&text)] {
        assert!(!doc.contains(&value), "leaked: {doc}");
        assert!(!doc.contains("first"), "leaked a line: {doc}");
    }
}

#[test]
fn a_file_that_cannot_be_scanned_aborts() {
    let sb = Sandbox::new();
    files(&sb, "fine\n", "");
    fs::write(sb.work.join("raw/a/1.err"), b"bin\0ary").unwrap();
    let v = step(&sb, "0", "none");
    assert_eq!(v["verdict"], "ABORT");
    assert_eq!(v["condition"], "not scanned: raw/a/1.err (binary)");
}

#[test]
fn an_unparsable_abort_if_is_invalid_input() {
    let sb = Sandbox::new();
    files(&sb, "x\n", "");
    for expr in ["exit is 0", "out contains \"x", "out contains \"it's\"", ""] {
        let out = sb.ship(&[
            "--json",
            "evidence",
            "step",
            "--exit",
            "0",
            "--out",
            "raw/a/1.out",
            "--err",
            "raw/a/1.err",
            "--abort-if",
            expr,
        ]);
        assert_eq!(code(&out), 2, "{expr}: {}", stderr(&out));
        let v = json(&out);
        assert_eq!(v["schema"], "ship/error@1");
        assert_eq!(v["kind"], "invalid_input");
    }
}

#[test]
fn files_are_reported_and_left_alone_and_a_missing_one_fails() {
    let sb = Sandbox::new();
    files(&sb, "one\ntwo\n", "three");
    let v = step(&sb, "0", "none");
    assert_eq!(
        v["out"],
        serde_json::json!({"path": "raw/a/1.out", "bytes": 8, "lines": 2})
    );
    assert_eq!(
        v["err"],
        serde_json::json!({"path": "raw/a/1.err", "bytes": 5, "lines": 1})
    );
    assert_eq!(
        fs::read_to_string(sb.work.join("raw/a/1.out")).unwrap(),
        "one\ntwo\n"
    );
    assert_eq!(
        fs::read_to_string(sb.work.join("raw/a/1.err")).unwrap(),
        "three"
    );

    fs::remove_file(sb.work.join("raw/a/1.err")).unwrap();
    let out = sb.ship(&[
        "--json",
        "evidence",
        "step",
        "--exit",
        "0",
        "--out",
        "raw/a/1.out",
        "--err",
        "raw/a/1.err",
        "--abort-if",
        "none",
    ]);
    assert_eq!(code(&out), 2);
    assert_eq!(json(&out)["kind"], "invalid_input");
}

#[test]
fn c_resolves_the_paths() {
    let sb = Sandbox::new();
    files(&sb, "x\n", "");
    let out = sb.ship(&[
        "-C",
        "raw/a",
        "--json",
        "evidence",
        "step",
        "--exit",
        "0",
        "--out",
        "1.out",
        "--err",
        "1.err",
        "--abort-if",
        "none",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["verdict"], "CONTINUE");
}

#[test]
fn a_skipped_file_wins_over_an_exit_condition_and_is_reported() {
    let sb = Sandbox::new();
    files(&sb, "fine\n", "");
    fs::write(sb.work.join("raw/a/1.err"), b"bin\0ary").unwrap();
    let v = step(&sb, "1", "none");
    assert_eq!(v["verdict"], "ABORT");
    assert_eq!(v["condition"], "not scanned: raw/a/1.err (binary)");
    assert_eq!(v["skipped"][0]["path"], "raw/a/1.err");
    assert_eq!(v["skipped"][0]["reason"], "binary");
}

#[test]
fn a_too_large_file_is_not_judged_by_a_count_condition() {
    let sb = Sandbox::new();
    files(&sb, "", "");
    let big = fs::File::create(sb.work.join("raw/a/1.out")).unwrap();
    big.set_len(21 * 1024 * 1024).unwrap();
    let v = step(&sb, "0", r#"count out "x" < 1"#);
    assert_eq!(v["verdict"], "ABORT");
    assert_eq!(v["condition"], "not scanned: raw/a/1.out (too_large)");
    assert_eq!(v["skipped"][0]["reason"], "too_large");
}

#[test]
fn the_implicit_rule_is_reported_before_a_listed_condition() {
    let sb = Sandbox::new();
    files(&sb, "", "AccessDenied\n");
    let v = step(&sb, "1", r#"err contains "AccessDenied""#);
    assert_eq!(v["condition"], "exit != 0 (implicit)");
}

#[test]
fn text_mode_lists_at_most_fifty_findings() {
    let sb = Sandbox::new();
    let key = format!("AKIA{}", "ABCDEFGHIJKLMNOP");
    let many: String = (0..60).map(|_| format!("{key}\n")).collect();
    files(&sb, &many, "");
    let out = sb.ship(&[
        "evidence",
        "step",
        "--exit",
        "0",
        "--out",
        "raw/a/1.out",
        "--err",
        "raw/a/1.err",
        "--abort-if",
        "none",
    ]);
    let text = stdout(&out);
    assert_eq!(
        text.lines().filter(|l| l.starts_with("  - ")).count(),
        50,
        "{text}"
    );
    assert!(text.contains("Truncated:"), "{text}");
}
