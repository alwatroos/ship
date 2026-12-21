# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/), and this
project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `ship commit`, `ship push` and `ship rebase`: local git workflow with commit message hygiene, a
  net size gate with an explicit `--over-budget` escape, and a lease-protected rebase.
- `ship pr`: create, view, list, status, comment, review and merge pull requests on GitHub (through
  `gh`) and Bitbucket (through `twg`), with one normalised output for both.
- `ship jira` and `ship confluence`: issues and pages through `twg`.
- `ship worktree`: agent worktrees under `.agent-work/worktrees/<ID>`.
- `ship evidence`: manifest, secret scan and an `Abort if` gate for outgoing text.
- `ship size`, `ship config` and `ship doctor`.
- Text and `--json` output on every command, with stable exit codes.
- A `[merge].repos` allow list that scopes where `ship pr merge` may run unattended.
- Installers for macOS, Linux (`install.sh`) and Windows (`install.ps1`), and release archives for
  six targets with `SHA256SUMS`.
- Documentation, contributor rules and GitHub community files.
