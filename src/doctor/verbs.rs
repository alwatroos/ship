//! Per-verb permission rows of `ship doctor`: which Claude Code rule decides
//! whether each delivery verb runs, prompts or is refused.

use crate::config::glob_match;

/// A permission rule read from a settings file.
pub struct Rule {
    /// `allow`, `deny` or `ask`.
    pub list: &'static str,
    /// The rule text, e.g. `Bash(ship:*)`.
    pub rule: String,
    /// Where it was read: `<path> (<scope>)`.
    pub origin: String,
}

/// The verbs that agents run unattended and a rule may single out.
const VERBS: &[&str] = &["commit", "push", "sync", "rebase", "pr create", "pr merge"];

/// What to do about a refusal that comes without an `error:` line from ship.
pub const HARNESS_NOTE: &str = "a refusal like \"Permission to use Bash with command ship … has been denied\" with no error: line from ship is a harness denial (ship never ran): report it verbatim, do not retry or rewrite the command; hooks, --allowedTools or an unattended profile can deny even with these rules; deny globs match inside quoted -m text, so keep words like git config, rm -rf, --remote, pr … merge/close out of messages";

/// Every allow, deny and ask rule of `settings`, tagged with where it was read.
pub fn collect_rules(settings: &serde_json::Value, origin: &str) -> Vec<Rule> {
    ["allow", "deny", "ask"]
        .into_iter()
        .flat_map(|list| {
            super::rules(settings, list)
                .into_iter()
                .map(move |rule| Rule {
                    list,
                    rule,
                    origin: origin.to_string(),
                })
        })
        .collect()
}

/// Whether a `Bash(...)` permission rule covers `command`.
///
/// `Bash` and `Bash(*)` cover everything; `Bash(P:*)` and `Bash(P *)` cover
/// `P` and `P` followed by a space; any other pattern is a glob.
pub fn rule_matches(rule: &str, command: &str) -> bool {
    let rule = rule.trim();
    if rule == "Bash" {
        return true;
    }
    let Some(pattern) = rule.strip_prefix("Bash(").and_then(|r| r.strip_suffix(')')) else {
        return false;
    };
    match prefix_of(pattern) {
        Some(p) => command == p || command.starts_with(&format!("{p} ")),
        None => glob_match(pattern, command),
    }
}

/// The literal prefix of a `P:*` or `P *` pattern, `None` for any other pattern.
fn prefix_of(pattern: &str) -> Option<&str> {
    pattern
        .strip_suffix(":*")
        .or_else(|| pattern.strip_suffix(" *"))
        .filter(|p| !p.contains('*'))
}

/// One informational row per verb: `("verb ship <verb>", detail)`.
pub fn verb_rows(rules: &[Rule]) -> Vec<(String, String)> {
    VERBS
        .iter()
        .map(|verb| {
            let command = format!("ship {verb}");
            (format!("verb {command}"), verb_detail(rules, &command))
        })
        .collect()
}

/// The deciding rule for `command`, deny before ask before allow.
fn verb_detail(rules: &[Rule], command: &str) -> String {
    for (list, phrase) in [
        ("deny", "denied by"),
        ("ask", "asks by"),
        ("allow", "allowed by"),
    ] {
        let hit = rules
            .iter()
            .find(|r| r.list == list && rule_matches(&r.rule, command));
        if let Some(r) = hit {
            return format!("{phrase} `{}` in {}", r.rule, r.origin);
        }
    }
    "not covered by an allow rule (prompts, or goes to the auto mode classifier)".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_match_the_way_claude_code_reads_them() {
        let cases = [
            ("Bash(ship:*)", "ship commit", true),
            ("Bash(ship:*)", "ship", true),
            ("Bash(ship:*)", "shipping", false),
            ("Bash(ship pr merge *)", "ship pr merge", true),
            ("Bash(ship pr merge *)", "ship pr create", false),
            ("Bash(*merge*)", "ship pr merge", true),
            ("Bash(*merge*)", "ship push", false),
            ("Bash(git:*)", "ship push", false),
            ("Bash", "ship push", true),
            ("Bash(*)", "ship push", true),
            ("Read(x)", "ship push", false),
        ];
        for (rule, command, want) in cases {
            assert_eq!(rule_matches(rule, command), want, "{rule} vs {command}");
        }
    }

    fn rule(list: &'static str, text: &str) -> Rule {
        Rule {
            list,
            rule: text.into(),
            origin: "f (user)".into(),
        }
    }

    #[test]
    fn deny_beats_ask_beats_allow() {
        let rules = [
            rule("allow", "Bash(ship:*)"),
            rule("ask", "Bash(ship push:*)"),
            rule("deny", "Bash(*merge*)"),
        ];
        let rows = verb_rows(&rules);
        let detail = |name: &str| rows.iter().find(|r| r.0 == name).unwrap().1.clone();
        assert_eq!(
            detail("verb ship pr merge"),
            "denied by `Bash(*merge*)` in f (user)"
        );
        assert_eq!(
            detail("verb ship push"),
            "asks by `Bash(ship push:*)` in f (user)"
        );
        assert_eq!(
            detail("verb ship commit"),
            "allowed by `Bash(ship:*)` in f (user)"
        );
        assert!(verb_rows(&[])[0].1.starts_with("not covered"));
    }
}
