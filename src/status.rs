//! One pull request's state, the same shape for every forge, and the verdict
//! drawn from it.

use crate::forge::Forge;
use crate::model::{Check, CheckState};
use serde::Serialize;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ci {
    Green,
    Failed,
    Pending,
    None,
    Unknown,
}

/// Is `name` one of the optional checks? `*` matches any run of characters;
/// the comparison ignores case.
pub fn is_optional(name: &str, optional: &[String]) -> bool {
    let name = name.to_ascii_lowercase();
    optional.iter().any(|pattern| {
        let pattern = pattern.trim().to_ascii_lowercase();
        !pattern.is_empty() && crate::config::glob_match(&pattern, &name)
    })
}

/// Checks folded into one CI state, with the names behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiSummary {
    pub ci: Ci,
    pub failed: Vec<String>,
    pub pending: Vec<String>,
    /// Waiting for a person; never counted.
    pub manual: Vec<String>,
    /// Matched an optional pattern; never counted, whatever their state.
    pub optional: Vec<String>,
}

/// Fold checks into one CI state. A cancelled check counts as failed, a
/// skipped one as passed; a manual or optional one does not count at all.
/// Nothing left to count (every check manual or optional) is `None`.
pub fn ci_from_checks(checks: &[Check], optional: &[String]) -> CiSummary {
    let mut summary = CiSummary {
        ci: Ci::None,
        failed: Vec::new(),
        pending: Vec::new(),
        manual: Vec::new(),
        optional: Vec::new(),
    };
    let mut counted = 0;
    for check in checks {
        let name = check.name.clone();
        if is_optional(&check.name, optional) {
            summary.optional.push(name);
            continue;
        }
        match check.state {
            CheckState::Failure | CheckState::Cancelled => summary.failed.push(name),
            CheckState::Pending => summary.pending.push(name),
            CheckState::Manual => {
                summary.manual.push(name);
                continue;
            }
            CheckState::Success | CheckState::Skipped => {}
        }
        counted += 1;
    }
    summary.ci = if !summary.failed.is_empty() {
        Ci::Failed
    } else if !summary.pending.is_empty() {
        Ci::Pending
    } else if counted > 0 {
        Ci::Green
    } else {
        Ci::None
    };
    summary
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    Approved,
    ChangesRequested,
    /// Branch protection wants an approval that is not there yet.
    Required,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mergeable {
    Yes,
    Conflicting,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Merged,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    Ready,
    CiFailed,
    CiPending,
    Conflict,
    ReviewOpen,
    NotMergeable,
    Merged,
    Closed,
}

impl Verdict {
    /// The process exit code `ship pr merge` ends with when it stops here.
    pub fn exit_code(self) -> i32 {
        match self {
            Verdict::Ready | Verdict::Merged => 0,
            Verdict::Conflict => 3,
            Verdict::CiFailed
            | Verdict::CiPending
            | Verdict::ReviewOpen
            | Verdict::NotMergeable
            | Verdict::Closed => 4,
        }
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Verdict::Ready => "READY",
            Verdict::CiFailed => "CI_FAILED",
            Verdict::CiPending => "CI_PENDING",
            Verdict::Conflict => "CONFLICT",
            Verdict::ReviewOpen => "REVIEW_OPEN",
            Verdict::NotMergeable => "NOT_MERGEABLE",
            Verdict::Merged => "MERGED",
            Verdict::Closed => "CLOSED",
        };
        f.write_str(s)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PrStatus {
    pub forge: Forge,
    pub url: String,
    pub number: u64,
    pub title: String,
    pub state: PrState,
    pub draft: bool,
    pub head_branch: String,
    pub base_branch: String,
    pub head_sha: String,
    pub ci: Ci,
    pub ci_failed: Vec<String>,
    pub ci_pending: Vec<String>,
    /// Checks waiting for a person; they never hold the verdict.
    pub ci_manual: Vec<String>,
    /// Checks matching `[ci].optional` / `--optional-check`; never counted.
    pub ci_optional: Vec<String>,
    pub review: Review,
    pub mergeable: Mergeable,
    /// The forge's own word for it (GitHub `mergeStateStatus`), when it has one.
    pub merge_state: Option<String>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
}

impl PrStatus {
    /// Fill the CI fields from a fold.
    pub fn set_ci(&mut self, summary: CiSummary) {
        self.ci = summary.ci;
        self.ci_failed = summary.failed;
        self.ci_pending = summary.pending;
        self.ci_manual = summary.manual;
        self.ci_optional = summary.optional;
    }

    /// Draw the verdict from the fields above. Called once by every forge
    /// backend after filling them in.
    pub fn assess(&mut self) {
        let mut reasons = Vec::new();
        let verdict = match self.state {
            PrState::Merged => Verdict::Merged,
            PrState::Closed => Verdict::Closed,
            PrState::Open => {
                if self.draft {
                    reasons.push("the PR is a draft".to_string());
                    Verdict::NotMergeable
                } else if self.mergeable == Mergeable::Conflicting {
                    reasons.push("the head conflicts with the base branch".to_string());
                    Verdict::Conflict
                } else if self.ci == Ci::Failed {
                    reasons.push(format!("failing checks: {}", self.ci_failed.join(", ")));
                    Verdict::CiFailed
                } else if self.ci == Ci::Pending {
                    reasons.push(format!(
                        "checks still running: {}",
                        self.ci_pending.join(", ")
                    ));
                    Verdict::CiPending
                } else if self.review == Review::ChangesRequested {
                    reasons.push("a review requests changes".to_string());
                    Verdict::ReviewOpen
                } else if self.review == Review::Required {
                    reasons
                        .push("branch protection requires an approval that is missing".to_string());
                    Verdict::NotMergeable
                } else if matches!(self.merge_state.as_deref(), Some("BLOCKED")) {
                    reasons.push("branch protection blocks the merge".to_string());
                    Verdict::NotMergeable
                } else {
                    if self.ci == Ci::Unknown {
                        reasons.push(
                            "CI state unknown on this forge — the forge's own merge checks decide"
                                .to_string(),
                        );
                    }
                    if self.mergeable == Mergeable::Unknown {
                        reasons.push("mergeability not reported yet".to_string());
                    }
                    Verdict::Ready
                }
            }
        };
        if self.state == PrState::Open {
            if !self.ci_manual.is_empty() {
                reasons.push(format!(
                    "manual steps wait for a person and are not counted: {}",
                    self.ci_manual.join(", ")
                ));
            }
            if !self.ci_optional.is_empty() {
                reasons.push(format!(
                    "optional checks are not counted: {}",
                    self.ci_optional.join(", ")
                ));
            }
            if self.ci == Ci::None && (!self.ci_manual.is_empty() || !self.ci_optional.is_empty()) {
                reasons.push("no counted check: every check is manual or optional".to_string());
            }
        }
        self.verdict = verdict;
        self.reasons = reasons;
    }

    /// The `KEY: value` block agents read.
    pub fn render(&self) -> String {
        let ci = match self.ci {
            Ci::Green if !self.ci_manual.is_empty() => {
                format!("green (manual, not started: {})", self.ci_manual.join(", "))
            }
            Ci::Green => "green".to_string(),
            Ci::Failed => format!("failed ({})", self.ci_failed.join(", ")),
            Ci::Pending => format!("pending ({})", self.ci_pending.join(", ")),
            Ci::None => "none".to_string(),
            Ci::Unknown => "unknown".to_string(),
        };
        let review = match self.review {
            Review::Approved => "approved",
            Review::ChangesRequested => "changes requested",
            Review::Required => "approval required",
            Review::None => "none",
        };
        let mergeable = match self.mergeable {
            Mergeable::Yes => "yes".to_string(),
            Mergeable::Conflicting => "conflicting".to_string(),
            Mergeable::Unknown => "unknown".to_string(),
        };
        let mergeable = match &self.merge_state {
            Some(state) => format!("{mergeable} ({state})"),
            None => mergeable,
        };
        let state = match self.state {
            PrState::Open => "open",
            PrState::Merged => "merged",
            PrState::Closed => "closed",
        };
        let mut out = format!(
            "STATE: {}\nPR: {}\nForge: {}\nTitle: {}\nStatus: {}    Draft: {}\nHead: {} ({})    Base: {}\nCI: {}\nReview: {}\nMergeable: {}\n",
            self.verdict,
            self.url,
            self.forge,
            self.title,
            state,
            if self.draft { "yes" } else { "no" },
            self.head_sha,
            self.head_branch,
            self.base_branch,
            ci,
            review,
            mergeable,
        );
        for reason in &self.reasons {
            out.push_str(&format!("Note: {reason}\n"));
        }
        out
    }
}

#[cfg(test)]
pub(crate) fn sample() -> PrStatus {
    PrStatus {
        forge: Forge::GitHub,
        url: "https://github.com/o/r/pull/1".into(),
        number: 1,
        title: "t".into(),
        state: PrState::Open,
        draft: false,
        head_branch: "feature".into(),
        base_branch: "main".into(),
        head_sha: "0123456789abcdef".into(),
        ci: Ci::Green,
        ci_failed: vec![],
        ci_pending: vec![],
        ci_manual: vec![],
        ci_optional: vec![],
        review: Review::Approved,
        mergeable: Mergeable::Yes,
        merge_state: Some("CLEAN".into()),
        verdict: Verdict::Ready,
        reasons: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_when_everything_is_fine() {
        let mut s = sample();
        s.assess();
        assert_eq!(s.verdict, Verdict::Ready);
        assert!(s.reasons.is_empty());
        assert!(s.render().starts_with("STATE: READY\n"));
    }

    #[test]
    fn precedence_of_blockers() {
        let mut s = sample();
        s.ci = Ci::Failed;
        s.ci_failed = vec!["build".into()];
        s.review = Review::ChangesRequested;
        s.assess();
        assert_eq!(s.verdict, Verdict::CiFailed);

        s.mergeable = Mergeable::Conflicting;
        s.assess();
        assert_eq!(s.verdict, Verdict::Conflict);
        assert_eq!(s.verdict.exit_code(), 3);

        s.draft = true;
        s.assess();
        assert_eq!(s.verdict, Verdict::NotMergeable);

        s.state = PrState::Merged;
        s.assess();
        assert_eq!(s.verdict, Verdict::Merged);
    }

    fn check(name: &str, state: CheckState) -> Check {
        Check {
            name: name.into(),
            state,
            url: None,
            run_id: None,
        }
    }

    #[test]
    fn checks_fold_into_ci() {
        assert_eq!(ci_from_checks(&[], &[]).ci, Ci::None);
        let green = [
            check("a", CheckState::Success),
            check("b", CheckState::Skipped),
        ];
        assert_eq!(ci_from_checks(&green, &[]).ci, Ci::Green);
        let mixed = [
            check("a", CheckState::Pending),
            check("b", CheckState::Cancelled),
        ];
        let s = ci_from_checks(&mixed, &[]);
        assert_eq!(
            (s.ci, s.failed, s.pending),
            (Ci::Failed, vec!["b".to_string()], vec!["a".to_string()])
        );
    }

    #[test]
    fn manual_checks_never_pend() {
        let checks = [
            check("build", CheckState::Success),
            check("deploy-prod", CheckState::Manual),
        ];
        let s = ci_from_checks(&checks, &[]);
        assert_eq!(s.ci, Ci::Green);
        assert_eq!(s.manual, vec!["deploy-prod"]);
        let mut st = sample();
        st.set_ci(s);
        st.assess();
        assert_eq!(st.verdict, Verdict::Ready);
        let text = st.render();
        assert!(text.contains("CI: green (manual, not started: deploy-prod)\n"));
        assert!(
            text.contains("Note: manual steps wait for a person and are not counted: deploy-prod")
        );
    }

    #[test]
    fn every_check_manual_is_none() {
        let s = ci_from_checks(&[check("deploy", CheckState::Manual)], &[]);
        assert_eq!(s.ci, Ci::None);
        let mut st = sample();
        st.set_ci(s);
        st.assess();
        assert_eq!(st.verdict, Verdict::Ready);
        assert!(st.render().contains("CI: none\n"));
        assert!(st
            .reasons
            .iter()
            .any(|r| r.contains("every check is manual")));
    }

    #[test]
    fn optional_checks_never_count() {
        let checks = [
            check("build", CheckState::Success),
            check("Deploy Preview", CheckState::Pending),
            check("e2e-nightly", CheckState::Failure),
        ];
        let optional = vec!["deploy*".to_string(), "*NIGHTLY".to_string()];
        let s = ci_from_checks(&checks, &optional);
        assert_eq!(s.ci, Ci::Green);
        assert_eq!(s.optional, vec!["Deploy Preview", "e2e-nightly"]);
        assert!(s.pending.is_empty() && s.failed.is_empty());
        let s = ci_from_checks(&checks[1..], &optional);
        assert_eq!(s.ci, Ci::None);
        assert_eq!(ci_from_checks(&checks, &[]).ci, Ci::Failed);
        assert!(!is_optional("build", &["".to_string()]));
    }

    #[test]
    fn review_and_protection() {
        let mut s = sample();
        s.review = Review::Required;
        s.assess();
        assert_eq!(s.verdict, Verdict::NotMergeable);
        s.review = Review::None;
        s.merge_state = Some("BLOCKED".into());
        s.assess();
        assert_eq!(s.verdict, Verdict::NotMergeable);
        s.merge_state = Some("BEHIND".into());
        s.assess();
        assert_eq!(s.verdict, Verdict::Ready);
    }

    #[test]
    fn unknown_ci_is_ready_with_a_note() {
        let mut s = sample();
        s.forge = Forge::Bitbucket;
        s.ci = Ci::Unknown;
        s.mergeable = Mergeable::Unknown;
        s.merge_state = None;
        s.assess();
        assert_eq!(s.verdict, Verdict::Ready);
        assert_eq!(s.reasons.len(), 2);
        assert!(s.render().contains("CI: unknown"));
    }
}
