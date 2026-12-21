# ship

`ship` is a command line tool that gives coding agents, and the people who work with them, a small,
predictable surface for delivering code: commit, push, open a pull request, check its status and
merge it. It drives GitHub through the [`gh`](https://cli.github.com) CLI and Bitbucket, Jira and
Confluence through the Atlassian `twg` CLI, so the same commands work on every forge.

It exists because delivery steps go wrong in the same ways: a force-push where none was meant, a
merge while CI is red, output that a script cannot parse. `ship` never rewrites history except
`ship rebase` (with `--force-with-lease`), never prompts, merges only on a `READY` verdict and only
in repositories you list, and reports every result as `STATE:` text or JSON with stable exit codes.

## Requirements

- `git`
- `gh` (GitHub CLI), for GitHub repositories
- `twg` (Atlassian CLI), optional, for Bitbucket, Jira and Confluence

## Install

No release is published yet, so the one-liners return a 404 until the first one is; until then use
[from source](#from-source).

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/alwatroos/ship/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/alwatroos/ship/main/install.ps1 | iex
```

The installers verify the download against the release checksums and need no administrator rights.
Short forms, all described in [docs/installation.md](docs/installation.md):

- Pin a version: `... | sh -s -- --version 0.1.0` (Windows: `-Version 0.1.0`, or `SHIP_VERSION`)
- Custom directory: `--dir PATH` (Windows: `-InstallDir PATH`, or `SHIP_INSTALL_DIR`)
- Uninstall: `--uninstall` (Windows: `-Uninstall`, or `SHIP_UNINSTALL=1`)

### From source

```sh
cargo install --git https://github.com/alwatroos/ship --locked
```

This needs Rust 1.88 or later. Or build a clone with `cargo build --release --locked`; the binary
is `target/release/ship` (`ship.exe` on Windows).

## Quick start

```sh
ship doctor                                   # is everything set up?
ship commit -m "feat: add login" src/login.rs # stage the named paths and commit
ship push                                     # push the branch, retried, never forced
ship pr create --title "feat: add login"      # open a pull request
ship pr status                                # CI, review and merge verdict
ship pr merge                                 # merge when the verdict is READY
```

Every command takes `--json` for machine-readable output and `--dry-run` to print the mutating
commands instead of running them. Run `ship --help` or `ship <command> --help` for the options.

## Documentation

The documentation is also published as a site at <https://alwatroos.github.io/ship/>.

| Page | Contents |
| ---- | -------- |
| [Command reference](docs/ship.md) | Every command and flag, output, exit codes, size gate, worktrees, evidence |
| [Installation](docs/installation.md) | Install, pin, uninstall, upgrade, from source |
| [Configuration](docs/configuration.md) | The config file, environment variables, the merge allow-list |
| [Forges](docs/forges.md) | GitHub through `gh`; Bitbucket, Jira and Confluence through `twg` |
| [Claude Code](docs/claude-code.md) | Allow rule and auto mode entries for unattended use |
| [Troubleshooting](docs/troubleshooting.md) | `ship doctor` and common failures |
| [Releasing](docs/releasing.md) | How maintainers cut a release |
| [Contributing](CONTRIBUTING.md) | Setup, checks, pull requests; see also [AGENTS.md](AGENTS.md) |
| [Security](SECURITY.md) | Reporting a vulnerability |
| [Changelog](CHANGELOG.md) | Release notes |

## Supported platforms

macOS (Apple silicon and Intel), Linux (x86_64 and arm64, static musl builds) and Windows (x86_64
and arm64).

## License

Apache-2.0, see [LICENSE](LICENSE).
