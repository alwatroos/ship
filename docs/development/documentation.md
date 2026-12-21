# Documentation rules

- Write in English, in sentence-case headings, with no emoji.
- Tag fenced code blocks (`sh`, `powershell`, `toml`, `json`).
- Link between files with relative links, and link to a heading anchor only if the heading exists.
- Never put private data in a doc: no real names, paths, hosts or tokens. Use `acme/widgets`,
  `team/app`, `APP-1`, space `ENG` and `team.atlassian.net`.
- Do not state that a release exists unless it does.

## Which doc to update

| Change | Update |
| ------ | ------ |
| a command, flag, default, output field or exit code | [docs/ship.md](../ship.md), which must match `ship --help` and the clap definitions in `src/main.rs`, and [CHANGELOG.md](../../CHANGELOG.md) |
| a config key or environment variable | [docs/configuration.md](../configuration.md) and the template in `src/config.rs` |
| forge behaviour (GitHub, Bitbucket, Jira, Confluence) | [docs/forges.md](../forges.md) |
| a `ship doctor` check or hint | [docs/troubleshooting.md](../troubleshooting.md) and [docs/claude-code.md](../claude-code.md) |
| an installer flag or default | [docs/installation.md](../installation.md) |
| a workflow or release step | [docs/releasing.md](../releasing.md) and [ci-release.md](ci-release.md) |
| module layout | [architecture.md](architecture.md) |

Every user-visible change gets a line under `## [Unreleased]` in `CHANGELOG.md`.
