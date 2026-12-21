//! The size gate shared by the commands that publish a branch: a budget, a base
//! to measure against, and the one way past it (`--over-budget "<reason>"`).

use crate::git::Git;
use crate::output::{fail, Kind};
use crate::size::{self, Verdict};
use anyhow::Result;
use serde_json::{json, Value};

/// The budget flags of a publishing command.
#[derive(clap::Args, Debug, Default)]
pub struct BudgetArgs {
    /// Changed lines allowed against --base; no budget, no gate.
    #[arg(long)]
    pub budget: Option<u64>,
    /// Publish over the budget anyway (last resort), with the reason.
    #[arg(long = "over-budget", value_name = "REASON", requires = "budget")]
    pub over_budget: Option<String>,
}

/// What the gate decided before a publish.
pub enum Gate {
    /// No budget was given.
    Off,
    /// A budget but no declared base: nothing to measure against.
    Skipped,
    /// The branch was measured; `accepted` holds the reason when over budget was let through.
    Checked {
        verdict: Verdict,
        base: String,
        accepted: Option<String>,
    },
}

/// Where a publish is measured: `rev` against `<remote>/<base>`.
pub struct Target<'a> {
    pub remote: &'a str,
    /// The declared base; without one the gate is skipped with a notice on stderr.
    pub base: Option<&'a str>,
    pub rev: &'a str,
}

/// The unambiguous revision of the branch `name`: the local branch, else its
/// remote-tracking ref. A bare name could resolve to a tag of the same name.
pub fn branch_rev(git: &Git, remote: &str, name: &str) -> String {
    match git.has_branch(name) {
        true => format!("refs/heads/{name}"),
        false => format!("refs/remotes/{remote}/{name}"),
    }
}

/// Holds the branch `branch` (local, else `<remote>/<branch>`) to the budget against `base`.
///
/// # Arguments
/// `git` is the repository; `remote` and `branch` name the branch to measure; `base` is the
/// declared base (`None` skips with a notice); `args` carries the budget and the
/// `--over-budget` reason.
///
/// # Returns
/// The gate's decision: `Off`, `Skipped` or `Checked`.
///
/// # Errors
/// As [`check`].
pub fn check_branch(
    git: &Git,
    remote: &str,
    branch: &str,
    base: Option<&str>,
    args: &BudgetArgs,
) -> Result<Gate> {
    let rev = branch_rev(git, remote, branch);
    let target = Target {
        remote,
        base,
        rev: &rev,
    };
    check(git, &target, args)
}

/// Measures the `target` and holds it to the budget.
///
/// # Arguments
/// `target` is what to measure; `args` carries the budget and the `--over-budget` reason.
///
/// # Returns
/// The decision; over budget without `--over-budget` is the error instead.
///
/// # Errors
/// A blank `--over-budget` reason or a base that does not exist (`invalid_input`, exit 2),
/// or a diff over budget (`refused_state`, exit 4).
pub fn check(git: &Git, target: &Target, args: &BudgetArgs) -> Result<Gate> {
    let Some(budget) = args.budget else {
        return Ok(Gate::Off);
    };
    validate(args)?;
    if target.base.is_none() {
        eprintln!("size gate skipped: no base declared");
        return Ok(Gate::Skipped);
    }
    measure(git, target, budget, args)
}

/// Measures the target against its resolved base and admits or refuses it.
fn measure(git: &Git, target: &Target, budget: u64, args: &BudgetArgs) -> Result<Gate> {
    let remote = target.remote;
    let base = size::resolve_base(git, remote, target.base)?;
    let verdict = size::verdict(git, remote, &base, target.rev, budget)?;
    let accepted = admit(&verdict, remote, &base, args)?;
    Ok(Gate::Checked {
        verdict,
        base,
        accepted,
    })
}

/// The gate skipped under `--dry-run` with a notice, when a budget is given: a dry run
/// changes nothing, so there is no result to measure.
///
/// # Arguments
/// `args` carries the budget flags.
///
/// # Returns
/// `Some(Gate::Off)` when the gate is skipped, `None` when it should run.
pub fn dry_run_skip(args: &BudgetArgs) -> Option<Gate> {
    if !(crate::exec::dry_run() && args.budget.is_some()) {
        return None;
    }
    eprintln!("size gate skipped: dry run, nothing changed");
    Some(Gate::Off)
}

/// Refuses a blank `--over-budget` reason; callers run it before they change anything.
///
/// # Arguments
/// `args` carries the budget flags.
///
/// # Returns
/// `Ok(())` when no reason or a non-blank one is given.
///
/// # Errors
/// A blank reason (`invalid_input`, exit 2).
pub fn validate(args: &BudgetArgs) -> Result<()> {
    match args.over_budget.as_deref() {
        Some(r) if r.trim().is_empty() => {
            Err(fail(Kind::InvalidInput, "--over-budget needs a reason"))
        }
        _ => Ok(()),
    }
}

/// The reason an over-budget diff is let through, or the refusal.
fn admit(v: &Verdict, remote: &str, base: &str, args: &BudgetArgs) -> Result<Option<String>> {
    if !v.over {
        return Ok(None);
    }
    let Some(reason) = args.over_budget.as_deref() else {
        let hint = format!(
            "{}, or, as a last resort, pass --over-budget \"<reason>\"",
            size::HINT
        );
        return Err(v.refusal_with(remote, base, &hint));
    };
    eprintln!("OVER BUDGET ACCEPTED: {}/{} ({reason})", v.total, v.budget);
    Ok(Some(reason.to_string()))
}

impl Gate {
    /// The `size` field of a publish payload; null when nothing was measured.
    pub fn size_json(&self) -> Value {
        match self {
            Gate::Checked { verdict, base, .. } => json!({
                "total": verdict.total, "budget": verdict.budget,
                "base": base, "over": verdict.over,
            }),
            _ => Value::Null,
        }
    }

    /// The `over_budget` field of a publish payload: the reason when over and accepted.
    pub fn over_budget_json(&self) -> Value {
        match self {
            Gate::Checked {
                accepted: Some(reason),
                ..
            } => json!(reason),
            _ => Value::Null,
        }
    }

    /// Sets the `size` and `over_budget` fields of a publish payload (a JSON object).
    pub fn annotate(&self, payload: &mut Value) {
        payload["size"] = self.size_json();
        payload["over_budget"] = self.over_budget_json();
    }

    /// The line a pull request body ends with when over budget was accepted.
    pub fn body_line(&self) -> Option<String> {
        match self {
            Gate::Checked {
                verdict,
                accepted: Some(reason),
                ..
            } => Some(format!(
                "Over the diff budget: {} of {} changed lines ({reason})",
                verdict.total, verdict.budget
            )),
            _ => None,
        }
    }

    /// `body` with the budget line appended, unchanged when there is none.
    pub fn append_to(&self, body: &str) -> String {
        match (self.body_line(), body.trim().is_empty()) {
            (Some(line), true) => line,
            (Some(line), false) => format!("{}\n\n{line}", body.trim_end()),
            (None, _) => body.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(total: u64, over: bool, accepted: Option<&str>) -> Gate {
        Gate::Checked {
            verdict: Verdict {
                total,
                budget: 10,
                over,
            },
            base: "main".into(),
            accepted: accepted.map(String::from),
        }
    }

    #[test]
    fn json_and_body_helpers_follow_the_decision() {
        let line = "Over the diff budget: 25 of 10 changed lines (indivisible)";
        let size = json!({ "total": 25, "budget": 10, "base": "main", "over": true });
        let cases = [
            (Gate::Off, Value::Null, Value::Null, None),
            (Gate::Skipped, Value::Null, Value::Null, None),
            (
                checked(5, false, None),
                json!({ "total": 5, "budget": 10, "base": "main", "over": false }),
                Value::Null,
                None,
            ),
            (
                checked(25, true, Some("indivisible")),
                size,
                json!("indivisible"),
                Some(line.to_string()),
            ),
        ];
        for (gate, size, over, body) in cases {
            assert_eq!(gate.size_json(), size);
            assert_eq!(gate.over_budget_json(), over);
            assert_eq!(gate.body_line(), body);
            let mut payload = json!({});
            gate.annotate(&mut payload);
            assert_eq!(payload["size"], size);
            assert_eq!(payload["over_budget"], over);
        }
    }

    #[test]
    fn append_to_puts_the_line_last_or_alone() {
        let gate = checked(25, true, Some("why"));
        let line = "Over the diff budget: 25 of 10 changed lines (why)";
        assert_eq!(gate.append_to("text\n"), format!("text\n\n{line}"));
        assert_eq!(gate.append_to(""), line);
        assert_eq!(Gate::Off.append_to("text\n"), "text\n");
    }
}
