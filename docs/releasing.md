# Releasing

This guide is for maintainers. A release is cut with one manual workflow run; everything else is
automatic. No release has been published yet, so the installer one-liners return 404 until the
first one exists.

## Before you tag

1. Move the entries under `## [Unreleased]` in [CHANGELOG.md](../CHANGELOG.md) to a new
   `## [X.Y.Z] - YYYY-MM-DD` section and open a pull request. The workflow does not edit the
   changelog.
2. Make sure `main` is green: [CI](../.github/workflows/ci.yml) and
   [Installers](../.github/workflows/installers.yml).

## Cut the release

Open Actions, choose **Tag release**, run it on `main` and fill the inputs:

| Input | Meaning |
| ----- | ------- |
| `bump` | `patch` (default), `minor` or `major`, applied to the version in `Cargo.toml` |
| `version` | optional exact version such as `1.0.0` or `1.0.0-rc.1`; it wins over `bump` and must be greater than the current version |

The first run from `0.1.0` gives `0.1.1`, or the exact version you choose. To publish `0.1.0` itself,
push a `v0.1.0` tag by hand instead; `release.yml` runs on any `vX.Y.Z` tag, with an optional suffix such as `v1.0.0-rc.1`.

Tag release then:

1. refuses to run anywhere but `main`;
2. runs `cargo fmt --check`, clippy with `-D warnings`, the tests and the version script tests;
3. computes the next version and fails if the tag already exists;
4. bumps `Cargo.toml` and `Cargo.lock` and checks that nothing else changed;
5. commits `chore(release): vX.Y.Z`, creates the tag and pushes both to `main` atomically over SSH
   with the deploy key of the `tag-release` environment;
6. prints the link to the tag and to the Release runs list in the log and the job summary. It does not
   dispatch or wait for `release.yml`: the tag push starts it through its `push: tags` trigger. If a Release
   run needs repeating, start `release.yml` by hand (Actions, Release, Run workflow) on the tag.

## What release.yml does on a tag

| Stage | Result |
| ----- | ------ |
| Mode and script tests | the tag must be semver and equal the `Cargo.toml` version |
| Build | six targets, smoke-tested where the runner can run the binary: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc`; the Linux binaries are checked to be static |
| Sign and notarize macOS | the two macOS binaries are signed with a Developer ID certificate (hardened runtime) and notarized; the job fails if a secret is missing, there is no unsigned fallback |
| Checksums | one `SHA256SUMS` over all archives, verified |
| Publish | a draft release with generated notes, a check that it lists exactly 7 assets, then publish |

Assets carry no version in their name, so the installers can use `releases/latest/download/`:
`ship-<target>.tar.gz` for macOS and Linux, `ship-<target>.zip` for Windows (each holds `ship` or
`ship.exe`, `LICENSE` and `README.md`), plus `SHA256SUMS`. The macOS binary is signed and notarized
but not stapled, because a bare binary cannot carry a ticket.

A tag with a `-` in it (`v1.0.0-rc.1`) is published as a prerelease.

## macOS signing

The `sign-macos` job runs in the `release` environment, which deploys only from release tags (`vX.Y.Z`). It reads
five secrets from that environment (names only; never print or commit the values):

- `APPLE_CERTIFICATE_P12_BASE64`
- `APPLE_CERTIFICATE_PASSWORD`
- `APPLE_API_KEY_ID`
- `APPLE_API_ISSUER_ID`
- `APPLE_API_KEY_P8_BASE64`

## Dry run

A pull request that touches the release workflows, `.github/scripts/release/**`, `install.sh`,
`install.ps1`, `Cargo.toml` or `Cargo.lock` runs `release.yml` as a dry run: it builds, smoke-tests
and packages all six targets and writes the checksums, but never signs and never publishes. Running
the workflow manually on a branch does the same.

## Rulesets and the deploy key

- The ruleset on `main` requires a pull request and the required checks, blocks deletion and force
  pushes, and lets only deploy keys bypass it.
- The ruleset on `v*` tags restricts creation, update and deletion. Deploy keys and repository
  admins can bypass it.
- Tag release pushes with a deploy key because `GITHUB_TOKEN` cannot be a bypass actor on a personal
  repository.
- The key lives in the `tag-release` environment, which deploys from `main` only, as the secret
  `TAG_RELEASE_DEPLOY_KEY`. The deploy key on the repository is titled `Tag release workflow`.

### Rotating the deploy key

Never print the private key, pass it as an argument or use `set -x`. With `R=owner/repo`:

1. Create a key in a temporary directory and register it:

   ```sh
   tmp=$(mktemp -d) && trap 'rm -rf "$tmp"' EXIT
   ssh-keygen -q -t ed25519 -N '' -C 'tag-release-workflow' -f "$tmp/key"
   gh repo deploy-key add "$tmp/key.pub" --repo "$R" --title "Tag release workflow" --allow-write
   gh secret set TAG_RELEASE_DEPLOY_KEY --repo "$R" --env tag-release < "$tmp/key"
   rm -rf "$tmp"
   ```

2. Run `gh repo deploy-key list --repo "$R"` and note the id of the old key.
3. Run `gh repo deploy-key delete <old id> --repo "$R"`.
4. Check that the temporary directory is gone, then run Tag release.

If GitHub rotates its SSH host key, the push fails closed. Update `GITHUB_HOST_KEY` in
`tag-release.yml` from `gh api meta --jq '.ssh_keys[]'` after checking the fingerprint against
GitHub's documentation.

## If a release fails

Fix the cause, delete the draft release and the tag (`git push --delete origin vX.Y.Z`) when the tag
was never published, and run Tag release again. Never move a tag that has a published release; cut a
new version instead.

Only a repository admin can delete a `v*` tag, because of the tag ruleset.
