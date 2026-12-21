//! Jira and Confluence commands against a fake `twg` on PATH: no network.
//! The fake prints recorded `twg` output (a banner in front of the JSON, as
//! the real one does) and logs the arguments it was called with.

// The fake gh/twg are /bin/sh scripts.
#![cfg(unix)]

use std::fs;

mod common;
use common::{code, json, stderr, stdout, Sandbox};

fn fixture(rel: &str) -> String {
    let path = format!("{}/tests/fixtures/twg/{rel}", env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(path).unwrap()
}

fn with_banner(body: &str) -> String {
    format!("twg 1.3.9 (update available)\n{body}")
}

fn jira_sandbox() -> Sandbox {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "{\"data\":{\"ok\":true}}", "", 0);
    sb.fake_tool_on(
        "twg",
        "workitem get",
        &with_banner(&fixture("jira/get.json")),
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "transitions query",
        &with_banner(&fixture("jira/transitions.json")),
        "",
        0,
    );
    sb.fake_tool_on("twg", "link query", &fixture("jira/links.json"), "", 0);
    sb.fake_tool_on("twg", "workitem query", &fixture("jira/query.json"), "", 0);
    sb
}

fn called(sb: &Sandbox, needle: &str) -> Vec<Vec<String>> {
    sb.calls("twg")
        .into_iter()
        .filter(|c| c.join(" ").contains(needle))
        .collect()
}

#[test]
fn jira_get_survives_a_banner_and_maps_the_issue() {
    let sb = jira_sandbox();
    let out = sb.ship(&[
        "jira",
        "get",
        "https://team.atlassian.net/browse/APP-1",
        "--comments",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("STATE: OK\n"), "{text}");
    assert!(text.contains("Status: In Review"));
    let call = &called(&sb, "workitem get")[0];
    assert!(call.contains(&"APP-1".to_string()) && call.contains(&"--comments".to_string()));
    assert!(call.contains(&"--output-summary".to_string()));

    let out = sb.ship(&["--json", "jira", "get", "APP-1"]);
    let v = json(&out);
    assert_eq!(v["schema"], "ship/jira.get@1");
    assert_eq!(v["verdict"], "OK");
    assert_eq!(v["key"], "APP-1");
    assert_eq!(v["links"][0]["key"], "APP-1389");
    assert!(v["raw"].is_object());
}

#[test]
fn jira_query_ok_and_empty() {
    let sb = jira_sandbox();
    let out = sb.ship(&[
        "--json",
        "jira",
        "query",
        "--jql",
        "project = APP",
        "--limit",
        "5",
    ]);
    let v = json(&out);
    assert_eq!(v["verdict"], "OK");
    assert_eq!(v["issues"].as_array().unwrap().len(), 2);
    assert_eq!(v["issues"][0]["issue_type"], "Task");
    assert!(called(&sb, "workitem query")[0].contains(&"5".to_string()));

    sb.fake_tool_on("twg", "workitem query", "{\"data\":{\"issues\":[]}}", "", 0);
    let sb2 = Sandbox::new();
    sb2.fake_tool("twg", "{\"data\":{\"issues\":[]}}", "", 0);
    let out = sb2.ship(&["jira", "query", "--jql", "project = NONE"]);
    assert_eq!(code(&out), 0);
    assert!(stdout(&out).starts_with("STATE: EMPTY\n"));
}

#[test]
fn jira_transitions_list_names() {
    let sb = jira_sandbox();
    let v = json(&sb.ship(&["--json", "jira", "transitions", "APP-1"]));
    assert_eq!(v["verdict"], "OK");
    assert_eq!(v["transitions"][1]["name"], "Expedite");
    assert_eq!(v["transitions"][1]["id"], "171");
}

#[test]
fn jira_transition_changes_unchanged_and_unknown() {
    let sb = jira_sandbox();
    let out = sb.ship(&["--json", "jira", "transition", "APP-1", "--to", "backlog"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "TRANSITIONED");
    assert_eq!(v["from"], "In Review");
    assert_eq!(v["to"], "Backlog");
    let call = &called(&sb, "workitem transition ")[0];
    assert!(
        call.windows(2).any(|w| w == ["--transition-id", "11"]),
        "{call:?}"
    );

    let before = sb.calls("twg").len();
    let v = json(&sb.ship(&["--json", "jira", "transition", "APP-1", "--to", "In Review"]));
    assert_eq!(v["verdict"], "UNCHANGED");
    assert_eq!(sb.calls("twg").len(), before + 1, "only the status read");

    let out = sb.ship(&["--json", "jira", "transition", "APP-1", "--to", "Nowhere"]);
    assert_eq!(code(&out), 2);
    let e = json(&out);
    assert_eq!(e["schema"], "ship/error@1");
    assert_eq!(e["kind"], "invalid_input");
    assert!(e["hint"].as_str().unwrap().contains("Backlog"), "{e}");
}

#[test]
fn jira_dry_run_reads_but_does_not_write() {
    let sb = jira_sandbox();
    let out = sb.ship(&["--dry-run", "jira", "transition", "APP-1", "--to", "Intake"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("would run: twg jira workitem transition"));
    assert!(stdout(&out).contains("STATE: TRANSITIONED"));
    assert!(called(&sb, "workitem transition ").is_empty());
}

#[test]
fn jira_link_is_idempotent() {
    let sb = jira_sandbox();
    let v = json(&sb.ship(&[
        "--json", "jira", "link", "APP-1", "--to", "APP-1389", "--type", "Blocks",
    ]));
    assert_eq!(v["verdict"], "ALREADY_LINKED");
    assert!(called(&sb, "link workitem").is_empty());
    let v = json(&sb.ship(&[
        "--json", "jira", "link", "APP-1", "--to", "APP-7", "--type", "Blocks",
    ]));
    assert_eq!(v["verdict"], "LINKED");
    let call = &called(&sb, "link workitem")[0];
    assert!(call.windows(2).any(|w| w == ["--target-id", "APP-7"]));
    assert!(call.windows(2).any(|w| w == ["--link-type-id", "Blocks"]));
}

#[test]
fn jira_writes_report_their_verdicts() {
    let sb = jira_sandbox();
    sb.write("note.md", "Done: **yes**");
    sb.write("d.md", "A description");
    sb.fake_tool_on(
        "twg",
        "comment create",
        "{\"data\":{\"id\":\"900\"}}",
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "workitem create",
        "{\"data\":{\"key\":\"APP-50\",\"url\":\"https://team.atlassian.net/browse/APP-50\"}}",
        "",
        0,
    );

    let v = json(&sb.ship(&[
        "--json",
        "jira",
        "comment",
        "APP-1",
        "--body-file",
        "note.md",
    ]));
    assert_eq!(v["verdict"], "POSTED");
    assert_eq!(v["id"], "900");
    let call = &called(&sb, "comment create")[0];
    assert!(call.contains(&"Done: **yes**".to_string()), "{call:?}");

    let v = json(&sb.ship(&[
        "--json",
        "jira",
        "create",
        "--project",
        "APP",
        "--type",
        "Task",
        "--summary",
        "S",
        "--description-file",
        "d.md",
        "--parent",
        "APP-1",
    ]));
    assert_eq!(v["verdict"], "CREATED");
    assert_eq!(v["key"], "APP-50");
    let call = &called(&sb, "workitem create")[0];
    assert!(
        call.windows(2).any(|w| w == ["--parent", "APP-1"]),
        "{call:?}"
    );
    assert!(call.contains(&"--yes".to_string()));

    let v = json(&sb.ship(&["--json", "jira", "edit", "APP-1", "--summary", "New"]));
    assert_eq!(v["verdict"], "UPDATED");
    assert_eq!(v["fields"][0], "summary");
}

#[test]
fn twg_error_payload_is_a_structured_error_not_a_parse_failure() {
    let sb = Sandbox::new();
    sb.fake_tool(
        "twg",
        "{\"ok\":false,\"error\":{\"message\":\"Issue does not exist\"}}",
        "",
        0,
    );
    let out = sb.ship(&["--json", "jira", "get", "APP-404"]);
    assert_eq!(code(&out), 1);
    let e = json(&out);
    assert_eq!(e["schema"], "ship/error@1");
    assert_eq!(e["kind"], "twg_reported_error");
    assert!(e["error"]
        .as_str()
        .unwrap()
        .contains("Issue does not exist"));
}

#[test]
fn bad_key_is_invalid_input() {
    let sb = jira_sandbox();
    let out = sb.ship(&["--json", "jira", "get", "not-a-key"]);
    assert_eq!(code(&out), 2);
    assert_eq!(json(&out)["kind"], "invalid_input");
    assert!(sb.calls("twg").is_empty());
}

fn confluence_sandbox() -> Sandbox {
    let sb = Sandbox::new();
    sb.fake_tool(
        "twg",
        "{\"data\":{\"id\":\"1001\",\"snapshotToken\":\"v:3\"}}",
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "content get",
        &with_banner(&fixture("confluence/get.json")),
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "search query",
        &fixture("confluence/search.json"),
        "",
        0,
    );
    sb
}

#[test]
fn confluence_get_and_search() {
    let sb = confluence_sandbox();
    let out = sb.ship(&[
        "--json",
        "confluence",
        "get",
        "https://team.atlassian.net/wiki/spaces/ENG/pages/1001/Title",
        "--body-format",
        "md",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["schema"], "ship/confluence.get@1");
    assert_eq!(v["id"], "1001");
    assert_eq!(v["version"], 2);
    assert_eq!(v["body"], "Example body");
    let call = &called(&sb, "content get")[0];
    assert!(call.contains(&"1001".to_string()) && call.windows(2).any(|w| w == ["--format", "md"]));

    let v = json(&sb.ship(&[
        "--json",
        "confluence",
        "search",
        "--cql",
        "type = page",
        "--limit",
        "2",
    ]));
    assert_eq!(v["verdict"], "OK");
    assert_eq!(v["results"][1]["id"], "1002");
    assert_eq!(v["results"][0]["space"], "ENG");

    let sb2 = Sandbox::new();
    sb2.fake_tool("twg", "{\"data\":{\"results\":[]}}", "", 0);
    let out = sb2.ship(&["confluence", "search", "--cql", "title ~ 'zzz'"]);
    assert!(stdout(&out).starts_with("STATE: EMPTY\n"));
}

#[test]
fn confluence_comment_posts_a_footer_comment_from_a_file() {
    let sb = confluence_sandbox();
    sb.write("note.md", "Findings\n");
    let v = json(&sb.ship(&[
        "--json",
        "confluence",
        "comment",
        "https://team.atlassian.net/wiki/spaces/ENG/pages/1001/Title",
        "--body-file",
        "note.md",
    ]));
    assert_eq!(v["schema"], "ship/confluence.comment@1");
    assert_eq!(v["verdict"], "POSTED");
    assert_eq!(v["page"], "1001");
    let call = &called(&sb, "comments create")[0];
    assert!(call.windows(2).any(|w| w == ["--id", "1001"]));
    assert!(call.windows(2).any(|w| w == ["--comment-type", "footer"]));
    assert!(call.windows(2).any(|w| w == ["--body-format", "md"]));
}

#[test]
fn confluence_create_and_update() {
    let sb = confluence_sandbox();
    sb.write("page.md", "# Hi\n");
    let v = json(&sb.ship(&[
        "--json",
        "confluence",
        "create",
        "--space",
        "ENG",
        "--title",
        "Runbook",
        "--body-file",
        "page.md",
        "--parent",
        "1001",
    ]));
    assert_eq!(v["verdict"], "CREATED");
    assert_eq!(v["id"], "1001");
    let call = &called(&sb, "content create")[0];
    assert!(call.windows(2).any(|w| w == ["--space-id", "ENG"]));
    assert!(call.windows(2).any(|w| w == ["--parent-id", "1001"]));
    assert!(call.contains(&"--ack-body-formats".to_string()));

    // No --version: the current one (2) is read first.
    let v = json(&sb.ship(&[
        "--json",
        "confluence",
        "update",
        "1001",
        "--title",
        "Runbook",
        "--body-file",
        "page.md",
    ]));
    assert_eq!(v["verdict"], "UPDATED");
    assert_eq!(v["version"], 3);
    let call = &called(&sb, "content update")[0];
    assert!(
        call.windows(2).any(|w| w == ["--snapshot-token", "v:2"]),
        "{call:?}"
    );

    let out = sb.ship(&[
        "--dry-run",
        "confluence",
        "update",
        "1001",
        "--title",
        "T",
        "--body-file",
        "page.md",
        "--version",
        "5",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        called(&sb, "content update").len(),
        1,
        "dry-run wrote nothing"
    );
}

#[test]
fn confluence_stdin_body_temp_file_is_removed() {
    let sb = confluence_sandbox();
    let tmp = tempfile::tempdir().unwrap();
    let out = sb.ship_env(
        &[
            "--json",
            "confluence",
            "create",
            "--space",
            "ENG",
            "--title",
            "T",
            "--body-file",
            "-",
        ],
        &[("TMPDIR", tmp.path().to_str().unwrap())],
    );
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let call = &called(&sb, "content create")[0];
    assert!(call.iter().any(|a| a.contains("ship-body-")), "{call:?}");
    assert_eq!(
        fs::read_dir(tmp.path()).unwrap().count(),
        0,
        "temp file left behind"
    );
}
