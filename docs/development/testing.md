# Testing

Run everything with `cargo test --locked`.

## Layout

- Unit tests live next to the code in a `#[cfg(test)] mod tests` block.
- Integration tests are the files in `tests/*.rs`. They run the built binary against fake `git`,
  `gh` and `twg` set up by `tests/common/mod.rs`; no test needs network access or credentials.
- Fixtures live under `tests/fixtures/`: `gh/` for `gh` output, `twg/` for `twg` output and
  `live/` for redacted captures of real tool output. Read `tests/fixtures/live/README.md` before
  adding a capture.

## Rules

- Fixtures hold anonymised data only: `acme/widgets`, `team/app`, `APP-1`, space `ENG`,
  `team.atlassian.net`, `Person N`, `user@example.com`. Never paste real names, e-mails, tokens,
  hosts or free text from a real system.
- Build every expected path from separate components, or with a normalising helper; never from a
  string that contains `/` and never with `canonicalize`. See
  [cross-platform rules](cross-platform.md).
- Tests that commit set their own git identity; they never rely on the developer's config.
- A bug fix comes with a test that fails without the fix.
- One behaviour, one test. Cases that differ only in input and expected output are one table-driven
  test.
- A new command or flag needs an integration test for its text and JSON output and for its failure
  path.
