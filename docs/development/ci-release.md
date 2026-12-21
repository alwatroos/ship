# CI and release rules

The workflows live in `.github/workflows/`. The release guide for maintainers is
[docs/releasing.md](../releasing.md).

| Workflow | Runs on | What it does |
| -------- | ------- | ------------ |
| `ci.yml` | push to `main`, pull requests | fmt, clippy and tests on Ubuntu, macOS and Windows; shellcheck of the scripts; PSScriptAnalyzer of the PowerShell scripts |
| `installers.yml` | push to `main`, pull requests | tests `install.sh` and `install.ps1` against a fake release served locally |
| `release.yml` | `vX.Y.Z` tags (optional suffix), manual dispatch, pull requests touching release files | builds six targets, signs and notarizes macOS, writes `SHA256SUMS`, publishes the release |
| `tag-release.yml` | manual dispatch on `main` | checks, bumps the version, pushes the commit and the tag, dispatches `release.yml` |

## Rules

- Pin every third-party action to a full commit SHA with the version in a trailing comment.
- Keep `permissions:` minimal, `contents: read` by default, and widen it per job only.
- Pass inputs and event data to scripts through `env:`, never by interpolating `${{ }}` into a
  `run:` script.
- Never weaken, skip or delete a check to get a green build. Fix the cause.
- A pull request that touches `release.yml`, `tag-release.yml`, `.github/scripts/release/**`,
  `install.sh`, `install.ps1`, `Cargo.toml` or `Cargo.lock` triggers the release dry run: it builds
  and packages every target but never signs or publishes. Read its result before merging.
- Release scripts have tests (`bash .github/scripts/release/next-version-test.sh`); change both
  together.
- Secrets exist only in the `release` environment, which deploys from release tags (`vX.Y.Z`). Never print a
  secret and never add one to a workflow without recording its name in `docs/releasing.md`.
