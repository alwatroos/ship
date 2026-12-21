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
| a new page in `docs/` | the `nav` list in `mkdocs.yml` |
| module layout | [architecture.md](architecture.md) |

Every user-visible change gets a line under `## [Unreleased]` in `CHANGELOG.md`.

## Preview the site

The docs are published as a site built with MkDocs. Create a virtual environment once, then serve
or build from the repository root.

```sh
python3 -m venv .venv-docs
.venv-docs/bin/pip install -r requirements-docs.txt
.venv-docs/bin/mkdocs serve
.venv-docs/bin/mkdocs build --strict
```

On Windows, use `.venv-docs\Scripts\` in place of `.venv-docs/bin/`.

```powershell
python -m venv .venv-docs
.venv-docs\Scripts\pip install -r requirements-docs.txt
.venv-docs\Scripts\mkdocs serve
.venv-docs\Scripts\mkdocs build --strict
```

The strict build runs in the `Docs` workflow and must pass. Links to files outside `docs/`
(for example `CHANGELOG.md`) are turned into GitHub links by a hook in
`.github/scripts/docs/mkdocs_hooks.py`, so keep writing them as relative links.
