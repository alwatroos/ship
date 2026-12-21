# AGENTS.md

Rules for coding agents and contributors working on `ship`, a cross-platform Rust CLI that wraps
git, GitHub (`gh`), Bitbucket, Jira and Confluence (`twg`) in one predictable command. This file is
an index: the details live in the linked files under `docs/`.

## Commands

| Purpose | Command |
| ------- | ------- |
| Build | `cargo build --locked` |
| Format check | `cargo fmt --check` |
| Lint | `cargo clippy --locked --all-targets -- -D warnings` |
| Test | `cargo test --locked` |
| Windows lint (needs `rustup target add x86_64-pc-windows-msvc`) | `cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings` |
| Docs preview | `pip install -r requirements-docs.txt && mkdocs serve` |
| Docs build (must pass) | `mkdocs build --strict` |

A page added to `docs/` goes into `nav` in `mkdocs.yml`.

Run fmt, clippy and the tests before every push. Rust 1.88 or newer is required.

## Non-negotiable rules

- Write everything in English: code, comments, docs, commit messages, issues and PRs.
- This repository is public. Never commit secrets, tokens, private names, local paths, internal
  hosts or internal links. Use the anonymised example names `acme/widgets`, `team/app`, `APP-1`,
  space `ENG` and `team.atlassian.net`.
- The tool must stay independent of any project that uses it: no project names, no project paths.
- A change of CLI behaviour (command, flag, default, output, exit code) updates
  [docs/ship.md](docs/ship.md) and [CHANGELOG.md](CHANGELOG.md) in the same pull request.
- Tests build expected paths from separate components, never from a string containing `/`, and
  never with `canonicalize`: Windows CI compares native, prefix-free paths. See
  [cross-platform rules](docs/development/cross-platform.md).
- Never weaken, skip or delete a CI check to make a build pass.
- Do not add a dependency without a reason stated in the pull request.

## Index

| Topic | File |
| ----- | ---- |
| Module map, forge abstraction, error to exit code flow | [docs/development/architecture.md](docs/development/architecture.md) |
| Formatting, lints, errors, function size | [docs/development/coding-style.md](docs/development/coding-style.md) |
| Unit and integration tests, fixtures | [docs/development/testing.md](docs/development/testing.md) |
| macOS, Linux and Windows rules | [docs/development/cross-platform.md](docs/development/cross-platform.md) |
| Workflows, pinned actions, dry runs | [docs/development/ci-release.md](docs/development/ci-release.md) |
| Which doc to update for which change | [docs/development/documentation.md](docs/development/documentation.md) |
| Cutting a release (maintainers) | [docs/releasing.md](docs/releasing.md) |
| Contribution flow | [CONTRIBUTING.md](CONTRIBUTING.md) |
