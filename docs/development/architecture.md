# Architecture

`ship` is one Rust crate with a single binary. `src/main.rs` holds the clap definitions and
dispatches each command to a module; every other file is a module named after its subject.

## Module map

| Module | Responsibility |
| ------ | -------------- |
| `main.rs` | clap commands and flags, dispatch, top-level error handling |
| `config.rs` | config file lookup, defaults, `ship config`, `[merge].repos` matching |
| `exec.rs` | every external process (`git`, `gh`, `twg`) goes through `Cmd`: `--verbose`, `--dry-run`, failure capture |
| `output.rs` | the text and JSON envelope, the error shape, error kind to exit code |
| `platform.rs` | the few OS differences: home directory, executable lookup, path text |
| `forge.rs` | which forge a URL or remote belongs to; parsing of PR links and remotes |
| `github.rs` | GitHub operations through `gh` |
| `bitbucket.rs`, `jira.rs`, `confluence.rs` | Bitbucket, Jira and Confluence operations through `twg` |
| `twg.rs` | reading what `twg` prints, tolerant of its summary envelope |
| `pr.rs` | pull request operations dispatched to the right forge |
| `status.rs`, `mergecheck.rs` | the normalised PR state and verdict; the local trial merge for Bitbucket |
| `model.rs` | forge-independent shapes and request types |
| `git.rs`, `rebase.rs`, `message.rs` | local git, the one history rewrite (`ship rebase`), commit message hygiene |
| `size.rs`, `gate.rs` | the net branch size and the budget gate shared by publishing commands |
| `worktree.rs` | agent worktrees under `.agent-work/worktrees/<ID>` |
| `evidence.rs` | manifest, secret scan and the `Abort if` gate |
| `doctor.rs`, `doctor/` | `ship doctor` checks |

## Forge abstraction

The host decides the forge (`forge.rs`): `github.com` and the hosts under `[github]` are GitHub,
`bitbucket.org` and `[bitbucket] hosts` are Bitbucket, and anything else is refused. Callers in
`pr.rs` match on the `Forge` value and call the GitHub or Bitbucket handler. Both map their answers
into the shapes of `model.rs`, so every command prints the same fields for either forge, with an
absent value as `null`.

## Error to exit code flow

Handlers return `anyhow::Result` with context. `output.rs` turns an error into one error shape
(`ship/error@1` in JSON mode) with a kind, the cause, the clipped output of the failed command and a
`hint`, and the kind decides the exit code documented in [docs/ship.md](../ship.md#exit-codes).
A missing tool (`ToolMissing`), a failed command (`CommandFailed`) and an unsupported host
(`UnsupportedHost`) are typed so the right kind is chosen without string matching.

## Rules

- A new external call goes through `exec::Cmd`, never `std::process::Command` directly.
- A new command prints through `output.rs`, never with an ad hoc `println!`.
- A new forge operation is added to the shared model first, then to each forge handler.
