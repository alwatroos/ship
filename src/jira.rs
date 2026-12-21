//! Jira work items through `twg jira workitem …`, on the `[jira]` templates
//! of the config. Every read goes through `twg::run_json`, every write is
//! `.mutating()` (printed, not run, under `--dry-run`). Reads before writes
//! make `transition` and `link` idempotent.

use crate::config::{expand, require, Config};
use crate::model::{
    Comment, CommentKind, Issue, IssueEdit, IssueItem, IssueLink, LinkDirection, NewIssue, Person,
    Transition,
};
use crate::output::{fail, hinted, Kind, Outcome};
use crate::twg;
use anyhow::Result;
use regex::Regex;
use serde_json::{json, Value};

/// The issue key in a bare key or a browse / board URL.
pub fn parse_key(input: &str) -> Result<String> {
    let re = Regex::new(r"[A-Z][A-Z0-9]+-\d+").expect("static regex");
    match re.find(input.trim()) {
        Some(m) => Ok(m.as_str().to_string()),
        None => Err(hinted(
            fail(
                Kind::InvalidInput,
                format!("`{input}` is not a Jira issue key or link"),
            ),
            "pass a key such as `APP-123` or a `…/browse/APP-123` URL",
        )),
    }
}

/// Atlassian Document Format (or a plain string) as text.
pub fn adf_text(value: &Value) -> String {
    fn walk(node: &Value, out: &mut String) {
        match node {
            Value::String(s) => out.push_str(s),
            Value::Array(items) => items.iter().for_each(|n| walk(n, out)),
            Value::Object(map) => {
                let kind = map.get("type").and_then(Value::as_str).unwrap_or("");
                match kind {
                    "text" => out.push_str(map.get("text").and_then(Value::as_str).unwrap_or("")),
                    "hardBreak" => out.push('\n'),
                    "mention" | "emoji" => {
                        let attrs = map.get("attrs");
                        let text = attrs
                            .and_then(|a| a.get("text").or(a.get("shortName")))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        out.push_str(text);
                    }
                    "inlineCard" => {
                        out.push_str(
                            map.get("attrs")
                                .and_then(|a| a.get("url"))
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                        );
                    }
                    _ => {
                        let before = out.len();
                        if kind == "listItem" {
                            out.push_str("- ");
                        }
                        if let Some(content) = map.get("content") {
                            walk(content, out);
                        }
                        let block = matches!(
                            kind,
                            "paragraph"
                                | "heading"
                                | "codeBlock"
                                | "listItem"
                                | "tableRow"
                                | "blockquote"
                                | "rule"
                        );
                        if block && out.len() > before && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        if matches!(kind, "tableCell" | "tableHeader") && out.len() > before {
                            out.push_str(" | ");
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = String::new();
    walk(value, &mut out);
    out.trim().to_string()
}

fn s(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

fn name_of(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(t)) if !t.is_empty() => Some(t.clone()),
        Some(obj) => s(obj, "name").or_else(|| s(obj, "displayName")),
        None => None,
    }
}

fn person(v: Option<&Value>) -> Option<Person> {
    let v = v?.as_object()?;
    let v = Value::Object(v.clone());
    let name = s(&v, "displayName").or_else(|| s(&v, "name"));
    let id = s(&v, "accountId").or_else(|| s(&v, "id"));
    let login = s(&v, "emailAddress")
        .or_else(|| name.clone())
        .or_else(|| id.clone())?;
    Some(Person { login, name, id })
}

fn comment_from(v: &Value) -> Comment {
    Comment {
        id: s(v, "id").unwrap_or_default(),
        thread_id: None,
        kind: CommentKind::General,
        author: person(v.get("author")).unwrap_or(Person {
            login: "unknown".into(),
            name: None,
            id: None,
        }),
        body: v.get("body").map(adf_text).unwrap_or_default(),
        created_at: s(v, "created"),
        path: None,
        line: None,
        side: None,
        review_state: None,
        resolved: None,
        in_reply_to: None,
    }
}

fn links_of(list: Option<&Value>) -> Vec<IssueLink> {
    let mut out = Vec::new();
    for link in list.and_then(Value::as_array).into_iter().flatten() {
        let kind = link
            .get("type")
            .and_then(|t| t.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        for (field, direction) in [
            ("outwardIssue", LinkDirection::Outward),
            ("inwardIssue", LinkDirection::Inward),
        ] {
            if let Some(key) = link.get(field).and_then(|i| s(i, "key")) {
                out.push(IssueLink {
                    link_type: kind.clone(),
                    direction,
                    key,
                });
            }
        }
    }
    out
}

/// One issue from `jira workitem get` (an array of one, or the object).
pub fn issue_from(data: &Value) -> Result<Issue> {
    let issue = match data {
        Value::Array(list) => list.first().cloned().unwrap_or(Value::Null),
        other => other.clone(),
    };
    let Some(key) = s(&issue, "key") else {
        return Err(hinted(
            fail(Kind::NotFound, "twg returned no Jira issue"),
            "check the key with `ship jira query --jql \"key = APP-1\"`",
        ));
    };
    let fields = issue.get("fields").unwrap_or(&issue);
    let pick = |name: &str| issue.get(name).or_else(|| fields.get(name));
    Ok(Issue {
        key,
        url: s(&issue, "url"),
        summary: pick("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        status: name_of(pick("status")).unwrap_or_default(),
        issue_type: name_of(pick("issuetype").or_else(|| pick("issueType"))).unwrap_or_default(),
        assignee: person(pick("assignee")),
        reporter: person(pick("reporter")),
        description: pick("description").map(adf_text).filter(|t| !t.is_empty()),
        parent: pick("parent").and_then(|p| match p {
            Value::String(k) => Some(k.clone()),
            obj => s(obj, "key"),
        }),
        subtasks: pick("subtasks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| s(t, "key"))
            .collect(),
        links: links_of(pick("issuelinks")),
        comments: issue
            .get("comments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(comment_from)
            .collect(),
        raw: issue.clone(),
    })
}

fn item_from(v: &Value) -> Option<IssueItem> {
    let fields = v.get("fields").unwrap_or(v);
    let pick = |name: &str| v.get(name).or_else(|| fields.get(name));
    Some(IssueItem {
        key: s(v, "key")?,
        url: s(v, "url"),
        summary: pick("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        status: name_of(pick("status")).unwrap_or_default(),
        issue_type: name_of(pick("issuetype").or_else(|| pick("issueType"))).unwrap_or_default(),
        assignee: person(pick("assignee")),
    })
}

fn transitions_from(data: &Value) -> Vec<Transition> {
    let list = match data {
        Value::Array(l) => Some(l),
        other => other.get("transitions").and_then(Value::as_array),
    };
    list.into_iter()
        .flatten()
        .filter_map(|t| {
            Some(Transition {
                id: match t.get("id")? {
                    Value::String(i) => i.clone(),
                    other => other.to_string(),
                },
                name: s(t, "name")?,
                to: s(t, "toName").or_else(|| name_of(t.get("to"))),
            })
        })
        .collect()
}

fn read_issue(cfg: &Config, key: &str, comments: bool) -> Result<Issue> {
    let mut argv = expand(require(&cfg.jira.get, "jira.get")?, &[("key", key)])?;
    if comments {
        argv.extend(cfg.jira.comments_args.clone());
    }
    issue_from(&twg::run_json(argv, "read the Jira issue")?)
}

fn who(p: &Option<Person>) -> String {
    p.as_ref()
        .map(|p| p.name.clone().unwrap_or_else(|| p.login.clone()))
        .unwrap_or_else(|| "unassigned".into())
}

pub fn get(cfg: &Config, key: &str, comments: bool) -> Result<Outcome> {
    let key = parse_key(key)?;
    let issue = read_issue(cfg, &key, comments)?;
    let mut text = format!(
        "Key: {}\nSummary: {}\nStatus: {}\nType: {}\nAssignee: {}\nReporter: {}\n",
        issue.key,
        issue.summary,
        issue.status,
        issue.issue_type,
        who(&issue.assignee),
        who(&issue.reporter)
    );
    if let Some(url) = &issue.url {
        text.push_str(&format!("URL: {url}\n"));
    }
    if let Some(parent) = &issue.parent {
        text.push_str(&format!("Parent: {parent}\n"));
    }
    if !issue.subtasks.is_empty() {
        text.push_str(&format!("Subtasks: {}\n", issue.subtasks.join(", ")));
    }
    if !issue.links.is_empty() {
        text.push_str("Links:\n");
        for l in &issue.links {
            let arrow = match l.direction {
                LinkDirection::Outward => "->",
                LinkDirection::Inward => "<-",
            };
            text.push_str(&format!("  - {} {arrow} {}\n", l.link_type, l.key));
        }
    }
    if let Some(d) = &issue.description {
        text.push_str(&format!("Description:\n{d}\n"));
    }
    if comments {
        text.push_str(&format!("Comments: {}\n", issue.comments.len()));
        for c in &issue.comments {
            text.push_str(&format!(
                "  - {} ({}): {}\n",
                c.author
                    .name
                    .clone()
                    .unwrap_or_else(|| c.author.login.clone()),
                c.created_at.clone().unwrap_or_default(),
                c.body.replace('\n', " ")
            ));
        }
    }
    let payload = serde_json::to_value(&issue)?;
    Ok(Outcome::new("ship/jira.get@1", "OK", payload, text))
}

pub fn query(cfg: &Config, jql: &str, limit: usize) -> Result<Outcome> {
    let mut argv = expand(require(&cfg.jira.query, "jira.query")?, &[("jql", jql)])?;
    argv.extend(expand(
        &cfg.jira.query_limit_args,
        &[("limit", &limit.to_string())],
    )?);
    let data = twg::run_json(argv, "search Jira")?;
    let (list, truncated) = twg::items(&data);
    let issues: Vec<IssueItem> = list.iter().filter_map(item_from).collect();
    let verdict = if issues.is_empty() { "EMPTY" } else { "OK" };
    let mut text = format!("Count: {}\nTruncated: {truncated}\n", issues.len());
    for i in &issues {
        text.push_str(&format!(
            "  - {} [{}] {} ({})\n",
            i.key,
            i.status,
            i.summary,
            who(&i.assignee)
        ));
    }
    Ok(Outcome::new(
        "ship/jira.query@1",
        verdict,
        json!({"issues": issues, "truncated": truncated}),
        text,
    ))
}

fn read_transitions(cfg: &Config, key: &str) -> Result<Vec<Transition>> {
    let argv = expand(
        require(&cfg.jira.transitions, "jira.transitions")?,
        &[("key", key)],
    )?;
    Ok(transitions_from(&twg::run_json(
        argv,
        "list the Jira transitions",
    )?))
}

pub fn transitions(cfg: &Config, key: &str) -> Result<Outcome> {
    let key = parse_key(key)?;
    let list = read_transitions(cfg, &key)?;
    let mut text = format!("Key: {key}\n");
    for t in &list {
        text.push_str(&format!(
            "  - {} (id {}) -> {}\n",
            t.name,
            t.id,
            t.to.clone().unwrap_or_else(|| t.name.clone())
        ));
    }
    Ok(Outcome::new(
        "ship/jira.transitions@1",
        "OK",
        json!({"key": key, "transitions": list}),
        text,
    ))
}

pub fn transition(cfg: &Config, key: &str, to: &str) -> Result<Outcome> {
    let key = parse_key(key)?;
    let wanted = to.trim().to_lowercase();
    let issue = read_issue(cfg, &key, false)?;
    let from = issue.status.clone();
    if from.to_lowercase() == wanted {
        return Ok(Outcome::new(
            "ship/jira.transition@1",
            "UNCHANGED",
            json!({"key": key, "from": from, "to": from}),
            format!("Key: {key}\nStatus: {from}\n"),
        ));
    }
    let list = read_transitions(cfg, &key)?;
    let found = list
        .iter()
        .find(|t| t.name.to_lowercase() == wanted || t.id == to.trim())
        .or_else(|| {
            list.iter()
                .find(|t| t.to.as_deref().map(str::to_lowercase) == Some(wanted.clone()))
        });
    let Some(found) = found else {
        let names: Vec<String> = list.iter().map(|t| t.name.clone()).collect();
        return Err(hinted(
            fail(
                Kind::InvalidInput,
                format!("`{to}` is not a transition of {key} (now `{from}`)"),
            ),
            format!("pick one of: {}", names.join(", ")),
        ));
    };
    let target = found.to.clone().unwrap_or_else(|| found.name.clone());
    let argv = expand(
        require(&cfg.jira.transition, "jira.transition")?,
        &[("key", &key), ("to", &found.id)],
    )?;
    twg::run_json_mut(argv, "transition the Jira issue")?;
    Ok(Outcome::new(
        "ship/jira.transition@1",
        "TRANSITIONED",
        json!({"key": key, "from": from, "to": target}),
        format!("Key: {key}\nFrom: {from}\nTo: {target}\n"),
    ))
}

pub fn comment(cfg: &Config, key: &str, body: &str) -> Result<Outcome> {
    let key = parse_key(key)?;
    let argv = expand(
        require(&cfg.jira.comment, "jira.comment")?,
        &[("key", &key), ("body", body)],
    )?;
    let data = twg::run_json_mut(argv, "comment on the Jira issue")?;
    let id = data
        .get("id")
        .or_else(|| data.get("commentId"))
        .and_then(|v| match v {
            Value::String(t) => Some(t.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
    Ok(Outcome::new(
        "ship/jira.comment@1",
        "POSTED",
        json!({"key": key, "id": id}),
        format!("Key: {key}\nComment: {}\n", id.clone().unwrap_or_default()),
    ))
}

pub fn create(cfg: &Config, issue: &NewIssue) -> Result<Outcome> {
    let mut argv = expand(
        require(&cfg.jira.create, "jira.create")?,
        &[
            ("project", &issue.project),
            ("type", &issue.issue_type),
            ("summary", &issue.summary),
        ],
    )?;
    if let Some(d) = &issue.description {
        argv.extend(expand(&cfg.jira.description_args, &[("description", d)])?);
    }
    if let Some(p) = &issue.parent {
        argv.extend(expand(
            &cfg.jira.parent_args,
            &[("parent", &parse_key(p)?)],
        )?);
    }
    let data = twg::run_json_mut(argv, "create the Jira issue")?;
    let data = match &data {
        Value::Array(l) => l.first().cloned().unwrap_or(Value::Null),
        other => other.clone(),
    };
    let key = s(&data, "key")
        .or_else(|| data.get("issue").and_then(|i| s(i, "key")))
        .or_else(|| s(&data, "issueKey"));
    let url = s(&data, "url");
    Ok(Outcome::new(
        "ship/jira.create@1",
        "CREATED",
        json!({"key": key, "url": url}),
        format!(
            "Key: {}\nURL: {}\n",
            key.clone().unwrap_or_default(),
            url.clone().unwrap_or_default()
        ),
    ))
}

pub fn edit(cfg: &Config, key: &str, edit: &IssueEdit) -> Result<Outcome> {
    let key = parse_key(key)?;
    let mut argv = expand(require(&cfg.jira.edit, "jira.edit")?, &[("key", &key)])?;
    let mut fields = Vec::new();
    if let Some(summary) = &edit.summary {
        argv.extend(expand(&cfg.jira.summary_args, &[("summary", summary)])?);
        fields.push("summary");
    }
    if let Some(d) = &edit.description {
        argv.extend(expand(&cfg.jira.description_args, &[("description", d)])?);
        fields.push("description");
    }
    twg::run_json_mut(argv, "update the Jira issue")?;
    Ok(Outcome::new(
        "ship/jira.edit@1",
        "UPDATED",
        json!({"key": key, "fields": fields}),
        format!("Key: {key}\nFields: {}\n", fields.join(", ")),
    ))
}

/// True when `from` already has a `link_type` link to `to`.
fn linked(links: &Value, to: &str, link_type: &str) -> bool {
    let list = match links {
        Value::Array(l) => l.clone(),
        other => twg::items(other).0,
    };
    list.iter().any(|l| {
        let kind = l.get("type");
        let named = kind
            .and_then(|t| s(t, "name"))
            .is_some_and(|n| n.eq_ignore_ascii_case(link_type));
        let symmetric = kind.is_some_and(|t| t.get("inward") == t.get("outward"));
        let outward = l.get("outwardIssue").and_then(|i| s(i, "key")).as_deref() == Some(to);
        let inward = l.get("inwardIssue").and_then(|i| s(i, "key")).as_deref() == Some(to);
        named && (outward || (inward && symmetric))
    })
}

pub fn link(cfg: &Config, from: &str, to: &str, link_type: &str) -> Result<Outcome> {
    let (from, to) = (parse_key(from)?, parse_key(to)?);
    let existing = twg::run_json(
        expand(require(&cfg.jira.links, "jira.links")?, &[("key", &from)])?,
        "read the Jira issue links",
    )?;
    let payload = json!({"from": from, "to": to, "type": link_type});
    let text = format!("From: {from}\nTo: {to}\nType: {link_type}\n");
    if linked(&existing, &to, link_type) {
        return Ok(Outcome::new(
            "ship/jira.link@1",
            "ALREADY_LINKED",
            payload,
            text,
        ));
    }
    let argv = expand(
        require(&cfg.jira.link, "jira.link")?,
        &[("key", &from), ("to", &to), ("type", link_type)],
    )?;
    twg::run_json_mut(argv, "link the Jira issues")?;
    Ok(Outcome::new("ship/jira.link@1", "LINKED", payload, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/twg/jira/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn data(name: &str) -> Value {
        twg::unwrap_envelope(fixture(name)).unwrap()
    }

    #[test]
    fn keys_come_from_urls_and_bare_keys() {
        assert!(parse_key("app-1").is_err());
        assert_eq!(parse_key("APP-12").unwrap(), "APP-12");
        assert_eq!(
            parse_key("https://team.atlassian.net/browse/APP-7?x=1").unwrap(),
            "APP-7"
        );
        assert!(parse_key("nothing").is_err());
    }

    #[test]
    fn issue_maps_from_the_live_shape() {
        let issue = issue_from(&data("get.json")).unwrap();
        assert_eq!(issue.key, "APP-1");
        assert_eq!(issue.status, "In Review");
        assert_eq!(issue.issue_type, "Task");
        assert_eq!(issue.parent.as_deref(), Some("APP-1454"));
        assert_eq!(issue.assignee.unwrap().name.as_deref(), Some("Person 1"));
        assert_eq!(issue.links.len(), 1);
        assert_eq!(issue.links[0].key, "APP-1389");
        assert_eq!(issue.links[0].direction, LinkDirection::Outward);
        assert_eq!(issue.comments.len(), 1);
        assert!(issue.comments[0].body.contains("Example text"));
        let d = issue.description.unwrap();
        assert!(d.contains("Example text"));
        assert!(issue.raw.get("issuelinks").is_some());
    }

    #[test]
    fn query_items_map_camel_case_type() {
        let (list, _) = twg::items(&data("query.json"));
        let items: Vec<IssueItem> = list.iter().filter_map(item_from).collect();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].issue_type, "Task");
        assert_eq!(items[0].status, "In Review");
    }

    #[test]
    fn transitions_map() {
        let list = transitions_from(&data("transitions.json"));
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, "11");
        assert_eq!(list[0].to.as_deref(), Some("Backlog"));
    }

    #[test]
    fn existing_link_is_found_by_type_and_target() {
        let links = data("links.json");
        assert!(linked(&links, "APP-1389", "blocks"));
        assert!(!linked(&links, "APP-1389", "Relates"));
        assert!(!linked(&links, "APP-9", "Blocks"));
    }
}
