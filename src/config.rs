//! `~/.config/ship/config.toml` — optional; every field has a default.
//!
//! The Bitbucket side is driven by argv templates because the TWG CLI is in
//! early access and its flags may differ between releases: the defaults are
//! what `twg help describe "bitbucket pull-requests …"` documented when this
//! was written, and a template can be corrected here without rebuilding.
//! `[jira]` and `[confluence]` work the same way. An empty template means
//! "twg has no command for this": the operation exits 5 with
//! `unsupported_operation` and names the key (see [`require`]).

use crate::forge::{Hosts, RepoRef};
use crate::output::{fail, hinted, Kind};
use crate::platform;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub github: GithubConfig,
    pub bitbucket: BitbucketConfig,
    pub jira: JiraConfig,
    pub confluence: ConfluenceConfig,
    pub commit: CommitConfig,
    pub push: PushConfig,
    pub merge: MergeConfig,
    pub ci: CiConfig,
}

/// How CI checks count towards the verdict.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CiConfig {
    /// Check names that never block: not failed, not pending, whatever their
    /// state. `*` matches any run of characters; case is ignored
    /// (`deploy-*`, `*nightly*`). `--optional-check` adds to it per call.
    pub optional: Vec<String>,
}

/// Where `ship pr merge` is allowed to merge at all. The user lists the
/// repositories they run the agents' delivery pipeline in; a PR anywhere else
/// is refused before the forge is even asked (`STATE: NOT_ALLOWED`, exit 4).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MergeConfig {
    /// `host/owner/repo` patterns, `*` matching any run of characters:
    /// `github.com/acme/*`, `bitbucket.org/team/app`, `acme/widgets` (any
    /// host). Empty means every repository the forge CLI can reach.
    pub repos: Vec<String>,
}

impl MergeConfig {
    /// Does the list allow merging in `repo`? An empty list allows every
    /// repository; otherwise one pattern has to match `host/owner/repo` (or
    /// `owner/repo`, for a pattern that names no host).
    pub fn allows(&self, repo: &RepoRef) -> bool {
        if self.repos.is_empty() {
            return true;
        }
        let full = format!("{}/{}/{}", repo.host, repo.owner, repo.repo).to_ascii_lowercase();
        let short = format!("{}/{}", repo.owner, repo.repo).to_ascii_lowercase();
        self.repos.iter().any(|pattern| {
            let pattern = pattern.trim().trim_end_matches('/').to_ascii_lowercase();
            if pattern.is_empty() {
                return false;
            }
            let has_host = pattern.matches('/').count() >= 2;
            glob_match(&pattern, &full) || (!has_host && glob_match(&pattern, &short))
        })
    }
}

/// `*` matches any run of characters (slashes included); everything else is
/// literal. No other wildcard, no character classes.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    if !text.starts_with(first) {
        return false;
    }
    let rest: Vec<&str> = parts.collect();
    if rest.is_empty() {
        return text.len() == first.len();
    }
    let mut pos = first.len();
    let last = rest.len() - 1;
    for (i, part) in rest.iter().enumerate() {
        if i == last {
            return text[pos..].ends_with(part);
        }
        match text[pos..].find(part) {
            Some(idx) => pos += idx + part.len(),
            None => return false,
        }
    }
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GithubConfig {
    /// Hosts that are GitHub (add a GitHub Enterprise host here).
    pub hosts: Vec<String>,
    /// Merge method preference when `--method` is not given: the first one
    /// the repository allows wins.
    pub merge_methods: Vec<String>,
}

impl Default for GithubConfig {
    fn default() -> Self {
        GithubConfig {
            hosts: vec!["github.com".into()],
            merge_methods: vec!["squash".into(), "merge".into(), "rebase".into()],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BitbucketConfig {
    /// Hosts that are Bitbucket Cloud.
    pub hosts: Vec<String>,
    /// Read one PR as JSON. Placeholders: `{id}` `{workspace}` `{repo}`.
    pub get: Vec<String>,
    /// Merge one PR. Same placeholders.
    pub merge: Vec<String>,
    /// Appended to `merge` when a method is requested; `{strategy}` is the
    /// Bitbucket strategy name from `strategies`.
    pub merge_strategy_args: Vec<String>,
    /// Appended to `merge` under `--delete-branch`.
    pub close_source_branch_args: Vec<String>,
    /// Open a PR. Placeholders: `{workspace}` `{repo}` `{title}` `{body}`
    /// `{head}` `{base}`.
    pub create: Vec<String>,
    /// Appended to `create` under `--draft`.
    pub draft_args: Vec<String>,
    /// Commit statuses (the CI result) for `{sha}` as JSON. Empty means the
    /// CLI reports `CI: unknown` and leaves the merge checks to Bitbucket.
    pub statuses: Vec<String>,
    /// The unified diff of a PR (plain text). `{id}`.
    pub diff: Vec<String>,
    /// The files of a PR that conflict with its destination, as a JSON list
    /// (empty list: no conflict). `{id}` `{workspace}` `{repo}`. Empty: ship
    /// skips the API and checks locally with git merge-tree.
    pub mergeability: Vec<String>,
    /// List PRs of a repository. Filters are appended from the `list_*_args`.
    pub list: Vec<String>,
    /// `{state}`: `OPEN` `MERGED` `DECLINED` or `SUPERSEDED`.
    pub list_state_args: Vec<String>,
    /// `{head}`: the source branch.
    pub list_head_args: Vec<String>,
    /// `{base}`: the destination branch.
    pub list_base_args: Vec<String>,
    /// `{limit}`.
    pub list_limit_args: Vec<String>,
    /// Pipelines of a branch, newest first, as the CI result when `statuses`
    /// is empty. `{head}`: the source branch.
    pub pipelines: Vec<String>,
    /// The failed steps' logs of one pipeline. `{run_id}` `{lines}`.
    pub pipeline_logs: Vec<String>,
    /// Runs the failed steps of one pipeline again. `{run_id}`.
    pub pipeline_rerun: Vec<String>,
    /// One pipeline with its steps, read for a pipeline that is still in
    /// progress to tell a manual step that waits for a person from a running
    /// one. `{run_id}`. Empty: an in-progress pipeline stays pending.
    pub pipeline_steps: Vec<String>,
    /// The comments of a PR. `{id}`.
    pub comments: Vec<String>,
    /// Appended to `comments` to read to the last page.
    pub all_pages_args: Vec<String>,
    /// Post a comment. `{id}` `{body}`.
    pub comment: Vec<String>,
    /// Appended to `comment` for an inline comment. `{path}` `{line}`.
    pub inline_args: Vec<String>,
    /// Appended to `comment` for a reply. `{thread}`: the comment id.
    pub reply_args: Vec<String>,
    /// Resolve a comment thread. `{id}` `{thread}`.
    pub resolve: Vec<String>,
    /// Approve a PR. `{id}`.
    pub approve: Vec<String>,
    /// Close a PR without merging. `{id}`.
    pub decline: Vec<String>,
    /// Update a PR's title or description. `{id}` `{workspace}` `{repo}`.
    pub edit: Vec<String>,
    /// Appended to `edit`. `{title}`.
    pub title_args: Vec<String>,
    /// Appended to `edit`. `{body}`.
    pub body_args: Vec<String>,
    /// Appended to `edit` to change the destination branch. `{base}`.
    pub dest_args: Vec<String>,
    /// The authenticated user.
    pub whoami: Vec<String>,
    /// `--method` value -> Bitbucket merge strategy.
    pub strategies: BTreeMap<String, String>,
}

/// An argv template from its words.
fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

/// A template: the words, then the flags every JSON-reading twg call ends
/// with. `--output-summary none` is what stops twg from printing a YAML
/// summary envelope instead of the JSON (see `tests/fixtures/live/README.md`).
fn json_cmd(parts: &[&str]) -> Vec<String> {
    let mut out = argv(parts);
    out.extend(argv(&["--output", "json", "--output-summary", "none"]));
    out
}

/// A Bitbucket template: the words, the repository flags, the JSON flags.
fn bb_json(parts: &[&str]) -> Vec<String> {
    let mut words = argv(parts);
    words.extend(argv(&["-w", "{workspace}", "-r", "{repo}"]));
    let mut out = words;
    out.extend(argv(&["--output", "json", "--output-summary", "none"]));
    out
}

impl Default for BitbucketConfig {
    fn default() -> Self {
        let pr = |verb: &[&str]| {
            let mut words = vec!["twg", "bitbucket", "pull-requests"];
            words.extend_from_slice(verb);
            bb_json(&words)
        };
        BitbucketConfig {
            hosts: vec!["bitbucket.org".into()],
            get: pr(&["get", "{id}"]),
            merge: pr(&["merge", "--pull-request", "{id}"]),
            merge_strategy_args: argv(&["--merge-strategy", "{strategy}"]),
            close_source_branch_args: argv(&["--close-source-branch"]),
            create: {
                let mut t = pr(&["create"]);
                t.splice(
                    4..4,
                    argv(&[
                        "--title",
                        "{title}",
                        "--description",
                        "{body}",
                        "--source",
                        "{head}",
                        "--dest",
                        "{base}",
                    ]),
                );
                t
            },
            draft_args: argv(&["--draft"]),
            statuses: Vec::new(),
            diff: argv(&[
                "twg",
                "bitbucket",
                "pull-requests",
                "diff",
                "{id}",
                "-w",
                "{workspace}",
                "-r",
                "{repo}",
            ]),
            mergeability: pr(&["conflicts", "{id}"]),
            list: bb_json(&["twg", "bitbucket", "pull-requests", "query"]),
            list_state_args: argv(&["--state", "{state}"]),
            list_head_args: argv(&["--source", "{head}"]),
            list_base_args: argv(&["--dest", "{base}"]),
            list_limit_args: argv(&["--limit", "{limit}"]),
            pipelines: bb_json(&[
                "twg",
                "bitbucket",
                "pipeline",
                "query",
                "--branch",
                "{head}",
                "--limit",
                "30",
            ]),
            pipeline_logs: bb_json(&[
                "twg",
                "bitbucket",
                "pipeline",
                "get",
                "--pipeline",
                "{run_id}",
                "--logs",
                "--failed-steps",
                "--lines",
                "{lines}",
            ]),
            pipeline_rerun: bb_json(&[
                "twg",
                "bitbucket",
                "pipeline",
                "rerun-failed",
                "--pipeline",
                "{run_id}",
            ]),
            pipeline_steps: bb_json(&[
                "twg",
                "bitbucket",
                "pipeline",
                "get",
                "--pipeline",
                "{run_id}",
            ]),
            comments: pr(&["comment", "query", "{id}"]),
            all_pages_args: argv(&["--limit", "1000"]),
            comment: pr(&[
                "comment",
                "create",
                "--pull-request",
                "{id}",
                "--text",
                "{body}",
            ]),
            inline_args: argv(&["--path", "{path}", "--line", "{line}"]),
            reply_args: argv(&["--reply-to", "{thread}"]),
            resolve: pr(&[
                "comment",
                "resolve",
                "--pull-request",
                "{id}",
                "--comment",
                "{thread}",
            ]),
            approve: pr(&["approve", "{id}"]),
            decline: pr(&["decline", "{id}"]),
            edit: pr(&["update", "--pull-request", "{id}"]),
            title_args: argv(&["--title", "{title}"]),
            body_args: argv(&["--description", "{body}"]),
            dest_args: argv(&["--dest", "{base}"]),
            whoami: json_cmd(&["twg", "whoami"]),
            strategies: BTreeMap::from([
                ("squash".to_string(), "squash".to_string()),
                ("merge".to_string(), "merge_commit".to_string()),
                ("rebase".to_string(), "fast_forward".to_string()),
            ]),
        }
    }
}

/// Jira through `twg jira workitem …`. Placeholders are named per key.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JiraConfig {
    /// Read one work item. `{key}`.
    pub get: Vec<String>,
    /// Appended to `get` to include the comments.
    pub comments_args: Vec<String>,
    /// JQL search. `{jql}`.
    pub query: Vec<String>,
    /// Appended to `query`. `{limit}`.
    pub query_limit_args: Vec<String>,
    /// List the transitions of a work item. `{key}`.
    pub transitions: Vec<String>,
    /// Transition a work item by name. `{key}` `{to}`.
    pub transition: Vec<String>,
    /// Comment (Markdown). `{key}` `{body}`.
    pub comment: Vec<String>,
    /// Create a work item. `{project}` `{type}` `{summary}`.
    pub create: Vec<String>,
    /// Appended to `create` and `edit`. `{description}`.
    pub description_args: Vec<String>,
    /// Appended to `create`. `{parent}`.
    pub parent_args: Vec<String>,
    /// Update a work item. `{key}`.
    pub edit: Vec<String>,
    /// Appended to `edit`. `{summary}`.
    pub summary_args: Vec<String>,
    /// Link two work items. `{key}` `{to}` `{type}`.
    pub link: Vec<String>,
    /// The links of a work item, read before linking. `{key}`.
    pub links: Vec<String>,
}

impl Default for JiraConfig {
    fn default() -> Self {
        JiraConfig {
            get: json_cmd(&["twg", "jira", "workitem", "get", "{key}"]),
            comments_args: argv(&["--comments"]),
            query: json_cmd(&["twg", "jira", "workitem", "query", "--jql", "{jql}"]),
            query_limit_args: argv(&["--limit", "{limit}"]),
            transitions: json_cmd(&[
                "twg",
                "jira",
                "workitem",
                "transitions",
                "query",
                "--id",
                "{key}",
            ]),
            transition: json_cmd(&[
                "twg",
                "jira",
                "workitem",
                "transition",
                "--id",
                "{key}",
                "--transition-id",
                "{to}",
            ]),
            comment: json_cmd(&[
                "twg",
                "jira",
                "workitem",
                "comment",
                "create",
                "--issue-id",
                "{key}",
                "--body",
                "{body}",
                "--body-format",
                "markdown",
            ]),
            create: json_cmd(&[
                "twg",
                "jira",
                "workitem",
                "create",
                "--yes",
                "--space",
                "{project}",
                "--type",
                "{type}",
                "--summary",
                "{summary}",
            ]),
            description_args: argv(&[
                "--description",
                "{description}",
                "--description-format",
                "markdown",
            ]),
            parent_args: argv(&["--parent", "{parent}"]),
            edit: json_cmd(&["twg", "jira", "workitem", "update", "--id", "{key}"]),
            summary_args: argv(&["--summary", "{summary}"]),
            link: json_cmd(&[
                "twg",
                "jira",
                "workitem",
                "link",
                "workitem",
                "--id",
                "{key}",
                "--target-id",
                "{to}",
                "--link-type-id",
                "{type}",
            ]),
            links: json_cmd(&[
                "twg",
                "jira",
                "workitem",
                "link",
                "query",
                "--issue-id",
                "{key}",
            ]),
        }
    }
}

/// Confluence through `twg confluence …`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConfluenceConfig {
    /// Read a page. `{id}`. `--detail full` is what brings the body.
    pub get: Vec<String>,
    /// Appended to `get`. `{format}`.
    pub body_format_args: Vec<String>,
    /// CQL search. `{cql}`.
    pub search: Vec<String>,
    /// Appended to `search`. `{limit}`.
    pub search_limit_args: Vec<String>,
    /// Space key -> space id. `{space}`.
    pub space: Vec<String>,
    /// Create a page. `{space_id}` `{title}` `{body_file}` `{format}`.
    pub create: Vec<String>,
    /// Appended to `create`. `{parent}`.
    pub parent_args: Vec<String>,
    /// Update a page. `{id}` `{title}` `{body_file}` `{format}`.
    pub update: Vec<String>,
    /// Appended to `update`. `{version}`: the version the edit starts from;
    /// twg wants it as the snapshot token `v:<version>`.
    pub version_args: Vec<String>,
    /// Add a footer comment to a page. `{id}` `{body_file}` `{format}`.
    pub comment: Vec<String>,
}

impl Default for ConfluenceConfig {
    fn default() -> Self {
        ConfluenceConfig {
            get: json_cmd(&[
                "twg",
                "confluence",
                "content",
                "get",
                "{id}",
                "--detail",
                "full",
            ]),
            body_format_args: argv(&["--format", "{format}"]),
            search: json_cmd(&["twg", "confluence", "search", "query", "--cql", "{cql}"]),
            search_limit_args: argv(&["--limit", "{limit}"]),
            space: json_cmd(&["twg", "confluence", "space", "get", "{space}"]),
            create: json_cmd(&[
                "twg",
                "confluence",
                "content",
                "create",
                "--yes",
                "--ack-body-formats",
                "--content-type",
                "page",
                "--space-id",
                "{space_id}",
                "--title",
                "{title}",
                "--body-file",
                "{body_file}",
                "--format",
                "{format}",
            ]),
            parent_args: argv(&["--parent-id", "{parent}"]),
            update: json_cmd(&[
                "twg",
                "confluence",
                "content",
                "update",
                "{id}",
                "--yes",
                "--ack-body-formats",
                "--title",
                "{title}",
                "--body-file",
                "{body_file}",
                "--format",
                "{format}",
            ]),
            version_args: argv(&["--snapshot-token", "v:{version}"]),
            comment: json_cmd(&[
                "twg",
                "confluence",
                "content",
                "comments",
                "create",
                "--id",
                "{id}",
                "--comment-type",
                "footer",
                "--body-file",
                "{body_file}",
                "--body-format",
                "{format}",
            ]),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommitConfig {
    /// Ignored: AI/agent attribution is always dropped from commit messages and
    /// PR titles and descriptions. Kept so older config files still parse.
    pub strip_attribution: bool,
}

impl Default for CommitConfig {
    fn default() -> Self {
        CommitConfig {
            strip_attribution: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PushConfig {
    pub remote: String,
    /// Retries on a network failure, with 2s, 4s, 8s, … backoff.
    pub retries: u32,
}

impl Default for PushConfig {
    fn default() -> Self {
        PushConfig {
            remote: "origin".into(),
            retries: 4,
        }
    }
}

impl Config {
    pub fn hosts(&self) -> Hosts {
        Hosts {
            github: self.github.hosts.clone(),
            bitbucket: self.bitbucket.hosts.clone(),
        }
    }
}

/// Where the config is read from: `$SHIP_CONFIG`, else
/// `$XDG_CONFIG_HOME/ship/config.toml`, else `~/.config/ship/config.toml`.
pub fn path() -> Result<PathBuf> {
    if let Some(explicit) = env::var_os("SHIP_CONFIG") {
        return Ok(PathBuf::from(explicit));
    }
    let base = match env::var_os("XDG_CONFIG_HOME") {
        Some(xdg) if !xdg.is_empty() => PathBuf::from(xdg),
        _ => platform::home_dir()
            .with_context(|| format!("neither $SHIP_CONFIG nor {} is set", platform::HOME_VAR))?
            .join(".config"),
    };
    Ok(base.join("ship").join("config.toml"))
}

pub fn load() -> Result<Config> {
    let path = path()?;
    if !path.is_file() {
        return Ok(Config::default());
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("{} is not a valid ship config", path.display()))
}

pub fn parse(text: &str) -> Result<Config> {
    let mut config: Config = toml::from_str(text)?;
    upgrade_legacy_templates(&mut config.bitbucket);
    for (name, template) in [
        ("bitbucket.get", &config.bitbucket.get),
        ("bitbucket.merge", &config.bitbucket.merge),
        ("bitbucket.create", &config.bitbucket.create),
    ] {
        if template.is_empty() {
            bail!("`{name}` must not be empty");
        }
    }
    Ok(config)
}

/// The `get`, `merge` and `create` templates earlier `ship config init`
/// releases wrote as "the defaults". twg rejected them later (`merge` needs
/// `--pull-request <id>`, JSON needs `--output-summary none`), but a file that
/// still carries one would override the working default forever. A template
/// equal to one of these is not a user's choice, so it gives way to today's.
const LEGACY_HEAD: [&str; 3] = ["twg", "bitbucket", "pull-requests"];
const LEGACY_REPO: [&str; 4] = ["-w", "{workspace}", "-r", "{repo}"];
const LEGACY_JSON: [&str; 2] = ["--output", "json"];

fn legacy(verb: &[&str], args: &[&str]) -> Vec<String> {
    LEGACY_HEAD
        .iter()
        .chain(verb)
        .chain(LEGACY_REPO.iter())
        .chain(args)
        .chain(LEGACY_JSON.iter())
        .map(|s| s.to_string())
        .collect()
}

fn legacy_create(source: &str, dest: &str) -> Vec<String> {
    legacy(
        &["create"],
        &[
            "--title",
            "{title}",
            "--description",
            "{body}",
            source,
            "{head}",
            dest,
            "{base}",
        ],
    )
}

fn upgrade_legacy_templates(bitbucket: &mut BitbucketConfig) {
    let current = BitbucketConfig::default();
    let upgrades = [
        (
            &mut bitbucket.get,
            vec![legacy(&["get", "{id}"], &[])],
            current.get,
        ),
        (
            &mut bitbucket.merge,
            vec![legacy(&["merge", "{id}"], &[])],
            current.merge,
        ),
        (
            &mut bitbucket.create,
            vec![
                legacy_create("--source-branch", "--destination-branch"),
                legacy_create("--source", "--dest"),
            ],
            current.create,
        ),
    ];
    for (template, stale, today) in upgrades {
        if stale.contains(template) {
            *template = today;
        }
    }
}

/// The default config as a commented file, for `ship config init`.
pub fn default_toml() -> String {
    let defaults = toml::to_string_pretty(&Config::default()).expect("defaults serialise");
    format!(
        "# ship — configuration. Every key is optional; these are the defaults.\n\
         #\n\
         # [github].hosts / [bitbucket].hosts decide which forge a link or a remote\n\
         # belongs to. The [bitbucket] command templates are argv lists for the TWG\n\
         # CLI with {{placeholders}}; check them against `twg help describe\n\
         # \"bitbucket pull-requests merge\"` (and `… create`, `… get`) for the twg\n\
         # release you have. [jira] and [confluence] are templates too. An empty\n\
         # template means twg has no such command: ship exits 5 and names the key.\n\
         # Keep `--output json --output-summary none` on every JSON template: without\n\
         # the second flag twg prints a YAML summary instead of the JSON.\n\
         # `statuses` (the commit's build statuses) is empty: CI then comes from\n\
         # the `pipelines` template, and `pipeline_steps` tells a pipeline paused\n\
         # on a manual step from one still running. `mergeability` lists the\n\
         # conflicting files of a PR; when it is empty or fails, ship checks\n\
         # with `git merge-tree` in the clone it runs in.\n\
         #\n\
         # [ci].optional lists check names that never block the verdict or a\n\
         # --wait (`*` matches anything, case ignored): for example\n\
         # optional = [\"deploy-*\", \"*nightly*\"]. Checks waiting for a person\n\
         # (manual steps, deployment approvals) never block either.\n\
         #\n\
         # [commit].strip_attribution is ignored: AI attribution is always stripped\n\
         # from commit messages and PR titles and descriptions.\n\
         #\n\
         # [merge].repos lists where `ship pr merge` may merge unattended, as\n\
         # host/owner/repo patterns (`*` matches anything): for example\n\
         # repos = [\"github.com/acme/*\", \"bitbucket.org/team/app\"]. Empty means\n\
         # any repository; a PR outside the list is refused with STATE: NOT_ALLOWED.\n\
         # A tool that writes the Claude Code auto mode settings can copy the\n\
         # list there as the repositories the classifier may let ship merge in.\n\n{defaults}"
    )
}

/// A template that must be set: an empty one means twg has no command for
/// the operation, which is exit 5 (`unsupported_operation`) with a hint that
/// names the config key.
pub fn require<'a>(template: &'a [String], key: &str) -> Result<&'a [String]> {
    if template.is_empty() {
        let path = path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "the ship config".to_string());
        return Err(hinted(
            fail(
                Kind::UnsupportedOperation,
                format!(
                    "twg has no command for this: `[{key}]` is empty in the ship configuration"
                ),
            ),
            format!(
                "find the command with `twg help \"<topic>\"`, then set `{}` to its argv in {path}",
                key.rsplit_once('.')
                    .map(|(table, name)| format!("[{table}] {name}"))
                    .unwrap_or_else(|| key.to_string())
            ),
        ));
    }
    Ok(template)
}

/// Fill `{placeholders}` in a template. An unknown placeholder is an error,
/// so a typo in the config fails loudly instead of reaching the forge. Only
/// the template is scanned: a `{x}` inside a substituted value (a PR body
/// with JSON in it) is data and stays as it is.
pub fn expand(template: &[String], vars: &[(&str, &str)]) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(template.len());
    for part in template {
        let mut value = String::with_capacity(part.len());
        let mut rest = part.as_str();
        while let Some(start) = rest.find('{') {
            value.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let name_end = after.find('}');
            match name_end {
                Some(end)
                    if end > 0
                        && after[..end]
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_') =>
                {
                    let name = &after[..end];
                    match vars.iter().find(|(key, _)| *key == name) {
                        Some((_, replacement)) => value.push_str(replacement),
                        None => bail!("unknown placeholder `{{{name}}}` in a command template"),
                    }
                    rest = &after[end + 1..];
                }
                _ => {
                    value.push('{');
                    rest = after;
                }
            }
        }
        value.push_str(rest);
        out.push(value);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_round_trips() {
        let parsed = parse(&default_toml()).unwrap();
        assert_eq!(parsed.github.hosts, vec!["github.com"]);
        assert_eq!(parsed.push.retries, 4);
        assert!(parsed.commit.strip_attribution);
        assert_eq!(parsed.bitbucket.strategies["merge"], "merge_commit");
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let parsed = parse("[github]\nhosts = [\"github.com\", \"ghe.example.com\"]\n").unwrap();
        assert_eq!(parsed.github.hosts.len(), 2);
        assert_eq!(parsed.bitbucket.hosts, vec!["bitbucket.org"]);
        assert_eq!(parsed.hosts().github.len(), 2);
    }

    #[test]
    fn unknown_key_is_refused() {
        assert!(parse("[github]\nhost = \"x\"\n").is_err());
        assert!(parse("[bitbucket]\nget = []\n").is_err());
    }

    #[test]
    fn merge_repos_scope_the_merge() {
        use crate::forge::Forge;
        let repo = |host: &str, owner: &str, name: &str| RepoRef {
            forge: Forge::GitHub,
            host: host.into(),
            owner: owner.into(),
            repo: name.into(),
        };
        let widgets = repo("github.com", "acme", "widgets");

        let open = MergeConfig::default();
        assert!(open.allows(&widgets));

        let listed = |patterns: &[&str]| MergeConfig {
            repos: patterns.iter().map(|p| p.to_string()).collect(),
        };
        assert!(listed(&["github.com/acme/*"]).allows(&widgets));
        assert!(listed(&["github.com/acme/widgets"]).allows(&widgets));
        assert!(listed(&["GitHub.com/ACME/Widgets/"]).allows(&widgets));
        assert!(listed(&["acme/widgets"]).allows(&widgets));
        assert!(listed(&["acme/*"]).allows(&widgets));
        assert!(listed(&["*/acme/*"]).allows(&widgets));
        assert!(!listed(&["github.com/acme/widgets-v2"]).allows(&widgets));
        assert!(!listed(&["github.com/other/*"]).allows(&widgets));
        assert!(!listed(&["bitbucket.org/acme/*"]).allows(&widgets));
        assert!(!listed(&["acme"]).allows(&widgets));
        assert!(!listed(&[""]).allows(&widgets));
        // A pattern with a host never matches a bare owner/repo of another host.
        assert!(!listed(&["ghe.example.com/acme/*"]).allows(&widgets));
        assert!(listed(&["ghe.example.com/acme/*"]).allows(&repo("ghe.example.com", "acme", "x")));

        let parsed = parse("[merge]\nrepos = [\"github.com/acme/*\"]\n").unwrap();
        assert_eq!(parsed.merge.repos, vec!["github.com/acme/*"]);
        assert!(parse("[merge]\nrepo = []\n").is_err());
        assert!(parse(&default_toml()).unwrap().merge.repos.is_empty());
    }

    #[test]
    fn glob_star_only() {
        assert!(glob_match("a/*", "a/b/c"));
        assert!(glob_match("*", ""));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("a*c", "abc"));
        assert!(glob_match("a*c", "ac"));
        assert!(glob_match("a*b*c", "a-b-c"));
        assert!(!glob_match("a*b*c", "a-c"));
        assert!(!glob_match("abc", "abcd"));
        assert!(!glob_match("a?c", "abc"));
    }

    #[test]
    fn expand_fills_and_checks_placeholders() {
        let template = vec![
            "twg".to_string(),
            "{id}".to_string(),
            "-w".to_string(),
            "{workspace}".to_string(),
        ];
        let out = expand(&template, &[("id", "7"), ("workspace", "team")]).unwrap();
        assert_eq!(out, vec!["twg", "7", "-w", "team"]);
        assert!(expand(&["{nope}".to_string()], &[("id", "7")]).is_err());
        // Braces that are not a placeholder (JSON in an argument) pass through.
        let json = expand(&["{\"a\": 1}".to_string()], &[]).unwrap();
        assert_eq!(json, vec!["{\"a\": 1}"]);
    }

    #[test]
    fn braces_inside_a_value_are_data() {
        let out = expand(
            &["--description".to_string(), "{body}".to_string()],
            &[("body", "{\"a\": 1} and {nope} and {id}")],
        )
        .unwrap();
        assert_eq!(out[1], "{\"a\": 1} and {nope} and {id}");
        // A placeholder next to text, twice in one argument.
        let out = expand(&["{a}-{b}-{a}".to_string()], &[("a", "x"), ("b", "y")]).unwrap();
        assert_eq!(out, vec!["x-y-x"]);
        // A lone brace is literal.
        assert_eq!(expand(&["a{".to_string()], &[]).unwrap(), vec!["a{"]);
        let err = expand(&["{id}".to_string(), "x{nope}".to_string()], &[("id", "1")]).unwrap_err();
        assert!(err.to_string().contains("`{nope}`"), "{err}");
    }

    #[test]
    fn every_default_template_expands_with_its_documented_placeholders() {
        let cfg = Config::default();
        let ws = [("workspace", "w"), ("repo", "r")];
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut v = ws.to_vec();
            v.extend_from_slice(extra);
            v
        };
        let b = &cfg.bitbucket;
        for (name, template, vars) in [
            ("get", &b.get, with(&[("id", "1")])),
            ("merge", &b.merge, with(&[("id", "1")])),
            (
                "create",
                &b.create,
                with(&[("title", "t"), ("body", "b"), ("head", "h"), ("base", "m")]),
            ),
            ("diff", &b.diff, with(&[("id", "1")])),
            ("mergeability", &b.mergeability, with(&[("id", "1")])),
            ("list", &b.list, with(&[])),
            ("pipelines", &b.pipelines, with(&[("head", "h")])),
            (
                "pipeline_logs",
                &b.pipeline_logs,
                with(&[("run_id", "9"), ("lines", "5")]),
            ),
            (
                "pipeline_rerun",
                &b.pipeline_rerun,
                with(&[("run_id", "9")]),
            ),
            (
                "pipeline_steps",
                &b.pipeline_steps,
                with(&[("run_id", "9")]),
            ),
            ("comments", &b.comments, with(&[("id", "1")])),
            ("comment", &b.comment, with(&[("id", "1"), ("body", "x")])),
            ("resolve", &b.resolve, with(&[("id", "1"), ("thread", "7")])),
            ("approve", &b.approve, with(&[("id", "1")])),
            ("decline", &b.decline, with(&[("id", "1")])),
            ("edit", &b.edit, with(&[("id", "1")])),
            ("whoami", &b.whoami, with(&[])),
        ] {
            let argv = expand(template, &vars).unwrap_or_else(|e| panic!("bitbucket.{name}: {e}"));
            assert_eq!(argv[0], "twg", "bitbucket.{name}");
            if name != "diff" {
                assert!(
                    argv.join(" ")
                        .contains("--output json --output-summary none"),
                    "bitbucket.{name} lacks the JSON flags: {argv:?}"
                );
            }
        }
        let dest = expand(&b.dest_args, &[("base", "m")]).expect("bitbucket.dest_args");
        assert_eq!(dest, ["--dest", "m"]);
        let j = &cfg.jira;
        for (name, template, vars) in [
            ("get", &j.get, vec![("key", "A-1")]),
            ("query", &j.query, vec![("jql", "x")]),
            ("transitions", &j.transitions, vec![("key", "A-1")]),
            (
                "transition",
                &j.transition,
                vec![("key", "A-1"), ("to", "Done")],
            ),
            ("comment", &j.comment, vec![("key", "A-1"), ("body", "x")]),
            (
                "create",
                &j.create,
                vec![("project", "A"), ("type", "Task"), ("summary", "s")],
            ),
            ("edit", &j.edit, vec![("key", "A-1")]),
            (
                "link",
                &j.link,
                vec![("key", "A-1"), ("to", "A-2"), ("type", "Relates")],
            ),
            ("links", &j.links, vec![("key", "A-1")]),
        ] {
            let argv = expand(template, &vars).unwrap_or_else(|e| panic!("jira.{name}: {e}"));
            assert!(
                argv.join(" ").ends_with("--output-summary none"),
                "jira.{name}: {argv:?}"
            );
        }
        let c = &cfg.confluence;
        for (name, template, vars) in [
            ("get", &c.get, vec![("id", "1")]),
            ("search", &c.search, vec![("cql", "x")]),
            ("space", &c.space, vec![("space", "ENG")]),
            (
                "create",
                &c.create,
                vec![
                    ("space_id", "1"),
                    ("title", "t"),
                    ("body_file", "f"),
                    ("format", "md"),
                ],
            ),
            (
                "update",
                &c.update,
                vec![
                    ("id", "1"),
                    ("title", "t"),
                    ("body_file", "f"),
                    ("format", "md"),
                ],
            ),
            (
                "comment",
                &c.comment,
                vec![("id", "1"), ("body_file", "f"), ("format", "md")],
            ),
        ] {
            let argv = expand(template, &vars).unwrap_or_else(|e| panic!("confluence.{name}: {e}"));
            assert!(
                argv.join(" ").ends_with("--output-summary none"),
                "confluence.{name}: {argv:?}"
            );
        }
    }

    #[test]
    fn the_merge_template_names_the_pull_request_flag_twg_documents() {
        let argv = expand(
            &Config::default().bitbucket.merge,
            &[("id", "5"), ("workspace", "w"), ("repo", "r")],
        )
        .unwrap();
        assert_eq!(
            argv.join(" "),
            "twg bitbucket pull-requests merge --pull-request 5 -w w -r r --output json --output-summary none"
        );
    }

    #[test]
    fn a_stale_init_file_gives_way_to_todays_templates() {
        // What an early `ship config init` wrote: `merge` without
        // `--pull-request`, which twg refuses.
        let stale = "[bitbucket]\n\
            get = [\"twg\", \"bitbucket\", \"pull-requests\", \"get\", \"{id}\", \"-w\", \"{workspace}\", \"-r\", \"{repo}\", \"--output\", \"json\"]\n\
            merge = [\"twg\", \"bitbucket\", \"pull-requests\", \"merge\", \"{id}\", \"-w\", \"{workspace}\", \"-r\", \"{repo}\", \"--output\", \"json\"]\n\
            create = [\"twg\", \"bitbucket\", \"pull-requests\", \"create\", \"-w\", \"{workspace}\", \"-r\", \"{repo}\", \"--title\", \"{title}\", \"--description\", \"{body}\", \"--source\", \"{head}\", \"--dest\", \"{base}\", \"--output\", \"json\"]\n";
        let parsed = parse(stale).unwrap();
        let today = BitbucketConfig::default();
        assert_eq!(parsed.bitbucket.get, today.get);
        assert_eq!(parsed.bitbucket.merge, today.merge);
        assert_eq!(parsed.bitbucket.create, today.create);
        assert!(parsed
            .bitbucket
            .merge
            .contains(&"--pull-request".to_string()));

        // A template the user really changed is kept.
        let own = parse("[bitbucket]\nmerge = [\"twg\", \"x\", \"{id}\"]\n").unwrap();
        assert_eq!(own.bitbucket.merge, vec!["twg", "x", "{id}"]);
    }

    #[test]
    fn require_refuses_an_empty_template_with_a_hint() {
        let empty: Vec<String> = Vec::new();
        let err = require(&empty, "bitbucket.resolve").unwrap_err();
        assert_eq!(crate::output::classify(&err), Kind::UnsupportedOperation);
        let (doc, code) = crate::output::error_json(&err, &[]);
        assert_eq!(code, 5);
        assert!(doc["error"]
            .as_str()
            .unwrap()
            .contains("[bitbucket.resolve]"));
        assert!(doc["hint"]
            .as_str()
            .unwrap()
            .contains("[bitbucket] resolve"));
        let set = vec!["twg".to_string()];
        assert_eq!(require(&set, "x.y").unwrap(), &set[..]);
    }

    #[test]
    fn new_sections_parse_and_override() {
        let parsed =
            parse("[jira]\nget = [\"twg\", \"x\", \"{key}\"]\n[confluence]\nspace = []\n").unwrap();
        assert_eq!(parsed.jira.get[1], "x");
        assert!(parsed.confluence.space.is_empty());
        assert!(!parsed.jira.query.is_empty());
        assert!(parse("[jira]\nnope = 1\n").is_err());
        let ci = parse("[ci]\noptional = [\"deploy-*\"]\n").unwrap();
        assert_eq!(ci.ci.optional, vec!["deploy-*"]);
        assert!(parse("[ci]\nignore = []\n").is_err());
    }
}
