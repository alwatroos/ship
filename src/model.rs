//! The normalised shapes every forge maps into, and the requests the commands
//! hand to the handlers. Same fields for GitHub and Bitbucket; an absent value
//! is `null`, never a missing key.

use crate::forge::Forge;
use crate::status::PrState;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize)]
pub struct Person {
    pub login: String,
    pub name: Option<String>,
    pub id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PrView {
    pub forge: Forge,
    pub url: String,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub state: PrState,
    pub draft: bool,
    pub author: Person,
    pub head_branch: String,
    pub base_branch: String,
    pub head_sha: String,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PrItem {
    pub url: String,
    pub number: u64,
    pub title: String,
    pub state: PrState,
    pub draft: bool,
    pub head_branch: String,
    pub base_branch: String,
    pub author: Person,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Success,
    Failure,
    Pending,
    Skipped,
    Cancelled,
    /// Waits for a person to start or approve it (a manual pipeline step, a
    /// deployment waiting for approval). Neither pending nor failed.
    Manual,
}

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    pub url: Option<String>,
    pub run_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentKind {
    General,
    Review,
    Inline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Left,
    #[default]
    Right,
}

#[derive(Clone, Debug, Serialize)]
pub struct Comment {
    pub id: String,
    pub thread_id: Option<String>,
    pub kind: CommentKind,
    pub author: Person,
    pub body: String,
    pub created_at: Option<String>,
    pub path: Option<String>,
    pub line: Option<u64>,
    pub side: Option<Side>,
    pub review_state: Option<String>,
    pub resolved: Option<bool>,
    pub in_reply_to: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Thread {
    pub id: String,
    pub path: Option<String>,
    pub line: Option<u64>,
    pub resolved: bool,
    pub comment_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LogExcerpt {
    pub check: String,
    pub run_id: Option<String>,
    pub text: String,
    pub truncated: bool,
    pub total_lines: usize,
}

/// One inline comment of a review, as `--comments-file` holds it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InlineDraft {
    pub path: String,
    pub line: u64,
    #[serde(default)]
    pub side: Side,
    #[serde(default)]
    pub start_line: Option<u64>,
    pub body: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ListState {
    Open,
    Merged,
    Closed,
    All,
}

impl ListState {
    pub fn as_str(self) -> &'static str {
        match self {
            ListState::Open => "open",
            ListState::Merged => "merged",
            ListState::Closed => "closed",
            ListState::All => "all",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ListQuery {
    pub head: Option<String>,
    pub base: Option<String>,
    pub state: ListState,
    pub limit: usize,
}

#[derive(Clone, Debug)]
pub struct NewComment {
    pub body: String,
    pub path: Option<String>,
    pub line: Option<u64>,
    pub side: Side,
    pub start_line: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ReviewRequest {
    pub body: String,
    pub comments: Vec<InlineDraft>,
    pub approve: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkDirection {
    Inward,
    Outward,
}

#[derive(Clone, Debug, Serialize)]
pub struct IssueLink {
    pub link_type: String,
    pub direction: LinkDirection,
    pub key: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    pub key: String,
    pub url: Option<String>,
    pub summary: String,
    pub status: String,
    pub issue_type: String,
    pub assignee: Option<Person>,
    pub reporter: Option<Person>,
    pub description: Option<String>,
    pub parent: Option<String>,
    pub subtasks: Vec<String>,
    pub links: Vec<IssueLink>,
    pub comments: Vec<Comment>,
    /// What twg returned, untouched.
    pub raw: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct IssueItem {
    pub key: String,
    pub url: Option<String>,
    pub summary: String,
    pub status: String,
    pub issue_type: String,
    pub assignee: Option<Person>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub to: Option<String>,
}

#[derive(Clone, Debug)]
pub struct NewIssue {
    pub project: String,
    pub issue_type: String,
    pub summary: String,
    pub description: Option<String>,
    pub parent: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct IssueEdit {
    pub summary: Option<String>,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Page {
    pub id: String,
    pub title: String,
    pub space: Option<String>,
    pub version: Option<u64>,
    pub url: Option<String>,
    pub parent_id: Option<String>,
    pub body: Option<String>,
    pub body_format: Option<String>,
    /// What twg returned, untouched.
    pub raw: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct PageItem {
    pub id: String,
    pub title: String,
    pub space: Option<String>,
    pub url: Option<String>,
    pub kind: String,
}

#[derive(Clone, Debug)]
pub struct NewPage {
    pub space: String,
    pub title: String,
    pub body_file: PathBuf,
    pub format: String,
    pub parent: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PageEdit {
    pub title: String,
    pub body_file: PathBuf,
    pub format: String,
    pub version: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn absent_values_are_null_and_enums_snake_case() {
        let check = Check {
            name: "build".into(),
            state: CheckState::Cancelled,
            url: None,
            run_id: None,
        };
        assert_eq!(
            serde_json::to_value(&check).unwrap(),
            json!({"name": "build", "state": "cancelled", "url": null, "run_id": null})
        );
        let person = Person {
            login: "a".into(),
            name: None,
            id: None,
        };
        assert_eq!(
            serde_json::to_value(&person).unwrap(),
            json!({"login": "a", "name": null, "id": null})
        );
        assert_eq!(
            serde_json::to_value(CommentKind::Inline).unwrap(),
            json!("inline")
        );
        assert_eq!(
            serde_json::to_value(LinkDirection::Outward).unwrap(),
            json!("outward")
        );
    }

    #[test]
    fn inline_draft_defaults_to_the_right_side() {
        let drafts: Vec<InlineDraft> =
            serde_json::from_str(r#"[{"path": "a.rs", "line": 3, "body": "nit"}]"#).unwrap();
        assert_eq!(drafts[0].side, Side::Right);
        assert_eq!(drafts[0].start_line, None);
        assert!(serde_json::from_str::<Vec<InlineDraft>>(r#"[{"path": "a.rs"}]"#).is_err());
    }
}
