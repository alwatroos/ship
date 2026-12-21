//! `ship evidence`, end to end. Every secret here is synthetic and assembled
//! at run time, so the sources hold nothing a secret scanner would flag.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;

mod common;
use common::{code, json, stderr, stdout, Sandbox};

// Only the symlink-using manifest test reads it.
#[cfg(unix)]
const HELLO_SHA256: &str = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";

fn records(sb: &Sandbox) {
    sb.write("ev/b.txt", "hello\n");
    sb.write("ev/a/z.log", "one\ntwo");
    sb.write("ev/a/empty", "");
}

// Creates symlinks, which need privileges on Windows.
#[cfg(unix)]
#[test]
fn manifest_lists_sorted_files_and_is_deterministic() {
    let sb = Sandbox::new();
    records(&sb);
    symlink("b.txt", sb.work.join("ev/link")).unwrap();
    symlink("/", sb.work.join("ev/root")).unwrap();

    let out = sb.ship(&["--json", "evidence", "manifest", "ev"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["schema"], "ship/evidence.manifest@1");
    assert_eq!(v["verdict"], "OK");
    assert_eq!(v["file_count"], 3);
    assert_eq!(v["bytes"], 13);
    assert_eq!(v["out"], serde_json::Value::Null);
    let files = v["files"].as_array().unwrap();
    let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["a/empty", "a/z.log", "b.txt"]);
    assert_eq!(files[0]["lines"], 0);
    assert_eq!(files[1]["lines"], 2, "an unterminated last line counts");
    assert_eq!(files[2]["bytes"], 6);
    assert_eq!(files[2]["lines"], 1);
    assert_eq!(files[2]["sha256"], HELLO_SHA256);
    assert_eq!(
        v["skipped"],
        serde_json::json!([
            {"path": "link", "reason": "symlink"},
            {"path": "root", "reason": "symlink"},
        ])
    );

    assert_eq!(
        stdout(&out),
        stdout(&sb.ship(&["--json", "evidence", "manifest", "ev"]))
    );

    // The digest depends on content and relative paths, not on the location.
    fs::rename(sb.work.join("ev"), sb.work.join("moved")).unwrap();
    let moved = json(&sb.ship(&["--json", "evidence", "manifest", "moved"]));
    assert_eq!(moved["digest"], v["digest"]);

    sb.write("moved/b.txt", "changed\n");
    let changed = json(&sb.ship(&["--json", "evidence", "manifest", "moved"]));
    assert_ne!(changed["digest"], v["digest"]);
}

#[test]
fn manifest_text_is_the_totals_only() {
    let sb = Sandbox::new();
    records(&sb);
    let digest = json(&sb.ship(&["--json", "evidence", "manifest", "ev"]))["digest"]
        .as_str()
        .unwrap()
        .to_string();
    let out = sb.ship(&["evidence", "manifest", "ev"]);
    assert_eq!(
        stdout(&out),
        format!("STATE: OK\nFiles: 3\nBytes: 13\nDigest: {digest}\n")
    );
}

#[test]
fn manifest_out_is_left_out_of_the_walk() {
    let sb = Sandbox::new();
    records(&sb);
    let bare = json(&sb.ship(&["--json", "evidence", "manifest", "ev"]));

    let out = sb.ship(&["evidence", "manifest", "ev", "--out", "ev/manifest.json"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).ends_with("Out: ev/manifest.json\n"));
    let first = fs::read_to_string(sb.work.join("ev/manifest.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(doc["schema"], "ship/evidence.manifest@1");
    assert_eq!(doc["verdict"], "OK");
    assert_eq!(doc["file_count"], 3);
    assert_eq!(doc["digest"], bare["digest"]);
    assert_eq!(doc["files"], bare["files"]);

    // Spelled another way, the file is still the same one.
    let out = sb.ship(&[
        "evidence",
        "manifest",
        "ev",
        "--out",
        "./ev/a/../manifest.json",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let again = sb.ship(&["evidence", "manifest", "ev", "--out", "ev/manifest.json"]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    assert_eq!(
        fs::read_to_string(sb.work.join("ev/manifest.json")).unwrap(),
        first
    );
}

#[test]
fn manifest_out_honours_dry_run_and_dash_c() {
    let sb = Sandbox::new();
    records(&sb);
    let out = sb.ship(&["--dry-run", "evidence", "manifest", "ev", "--out", "m.json"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("would write: "));
    assert!(!sb.work.join("m.json").exists());

    let out = sb.ship(&["-C", "ev", "evidence", "manifest", "a", "--out", "m.json"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(sb.work.join("ev/m.json").exists());
}

#[test]
fn manifest_of_nothing_is_empty_and_a_missing_path_is_invalid() {
    let sb = Sandbox::new();
    fs::create_dir_all(sb.work.join("void")).unwrap();
    let v = json(&sb.ship(&["--json", "evidence", "manifest", "void"]));
    assert_eq!(v["verdict"], "EMPTY");
    assert_eq!(v["files"], serde_json::json!([]));

    for args in [
        vec!["--json", "evidence", "manifest", "nope"],
        vec!["--json", "evidence", "manifest", "README.md"],
        vec!["--json", "evidence", "scan", "README.md", "nope"],
    ] {
        let out = sb.ship(&args);
        assert_eq!(code(&out), 2, "{args:?}: {}", stderr(&out));
        assert_eq!(json(&out)["kind"], "invalid_input");
    }
}

/// Rule, a line that trips it, and the value that must never be printed.
fn samples() -> Vec<(&'static str, String, String)> {
    let jwt = format!(
        "{}.{}.{}",
        ["ey", "JhbGciOiJIUzI1NiJ9"].concat(),
        ["ey", "JzdWIiOiIxMjM0NTYifQ"].concat(),
        "c2lnbmF0dXJlLXZhbHVl"
    );
    let aws = ["AK", "IAQWERTYUIOPASDFGH"].concat();
    let bearer = "Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MA".to_string();
    let github = format!("{}{}", ["gh", "p_"].concat(), "a1B2".repeat(10));
    let slack = format!("{}{}", ["xo", "xb-"].concat(), "1234567890-abcdefghij");
    let session = "FQoGZXIvYXdzEJr0123456789abcdef".to_string();
    let url = "s3cr3t-pa55".to_string();
    let assigned = "correct-horse-battery".to_string();
    vec![
        ("aws_access_key", format!("key {aws} here"), aws),
        (
            "private_key",
            ["-----BEGIN RSA ", "PRIVATE KEY-----"].concat(),
            "-----BEGIN RSA PRIVATE".to_string(),
        ),
        (
            "bearer_token",
            format!("Authorization: Bearer {bearer}"),
            bearer,
        ),
        ("jwt", format!("cookie {jwt}"), jwt),
        ("github_token", format!("token {github}"), github),
        ("slack_token", format!("hook {slack}"), slack),
        (
            "aws_session_token",
            format!("X-Amz-Security-Token: {session}"),
            session,
        ),
        (
            "url_password",
            format!("postgres://app:{url}@db.internal/x"),
            url,
        ),
        (
            "assigned_secret",
            format!("\"password\": \"{assigned}\""),
            assigned,
        ),
    ]
}

#[test]
fn scan_finds_every_rule_and_never_prints_the_value() {
    let sb = Sandbox::new();
    for (rule, line, value) in samples() {
        let name = format!("ev/{rule}.txt");
        sb.write(&name, &format!("nothing here\n{line}\n"));

        let out = sb.ship(&["--json", "evidence", "scan", &name]);
        assert_eq!(code(&out), 0, "{rule}: {}", stderr(&out));
        let v = json(&out);
        assert_eq!(v["schema"], "ship/evidence.scan@1");
        assert_eq!(v["verdict"], "FOUND", "{rule}");
        assert_eq!(v["scanned"], 1);
        assert_eq!(v["truncated"], false);
        let found = v["findings"].as_array().unwrap();
        assert!(
            found.contains(&serde_json::json!({"path": name, "line": 2, "rule": rule})),
            "{rule}: {found:?}"
        );

        let text = sb.ship(&["evidence", "scan", &name]);
        assert_eq!(code(&text), 0, "{rule}");
        let shown = stdout(&text);
        assert!(shown.starts_with("STATE: FOUND\n"), "{shown}");
        assert!(shown.contains(&format!("  - {name}:2 {rule}\n")), "{shown}");
        for doc in [stdout(&out), stderr(&out), shown, stderr(&text)] {
            assert!(!doc.contains(&value), "{rule} leaked: {doc}");
        }
    }

    // A directory, recursively: one finding per rule at least, sorted.
    let v = json(&sb.ship(&["--json", "evidence", "scan", "ev"]));
    assert_eq!(v["scanned"], samples().len());
    let found = v["findings"].to_string();
    for (rule, _, value) in samples() {
        assert!(found.contains(rule), "{rule} missing");
        assert!(!found.contains(&value), "{rule} leaked");
    }
}

#[test]
fn placeholders_are_clean() {
    let sb = Sandbox::new();
    sb.write(
        "ev/clean.md",
        "password=<redacted>\n\
         api_key: ${API_KEY}\n\
         secret = $MY_SECRET\n\
         access_token=xxxxxxxxxxxx\n\
         pwd: ************\n\
         Authorization: Bearer <redacted>\n\
         url: https://user:***@example.com/x\n\
         x-amz-security-token: ${SESSION_TOKEN_VALUE}\n",
    );
    let out = sb.ship(&["evidence", "scan", "ev"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "STATE: CLEAN\nScanned: 1\nFindings: 0\nSkipped: 0\n"
    );
}

// Creates symlinks, which need privileges on Windows.
#[cfg(unix)]
#[test]
fn binary_oversized_and_linked_files_are_skipped_and_listed() {
    let sb = Sandbox::new();
    let (_, line, value) = samples().remove(0);
    sb.write("ev/note.txt", "fine\n");
    let mut binary = b"\0\x01".to_vec();
    binary.extend_from_slice(line.as_bytes());
    fs::write(sb.work.join("ev/blob.bin"), binary).unwrap();
    let big = fs::File::create(sb.work.join("ev/big.log")).unwrap();
    big.set_len(20 * 1024 * 1024 + 1).unwrap();
    sb.write("outside/secret.txt", &line);
    symlink(
        sb.work.join("outside/secret.txt"),
        sb.work.join("ev/link.txt"),
    )
    .unwrap();

    let out = sb.ship(&["--json", "evidence", "scan", "ev"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "CLEAN");
    assert_eq!(v["scanned"], 1);
    assert_eq!(
        v["skipped"],
        serde_json::json!([
            {"path": "ev/big.log", "reason": "too_large"},
            {"path": "ev/blob.bin", "reason": "binary"},
            {"path": "ev/link.txt", "reason": "symlink"},
        ])
    );
    let text = stdout(&sb.ship(&["evidence", "scan", "ev"]));
    assert!(
        text.contains("Skipped: 3\n  - ev/big.log (too_large)\n"),
        "{text}"
    );
    assert!(!text.contains(&value));
}

#[test]
fn text_lists_fifty_findings_and_json_all_of_them() {
    let sb = Sandbox::new();
    let (_, line, _) = samples().remove(0);
    sb.write("ev/many.txt", &format!("{line}\n").repeat(60));

    let text = stdout(&sb.ship(&["evidence", "scan", "ev"]));
    assert_eq!(text.matches("aws_access_key").count(), 50, "{text}");
    assert!(text.contains("Findings: 60\n"), "{text}");
    assert!(text.contains("Truncated: yes"), "{text}");

    let v = json(&sb.ship(&["--json", "evidence", "scan", "ev"]));
    assert_eq!(v["findings"].as_array().unwrap().len(), 60);
    assert_eq!(v["truncated"], true);
}

#[test]
fn scan_paths_follow_dash_c_and_a_path_given_twice_counts_once() {
    let sb = Sandbox::new();
    let (_, line, _) = samples().remove(0);
    sb.write("ev/a.txt", &line);
    let v = json(&sb.ship(&["--json", "-C", "ev", "evidence", "scan", "a.txt", "a.txt"]));
    assert_eq!(v["scanned"], 1);
    assert_eq!(v["findings"].as_array().unwrap().len(), 1);
}

/// The gate's own rules: rule, a line that trips it, whether it needs
/// `--public`, and the value that must never be printed.
fn gate_samples() -> Vec<(&'static str, String, bool, String)> {
    let path = ["/Us", "ers/jane/work"].concat();
    let work = [".agent", "-work/T1/spec.md"].concat();
    let attribution = ["Generated", " with Claude Code"].concat();
    let host = ["db", ".intern", "al"].concat();
    vec![
        ("local_path", format!("see {path}"), false, path),
        ("agent_work", format!("in {work}"), false, work),
        ("ai_attribution", attribution.clone(), false, attribution),
        ("internal_host", format!("call {host}:5432"), true, host),
    ]
}

#[test]
fn gate_blocks_every_rule_and_never_prints_the_value() {
    let sb = Sandbox::new();
    let mut all: Vec<(&str, String, bool, String)> = samples()
        .into_iter()
        .map(|(rule, line, value)| (rule, line, false, value))
        .collect();
    all.extend(gate_samples());
    for (rule, line, public, value) in all {
        let name = format!("c/{rule}.md");
        sb.write(&name, &format!("nothing here\n{line}\n"));
        let mut base = vec!["evidence", "gate", name.as_str()];
        if public {
            base.push("--public");
        }

        let mut args = vec!["--json"];
        args.extend(&base);
        let out = sb.ship(&args);
        assert_eq!(code(&out), 4, "{rule}: {}", stderr(&out));
        let v = json(&out);
        assert_eq!(v["schema"], "ship/evidence.gate@1");
        assert_eq!(v["verdict"], "BLOCKED", "{rule}");
        assert_eq!(v["audience"], if public { "public" } else { "internal" });
        let found = v["findings"].as_array().unwrap();
        assert!(
            found.contains(&serde_json::json!({"path": name, "line": 2, "rule": rule})),
            "{rule}: {found:?}"
        );
        assert!(
            v["rules"].as_array().unwrap().contains(&rule.into()),
            "{rule}"
        );

        let text = sb.ship(&base);
        assert_eq!(code(&text), 4, "{rule}");
        let shown = stdout(&text);
        assert!(shown.starts_with("STATE: BLOCKED\n"), "{shown}");
        assert!(shown.contains(&format!("  - {name}:2 {rule}\n")), "{shown}");
        assert!(shown.contains("Rules: "), "{shown}");
        for doc in [stdout(&out), stderr(&out), shown, stderr(&text)] {
            assert!(!doc.contains(&value), "{rule} leaked: {doc}");
        }
    }
}

#[test]
fn gate_passes_clean_text_with_the_exact_output() {
    let sb = Sandbox::new();
    sb.write(
        "c/comment-1.md",
        "Done. See https://example.com/home/x for the report.\n",
    );
    let out = sb.ship(&["evidence", "gate", "c/comment-1.md"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "STATE: CLEAN\nAudience: internal\nScanned: 1\nFindings: 0\nSkipped: 0\n"
    );
}

#[test]
fn gate_checks_internal_hosts_only_for_public_and_not_allowed_ones() {
    let sb = Sandbox::new();
    let host = ["status", ".acme.lo", "cal"].concat();
    sb.write("c/a.md", &format!("see {host}\n"));
    let quiet = sb.ship(&["evidence", "gate", "c/a.md"]);
    assert_eq!(code(&quiet), 0, "{}", stderr(&quiet));
    let public = sb.ship(&["evidence", "gate", "c/a.md", "--public"]);
    assert_eq!(code(&public), 4);
    let allowed = sb.ship(&[
        "evidence",
        "gate",
        "c/a.md",
        "--public",
        "--allow-host",
        &host,
    ]);
    assert_eq!(code(&allowed), 0, "{}", stderr(&allowed));
    assert!(stdout(&allowed).contains("Audience: public\n"));
}

#[test]
fn gate_accepts_allow_host_without_public() {
    let sb = Sandbox::new();
    sb.write("c/a.md", "plain text\n");
    let out = sb.ship(&["evidence", "gate", "c/a.md", "--allow-host", "x.internal"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("Audience: internal\n"));
}

#[test]
fn gate_blocks_a_file_it_could_not_scan() {
    let sb = Sandbox::new();
    fs::create_dir_all(sb.work.join("c")).unwrap();
    fs::write(sb.work.join("c/blob.md"), b"\0clean").unwrap();
    let out = sb.ship(&["--json", "evidence", "gate", "c/blob.md"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "BLOCKED");
    assert_eq!(
        v["skipped"],
        serde_json::json!([{"path": "c/blob.md", "reason": "binary"}])
    );
    let missing = sb.ship(&["--json", "evidence", "gate", "c/none.md"]);
    assert_eq!(code(&missing), 2);
}

#[test]
fn scan_keeps_its_verdicts_on_the_gate_files() {
    let sb = Sandbox::new();
    let (_, line, _, _) = gate_samples().remove(0);
    sb.write("c/local.md", &format!("{line}\n"));
    sb.write("c/clean.md", "fine\n");
    let found = sb.ship(&["evidence", "scan", "c/local.md"]);
    assert_eq!(code(&found), 0);
    assert!(stdout(&found).starts_with("STATE: CLEAN\n"));
    let (_, secret, _) = samples().remove(0);
    sb.write("c/secret.md", &format!("{secret}\n"));
    let out = sb.ship(&["evidence", "scan", "c/secret.md"]);
    assert_eq!(code(&out), 0);
    assert!(stdout(&out).starts_with("STATE: FOUND\n"));
}
