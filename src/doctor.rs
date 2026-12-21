//! `ship doctor` — is this machine set up so the agents' `ship` commands run
//! without a permission prompt, and without the auto mode classifier having to
//! guess what `ship` is?
//!
//! Read-only: it reads the Claude Code settings files, the ship config and
//! `PATH`, runs no network command and changes nothing. Exit 0 always; the
//! `STATE:` line says whether something needs fixing.
//!
//! What it checks, and why each matters for an unattended run:
//!
//! - `ship` resolves on `PATH` to this binary. Claude Code pre-approves a
//!   command through the `Bash(ship:*)` allow rule only when the command text
//!   starts with `ship`; `$HOME/.local/bin/ship …` or `cd x && ship …` never
//!   matches it and goes to the classifier instead.
//! - `gh` (and `twg`, for Bitbucket) are installed.
//! - A Claude Code settings file carries the `Bash(ship:*)` allow rule, and no
//!   `deny`/`ask` rule names `ship`.
//! - `~/.claude/settings.json` carries the auto mode entries described in
//!   docs/claude-code.md, so a `ship` command that does reach the classifier (project
//!   settings not trusted yet, `autoMode.classifyAllShell`, a command written
//!   another way) is read as the user's approved delivery tool rather than an
//!   unknown binary merging pull requests.
//! - `[merge].repos` in the ship config, and whether the repository at hand is
//!   on it.

use crate::config::{self, Config};
use crate::exec;
use crate::forge::parse_remote_url;
use crate::git::Git;
use crate::platform;
use serde::Serialize;
use serde_json::Value;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

mod verbs;
use verbs::Rule;

/// Every auto mode entry for ship carries this text (see docs/claude-code.md),
/// so the entries can be recognised here.
pub const AUTO_MODE_MARKER: &str = "ship (forge workflow CLI)";

/// The spellings of the allow rule Claude Code accepts for "`ship` with any
/// arguments" (the `:*` suffix and a trailing ` *` are equivalent).
const ALLOW_RULES: &[&str] = &["Bash(ship:*)", "Bash(ship *)", "Bash(ship)"];

#[derive(Serialize)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Serialize)]
pub struct Report {
    pub state: &'static str,
    pub checks: Vec<Check>,
}

impl Report {
    pub fn render(&self) -> String {
        let mut out = format!("STATE: {}\n", self.state);
        for check in &self.checks {
            let tag = if check.ok { "OK " } else { "FIX" };
            out.push_str(&format!("{tag}  {}: {}\n", check.name, check.detail));
            if let Some(fix) = &check.fix {
                out.push_str(&format!("     -> {fix}\n"));
            }
        }
        out
    }
}

struct Checks(Vec<Check>);

impl Checks {
    fn ok(&mut self, name: &str, detail: impl Into<String>) {
        self.0.push(Check {
            name: name.to_string(),
            ok: true,
            detail: detail.into(),
            fix: None,
        });
    }

    fn fix(&mut self, name: &str, detail: impl Into<String>, fix: impl Into<String>) {
        self.0.push(Check {
            name: name.to_string(),
            ok: false,
            detail: detail.into(),
            fix: Some(fix.into()),
        });
    }
}

/// `$CLAUDE_CONFIG_DIR/settings.json`, else `~/.claude/settings.json` — the
/// user-scope file, the only scope the classifier reads `autoMode` from.
pub fn user_settings_path() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("CLAUDE_CONFIG_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir).join("settings.json"));
        }
    }
    platform::home_dir().map(|home| home.join(".claude").join("settings.json"))
}

fn display(path: &Path) -> String {
    path.display().to_string()
}

/// A settings file's JSON, `Ok(None)` when it does not exist.
fn load_settings(path: &Path) -> Result<Option<Value>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", display(path)))?;
    if text.trim().is_empty() {
        return Ok(Some(Value::Object(Default::default())));
    }
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{} is not valid JSON ({e})", display(path)))
}

fn rules(settings: &Value, list: &str) -> Vec<String> {
    settings
        .pointer(&format!("/permissions/{list}"))
        .and_then(Value::as_array)
        .map(|rules| {
            rules
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn names_ship(rule: &str) -> bool {
    let rule = rule.trim();
    rule.starts_with("Bash(ship") || rule == "Bash" || rule == "Bash(*)"
}

fn auto_mode_entries(settings: &Value, list: &str) -> Vec<String> {
    settings
        .pointer(&format!("/autoMode/{list}"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn run(git: &Git, cfg: &Config) -> Report {
    let mut checks = Checks(Vec::new());

    // 1. This binary is what `ship` resolves to on PATH.
    let this = env::current_exe()
        .ok()
        .and_then(|p| platform::canonical(&p).ok());
    match (exec::find_on_path("ship"), &this) {
        (Some(found), Some(this)) => {
            let found_real = platform::canonical(&found).unwrap_or(found.clone());
            if &found_real == this {
                checks.ok("binary", format!("{} is `ship` on PATH", display(this)));
            } else {
                checks.fix(
                    "binary",
                    format!(
                        "`ship` on PATH is {} but this binary is {}",
                        display(&found),
                        display(this)
                    ),
                    "put the directory of the ship you installed first on PATH, or remove the other one — the agents call `ship` by name and the allow rule matches only that",
                );
            }
        }
        (None, Some(this)) => {
            let dir = this
                .parent()
                .map(display)
                .unwrap_or_else(|| "its directory".to_string());
            checks.fix(
                "binary",
                format!("`ship` is not on PATH (this binary: {})", display(this)),
                format!("add {dir} to PATH — `Bash(ship:*)` pre-approves `ship …` and nothing else, so a command spelled `{dir}/ship …` goes to the classifier instead"),
            );
        }
        (found, None) => checks.fix(
            "binary",
            match found {
                Some(p) => format!(
                    "`ship` on PATH is {}; this binary's own path is unknown",
                    display(&p)
                ),
                None => "`ship` is not on PATH".to_string(),
            },
            "install `ship` and put its directory on PATH (for example ~/.local/bin)",
        ),
    }

    // 2. The forge CLIs.
    match exec::find_on_path("gh") {
        Some(p) => checks.ok("gh", display(&p)),
        None => checks.fix(
            "gh",
            "not on PATH",
            "install the GitHub CLI (https://cli.github.com) and run `gh auth login` — needed for every GitHub repository",
        ),
    }
    match exec::resolve_tool("twg") {
        Ok(p) => checks.ok("twg", display(&p)),
        Err(err) => checks.ok(
            "twg",
            format!("{} — needed for Bitbucket and Jira only (install the Atlassian TWG CLI and run `twg login` if you use them)", crate::output::chain_text(&err)),
        ),
    }

    // 3. Claude Code settings: the allow rule, no ask/deny, the auto mode entries.
    let user = user_settings_path();
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if let Some(path) = &user {
        files.push(("user".into(), path.clone()));
    }
    if let Ok(top) = git.toplevel() {
        files.push(("project".into(), top.join(".claude").join("settings.json")));
        files.push((
            "project (local)".into(),
            top.join(".claude").join("settings.local.json"),
        ));
    }
    let mut allow_in = Vec::new();
    let mut blocked_by = Vec::new();
    let mut all_rules: Vec<Rule> = Vec::new();
    let mut user_settings: Option<Value> = None;
    for (scope, path) in &files {
        match load_settings(path) {
            Err(err) => checks.fix(
                "settings",
                err,
                "fix the JSON (or move the file aside) — Claude Code ignores a settings file it cannot parse, allow rules included",
            ),
            Ok(None) => {}
            Ok(Some(settings)) => {
                if rules(&settings, "allow")
                    .iter()
                    .any(|r| ALLOW_RULES.contains(&r.trim()))
                {
                    allow_in.push(format!("{} ({scope})", display(path)));
                }
                all_rules.extend(verbs::collect_rules(&settings, &format!("{} ({scope})", display(path))));
                for list in ["deny", "ask"] {
                    for rule in rules(&settings, list) {
                        if names_ship(&rule) {
                            blocked_by.push(format!("{list} rule `{rule}` in {}", display(path)));
                        }
                    }
                }
                if scope == "user" {
                    user_settings = Some(settings);
                }
            }
        }
    }
    if allow_in.is_empty() {
        checks.fix(
            "allow rule",
            "no `Bash(ship:*)` under permissions.allow in any Claude Code settings file",
            "add \"Bash(ship:*)\" to permissions.allow in ~/.claude/settings.json; without it every ship command prompts, or goes to the auto mode classifier",
        );
    } else {
        checks.ok(
            "allow rule",
            format!("Bash(ship:*) in {}", allow_in.join(", ")),
        );
    }
    if blocked_by.is_empty() {
        checks.ok("ask/deny rules", "none names ship");
    } else {
        checks.fix(
            "ask/deny rules",
            blocked_by.join("; "),
            "a deny rule refuses ship outright and an ask rule prompts every time, allow rule or not — remove it, or narrow it so it does not match `ship`",
        );
    }
    for (name, detail) in verbs::verb_rows(&all_rules) {
        checks.ok(&name, detail);
    }
    checks.ok("harness denials", verbs::HARNESS_NOTE);
    match (&user, &user_settings) {
        (Some(path), Some(settings)) => {
            let classify_all = settings
                .pointer("/autoMode/classifyAllShell")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if classify_all {
                checks.ok(
                    "classifyAllShell",
                    format!("true in {} — every ship command goes to the auto mode classifier; the auto mode entries below are what tells it what ship is", display(path)),
                );
            }
            let has_env = auto_mode_entries(settings, "environment")
                .iter()
                .any(|e| e.contains(AUTO_MODE_MARKER));
            let has_allow = auto_mode_entries(settings, "allow")
                .iter()
                .any(|e| e.contains(AUTO_MODE_MARKER));
            if has_env && has_allow {
                checks.ok(
                    "auto mode entries",
                    format!("ship's environment and allow entries are in {}", display(path)),
                );
            } else {
                checks.fix(
                    "auto mode entries",
                    format!(
                        "{} has no `{AUTO_MODE_MARKER}` entries under autoMode.environment/allow",
                        display(path)
                    ),
                    format!("add entries containing `{AUTO_MODE_MARKER}` to autoMode.environment and autoMode.allow of the user settings (see docs/claude-code.md in the ship repository) — the classifier reads autoMode from the user settings only, never from a project's .claude/settings.json"),
                );
            }
        }
        (Some(path), None) => checks.fix(
            "auto mode entries",
            format!("{} does not exist", display(path)),
            format!("create it with \"Bash(ship:*)\" under permissions.allow and entries containing `{AUTO_MODE_MARKER}` under autoMode.environment and autoMode.allow (see docs/claude-code.md in the ship repository)"),
        ),
        (None, _) => checks.fix(
            "auto mode entries",
            format!("neither $CLAUDE_CONFIG_DIR nor {} is set, so the user settings file cannot be located", platform::HOME_VAR),
            "set HOME (or CLAUDE_CONFIG_DIR) and run ship doctor again",
        ),
    }

    // 4. The merge allow-list, and the repository at hand.
    let config_path = config::path()
        .map(|p| display(&p))
        .unwrap_or_else(|_| "the ship config".to_string());
    if cfg.merge.repos.is_empty() {
        checks.ok(
            "merge repos",
            format!("[merge].repos is empty in {config_path} — ship pr merge is allowed in any repository; list yours (e.g. \"github.com/acme/*\") to scope unattended merges, and name them in the auto mode allow entry"),
        );
    } else {
        checks.ok(
            "merge repos",
            format!("{} ({config_path})", cfg.merge.repos.join(", ")),
        );
    }
    if let Ok(url) = git.remote_url(&cfg.push.remote) {
        match parse_remote_url(&url, &cfg.hosts()) {
            Ok(repo) => {
                let name = format!("{}/{}", repo.host, repo.slug());
                if cfg.merge.allows(&repo) {
                    checks.ok("repository", format!("{name} — ship pr merge allowed here"));
                } else {
                    checks.fix(
                        "repository",
                        format!("{name} is not on [merge].repos"),
                        format!("add \"{name}\" (or a pattern covering it) to [merge].repos in {config_path} and name it in the auto mode allow entry too"),
                    );
                }
            }
            Err(err) => checks.fix(
                "repository",
                format!("remote `{}` ({url}): {err:#}", cfg.push.remote),
                "ship serves GitHub and Bitbucket only; an extra host goes under [github].hosts or [bitbucket].hosts in the ship config",
            ),
        }
    }

    let state = if checks.0.iter().all(|c| c.ok) {
        "OK"
    } else {
        "FIX_NEEDED"
    };
    Report {
        state,
        checks: checks.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rules_and_entries_are_read_from_the_right_keys() {
        let settings = json!({
            "permissions": {"allow": ["Read", "Bash(ship:*)"], "deny": ["Bash(rm -rf *)"]},
            "autoMode": {"environment": ["$defaults", "Trusted CLIs: ship (forge workflow CLI) …"], "classifyAllShell": true}
        });
        assert_eq!(rules(&settings, "allow"), vec!["Read", "Bash(ship:*)"]);
        assert_eq!(rules(&settings, "ask"), Vec::<String>::new());
        assert!(auto_mode_entries(&settings, "environment")
            .iter()
            .any(|e| e.contains(AUTO_MODE_MARKER)));
        assert!(auto_mode_entries(&settings, "allow").is_empty());
        assert!(names_ship("Bash(ship pr merge *)"));
        assert!(names_ship("Bash(*)"));
        assert!(!names_ship("Bash(git push *)"));
        assert!(!names_ship("Bash(rm -rf *)"));
    }

    #[test]
    fn report_renders_state_first() {
        let report = Report {
            state: "FIX_NEEDED",
            checks: vec![
                Check {
                    name: "binary".into(),
                    ok: true,
                    detail: "fine".into(),
                    fix: None,
                },
                Check {
                    name: "allow rule".into(),
                    ok: false,
                    detail: "missing".into(),
                    fix: Some("add it".into()),
                },
            ],
        };
        let text = report.render();
        assert!(
            text.starts_with(
                "STATE: FIX_NEEDED\nOK   binary: fine\nFIX  allow rule: missing\n     -> add it\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn missing_and_invalid_settings() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("none.json");
        assert!(load_settings(&missing).unwrap().is_none());
        let bad = dir.path().join("bad.json");
        fs::write(&bad, "{nope").unwrap();
        assert!(load_settings(&bad).is_err());
        let empty = dir.path().join("empty.json");
        fs::write(&empty, "").unwrap();
        assert!(load_settings(&empty).unwrap().unwrap().is_object());
    }
}
