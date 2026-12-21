# Coding style

## Tooling

- `cargo fmt` is the formatter; `cargo fmt --check` must pass.
- `cargo clippy --locked --all-targets -- -D warnings` must pass on Linux, macOS and Windows.
  Fix the lint; do not add `#[allow]` without a comment saying why.

## Code

- Errors use `anyhow` with context that names what failed (`.context("reading the config")`).
  A failure that needs a distinct exit code or hint is a typed error handled in `output.rs`.
- Keep functions small and single-purpose. A function that needs a long comment to explain its
  steps wants to be split into named helpers.
- Every public item and every module has a doc comment: one sentence on what it is for, and the
  contract (errors, side effects) when it is not obvious. Comments say why, not what.
- Reuse before writing: search the crate for an existing helper first. Logic needed twice lives
  once, in the module of its subject.
- No new dependency without a reason in the pull request. Prefer the standard library.
- Never shell out through a string: pass arguments as separate values to `exec::Cmd`.
- Names, comments, messages and docs are English.
