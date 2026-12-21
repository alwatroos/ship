//! The pull-request commands on both forges against a fake `gh` and a fake
//! `twg` on `PATH`: no network. The fakes print recorded output (the twg ones
//! behind a banner, like the real one) and log their arguments.

// The fake gh/twg are /bin/sh scripts.
#![cfg(unix)]

use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;

mod common;
use common::{code, json, stderr, stdout, write_executable, Sandbox};

const GH: &str = "https://github.com/acme/widgets/pull/9";
const BB: &str = "https://bitbucket.org/team/app/pull-requests/9";
const GH_REPO: &str = "https://github.com/acme/widgets";
const BB_REPO: &str = "https://bitbucket.org/team/app";

fn gh_fx(name: &str) -> String {
    fs::read_to_string(format!(
        "{}/tests/fixtures/gh/pr/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn tw_fx(name: &str) -> String {
    fs::read_to_string(format!(
        "{}/tests/fixtures/twg/pr/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// What the real twg prints in front of its JSON.
fn banner(body: &str) -> String {
    format!("twg 1.3.9 (update available: 1.4.0)\n\u{1b}[2mloading\u{1b}[0m\n{body}")
}

fn keys(v: &Value) -> BTreeSet<String> {
    v.as_object().unwrap().keys().cloned().collect()
}

fn gh_sandbox() -> Sandbox {
    let sb = Sandbox::new();
    sb.fake_tool("gh", "{}", "", 0);
    sb.fake_tool_on(
        "gh",
        "headRefOid,statusCheckRollup",
        &gh_fx("checks.json"),
        "",
        0,
    );
    sb.fake_tool_on("gh", "comments,reviews", &gh_fx("conversation.json"), "", 0);
    sb.fake_tool_on("gh", "headRefOid,reviews", &gh_fx("approved.json"), "", 0);
    sb.fake_tool_on("gh", "number,title,body", &gh_fx("view.json"), "", 0);
    sb.fake_tool_on("gh", "graphql", &gh_fx("threads.json"), "", 0);
    sb.fake_tool_on("gh", "pr list", &gh_fx("list.json"), "", 0);
    sb.fake_tool_on("gh", "pr diff", &gh_fx("diff.txt"), "", 0);
    sb.fake_tool_on("gh", "api user", &gh_fx("user.json"), "", 0);
    sb.fake_tool_on(
        "gh",
        "run view 222",
        "step 1\nstep 2\nFAILED: boom\n",
        "",
        0,
    );
    sb
}

fn bb_sandbox() -> Sandbox {
    let sb = Sandbox::new();
    bb_fakes(&sb, &tw_fx("pr_get.json"));
    sb
}

/// Puts the Bitbucket `twg` fake on `sb`; `pull-requests get` prints `pr_reply`.
fn bb_fakes(sb: &Sandbox, pr_reply: &str) {
    sb.fake_tool("twg", &banner("{\"data\":{}}"), "", 0);
    sb.fake_tool_on("twg", "pull-requests get", &banner(pr_reply), "", 0);
    sb.fake_tool_on(
        "twg",
        "pull-requests query",
        &banner(&tw_fx("query.json")),
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "comment query",
        &banner(&tw_fx("comments.json")),
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &banner(&tw_fx("pipelines.json")),
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "pipeline get",
        &banner(&tw_fx("pipeline_logs.json")),
        "",
        0,
    );
    sb.fake_tool_on("twg", "pull-requests diff", &tw_fx("diff.txt"), "", 0);
    sb.fake_tool_on("twg", "whoami", &banner(&tw_fx("whoami.json")), "", 0);
    sb.fake_tool_on(
        "twg",
        "comment create",
        &banner(&tw_fx("comment_created.json")),
        "",
        0,
    );
}

fn called(sb: &Sandbox, tool: &str, needle: &str) -> Vec<Vec<String>> {
    sb.calls(tool)
        .into_iter()
        .filter(|c| c.join(" ").contains(needle))
        .collect()
}

fn run(sb: &Sandbox, args: &[&str]) -> Value {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    let out = sb.ship(&full);
    assert_eq!(code(&out), 0, "{args:?}: {}{}", stdout(&out), stderr(&out));
    json(&out)
}

// --- view / status -----------------------------------------------------------

#[test]
fn view_has_the_same_shape_on_both_forges() {
    let gh = run(&gh_sandbox(), &["pr", "view", GH]);
    let bb = run(&bb_sandbox(), &["pr", "view", BB]);
    assert_eq!(gh["schema"], "ship/pr.view@1");
    assert_eq!(bb["schema"], "ship/pr.view@1");
    assert_eq!(gh["verdict"], "OK");
    assert_eq!(keys(&gh), keys(&bb));
    assert_eq!(keys(&gh["author"]), keys(&bb["author"]));
    assert_eq!(gh["title"], bb["title"]);
    assert_eq!(gh["state"], "open");
    assert_eq!(bb["state"], "open");
    assert_eq!(gh["head_branch"], bb["head_branch"]);
    assert_eq!(gh["author"]["login"], "alice");
    assert_eq!(bb["author"]["login"], "alice");
    assert_eq!(bb["body"], "Body text");
}

#[test]
fn view_text_starts_with_the_verdict() {
    let sb = bb_sandbox();
    let out = sb.ship(&["pr", "view", BB]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("STATE: OK\nPR: "), "{text}");
    assert!(text.contains("Author: alice"), "{text}");
}

#[test]
fn bitbucket_status_survives_a_banner_and_reads_the_pipelines() {
    // The trigger: twg prints a banner (and colour codes) in front of the JSON.
    let sb = bb_sandbox();
    let v = run(&sb, &["pr", "status", BB]);
    // build #12 ok, test #11 failed, deploy #13 running -> the failure wins.
    assert_eq!(v["verdict"], "CI_FAILED", "{v}");
    assert_eq!(v["ci"], "failed");
    assert_eq!(v["ci_failed"], serde_json::json!(["test #11"]));
    let pipeline_calls = called(&sb, "twg", "pipeline query");
    assert!(pipeline_calls[0].join(" ").contains("--branch feat"));
}

#[test]
fn bitbucket_status_is_ready_when_the_newest_pipeline_is_green() {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "{}", "", 0);
    sb.fake_tool_on("twg", "pull-requests get", &tw_fx("pr_get.json"), "", 0);
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &tw_fx("pipelines_green.json"),
        "",
        0,
    );
    let v = run(&sb, &["pr", "status", BB]);
    assert_eq!(v["verdict"], "READY", "{v}");
    assert_eq!(v["ci"], "green");
}

#[test]
fn bitbucket_status_without_a_pipeline_for_the_head_is_unknown_not_an_error() {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "{}", "", 0);
    sb.fake_tool_on("twg", "pull-requests get", &tw_fx("pr_get.json"), "", 0);
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &tw_fx("pipelines_other.json"),
        "",
        0,
    );
    let v = run(&sb, &["pr", "status", BB]);
    assert_eq!(v["verdict"], "READY");
    assert_eq!(v["ci"], "unknown");
    assert!(v["reasons"]
        .to_string()
        .contains(&format!("no pipeline found for commit {FULL} on")));
}

#[test]
fn a_failing_ci_read_never_fails_the_status() {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "{}", "", 0);
    sb.fake_tool_on("twg", "pull-requests get", &tw_fx("pr_get.json"), "", 0);
    sb.fake_tool_on("twg", "pipeline query", "", "HTTP 500", 1);
    let v = run(&sb, &["pr", "status", BB]);
    assert_eq!(v["ci"], "unknown");
    assert!(v["reasons"]
        .to_string()
        .contains("could not read the CI result"));
}

/// A pipeline on the PR's head (`aaaaaaaaaaaa`) for one selector.
fn bb_pipeline(build: u64, pattern: &str, state: &str) -> String {
    format!(
        r#"{{"uuid":"{{p-{build}}}","build_number":{build},"state":{state},
        "target":{{"type":"pipeline_pullrequest_target","selector":{{"type":"custom","pattern":"{pattern}"}},
        "commit":{{"hash":"aaaaaaaaaaaa1111111111111111111111111111"}}}}}}"#
    )
}

#[test]
fn a_bitbucket_wait_returns_when_only_a_manual_step_is_left() {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "{}", "", 0);
    sb.fake_tool_on("twg", "pull-requests get", &tw_fx("pr_get.json"), "", 0);
    let green = r#"{"name":"COMPLETED","result":{"name":"SUCCESSFUL"}}"#;
    let running = r#"{"name":"IN_PROGRESS","stage":{"name":"RUNNING"}}"#;
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &format!(
            "[{},{}]",
            bb_pipeline(13, "deploy", running),
            bb_pipeline(12, "build", green)
        ),
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "pipeline get",
        &banner(&tw_fx("pipeline_steps_manual.json")),
        "",
        0,
    );
    let started = std::time::Instant::now();
    let v = run(
        &sb,
        &[
            "pr",
            "status",
            BB,
            "--wait",
            "--timeout",
            "600",
            "--interval",
            "60",
        ],
    );
    assert!(started.elapsed().as_secs() < 30, "the wait did not return");
    assert_eq!(v["verdict"], "READY", "{v}");
    assert_eq!(v["ci"], "green");
    assert_eq!(v["ci_manual"], serde_json::json!(["deploy #13"]));
    assert!(called(&sb, "twg", "pipeline get")[0]
        .join(" ")
        .contains("--pipeline 13"));

    let out = sb.ship(&["pr", "status", BB]);
    let text = stdout(&out);
    assert!(
        text.contains("CI: green (manual, not started: deploy #13)\n"),
        "{text}"
    );
    assert!(text.contains("Note: manual steps wait for a person and are not counted: deploy #13"));
}

#[test]
fn a_bitbucket_pipeline_still_running_stays_pending() {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "{}", "", 0);
    sb.fake_tool_on("twg", "pull-requests get", &tw_fx("pr_get.json"), "", 0);
    let running = r#"{"name":"IN_PROGRESS","stage":{"name":"RUNNING"}}"#;
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &format!("[{}]", bb_pipeline(13, "build", running)),
        "",
        0,
    );
    // The step read fails: the pipeline stays pending, the status does not fail.
    sb.fake_tool_on("twg", "pipeline get", "", "HTTP 500", 1);
    let v = run(&sb, &["pr", "status", BB]);
    assert_eq!(v["verdict"], "CI_PENDING", "{v}");
    assert_eq!(v["ci_pending"], serde_json::json!(["build #13"]));
}

#[test]
fn a_github_wait_ignores_approval_waits_and_optional_checks() {
    let sb = Sandbox::new();
    sb.fake_tool(
        "gh",
        r#"{"number":9,"title":"t","state":"OPEN","isDraft":false,"mergeable":"MERGEABLE",
        "mergeStateStatus":"CLEAN","headRefName":"feat","baseRefName":"main","headRefOid":"abc",
        "reviewDecision":"","statusCheckRollup":[
          {"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS"},
          {"__typename":"CheckRun","name":"deploy-prod","status":"WAITING","conclusion":null},
          {"__typename":"CheckRun","name":"perf-nightly","status":"QUEUED","conclusion":null}]}"#,
        "",
        0,
    );
    // Without the pattern the queued check is pending.
    let v = run(&sb, &["pr", "status", GH]);
    assert_eq!(v["verdict"], "CI_PENDING", "{v}");
    assert_eq!(v["ci_pending"], serde_json::json!(["perf-nightly"]));
    assert_eq!(v["ci_manual"], serde_json::json!(["deploy-prod"]));

    let started = std::time::Instant::now();
    let v = run(
        &sb,
        &[
            "pr",
            "status",
            GH,
            "--wait",
            "--interval",
            "60",
            "--optional-check",
            "*NIGHTLY",
        ],
    );
    assert!(started.elapsed().as_secs() < 30, "the wait did not return");
    assert_eq!(v["verdict"], "READY", "{v}");
    assert_eq!(v["ci_optional"], serde_json::json!(["perf-nightly"]));

    let c = run(&sb, &["pr", "checks", GH, "--optional-check", "perf-*"]);
    assert_eq!(c["verdict"], "GREEN", "{c}");
    assert_eq!(c["manual"], serde_json::json!(["deploy-prod"]));
    let text = stdout(&sb.ship(&["pr", "checks", GH, "--optional-check", "perf-*"]));
    assert!(text.contains("  - deploy-prod: manual"), "{text}");
    assert!(
        text.contains("  - perf-nightly: pending (optional)"),
        "{text}"
    );
}

#[test]
fn json_error_payload_with_exit_zero_is_a_structured_error() {
    let sb = Sandbox::new();
    sb.fake_tool(
        "twg",
        "{\"ok\": false, \"error\": {\"message\": \"Repository not found\"}}",
        "",
        0,
    );
    let out = sb.ship(&["--json", "pr", "view", BB]);
    assert_eq!(code(&out), 1);
    let v = json(&out);
    assert_eq!(v["schema"], "ship/error@1");
    assert_eq!(v["kind"], "twg_reported_error");
    assert!(v["error"]
        .as_str()
        .unwrap()
        .contains("Repository not found"));
    assert!(v["hint"].as_str().is_some_and(|h| !h.is_empty()));
}

#[test]
fn empty_twg_output_names_what_twg_printed() {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "", "warning: something\n", 0);
    let out = sb.ship(&["--json", "pr", "view", BB]);
    assert_eq!(code(&out), 1);
    let v = json(&out);
    assert_eq!(v["kind"], "bad_output");
    assert!(v["error"].as_str().unwrap().contains("did not return JSON"));
    assert!(v["stderr"].to_string().contains("warning: something"));
}

// --- diff / list -------------------------------------------------------------

#[test]
fn diff_lists_files_and_hides_the_text_with_name_only() {
    for (sb, url) in [(gh_sandbox(), GH), (bb_sandbox(), BB)] {
        let v = run(&sb, &["pr", "diff", url]);
        assert_eq!(v["files"][0]["path"], "src/a.rs");
        assert_eq!(v["files"][0]["status"], "modified");
        assert_eq!(v["files"][1]["status"], "added");
        assert!(v["diff"].as_str().unwrap().contains("+new"));
        let v = run(&sb, &["pr", "diff", url, "--name-only"]);
        assert!(v["diff"].is_null());
        assert_eq!(v["files"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn diff_out_writes_the_file() {
    let sb = gh_sandbox();
    let file = sb.home.join("out.diff");
    let v = run(&sb, &["pr", "diff", GH, "--out", file.to_str().unwrap()]);
    assert!(v["diff"].is_null());
    assert_eq!(v["out"], file.to_str().unwrap());
    assert!(fs::read_to_string(&file).unwrap().contains("+new"));
}

#[test]
fn list_has_the_same_shape_and_reports_empty() {
    let gh = run(&gh_sandbox(), &["pr", "list", "--repo", GH_REPO]);
    let bb_sb = bb_sandbox();
    let bb = run(&bb_sb, &["pr", "list", "--repo", BB_REPO]);
    assert_eq!(gh["verdict"], "OK");
    assert_eq!(keys(&gh), keys(&bb));
    assert_eq!(keys(&gh["items"][0]), keys(&bb["items"][0]));
    assert_eq!(gh["items"][1]["number"], bb["items"][1]["number"]);
    assert_eq!(bb["truncated"], false);
    let argv = called(&bb_sb, "twg", "pull-requests query")[0].join(" ");
    assert!(argv.contains("--state OPEN"), "{argv}");
    assert!(argv.contains("--limit 51"), "{argv}");

    let sb = Sandbox::new();
    sb.fake_tool("gh", "[]", "", 0);
    let v = run(&sb, &["pr", "list", "--repo", GH_REPO]);
    assert_eq!(v["verdict"], "EMPTY");
    let sb = Sandbox::new();
    sb.fake_tool("twg", "[]", "", 0);
    assert_eq!(
        run(&sb, &["pr", "list", "--repo", BB_REPO])["verdict"],
        "EMPTY"
    );
}

#[test]
fn list_truncates_to_the_limit() {
    let sb = gh_sandbox();
    let v = run(&sb, &["pr", "list", "--repo", GH_REPO, "--limit", "1"]);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["truncated"], true);
}

// --- checks / logs -----------------------------------------------------------

#[test]
fn checks_have_the_same_shape_and_verdict() {
    let gh = run(&gh_sandbox(), &["pr", "checks", GH]);
    let bb = run(&bb_sandbox(), &["pr", "checks", BB]);
    assert_eq!(gh["verdict"], "FAILED");
    assert_eq!(bb["verdict"], "FAILED");
    assert_eq!(keys(&gh), keys(&bb));
    assert_eq!(keys(&gh["checks"][0]), keys(&bb["checks"][0]));
    let states: Vec<&str> = gh["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["success", "failure", "pending", "success"]);
    assert_eq!(gh["checks"][1]["run_id"], "222");
    // Bitbucket: newest pipeline per trigger, newest first.
    let names: Vec<&str> = bb["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["deploy #13", "build #12", "test #11"]);
    assert_eq!(bb["head_sha"], "aaaaaaaaaaaa1111111111111111111111111111");
}

#[test]
fn checks_verdict_green_pending_none_unknown() {
    let sb = Sandbox::new();
    sb.fake_tool(
        "gh",
        "{\"headRefOid\":\"abc\",\"statusCheckRollup\":[]}",
        "",
        0,
    );
    assert_eq!(run(&sb, &["pr", "checks", GH])["verdict"], "NONE");

    let sb = Sandbox::new();
    sb.fake_tool("twg", "{}", "", 0);
    sb.fake_tool_on("twg", "pull-requests get", &tw_fx("pr_get.json"), "", 0);
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &tw_fx("pipelines_green.json"),
        "",
        0,
    );
    assert_eq!(run(&sb, &["pr", "checks", BB])["verdict"], "GREEN");

    let sb = Sandbox::new();
    sb.fake_tool("twg", "{}", "", 0);
    sb.fake_tool_on("twg", "pull-requests get", &tw_fx("pr_get.json"), "", 0);
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &tw_fx("pipelines_other.json"),
        "",
        0,
    );
    assert_eq!(run(&sb, &["pr", "checks", BB])["verdict"], "UNKNOWN");
}

#[test]
fn logs_cover_the_failed_checks_only() {
    let sb = gh_sandbox();
    let v = run(&sb, &["pr", "logs", GH, "--lines", "2"]);
    assert_eq!(v["verdict"], "OK");
    let logs = v["logs"].as_array().unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0]["check"], "test");
    assert_eq!(logs[0]["run_id"], "222");
    assert_eq!(logs[0]["text"], "step 2\nFAILED: boom");
    assert_eq!(logs[0]["truncated"], true);
    let argv = called(&sb, "gh", "run view")[0].join(" ");
    assert!(
        argv.contains("--log-failed") && argv.contains("--repo acme/widgets"),
        "{argv}"
    );

    let sb = bb_sandbox();
    let v = run(&sb, &["pr", "logs", BB, "--lines", "2"]);
    let logs = v["logs"].as_array().unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0]["run_id"], "11");
    assert_eq!(logs[0]["text"], "line3\nboom");
    assert_eq!(keys(&logs[0]), keys(&v["logs"][0]));

    let v = run(&sb, &["pr", "logs", BB, "--check", "nothing"]);
    assert_eq!(v["verdict"], "NONE");
}

#[test]
fn rerun_starts_each_failed_run_once() {
    let sb = gh_sandbox();
    let v = run(&sb, &["pr", "rerun", GH]);
    assert_eq!(v["verdict"], "RERUN");
    assert_eq!(v["rerun"].as_array().unwrap().len(), 1);
    assert_eq!(v["rerun"][0]["run_id"], "222");
    let calls = called(&sb, "gh", "run rerun");
    assert_eq!(calls.len(), 1);
    let argv = calls[0].join(" ");
    assert!(
        argv.contains("run rerun 222")
            && argv.contains("--failed")
            && argv.contains("--repo acme/widgets"),
        "{argv}"
    );

    let sb = bb_sandbox();
    let v = run(&sb, &["pr", "rerun", BB]);
    assert_eq!(v["verdict"], "RERUN");
    assert_eq!(v["rerun"][0]["run_id"], "11");
    assert_eq!(keys(&v), keys(&run(&gh_sandbox(), &["pr", "rerun", GH])));
    let argv = called(&sb, "twg", "pipeline rerun-failed")[0].join(" ");
    assert!(argv.contains("--pipeline 11"), "{argv}");
}

// --- comments ----------------------------------------------------------------

#[test]
fn comments_and_threads_have_the_same_shape() {
    let gh = run(&gh_sandbox(), &["pr", "comments", GH]);
    let bb = run(&bb_sandbox(), &["pr", "comments", BB]);
    assert_eq!(gh["verdict"], "OK");
    assert_eq!(bb["verdict"], "OK");
    assert_eq!(keys(&gh), keys(&bb));
    assert_eq!(keys(&gh["comments"][0]), keys(&bb["comments"][0]));
    assert_eq!(keys(&gh["threads"][0]), keys(&bb["threads"][0]));

    // GitHub: general, one review with a body, three inline comments.
    let kinds: Vec<&str> = gh["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["general", "review", "inline", "inline", "inline"]);
    assert_eq!(gh["comments"][0]["id"], "5001");
    assert_eq!(gh["comments"][1]["review_state"], "CHANGES_REQUESTED");
    assert_eq!(gh["threads"][0]["id"], "PRRT_1");
    assert_eq!(gh["threads"][0]["resolved"], false);
    assert_eq!(gh["threads"][1]["resolved"], true);
    assert_eq!(gh["comments"][3]["in_reply_to"], "7001");

    // Bitbucket: the deleted comment is gone; the reply joins its root's thread.
    let ids: Vec<&str> = bb["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["101", "102", "103", "104"]);
    assert_eq!(bb["comments"][0]["kind"], "general");
    assert!(bb["comments"][0]["thread_id"].is_null());
    assert_eq!(bb["comments"][2]["thread_id"], "102");
    assert_eq!(bb["comments"][2]["in_reply_to"], "102");
    assert_eq!(bb["comments"][2]["path"], "src/a.rs");
    assert_eq!(bb["comments"][2]["line"], 12);
    assert_eq!(
        bb["threads"][0]["comment_ids"],
        serde_json::json!(["102", "103"])
    );
    assert_eq!(bb["threads"][0]["resolved"], false);
    assert_eq!(bb["threads"][1]["resolved"], true);
    assert_eq!(bb["comments"][3]["resolved"], true);
    assert_eq!(bb["truncated"], false);
}

#[test]
fn open_leaves_out_the_resolved_threads_on_both_forges() {
    let gh = run(&gh_sandbox(), &["pr", "comments", GH, "--open"]);
    let bb = run(&bb_sandbox(), &["pr", "comments", BB, "--open"]);
    for reply in [&gh, &bb] {
        assert_eq!(reply["verdict"], "OK");
        assert_eq!(reply["open_only"], true);
        let threads = reply["threads"].as_array().unwrap();
        assert!(threads.iter().all(|t| t["resolved"] == false));
        let comments = reply["comments"].as_array().unwrap();
        assert!(comments.iter().all(|c| c["resolved"] != true));
    }
    // GitHub: the resolved thread and its one comment go; general and review comments stay.
    assert_eq!(gh["threads"].as_array().unwrap().len(), 1);
    assert_eq!(gh["comments"].as_array().unwrap().len(), 4);
    assert_eq!(gh["hidden"], 1);
    // Bitbucket: the resolved comment 104 goes, the general 101 and the open thread stay.
    let ids: Vec<&str> = bb["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["101", "102", "103"]);
    assert_eq!(bb["hidden"], 1);
    // Without the flag nothing is left out.
    let all = run(&bb_sandbox(), &["pr", "comments", BB]);
    assert_eq!(all["open_only"], false);
    assert_eq!(all["hidden"], 0);
}

#[test]
fn an_empty_comment_list_is_a_verdict_not_an_error() {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "[]", "", 0);
    assert_eq!(run(&sb, &["pr", "comments", BB])["verdict"], "EMPTY");
}

fn body_file(sb: &Sandbox, name: &str, text: &str) -> String {
    let path = sb.home.join(name);
    fs::write(&path, text).unwrap();
    path.display().to_string()
}

#[test]
fn comment_posts_general_and_inline_on_github() {
    let sb = gh_sandbox();
    sb.fake_tool_on("gh", "--json headRefOid", &gh_fx("view.json"), "", 0);
    sb.fake_tool_on(
        "gh",
        "pr comment",
        "https://github.com/acme/widgets/pull/9#issuecomment-6001\n",
        "",
        0,
    );
    sb.fake_tool_on(
        "gh",
        "pulls/9/comments",
        "{\"id\": 6002, \"html_url\": \"https://x/6002\"}",
        "",
        0,
    );
    let file = body_file(&sb, "c.md", "looks `odd`\nsecond line");
    let v = run(&sb, &["pr", "comment", GH, "--body-file", &file]);
    assert_eq!(v["verdict"], "POSTED");
    assert_eq!(v["id"], "6001");
    assert!(sb.stdin_log("gh").contains("looks `odd`\nsecond line"));
    let argv = called(&sb, "gh", "pr comment")[0].join(" ");
    assert!(argv.contains("--body-file -"), "{argv}");

    let v = run(
        &sb,
        &[
            "pr",
            "comment",
            GH,
            "--body-file",
            &file,
            "--path",
            "src/a.rs",
            "--line",
            "12",
        ],
    );
    assert_eq!(v["id"], "6002");
    let argv = called(&sb, "gh", "pulls/9/comments")[0].join(" ");
    assert!(
        argv.contains("api --method POST repos/acme/widgets/pulls/9/comments --input -"),
        "{argv}"
    );
    let stdin = sb.stdin_log("gh");
    assert!(stdin.contains("\"path\":\"src/a.rs\""), "{stdin}");
    assert!(stdin.contains("\"line\":12"), "{stdin}");
    assert!(stdin.contains("\"side\":\"RIGHT\""), "{stdin}");
    assert!(stdin.contains("\"commit_id\":\"aaaaaaaaaaaa"), "{stdin}");
}

#[test]
fn comment_posts_on_bitbucket_with_the_templates() {
    let sb = bb_sandbox();
    let file = body_file(&sb, "c.md", "- a bullet {with braces}");
    let v = run(&sb, &["pr", "comment", BB, "--body-file", &file]);
    assert_eq!(v["verdict"], "POSTED");
    assert_eq!(v["id"], "777");
    assert_eq!(
        v["url"],
        "https://bitbucket.org/team/app/pull-requests/9/_/diff#comment-777"
    );
    let argv = called(&sb, "twg", "comment create")[0].clone();
    assert!(
        argv.windows(2)
            .any(|w| w == ["--text", "- a bullet {with braces}"]),
        "{argv:?}"
    );
    assert!(argv.windows(2).any(|w| w == ["--pull-request", "9"]));

    run(
        &sb,
        &[
            "pr",
            "comment",
            BB,
            "--body-file",
            &file,
            "--path",
            "src/a.rs",
            "--line",
            "12",
        ],
    );
    let argv = called(&sb, "twg", "comment create")[1].clone();
    assert!(argv.windows(2).any(|w| w == ["--path", "src/a.rs"]));
    assert!(argv.windows(2).any(|w| w == ["--line", "12"]));
}

#[test]
fn comment_input_is_validated() {
    let sb = gh_sandbox();
    let file = body_file(&sb, "c.md", "text");
    let out = sb.ship(&[
        "--json",
        "pr",
        "comment",
        GH,
        "--body-file",
        &file,
        "--path",
        "a.rs",
    ]);
    assert_eq!(code(&out), 2);
    let empty = body_file(&sb, "e.md", "  \n");
    let out = sb.ship(&["--json", "pr", "comment", GH, "--body-file", &empty]);
    assert_eq!(code(&out), 2, "{}", stdout(&out));
}

#[test]
fn dry_run_prints_the_write_and_does_not_run_it() {
    let sb = gh_sandbox();
    let file = body_file(&sb, "c.md", "hi");
    let out = sb.ship(&["--dry-run", "pr", "comment", GH, "--body-file", &file]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stdout(&out).contains("would run: gh pr comment"),
        "{}",
        stdout(&out)
    );
    assert!(called(&sb, "gh", "pr comment").is_empty());

    let sb = bb_sandbox();
    let file = body_file(&sb, "c.md", "hi");
    let out = sb.ship(&["--dry-run", "pr", "approve", BB]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stdout(&out).contains("would run: twg bitbucket pull-requests approve 9"),
        "{}",
        stdout(&out)
    );
    let _ = file;
    assert!(called(&sb, "twg", "approve").is_empty());
}

/// A `gh` that rejects a review with inline comments (422) and accepts one
/// without them, as GitHub does for a line outside the diff.
fn picky_gh(sb: &Sandbox) {
    let state = sb.home.join("picky");
    fs::create_dir_all(&state).unwrap();
    let script = format!(
        r#"#!/bin/sh
echo "$*" >> "{d}/argv.log"
case "$*" in
  *"pr view"*) echo '{{"headRefOid":"aaaaaaaaaaaa1111"}}';;
  *"pulls/9/reviews"*)
    body=$(cat)
    printf '%s\n' "$body" >> "{d}/bodies.log"
    case "$body" in
      *'"comments"'*) echo '{{"message":"Unprocessable Entity"}}'; echo "gh: Unprocessable Entity (HTTP 422)" >&2; exit 1;;
    esac
    echo '{{"id": 99}}';;
esac
"#,
        d = state.display()
    );
    let path = sb.fakes_dir().join("gh");
    write_executable(&path, &script);
}

#[test]
fn review_folds_inline_comments_when_github_answers_422() {
    let sb = Sandbox::new();
    picky_gh(&sb);
    let summary = body_file(&sb, "s.md", "Overall fine.");
    let drafts = body_file(
        &sb,
        "c.json",
        r#"[{"path":"src/a.rs","line":12,"body":"nit"},{"path":"src/b.rs","line":3,"body":"bug","side":"left"}]"#,
    );
    let v = run(
        &sb,
        &[
            "pr",
            "review",
            GH,
            "--body-file",
            &summary,
            "--comments-file",
            &drafts,
        ],
    );
    assert_eq!(v["verdict"], "POSTED");
    assert_eq!(v["posted"], serde_json::json!(["99"]));
    assert_eq!(
        v["folded"],
        serde_json::json!([{"path":"src/a.rs","line":12},{"path":"src/b.rs","line":3}])
    );
    let bodies = fs::read_to_string(sb.home.join("picky/bodies.log")).unwrap();
    let sent: Vec<Value> = serde_json::Deserializer::from_str(&bodies)
        .into_iter::<Value>()
        .map(|v| v.unwrap())
        .collect();
    assert_eq!(sent.len(), 2, "{bodies}");
    assert!(sent[0].get("comments").is_some());
    let second = sent[1].clone();
    assert_eq!(second["event"], "COMMENT");
    assert!(second.get("comments").is_none());
    let text = second["body"].as_str().unwrap();
    assert!(text.starts_with("Overall fine."), "{text}");
    assert!(text.contains("- src/a.rs:12 — nit"), "{text}");
    assert!(text.contains("- src/b.rs:3 — bug"), "{text}");
}

#[test]
fn review_sends_inline_comments_and_approval_on_github() {
    let sb = gh_sandbox();
    sb.fake_tool_on("gh", "pulls/9/reviews", "{\"id\": 55}", "", 0);
    let summary = body_file(&sb, "s.md", "LGTM");
    let drafts = body_file(
        &sb,
        "c.json",
        r#"[{"path":"src/a.rs","line":12,"body":"nit","start_line":10}]"#,
    );
    let v = run(
        &sb,
        &[
            "pr",
            "review",
            GH,
            "--body-file",
            &summary,
            "--comments-file",
            &drafts,
            "--approve",
        ],
    );
    assert_eq!(v["verdict"], "APPROVED");
    assert_eq!(v["posted"], serde_json::json!(["55"]));
    assert_eq!(v["folded"], serde_json::json!([]));
    let log = sb.stdin_log("gh");
    let call = log
        .split("--call--")
        .find(|c| c.contains("\"event\""))
        .unwrap();
    let sent: Value = serde_json::from_str(call.trim()).unwrap();
    assert_eq!(sent["event"], "APPROVE");
    assert_eq!(sent["comments"][0]["start_line"], 10);
    assert_eq!(sent["comments"][0]["start_side"], "RIGHT");
}

#[test]
fn review_on_bitbucket_posts_each_comment_then_the_summary_then_approves() {
    let sb = bb_sandbox();
    let summary = body_file(&sb, "s.md", "Overall fine.");
    let drafts = body_file(
        &sb,
        "c.json",
        r#"[{"path":"src/a.rs","line":12,"body":"nit"}]"#,
    );
    let v = run(
        &sb,
        &[
            "pr",
            "review",
            BB,
            "--body-file",
            &summary,
            "--comments-file",
            &drafts,
            "--approve",
        ],
    );
    assert_eq!(v["verdict"], "APPROVED");
    assert_eq!(v["posted"], serde_json::json!(["777", "777"]));
    let calls = sb.calls("twg");
    let creates: Vec<&Vec<String>> = calls
        .iter()
        .filter(|c| c.join(" ").contains("comment create"))
        .collect();
    assert_eq!(creates.len(), 2);
    assert!(creates[0].join(" ").contains("--path src/a.rs"));
    assert!(!creates[1].join(" ").contains("--path"));
    assert!(calls
        .last()
        .unwrap()
        .join(" ")
        .contains("pull-requests approve 9"));
}

#[test]
fn a_bitbucket_inline_comment_that_fails_is_folded_into_the_summary() {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "{\"id\": 5}", "", 0);
    sb.fake_tool_on("twg", "--path", "", "line is not in the diff", 1);
    let summary = body_file(&sb, "s.md", "Overall fine.");
    let drafts = body_file(
        &sb,
        "c.json",
        r#"[{"path":"src/a.rs","line":12,"body":"nit"}]"#,
    );
    let v = run(
        &sb,
        &[
            "pr",
            "review",
            BB,
            "--body-file",
            &summary,
            "--comments-file",
            &drafts,
        ],
    );
    assert_eq!(
        v["folded"],
        serde_json::json!([{"path":"src/a.rs","line":12}])
    );
    assert_eq!(v["posted"], serde_json::json!(["5"]));
    let last = sb.calls("twg").pop().unwrap();
    assert!(
        last.iter().any(|a| a.contains("- src/a.rs:12 — nit")),
        "{last:?}"
    );
}

#[test]
fn an_empty_review_is_refused() {
    let sb = gh_sandbox();
    let empty = body_file(&sb, "e.md", "");
    let out = sb.ship(&["--json", "pr", "review", GH, "--body-file", &empty]);
    assert_eq!(code(&out), 2, "{}", stdout(&out));
    assert_eq!(json(&out)["kind"], "invalid_input");
}

// --- approve / reply / resolve / close ---------------------------------------

#[test]
fn approve_is_idempotent_on_github() {
    let sb = gh_sandbox();
    let v = run(&sb, &["pr", "approve", GH]);
    assert_eq!(v["verdict"], "ALREADY_APPROVED");
    assert_eq!(v["url"], GH);
    assert!(called(&sb, "gh", "pr review").is_empty());

    // Only a stale approval (another commit): approve again.
    let sb = Sandbox::new();
    sb.fake_tool("gh", "{}", "", 0);
    sb.fake_tool_on("gh", "headRefOid,reviews", "{\"headRefOid\":\"new\",\"reviews\":[{\"author\":{\"login\":\"me\"},\"state\":\"APPROVED\",\"commit\":{\"oid\":\"old\"}}]}", "", 0);
    sb.fake_tool_on("gh", "api user", &gh_fx("user.json"), "", 0);
    let v = run(&sb, &["pr", "approve", GH]);
    assert_eq!(v["verdict"], "APPROVED");
    assert_eq!(
        called(&sb, "gh", "pr review")[0].join(" "),
        format!("pr review {GH} --approve")
    );
}

#[test]
fn approve_on_bitbucket_maps_already_approved() {
    let sb = bb_sandbox();
    let v = run(&sb, &["pr", "approve", BB]);
    assert_eq!(v["verdict"], "APPROVED");
    assert!(called(&sb, "twg", "approve")[0]
        .join(" ")
        .contains("pull-requests approve 9 -w team -r app"));

    let sb = Sandbox::new();
    sb.fake_tool(
        "twg",
        "",
        "Error: You already approved this pull request",
        1,
    );
    let v = run(&sb, &["pr", "approve", BB]);
    assert_eq!(v["verdict"], "ALREADY_APPROVED");
}

#[test]
fn reply_and_resolve_on_github() {
    let sb = Sandbox::new();
    sb.fake_tool("gh", "{}", "", 0);
    // The request is on stdin, so one answer serves every GraphQL call.
    sb.fake_tool_on(
        "gh",
        "graphql",
        "{\"data\":{\"addPullRequestReviewThreadReply\":{\"comment\":{\"databaseId\":8001}}}}",
        "",
        0,
    );
    let body = body_file(&sb, "r.md", "fixed in abc");
    let v = run(
        &sb,
        &[
            "pr",
            "reply",
            GH,
            "--thread",
            "PRRT_1",
            "--body-file",
            &body,
        ],
    );
    assert_eq!(v["verdict"], "POSTED");
    assert_eq!(v["thread"], "PRRT_1");
    assert_eq!(v["id"], "8001");
    assert!(sb.stdin_log("gh").contains("\"thread\":\"PRRT_1\""));
    assert!(sb.stdin_log("gh").contains("fixed in abc"));

    // A thread the read says is open gets resolved; a resolved one is left alone.
    let sb = Sandbox::new();
    sb.fake_tool(
        "gh",
        "{\"data\":{\"node\":{\"id\":\"PRRT_1\",\"isResolved\":false}}}",
        "",
        0,
    );
    assert_eq!(
        run(&sb, &["pr", "resolve", GH, "--thread", "PRRT_1"])["verdict"],
        "RESOLVED"
    );
    assert_eq!(sb.calls("gh").len(), 2);
    let sb = Sandbox::new();
    sb.fake_tool(
        "gh",
        "{\"data\":{\"node\":{\"id\":\"PRRT_1\",\"isResolved\":true}}}",
        "",
        0,
    );
    assert_eq!(
        run(&sb, &["pr", "resolve", GH, "--thread", "PRRT_1"])["verdict"],
        "ALREADY_RESOLVED"
    );
    assert_eq!(sb.calls("gh").len(), 1);
}

#[test]
fn reply_and_resolve_on_bitbucket() {
    let sb = bb_sandbox();
    let body = body_file(&sb, "r.md", "fixed");
    let v = run(
        &sb,
        &["pr", "reply", BB, "--thread", "102", "--body-file", &body],
    );
    assert_eq!(v["verdict"], "POSTED");
    assert_eq!(v["id"], "777");
    let argv = called(&sb, "twg", "comment create")[0].clone();
    assert!(
        argv.windows(2).any(|w| w == ["--reply-to", "102"]),
        "{argv:?}"
    );

    let v = run(&sb, &["pr", "resolve", BB, "--thread", "102"]);
    assert_eq!(v["verdict"], "RESOLVED");
    let argv = called(&sb, "twg", "comment resolve")[0].clone();
    assert!(
        argv.windows(2).any(|w| w == ["--comment", "102"]),
        "{argv:?}"
    );

    // 104 is resolved already: nothing is sent.
    let before = called(&sb, "twg", "comment resolve").len();
    assert_eq!(
        run(&sb, &["pr", "resolve", BB, "--thread", "104"])["verdict"],
        "ALREADY_RESOLVED"
    );
    assert_eq!(called(&sb, "twg", "comment resolve").len(), before);

    let out = sb.ship(&["--json", "pr", "resolve", BB, "--thread", "999"]);
    assert_eq!(code(&out), 2, "{}", stdout(&out));
    assert!(json(&out)["hint"]
        .as_str()
        .unwrap()
        .contains("ship pr comments"));
}

#[test]
fn close_reports_merged_with_exit_4_and_is_idempotent() {
    let sb = Sandbox::new();
    sb.fake_tool("gh", &gh_fx("merged_state.json"), "", 0);
    let out = sb.ship(&["--json", "pr", "close", GH]);
    assert_eq!(code(&out), 4);
    assert_eq!(json(&out)["verdict"], "MERGED");

    let sb = Sandbox::new();
    sb.fake_tool("gh", "{\"state\":\"CLOSED\"}", "", 0);
    assert_eq!(run(&sb, &["pr", "close", GH])["verdict"], "ALREADY_CLOSED");
    let sb = Sandbox::new();
    sb.fake_tool("gh", &gh_fx("open_state.json"), "", 0);
    assert_eq!(run(&sb, &["pr", "close", GH])["verdict"], "CLOSED");
    assert_eq!(called(&sb, "gh", "pr close").len(), 1);

    let sb = Sandbox::new();
    sb.fake_tool("twg", &tw_fx("pr_merged.json"), "", 0);
    let out = sb.ship(&["--json", "pr", "close", BB]);
    assert_eq!(code(&out), 4);
    assert_eq!(json(&out)["verdict"], "MERGED");
    let sb = Sandbox::new();
    sb.fake_tool("twg", &tw_fx("pr_declined.json"), "", 0);
    assert_eq!(run(&sb, &["pr", "close", BB])["verdict"], "ALREADY_CLOSED");
    let sb = Sandbox::new();
    sb.fake_tool("twg", &tw_fx("pr_get.json"), "", 0);
    assert_eq!(run(&sb, &["pr", "close", BB])["verdict"], "CLOSED");
    assert_eq!(called(&sb, "twg", "pull-requests decline").len(), 1);
}

#[test]
fn whoami_has_the_same_shape() {
    let gh = run(&gh_sandbox(), &["whoami", GH]);
    let bb = run(&bb_sandbox(), &["whoami", BB]);
    assert_eq!(keys(&gh), keys(&bb));
    assert_eq!(gh["forge"], "github");
    assert_eq!(bb["forge"], "bitbucket");
    assert_eq!(gh["login"], "me");
    assert_eq!(bb["login"], "me");
    assert_eq!(bb["id"], "000000:0000-7");
}

// --- configuration ------------------------------------------------------------

#[test]
fn an_empty_template_is_unsupported_operation_with_the_config_key() {
    let sb = bb_sandbox();
    fs::write(sb.home.join("ship.toml"), "[bitbucket]\nresolve = []\n").unwrap();
    let out = sb.ship(&["--json", "pr", "resolve", BB, "--thread", "102"]);
    assert_eq!(code(&out), 5, "{}", stdout(&out));
    let v = json(&out);
    assert_eq!(v["kind"], "unsupported_operation");
    assert!(v["hint"].as_str().unwrap().contains("[bitbucket] resolve"));
    assert!(called(&sb, "twg", "resolve").is_empty());
}

#[test]
fn a_pinned_old_template_without_the_summary_flag_still_works() {
    // A config written by an older `ship config init`: the get template has
    // `--output json` and nothing about the summary.
    let sb = Sandbox::new();
    sb.fake_tool("twg", &tw_fx("pr_get.json"), "", 0);
    fs::write(
        sb.home.join("ship.toml"),
        "[bitbucket]\nget = [\"twg\", \"bitbucket\", \"pull-requests\", \"get\", \"{id}\", \"-w\", \"{workspace}\", \"-r\", \"{repo}\", \"--output\", \"json\"]\n",
    )
    .unwrap();
    run(&sb, &["pr", "view", BB]);
    let argv = sb.calls("twg")[0].join(" ");
    assert!(
        argv.ends_with("--output json --output-summary none"),
        "{argv}"
    );
}

// --- create -------------------------------------------------------------------

#[test]
fn create_reports_exists_when_an_open_pr_is_already_there() {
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
    sb.fake_tool("gh", "[{\"number\":9,\"title\":\"t\",\"state\":\"OPEN\",\"isDraft\":false,\"author\":{\"login\":\"a\"},\"headRefName\":\"feat\",\"baseRefName\":\"trunk\",\"url\":\"https://github.com/acme/widgets/pull/9\"}]", "", 0);
    let out = sb.ship(&[
        "--json", "pr", "create", "--base", "trunk", "--title", "feat: x",
    ]);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "EXISTS");
    assert_eq!(v["url"], GH);
    assert!(called(&sb, "gh", "pr create").is_empty());
    let list = called(&sb, "gh", "pr list")[0].join(" ");
    assert!(
        list.contains("--head feat")
            && list.contains("--base trunk")
            && list.contains("--state open"),
        "{list}"
    );
}

#[test]
fn create_makes_the_pr_when_none_exists() {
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
    sb.fake_tool("gh", "https://github.com/acme/widgets/pull/10\n", "", 0);
    sb.fake_tool_on("gh", "pr list", "[]", "", 0);
    let out = sb.ship(&[
        "--json", "pr", "create", "--base", "trunk", "--title", "feat: x",
    ]);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "CREATED");
    assert_eq!(v["url"], "https://github.com/acme/widgets/pull/10");
}

#[test]
fn bitbucket_create_and_merge_survive_a_banner() {
    let sb = Sandbox::new();
    sb.git(
        &sb.work,
        &[
            "remote",
            "set-url",
            "origin",
            "https://bitbucket.org/team/app.git",
        ],
    );
    sb.git(&sb.work, &["checkout", "-b", "feat"]);
    sb.fake_tool("twg", &banner("{\"id\": 10, \"links\": {\"html\": {\"href\": \"https://bitbucket.org/team/app/pull-requests/10\"}}}"), "", 0);
    sb.fake_tool_on("twg", "pull-requests query", "[]", "", 0);
    let v = run(
        &sb,
        &["pr", "create", "--base", "trunk", "--title", "feat: x"],
    );
    assert_eq!(v["verdict"], "CREATED");
    assert_eq!(v["url"], "https://bitbucket.org/team/app/pull-requests/10");

    let sb = Sandbox::new();
    sb.fake_tool(
        "twg",
        &banner("{\"merge_commit\": {\"hash\": \"abc123\"}, \"state\": \"MERGED\"}"),
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "pull-requests get",
        &banner(&tw_fx("pr_get.json")),
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &banner(&tw_fx("pipelines_green.json")),
        "",
        0,
    );
    let v = run(&sb, &["pr", "merge", BB]);
    assert_eq!(v["verdict"], "MERGED", "{v}");
    assert_eq!(v["merge_commit"], "abc123");
}

/// Makes `origin` a Bitbucket remote (`team/app`) that git still reaches in
/// the sandbox: `insteadOf` points the URL at the local bare repository.
fn bitbucket_origin(sb: &Sandbox) {
    sb.git(
        &sb.work,
        &[
            "remote",
            "set-url",
            "origin",
            "https://bitbucket.org/team/app.git",
        ],
    );
    let key = format!("url.{}.insteadOf", sb.remote.display());
    sb.git(
        &sb.work,
        &[
            "config",
            "--global",
            &key,
            "https://bitbucket.org/team/app.git",
        ],
    );
}

/// A sandbox on a Bitbucket origin whose `twg` answers the merge call with prose.
fn bitbucket_with_a_prose_merge(pr_fixture: &str) -> Sandbox {
    let sb = Sandbox::new();
    bitbucket_origin(&sb);
    sb.fake_tool("twg", "Merged. Have a nice day.\n", "", 0);
    sb.fake_tool_on(
        "twg",
        "pull-requests get",
        &banner(&tw_fx(pr_fixture)),
        "",
        0,
    );
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &banner(&tw_fx("pipelines_green.json")),
        "",
        0,
    );
    sb
}

#[test]
fn bitbucket_merge_with_an_unreadable_reply_counts_once_the_pr_shows_merged() {
    // twg printed prose, so the pull request itself is asked: it is merged.
    let sb = bitbucket_with_a_prose_merge("pr_merged.json");
    let v = run(&sb, &["pr", "merge", BB, "--no-check"]);
    assert_eq!(v["verdict"], "MERGED", "{v}");
    assert!(v["merge_commit"].is_null(), "{v}");
}

#[test]
fn bitbucket_merge_that_leaves_the_pr_open_is_not_reported_as_merged() {
    // twg exited 0 and said "Merged", but Bitbucket still shows the PR open.
    let sb = bitbucket_with_a_prose_merge("pr_get.json");
    let out = sb.ship(&["--json", "pr", "merge", BB]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["verdict"], "NOT_MERGED", "{v}");
}

// --- full commit hashes ------------------------------------------------------

const FULL: &str = "aaaaaaaaaaaa1111111111111111111111111111";

#[test]
fn text_output_prints_the_full_head_hash_on_both_forges() {
    for (sb, url) in [(bb_sandbox(), BB), (gh_sandbox(), GH)] {
        let out = sb.ship(&["pr", "view", url]);
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        let text = stdout(&out);
        assert!(text.contains(&format!("Head: {FULL} (")), "{text}");
    }
    let out = bb_sandbox().ship(&["pr", "status", BB]);
    assert!(
        stdout(&out).contains(&format!("Head: {FULL} (")),
        "{}",
        stdout(&out)
    );
    let out = bb_sandbox().ship(&["pr", "checks", BB]);
    assert!(
        stdout(&out).contains(&format!("Head: {FULL}\n")),
        "{}",
        stdout(&out)
    );
}

#[test]
fn bitbucket_json_head_is_full_on_view_status_and_checks() {
    for cmd in ["view", "status", "checks"] {
        let v = run(&bb_sandbox(), &["pr", cmd, BB]);
        assert_eq!(v["head_sha"], FULL, "{cmd}: {v}");
    }
}

fn bare_bb_sandbox() -> Sandbox {
    let sb = Sandbox::new();
    sb.fake_tool("twg", "{}", "", 0);
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &tw_fx("pipelines_other.json"),
        "",
        0,
    );
    sb
}

fn pr_with_head(prefix: &str) -> String {
    tw_fx("pr_get.json")
        .replace(
            "\"hash\": \"aaaaaaaaaaaa\"",
            &format!("\"hash\": \"{prefix}\""),
        )
        .replace(
            &format!("\"_commits\": [{{\"type\": \"commit\", \"hash\": \"{FULL}\"}}],"),
            "",
        )
}

#[test]
fn a_bitbucket_prefix_is_expanded_from_the_local_repository() {
    let sb = bare_bb_sandbox();
    sb.write("f.txt", "x\n");
    sb.git(&sb.work, &["add", "f.txt"]);
    sb.git(&sb.work, &["commit", "-q", "-m", "x"]);
    let full = sb.git(&sb.work, &["rev-parse", "HEAD"]);
    let body = pr_with_head(&full[..12]);
    assert!(!body.contains("_commits"));
    sb.fake_tool_on("twg", "pull-requests get", &body, "", 0);
    let out = sb.ship(&["--json", "pr", "view", BB]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["head_sha"], full.as_str());
    assert!(!stderr(&out).contains("warning:"), "{}", stderr(&out));
}

#[test]
fn an_unresolvable_bitbucket_prefix_is_flagged_not_silent() {
    let sb = bare_bb_sandbox();
    sb.fake_tool_on(
        "twg",
        "pull-requests get",
        &pr_with_head("ffffffffffff"),
        "",
        0,
    );
    let out = sb.ship(&["--json", "pr", "status", BB]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["head_sha"], "ffffffffffff");
    assert!(v["reasons"].to_string().contains("12-char prefix"), "{v}");
    let out = sb.ship(&["pr", "view", BB]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("warning: head commit ffffffffffff"),
        "{}",
        stderr(&out)
    );
}

// --- lgtm --------------------------------------------------------------------

const GH_HEAD: &str = "aaaaaaaaaaaa1111111111111111111111111111";

fn summary_body(verdict: &str) -> String {
    format!("Automatic review.\n\n- **Verdict:** {verdict}\n")
}

fn gh_lgtm_sandbox(verdict: &str) -> Sandbox {
    gh_lgtm_sandbox_threads(verdict, &gh_fx("threads.json"))
}

fn gh_threads_reply(body: &str, has_next: bool) -> String {
    gh_threads_reply_with(body, has_next, false)
}

fn gh_threads_reply_with(body: &str, has_next: bool, comments_cut: bool) -> String {
    serde_json::json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
        "pageInfo": {"hasNextPage": has_next, "endCursor": if has_next { "c1" } else { "" }},
        "nodes": [{
            "id": "PRRT_9", "isResolved": false, "path": "src/c.rs", "line": 4,
            "originalLine": 4, "diffSide": "RIGHT",
            "comments": {"pageInfo": {"hasNextPage": comments_cut}, "nodes": [{
                "id": "PRRC_9", "databaseId": 909, "body": body,
                "createdAt": "2026-10-03T12:30:00Z", "author": {"login": "me"},
                "path": "src/c.rs", "line": 4, "originalLine": 4, "replyTo": null
            }]}
        }]
    }}}}})
    .to_string()
}

fn gh_lgtm_sandbox_threads(verdict: &str, graphql: &str) -> Sandbox {
    gh_lgtm_sandbox_by("me", verdict, graphql)
}

fn gh_lgtm_sandbox_by(author: &str, verdict: &str, graphql: &str) -> Sandbox {
    let sb = Sandbox::new();
    sb.fake_tool("gh", "{}", "", 0);
    sb.fake_tool_on("gh", "number,title,body", &gh_fx("view.json"), "", 0);
    let conv = serde_json::json!({
        "comments": [],
        "reviews": [{
            "id": "PRR_9",
            "author": {"login": author},
            "body": summary_body(verdict),
            "state": "COMMENTED",
            "submittedAt": "2026-10-03T12:00:00Z",
            "commit": {"oid": GH_HEAD}
        }]
    });
    sb.fake_tool_on("gh", "comments,reviews", &conv.to_string(), "", 0);
    sb.fake_tool_on("gh", "graphql", graphql, "", 0);
    sb.fake_tool_on("gh", "api user", &gh_fx("user.json"), "", 0);
    sb
}

fn bb_lgtm_sandbox(verdict: &str) -> Sandbox {
    bb_lgtm_sandbox_paged(verdict, false)
}

fn bb_lgtm_sandbox_paged(verdict: &str, more_pages: bool) -> Sandbox {
    bb_lgtm_sandbox_with(verdict, more_pages, None)
}

fn bb_lgtm_sandbox_with(verdict: &str, more_pages: bool, resolution: Option<bool>) -> Sandbox {
    bb_lgtm_sandbox_full("me", verdict, more_pages, resolution)
}

fn bb_lgtm_sandbox_by(nickname: &str, verdict: &str) -> Sandbox {
    bb_lgtm_sandbox_full(nickname, verdict, false, None)
}

fn bb_lgtm_sandbox_full(
    nickname: &str,
    verdict: &str,
    more_pages: bool,
    resolution: Option<bool>,
) -> Sandbox {
    let sb = Sandbox::new();
    sb.fake_tool("twg", &banner("{\"data\":{}}"), "", 0);
    sb.fake_tool_on(
        "twg",
        "pull-requests get",
        &banner(&tw_fx("pr_get.json")),
        "",
        0,
    );
    let mut comments = serde_json::json!([{
        "id": 201,
        "created_on": "2026-10-03T12:00:00+00:00",
        "content": {"raw": summary_body(verdict), "markup": "markdown"},
        "user": {"display_name": "Me Myself", "nickname": nickname, "account_id": if nickname == "me" { "000000:0000-7" } else { "000000:0000-8" }, "uuid": if nickname == "me" { "{0000-7}" } else { "{0000-8}" }, "type": "user"},
        "deleted": false,
        "type": "pullrequest_comment"
    }]);
    if let Some(resolved) = resolution {
        let mut inline = serde_json::json!({
            "id": 202,
            "created_on": "2026-10-03T12:30:00+00:00",
            "content": {"raw": "This drops the error.", "markup": "markdown"},
            "user": {"display_name": "Me Myself", "nickname": "me", "account_id": "000000:0000-7", "uuid": "{0000-7}", "type": "user"},
            "inline": {"path": "src/x.rs", "to": 5},
            "deleted": false,
            "type": "pullrequest_comment"
        });
        if resolved {
            inline["resolution"] = serde_json::json!({"type": "comment_resolution"});
        }
        comments.as_array_mut().unwrap().push(inline);
    }
    let reply = if more_pages {
        serde_json::json!({"values": comments, "next": "https://example.invalid/page2"})
    } else {
        comments
    };
    sb.fake_tool_on("twg", "comment query", &banner(&reply.to_string()), "", 0);
    sb.fake_tool_on("twg", "whoami", &banner(&tw_fx("whoami.json")), "", 0);
    sb
}

#[test]
fn lgtm_on_github_review_summary_and_current_head() {
    let sb = gh_lgtm_sandbox("LGTM — a few nits inline");
    let v = run(&sb, &["pr", "lgtm", GH, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(v["schema"], "ship/pr.lgtm@1");
    assert_eq!(v["verdict"], "LGTM", "{v}");
    assert_eq!(v["head_sha"], GH_HEAD);
    assert_eq!(v["reviewed_head"], "aaaaaaaaaaaa");
    let out = sb.ship(&["pr", "lgtm", GH, "--head", GH_HEAD]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("STATE: LGTM\n"), "{text}");
    assert!(
        text.contains(&format!("Head: {GH_HEAD}    Reviewed: {GH_HEAD}")),
        "{text}"
    );
}

#[test]
fn lgtm_never_adopts_another_summary_author_as_the_reviewer() {
    // The signed-in account (`me`) has no summary; `review-bot` does.
    let sb = gh_lgtm_sandbox_by("review-bot", "LGTM", &gh_fx("threads.json"));
    let out = sb.ship(&["--json", "pr", "lgtm", GH, "--head", GH_HEAD]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "NO_REVIEW", "{v}");
    assert_eq!(v["reviewer"], "me", "{v}");
    assert_eq!(v["summaries_by"], serde_json::json!(["review-bot"]), "{v}");
    let out = sb.ship(&["pr", "lgtm", GH, "--head", GH_HEAD]);
    assert!(
        stdout(&out).contains("summaries by: review-bot; pass --reviewer <login>"),
        "{}",
        stdout(&out)
    );
    // Passing the login explicitly is the only way to use it.
    let out = sb.ship(&[
        "--json",
        "pr",
        "lgtm",
        GH,
        "--head",
        GH_HEAD,
        "--reviewer",
        "review-bot",
    ]);
    assert_eq!(json(&out)["verdict"], "LGTM", "{}", stdout(&out));
}

#[test]
fn lgtm_ignores_a_newer_lgtm_posted_by_another_login() {
    let sb = Sandbox::new();
    sb.fake_tool("gh", "{}", "", 0);
    sb.fake_tool_on("gh", "number,title,body", &gh_fx("view.json"), "", 0);
    let conv = serde_json::json!({
        "comments": [],
        "reviews": [
            {"id": "PRR_1", "author": {"login": "me"}, "body": summary_body("CHANGES_REQUESTED"),
             "state": "COMMENTED", "submittedAt": "2026-10-03T12:00:00Z", "commit": {"oid": GH_HEAD}},
            {"id": "PRR_2", "author": {"login": "intruder"}, "body": summary_body("LGTM"),
             "state": "COMMENTED", "submittedAt": "2026-10-03T13:00:00Z", "commit": {"oid": GH_HEAD}}
        ]
    });
    sb.fake_tool_on("gh", "comments,reviews", &conv.to_string(), "", 0);
    sb.fake_tool_on("gh", "graphql", &gh_fx("threads.json"), "", 0);
    sb.fake_tool_on("gh", "api user", &gh_fx("user.json"), "", 0);
    let out = sb.ship(&["--json", "pr", "lgtm", GH, "--head", GH_HEAD]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert_eq!(json(&out)["verdict"], "NOT_LGTM", "{}", stdout(&out));
}

#[test]
fn lgtm_on_bitbucket_lists_another_summary_author_without_adopting_it() {
    let sb = bb_lgtm_sandbox_by("other", "LGTM");
    let out = sb.ship(&["--json", "pr", "lgtm", BB, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "NO_REVIEW", "{v}");
    assert_eq!(v["summaries_by"], serde_json::json!(["other"]), "{v}");
}

#[test]
fn lgtm_without_any_summary_falls_back_to_the_signed_in_account() {
    let sb = Sandbox::new();
    sb.fake_tool("gh", "{}", "", 0);
    sb.fake_tool_on("gh", "number,title,body", &gh_fx("view.json"), "", 0);
    sb.fake_tool_on(
        "gh",
        "comments,reviews",
        r#"{"comments":[],"reviews":[]}"#,
        "",
        0,
    );
    sb.fake_tool_on("gh", "graphql", &gh_threads_reply("x", false), "", 0);
    sb.fake_tool_on("gh", "api user", &gh_fx("user.json"), "", 0);
    let out = sb.ship(&["--json", "pr", "lgtm", GH, "--head", GH_HEAD]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("NO_REVIEW"), "{text}");
    assert!(text.contains("\"reviewer\": \"me\""), "{text}");
}

#[test]
fn lgtm_on_a_bitbucket_general_comment_summary() {
    let sb = bb_lgtm_sandbox("LGTM");
    let v = run(&sb, &["pr", "lgtm", BB, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(v["schema"], "ship/pr.lgtm@1");
    assert_eq!(v["verdict"], "LGTM", "{v}");
    assert_eq!(v["summary_id"], "201");
}

#[test]
fn lgtm_with_a_moved_head_exits_4_and_names_both_shas() {
    let sb = gh_lgtm_sandbox("LGTM");
    let other = "bbbbbbbbbbbb2222222222222222222222222222";
    let out = sb.ship(&["--json", "pr", "lgtm", GH, "--head", other]);
    assert_eq!(code(&out), 4, "{}{}", stdout(&out), stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "HEAD_MOVED");
    assert_eq!(v["head_sha"], GH_HEAD);
    assert_eq!(v["reviewed_head"], other);
}

#[test]
fn lgtm_with_a_non_lgtm_summary_exits_4() {
    let sb = bb_lgtm_sandbox("CHANGES_REQUESTED");
    let out = sb.ship(&["--json", "pr", "lgtm", BB, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(code(&out), 4, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(json(&out)["verdict"], "NOT_LGTM");
}

#[test]
fn lgtm_fails_closed_on_a_truncated_comment_list() {
    let sb = bb_lgtm_sandbox_paged("LGTM", true);
    let out = sb.ship(&["--json", "pr", "lgtm", BB, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(code(&out), 4, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(json(&out)["verdict"], "NOT_LGTM");
}

#[test]
fn lgtm_accepts_a_code_span_verdict() {
    let sb = gh_lgtm_sandbox("`LGTM — a few nits inline, nothing blocking.`");
    let v = run(&sb, &["pr", "lgtm", GH, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(v["verdict"], "LGTM", "{v}");
}

#[test]
fn lgtm_with_an_open_reviewer_thread_on_github_exits_4() {
    let sb = gh_lgtm_sandbox_threads("LGTM", &gh_threads_reply("This drops the error.", false));
    let out = sb.ship(&["--json", "pr", "lgtm", GH, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(code(&out), 4, "{}{}", stdout(&out), stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "OPEN_THREADS");
    assert_eq!(
        v["open_threads"],
        serde_json::json!([{"id": "PRRT_9", "path": "src/c.rs"}])
    );
    let out = sb.ship(&["pr", "lgtm", GH, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("STATE: OPEN_THREADS\n"), "{text}");
    assert!(text.contains("  - PRRT_9 src/c.rs"), "{text}");
    assert!(!text.contains("drops the error"), "{text}");
}

#[test]
fn lgtm_ignores_a_nit_reviewer_thread_on_github() {
    let sb = gh_lgtm_sandbox_threads("LGTM", &gh_threads_reply("nit: rename", false));
    let v = run(&sb, &["pr", "lgtm", GH, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(v["verdict"], "LGTM", "{v}");
}

#[test]
fn lgtm_fails_closed_on_truncated_github_threads() {
    let sb = gh_lgtm_sandbox_threads("LGTM", &gh_threads_reply("nit: rename", true));
    let out = sb.ship(&["--json", "pr", "lgtm", GH, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(code(&out), 4, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(json(&out)["verdict"], "NOT_LGTM");
    let out = sb.ship(&["--json", "pr", "comments", GH]);
    assert_eq!(json(&out)["truncated"], true);
}

#[test]
fn lgtm_reads_every_github_thread_page_and_is_not_truncated() {
    let sb = gh_lgtm_sandbox_threads("LGTM", "");
    let page1 = gh_threads_reply("nit: rename", true);
    let page2 = gh_threads_reply("nit: other", false).replace("PRRT_9", "PRRT_2");
    fs::write(sb.home.join("page1.json"), page1).unwrap();
    fs::write(sb.home.join("page2.json"), page2).unwrap();
    let gh = sb.fakes_dir().join("gh");
    fs::rename(&gh, sb.fakes_dir().join("gh.base")).unwrap();
    let script = format!(
        r#"#!/bin/sh
case "$*" in
  *graphql*)
    body=$(cat)
    case "$body" in
      *'"cursor":"c1"'*) cat "{home}/page2.json";;
      *) cat "{home}/page1.json";;
    esac;;
  *) exec "{bin}/gh.base" "$@";;
esac
"#,
        home = sb.home.display(),
        bin = sb.fakes_dir().display()
    );
    write_executable(&gh, &script);
    let out = sb.ship(&["--json", "pr", "comments", GH]);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    let v = json(&out);
    assert_eq!(v["truncated"], false, "{v}");
    assert_eq!(v["threads"].as_array().unwrap().len(), 2, "{v}");
    let v = run(&sb, &["pr", "lgtm", GH, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(v["verdict"], "LGTM", "{v}");
}

#[test]
fn lgtm_fails_closed_on_a_github_thread_with_cut_short_comments() {
    let sb = gh_lgtm_sandbox_threads(
        "LGTM",
        &gh_threads_reply_with("Addressed, thanks.", false, true),
    );
    let out = sb.ship(&["--json", "pr", "lgtm", GH, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(code(&out), 4, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(json(&out)["verdict"], "NOT_LGTM");
    let out = sb.ship(&["--json", "pr", "comments", GH]);
    assert_eq!(json(&out)["truncated"], true);
}

#[test]
fn lgtm_with_an_open_reviewer_thread_on_bitbucket_exits_4() {
    let sb = bb_lgtm_sandbox_with("LGTM", false, Some(false));
    let out = sb.ship(&["--json", "pr", "lgtm", BB, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(code(&out), 4, "{}{}", stdout(&out), stderr(&out));
    let v = json(&out);
    assert_eq!(v["verdict"], "OPEN_THREADS");
    assert_eq!(v["open_threads"][0]["id"], "202");
}

#[test]
fn lgtm_ignores_a_resolved_bitbucket_thread() {
    let sb = bb_lgtm_sandbox_with("LGTM", false, Some(true));
    let v = run(&sb, &["pr", "lgtm", BB, "--head", "aaaaaaaaaaaa"]);
    assert_eq!(v["verdict"], "LGTM", "{v}");
}

// --- edit --------------------------------------------------------------------

#[test]
fn edit_title_only_on_github() {
    let sb = gh_sandbox();
    let v = run(&sb, &["pr", "edit", GH, "--title", "fix: a thing"]);
    assert_eq!(v["verdict"], "UPDATED");
    assert_eq!(v["schema"], "ship/pr.edit@1");
    assert_eq!(v["fields"], serde_json::json!(["title"]));
    assert_eq!(v["url"], GH);
    let calls = called(&sb, "gh", "pr edit");
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains(&GH.to_string()));
    assert!(calls[0]
        .windows(2)
        .any(|w| w == ["--title", "fix: a thing"]));
    assert!(!calls[0].join(" ").contains("--body-file"));
}

#[test]
fn edit_body_only_on_github() {
    let sb = gh_sandbox();
    let file = body_file(&sb, "b.md", "new description");
    let v = run(&sb, &["pr", "edit", GH, "--body-file", &file]);
    assert_eq!(v["fields"], serde_json::json!(["body"]));
    let argv = called(&sb, "gh", "pr edit")[0].join(" ");
    assert!(argv.contains("--body-file -"), "{argv}");
    assert!(!argv.contains("--title"), "{argv}");
    assert!(sb.stdin_log("gh").contains("new description"));
}

#[test]
fn edit_both_strips_attribution() {
    let sb = gh_sandbox();
    let file = body_file(
        &sb,
        "b.md",
        "the text\n\nCo-Authored-By: Claude <noreply@anthropic.com>\n",
    );
    let out = sb.ship(&[
        "--json",
        "pr",
        "edit",
        GH,
        "--title",
        "feat: x",
        "--body-file",
        &file,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(json(&out)["fields"], serde_json::json!(["title", "body"]));
    let stdin = sb.stdin_log("gh");
    assert!(stdin.contains("the text"), "{stdin}");
    assert!(!stdin.contains("Co-Authored-By"), "{stdin}");
    assert!(stderr(&out).contains("Co-Authored-By"), "{}", stderr(&out));
}

#[test]
fn edit_on_bitbucket_uses_the_templates() {
    let sb = bb_sandbox();
    let file = body_file(&sb, "b.md", "a {desc}");
    run(
        &sb,
        &["pr", "edit", BB, "--title", "feat: y", "--body-file", &file],
    );
    let argv = called(&sb, "twg", "pull-requests update")[0].clone();
    for pair in [
        ["--pull-request", "9"],
        ["-w", "team"],
        ["-r", "app"],
        ["--title", "feat: y"],
        ["--description", "a {desc}"],
    ] {
        assert!(argv.windows(2).any(|w| w == pair), "{pair:?} in {argv:?}");
    }
    assert!(
        argv.join(" ")
            .contains("--output json --output-summary none"),
        "{argv:?}"
    );
    run(&sb, &["pr", "edit", BB, "--title", "only title"]);
    let argv = called(&sb, "twg", "pull-requests update")[1].clone();
    assert!(!argv.contains(&"--description".to_string()), "{argv:?}");
}

#[test]
fn edit_with_nothing_to_change_is_invalid_input() {
    for (sb, url) in [(gh_sandbox(), GH), (bb_sandbox(), BB)] {
        let out = sb.ship(&["--json", "pr", "edit", url]);
        assert_eq!(code(&out), 2, "{}", stdout(&out));
        assert_eq!(json(&out)["kind"], "invalid_input");
        assert!(sb.calls("gh").is_empty());
        assert!(sb.calls("twg").is_empty());
    }
}

#[test]
fn edit_refuses_attribution_only_title_or_description() {
    for (sb, url) in [(gh_sandbox(), GH), (bb_sandbox(), BB)] {
        let file = body_file(
            &sb,
            "a.md",
            "Co-Authored-By: Claude <noreply@anthropic.com>\n",
        );
        for args in [
            vec!["--json", "pr", "edit", url, "--body-file", file.as_str()],
            vec![
                "--json",
                "pr",
                "edit",
                url,
                "--title",
                "Generated with Claude Code",
            ],
        ] {
            let out = sb.ship(&args);
            assert_eq!(code(&out), 2, "{args:?}: {}", stdout(&out));
            assert_eq!(json(&out)["kind"], "invalid_input");
        }
        assert!(called(&sb, "gh", "pr edit").is_empty());
        assert!(called(&sb, "twg", "pull-requests update").is_empty());
    }
}

#[test]
fn edit_dry_run_makes_no_write_call() {
    let sb = gh_sandbox();
    let out = sb.ship(&["--dry-run", "pr", "edit", GH, "--title", "t"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stdout(&out).contains("would run: gh pr edit"),
        "{}",
        stdout(&out)
    );
    assert!(called(&sb, "gh", "pr edit").is_empty());

    let sb = bb_sandbox();
    let out = sb.ship(&["--dry-run", "pr", "edit", BB, "--title", "t"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stdout(&out).contains("would run: twg bitbucket pull-requests update --pull-request 9"),
        "{}",
        stdout(&out)
    );
    assert!(called(&sb, "twg", "pull-requests update").is_empty());
}

#[test]
fn retarget_refuses_a_bad_base_before_any_forge_call() {
    let sb = gh_sandbox();
    for base in ["", "-x"] {
        let url = "https://github.com/acme/widgets/pull/9";
        let out = sb.ship(&["--json", "pr", "retarget", url, &format!("--base={base}")]);
        assert_eq!(code(&out), 2, "{base:?}: {}", stderr(&out));
        assert_eq!(json(&out)["kind"], "invalid_input");
    }
    assert!(sb.calls("gh").is_empty() && sb.calls("twg").is_empty());
}

// --- Bitbucket mergeability ----------------------------------------------------

/// A Bitbucket sandbox whose `pull-requests conflicts` call prints `reply`.
fn bb_with_conflicts(reply: &str) -> Sandbox {
    let sb = bb_sandbox();
    sb.fake_tool_on("twg", "pull-requests conflicts", reply, "", 0);
    sb
}

#[test]
fn bitbucket_api_conflicts_give_the_conflict_verdict_and_name_the_files() {
    let sb = bb_with_conflicts(&banner(&tw_fx("mergeability_conflict.json")));
    let v = run(&sb, &["pr", "status", BB]);
    assert_eq!(v["verdict"], "CONFLICT", "{v}");
    assert_eq!(v["mergeable"], "conflicting", "{v}");
    let reasons = v["reasons"].to_string();
    assert!(
        reasons.contains("conflicting files: docs/guide.md, src/app.ts, src/lib/util.test.ts"),
        "{reasons}"
    );
    assert_eq!(called(&sb, "twg", "pull-requests conflicts").len(), 1);
}

#[test]
fn bitbucket_api_with_no_conflicts_is_mergeable() {
    let sb = bb_with_conflicts(&banner(&tw_fx("mergeability_clean.json")));
    let v = run(&sb, &["pr", "status", BB]);
    assert_eq!(v["mergeable"], "yes", "{v}");
    assert_ne!(v["verdict"], "CONFLICT", "{v}");
}

#[test]
fn a_clone_of_another_repository_leaves_it_unknown_with_the_reason() {
    let v = run(&bb_sandbox(), &["pr", "status", BB]);
    assert_eq!(v["mergeable"], "unknown", "{v}");
    let reasons = v["reasons"].to_string();
    assert!(
        reasons.contains("mergeability unknown: no clone of bitbucket.org/team/app here"),
        "{reasons}"
    );
}

/// The fixture PR reply with its source branch `head` and head commit `sha`.
fn pr_reply_for(head: &str, sha: &str) -> String {
    tw_fx("pr_get.json")
        .replace("\"name\": \"feat\"", &format!("\"name\": \"{head}\""))
        .replace("aaaaaaaaaaaa1111111111111111111111111111", sha)
        .replace("aaaaaaaaaaaa", &sha[..12])
}

/// A Bitbucket-origin sandbox whose `main` and `feat` (the PR fixture's
/// branches) are on the remote, and whose PR reply names `feat` at its pushed
/// commit. `main` edits `README.md`; `feat` edits `feat_file`, so they
/// conflict only when that is `README.md` too.
fn sandbox_with_branches(feat_file: &str) -> Sandbox {
    let sb = remote_branches(feat_file);
    let sha = sb.git(&sb.work, &["rev-parse", "feat"]);
    bb_fakes(&sb, &pr_reply_for("feat", &sha));
    sb
}

/// Like `sandbox_with_branches`, but without the `twg` fakes.
fn remote_branches(feat_file: &str) -> Sandbox {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["checkout", "-b", "main"]);
    sb.write("README.md", "main side\n");
    sb.git(&sb.work, &["commit", "-am", "main edit"]);
    sb.git(&sb.work, &["push", "origin", "main"]);
    sb.git(&sb.work, &["checkout", "-b", "feat", "trunk"]);
    sb.write(feat_file, "feat side\n");
    sb.git(&sb.work, &["add", feat_file]);
    sb.git(&sb.work, &["commit", "-m", "feat edit"]);
    sb.git(&sb.work, &["push", "origin", "feat"]);
    bitbucket_origin(&sb);
    sb
}

/// The `reasons` of `pr status` on `sb`, which must report `unknown`.
fn unknown_reasons(sb: &Sandbox) -> String {
    let v = run(sb, &["pr", "status", BB]);
    assert_eq!(v["mergeable"], "unknown", "{v}");
    v["reasons"].to_string()
}

#[test]
fn the_local_fallback_finds_a_conflict_when_twg_cannot_tell() {
    let sb = sandbox_with_branches("README.md");
    let v = run(&sb, &["pr", "status", BB]);
    assert_eq!(v["verdict"], "CONFLICT", "{v}");
    assert_eq!(v["mergeable"], "conflicting", "{v}");
    let reasons = v["reasons"].to_string();
    assert!(
        reasons.contains("conflicting files: README.md"),
        "{reasons}"
    );
    assert!(
        reasons.contains("checked locally with git merge-tree (remote origin)"),
        "{reasons}"
    );
}

#[test]
fn the_local_fallback_finds_a_clean_merge() {
    let sb = sandbox_with_branches("other.md");
    let v = run(&sb, &["pr", "status", BB]);
    assert_eq!(v["mergeable"], "yes", "{v}");
}

/// The remote branches with a PR reply for `head` at `sha`.
fn sandbox_with_pr_head(head: &str, sha: &str) -> Sandbox {
    let sb = remote_branches("README.md");
    bb_fakes(&sb, &pr_reply_for(head, sha));
    sb
}

#[test]
fn a_head_that_is_not_the_prs_commit_leaves_it_unknown() {
    let moved = "b".repeat(40);
    let feat = sandbox_with_pr_head("feat", &moved);
    let reasons = unknown_reasons(&feat);
    assert!(
        reasons.contains(&format!(
            "the PR head {moved} is not origin/feat (a fork, or the branch moved)"
        )),
        "{reasons}"
    );
    // A fork PR from the fork's `main` into `main`: both names exist upstream.
    let fork = sandbox_with_pr_head("main", &moved);
    assert!(unknown_reasons(&fork).contains("is not origin/main"));
}

#[test]
fn a_head_branch_missing_on_the_remote_gives_gits_message() {
    let sb = sandbox_with_pr_head("nope", &"c".repeat(40));
    let reasons = unknown_reasons(&sb);
    assert!(
        reasons.contains(
            "mergeability unknown: could not fetch nope from origin: fatal: couldn't find remote ref refs/heads/nope"
        ),
        "{reasons}"
    );
}

#[test]
fn a_stale_tracking_ref_in_a_single_branch_clone_is_refreshed() {
    let sb = sandbox_with_branches("README.md");
    sb.git(
        &sb.work,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/main:refs/remotes/origin/main",
        ],
    );
    sb.git(
        &sb.work,
        &["update-ref", "refs/remotes/origin/feat", "trunk"],
    );
    let v = run(&sb, &["pr", "status", BB]);
    assert_eq!(v["mergeable"], "conflicting", "{v}");
}

#[test]
fn a_failing_conflicts_call_is_named_next_to_the_fallback_reason() {
    let prefix = "could not read the mergeability from Bitbucket: ";
    let cases = [
        (
            "",
            "error: unknown command 'conflicts'",
            1,
            "error: unknown command 'conflicts'",
        ),
        (
            "{\"error\":\"not logged in\"}",
            "",
            1,
            "twg reported an error: not logged in",
        ),
        (
            "{\"error\":\"not logged in\"}",
            "",
            0,
            "twg reported an error: not logged in",
        ),
        ("", "", 2, "failed (exit 2)"),
        (
            "Usage: twg",
            "",
            0,
            "twg did not return JSON when asked to read the mergeability",
        ),
    ];
    for (stdout, stderr, code, cause) in cases {
        let sb = bb_sandbox();
        sb.fake_tool_on("twg", "pull-requests conflicts", stdout, stderr, code);
        let reasons = unknown_reasons(&sb);
        assert!(reasons.contains(prefix), "{reasons}");
        let after = reasons.split(prefix).nth(1).unwrap_or_default();
        assert!(after.contains(cause), "{reasons}");
        assert!(
            !after.contains("could not read the mergeability"),
            "{reasons}"
        );
        assert!(
            reasons.contains("no clone of bitbucket.org/team/app"),
            "{reasons}"
        );
    }
}

#[test]
fn a_reply_that_cannot_tell_falls_back_without_naming_a_failure() {
    let sb = bb_with_conflicts(&banner("{}"));
    let reasons = unknown_reasons(&sb);
    assert!(
        !reasons.contains("could not read the mergeability"),
        "{reasons}"
    );
    assert!(reasons.contains("no clone of"), "{reasons}");
}

#[test]
fn a_dry_run_leaves_mergeability_unknown_without_fetching() {
    let v = run(&bb_sandbox(), &["--dry-run", "pr", "status", BB]);
    assert!(
        v["reasons"]
            .to_string()
            .contains("mergeability unknown: dry run"),
        "{v}"
    );
}

#[test]
fn merge_stops_on_a_conflict_with_exit_3_and_never_calls_the_merge() {
    let sb = bb_with_conflicts(&banner(&tw_fx("mergeability_conflict.json")));
    sb.fake_tool_on(
        "twg",
        "pipeline query",
        &banner(&tw_fx("pipelines_green.json")),
        "",
        0,
    );
    let out = sb.ship(&["--json", "pr", "merge", BB]);
    assert_eq!(code(&out), 3, "{}{}", stdout(&out), stderr(&out));
    let v = json(&out);
    assert_eq!(v["schema"], "ship/pr.merge@1", "{v}");
    assert_eq!(v["verdict"], "CONFLICT", "{v}");
    assert!(called(&sb, "twg", "pull-requests merge").is_empty());
}

/// A github-origin sandbox on branch `feat` with `lines` lines over `trunk`,
/// and a fake `gh` that creates PR 10.
fn gated_create_sandbox(lines: usize) -> Sandbox {
    let sb = Sandbox::new();
    sb.git(&sb.work, &["remote", "set-url", "origin", GH_REPO]);
    sb.commit_lines(Some("feat"), "feat.txt", lines);
    sb.fake_tool("gh", &format!("{GH_REPO}/pull/10\n"), "", 0);
    sb.fake_tool_on("gh", "pr list", "[]", "", 0);
    sb
}

/// `ship --json pr create` with the extra `args`, the github origin kept offline.
fn gated_create(sb: &Sandbox, args: &[&str]) -> std::process::Output {
    let base = [
        "--json", "pr", "create", "--title", "feat: x", "--body", "text",
    ];
    let all = [&base[..], args].concat();
    sb.ship_env(&all, &[("GIT_ALLOW_PROTOCOL", "file")])
}

/// What one logged `gh` call carries of the body: its words up to `--base`,
/// and whether that call was the last of the body.
fn body_tokens(call: &[String]) -> (String, bool) {
    let mut line = Vec::new();
    for part in call.iter().map(String::as_str) {
        match part {
            "--base" => return (line.join(" "), true),
            "--body" => line.clear(),
            other => line.push(other),
        }
    }
    (line.join(" "), false)
}

/// The `--body` value of the `gh pr create` call. The fake logs one line per
/// call, so a multi-line body spans several entries: they are rejoined here.
fn created_body(sb: &Sandbox) -> String {
    let calls = sb.calls("gh");
    let mut lines = Vec::new();
    for call in calls
        .iter()
        .skip_while(|c| !c.join(" ").contains("pr create"))
    {
        let (line, last) = body_tokens(call);
        lines.push(line);
        if last {
            break;
        }
    }
    lines.join("\n")
}

#[test]
fn create_over_budget_is_refused_and_creates_nothing() {
    let sb = gated_create_sandbox(30);
    let out = gated_create(&sb, &["--base", "trunk", "--budget", "10"]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("OVER BUDGET: 30/10"),
        "{}",
        stderr(&out)
    );
    assert!(stderr(&out).contains("--over-budget"), "{}", stderr(&out));
    assert_eq!(stderr(&out).matches("OVER BUDGET: 30/10").count(), 1);
    assert!(called(&sb, "gh", "pr create").is_empty());
}

#[test]
fn create_over_budget_with_a_reason_ends_the_body_with_the_line() {
    let sb = gated_create_sandbox(30);
    let out = gated_create(
        &sb,
        &[
            "--base",
            "trunk",
            "--budget",
            "10",
            "--over-budget",
            "indivisible",
        ],
    );
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert!(stderr(&out).contains("OVER BUDGET ACCEPTED: 30/10 (indivisible)"));
    let body = created_body(&sb);
    let last = body.lines().last().unwrap();
    assert_eq!(
        last,
        "Over the diff budget: 30 of 10 changed lines (indivisible)"
    );
    let v = json(&out);
    assert_eq!(v["over_budget"], "indivisible");
    assert_eq!(v["size"]["over"], true);
}

#[test]
fn create_within_budget_has_no_budget_line() {
    let sb = gated_create_sandbox(5);
    let out = gated_create(
        &sb,
        &[
            "--base",
            "trunk",
            "--budget",
            "10",
            "--over-budget",
            "unused",
        ],
    );
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert!(!created_body(&sb).contains("Over the diff budget"));
    let v = json(&out);
    assert_eq!(v["size"]["total"], 5);
    assert!(v["over_budget"].is_null());
}

#[test]
fn create_without_a_budget_is_not_gated() {
    let sb = gated_create_sandbox(30);
    let out = gated_create(&sb, &["--base", "trunk"]);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert!(json(&out)["size"].is_null());
}

#[test]
fn a_stacked_create_is_measured_against_the_parent() {
    let sb = gated_create_sandbox(30);
    sb.git(&sb.work, &["branch", "parent"]);
    sb.git(
        &sb.work,
        &["update-ref", "refs/remotes/origin/parent", "parent"],
    );
    sb.commit_lines(None, "child.txt", 4);
    let out = gated_create(&sb, &["--base", "parent", "--budget", "10"]);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(json(&out)["size"]["total"], 4);
}

#[test]
fn create_measures_the_branch_not_a_tag_of_the_same_name() {
    let sb = gated_create_sandbox(30);
    sb.git(&sb.work, &["tag", "feat", "trunk"]);
    let out = gated_create(
        &sb,
        &["--head", "feat", "--base", "trunk", "--budget", "10"],
    );
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("OVER BUDGET: 30/10"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn create_ignores_a_big_tag_named_like_the_small_branch() {
    let sb = gated_create_sandbox(5);
    sb.commit_lines(Some("other"), "big.txt", 40);
    sb.git(&sb.work, &["tag", "-f", "feat", "other"]);
    sb.git(&sb.work, &["checkout", "feat"]);
    let out = gated_create(
        &sb,
        &["--head", "feat", "--base", "trunk", "--budget", "10"],
    );
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(json(&out)["size"]["total"], 5);
}
