# Contributing to ship

Thanks for helping. This guide covers the setup and the pull request flow.

## Setup

You need Rust 1.88 or newer, `git`, and for the forge integrations `gh` (GitHub) and optionally
`twg` (Bitbucket, Jira, Confluence). The tests need none of the forge tools to be authenticated.

```sh
git clone https://github.com/alwatroos/ship
cd ship
cargo build --locked
```

## Checks

Run these before you push; CI runs them on Linux, macOS and Windows.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

## Pull request flow

1. Fork the repository or create a branch from `main`.
2. Make a focused change with tests. A bug fix needs a test that fails without it.
3. Update the docs and [CHANGELOG.md](CHANGELOG.md) when behaviour changes: see
   [documentation rules](docs/development/documentation.md).
4. Open a pull request and fill in the template.

Use a Conventional Commit style for commit messages and pull request titles, for example
`feat(pr): add a list filter`, `fix(config): honour SHIP_CONFIG on Windows` or `docs: explain the
size gate`.

## Rules

The rules for code, tests, cross-platform behaviour, CI and docs are in [AGENTS.md](AGENTS.md) and the
files it links under [docs/development](docs/development/). They apply to people and coding agents
alike. In short: English only, no private data in this public repository, and never weaken a CI check.

## Security

Do not report a vulnerability in a public issue. See [SECURITY.md](SECURITY.md).
