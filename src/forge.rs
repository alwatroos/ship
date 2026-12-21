//! Which forge a URL or a remote belongs to, and what it points at.
//!
//! The host decides: `github.com` (and any host listed under `[github]` in
//! the config) is GitHub, `bitbucket.org` (and `[bitbucket] hosts`) is
//! Bitbucket. Anything else is refused — this tool never guesses an API.

use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Forge {
    GitHub,
    Bitbucket,
}

impl Forge {
    pub fn as_str(self) -> &'static str {
        match self {
            Forge::GitHub => "github",
            Forge::Bitbucket => "bitbucket",
        }
    }

    /// The CLI that fronts this forge.
    pub fn tool(self) -> &'static str {
        match self {
            Forge::GitHub => "gh",
            Forge::Bitbucket => "twg",
        }
    }
}

impl fmt::Display for Forge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The hosts each forge answers to.
#[derive(Clone, Debug)]
pub struct Hosts {
    pub github: Vec<String>,
    pub bitbucket: Vec<String>,
}

impl Default for Hosts {
    fn default() -> Self {
        Hosts {
            github: vec!["github.com".to_string()],
            bitbucket: vec!["bitbucket.org".to_string()],
        }
    }
}

/// A host that is neither GitHub nor Bitbucket — exit code 5.
#[derive(Debug)]
pub struct UnsupportedHost(pub String);

impl fmt::Display for UnsupportedHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` is neither a GitHub nor a Bitbucket host (add it under [github].hosts or [bitbucket].hosts in the ship config if it is one)",
            self.0
        )
    }
}

impl std::error::Error for UnsupportedHost {}

impl Hosts {
    fn forge_of(&self, host: &str) -> Result<Forge> {
        self.classify(host)
            .ok_or_else(|| anyhow::Error::new(UnsupportedHost(host.to_string())))
    }

    pub fn classify(&self, host: &str) -> Option<Forge> {
        let host = host.to_ascii_lowercase();
        let matches = |known: &str| {
            let known = known.to_ascii_lowercase();
            host == known || host.ends_with(&format!(".{known}"))
        };
        if self.github.iter().any(|h| matches(h)) {
            Some(Forge::GitHub)
        } else if self.bitbucket.iter().any(|h| matches(h)) {
            Some(Forge::Bitbucket)
        } else {
            None
        }
    }
}

/// A repository on a forge. `owner` is the GitHub owner or the Bitbucket
/// workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RepoRef {
    pub forge: Forge,
    pub host: String,
    pub owner: String,
    pub repo: String,
}

impl RepoRef {
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    pub fn pr_url(&self, number: u64) -> String {
        match self.forge {
            Forge::GitHub => format!("https://{}/{}/pull/{}", self.host, self.slug(), number),
            Forge::Bitbucket => format!(
                "https://{}/{}/pull-requests/{}",
                self.host,
                self.slug(),
                number
            ),
        }
    }
}

/// One pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrRef {
    #[serde(flatten)]
    pub repo: RepoRef,
    pub number: u64,
    pub url: String,
}

/// `host`, `path segments` of a URL, with scheme, userinfo, port, query and
/// fragment stripped.
fn split_url(input: &str) -> Result<(String, Vec<String>)> {
    let trimmed = input.trim();
    let rest = match trimmed.find("://") {
        Some(idx) => &trimmed[idx + 3..],
        None => trimmed,
    };
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx + 1..]),
        None => (rest, ""),
    };
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("").to_string();
    if host.is_empty() {
        bail!("`{input}` has no host");
    }
    let segments = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    Ok((host, segments))
}

fn strip_git_suffix(name: &str) -> String {
    name.strip_suffix(".git").unwrap_or(name).to_string()
}

/// Parse a pull-request link:
/// `https://github.com/<owner>/<repo>/pull/<n>[/…]` or
/// `https://bitbucket.org/<workspace>/<repo>/pull-requests/<n>[/…]`.
pub fn parse_pr_url(input: &str, hosts: &Hosts) -> Result<PrRef> {
    let (host, segments) = split_url(input)?;
    let forge = hosts.forge_of(&host)?;
    let marker = match forge {
        Forge::GitHub => "pull",
        Forge::Bitbucket => "pull-requests",
    };
    if segments.len() < 4 || segments[2] != marker {
        bail!(
            "`{input}` is not a {forge} pull-request link (expected …/<owner>/<repo>/{marker}/<number>)"
        );
    }
    let number: u64 = segments[3]
        .parse()
        .with_context(|| format!("`{}` is not a pull-request number", segments[3]))?;
    let repo = RepoRef {
        forge,
        host,
        owner: segments[0].clone(),
        repo: strip_git_suffix(&segments[1]),
    };
    let url = repo.pr_url(number);
    Ok(PrRef { repo, number, url })
}

/// Parse a git remote URL in any of the usual spellings:
/// `git@github.com:owner/repo.git`, `ssh://git@github.com/owner/repo.git`,
/// `https://user@bitbucket.org/workspace/repo.git`.
pub fn parse_remote_url(input: &str, hosts: &Hosts) -> Result<RepoRef> {
    let trimmed = input.trim();
    if trimmed.starts_with('/') || trimmed.starts_with('.') || trimmed.starts_with("file:") {
        // A local path: a repository, but on no forge at all.
        return Err(anyhow::Error::new(UnsupportedHost(trimmed.to_string()))
            .context(format!("remote `{input}` is on an unsupported forge")));
    }
    let (host, segments) = if !trimmed.contains("://") {
        // scp-like: [user@]host:path
        let (authority, path) = trimmed
            .split_once(':')
            .with_context(|| format!("`{input}` is not a git remote URL"))?;
        let host = authority.rsplit('@').next().unwrap_or("").to_string();
        let segments: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        (host, segments)
    } else {
        split_url(trimmed)?
    };
    let forge = hosts
        .forge_of(&host)
        .with_context(|| format!("remote `{input}` is on an unsupported forge"))?;
    if segments.len() < 2 {
        bail!("remote `{input}` has no <owner>/<repo> path");
    }
    Ok(RepoRef {
        forge,
        host,
        owner: segments[0].clone(),
        repo: strip_git_suffix(&segments[1]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts() -> Hosts {
        Hosts::default()
    }

    #[test]
    fn github_pr_url() {
        let pr = parse_pr_url(
            "https://github.com/acme/widgets/pull/42/files?x=1",
            &hosts(),
        )
        .unwrap();
        assert_eq!(pr.repo.forge, Forge::GitHub);
        assert_eq!(pr.repo.owner, "acme");
        assert_eq!(pr.repo.repo, "widgets");
        assert_eq!(pr.number, 42);
        assert_eq!(pr.url, "https://github.com/acme/widgets/pull/42");
    }

    #[test]
    fn bitbucket_pr_url() {
        let pr = parse_pr_url("bitbucket.org/team/app/pull-requests/7/overview", &hosts()).unwrap();
        assert_eq!(pr.repo.forge, Forge::Bitbucket);
        assert_eq!(pr.repo.owner, "team");
        assert_eq!(pr.repo.repo, "app");
        assert_eq!(pr.number, 7);
        assert_eq!(pr.url, "https://bitbucket.org/team/app/pull-requests/7");
    }

    #[test]
    fn unknown_host_is_refused() {
        let err = parse_pr_url("https://gitlab.com/a/b/-/merge_requests/1", &hosts()).unwrap_err();
        assert!(err.to_string().contains("neither"), "{err}");
    }

    #[test]
    fn wrong_path_shape_is_refused() {
        assert!(parse_pr_url("https://github.com/acme/widgets/issues/42", &hosts()).is_err());
        assert!(parse_pr_url("https://github.com/acme/widgets/pull/abc", &hosts()).is_err());
    }

    #[test]
    fn extra_hosts_from_config() {
        let hosts = Hosts {
            github: vec!["github.com".into(), "ghe.example.com".into()],
            bitbucket: vec!["bitbucket.org".into()],
        };
        let pr = parse_pr_url("https://ghe.example.com/o/r/pull/3", &hosts).unwrap();
        assert_eq!(pr.repo.forge, Forge::GitHub);
        assert_eq!(pr.repo.host, "ghe.example.com");
        assert_eq!(hosts.classify("API.GITHUB.COM"), Some(Forge::GitHub));
        assert_eq!(hosts.classify("notgithub.com"), None);
    }

    #[test]
    fn remote_spellings() {
        for (url, forge, owner, repo) in [
            (
                "git@github.com:acme/widgets.git",
                Forge::GitHub,
                "acme",
                "widgets",
            ),
            (
                "ssh://git@github.com/acme/widgets.git",
                Forge::GitHub,
                "acme",
                "widgets",
            ),
            (
                "https://github.com/acme/widgets",
                Forge::GitHub,
                "acme",
                "widgets",
            ),
            (
                "git@bitbucket.org:team/app.git",
                Forge::Bitbucket,
                "team",
                "app",
            ),
            (
                "https://jo@bitbucket.org/team/app.git",
                Forge::Bitbucket,
                "team",
                "app",
            ),
            (
                "ssh://git@bitbucket.org:7999/team/app.git",
                Forge::Bitbucket,
                "team",
                "app",
            ),
        ] {
            let r = parse_remote_url(url, &hosts()).unwrap_or_else(|e| panic!("{url}: {e}"));
            assert_eq!(
                (r.forge, r.owner.as_str(), r.repo.as_str()),
                (forge, owner, repo),
                "{url}"
            );
        }
    }

    #[test]
    fn local_remote_is_refused() {
        assert!(parse_remote_url("/srv/git/repo.git", &hosts()).is_err());
        assert!(parse_remote_url("file:///srv/git/repo.git", &hosts()).is_err());
    }
}
