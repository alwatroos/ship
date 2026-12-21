# ship

`ship` is a forge-aware command line tool that gives coding agents a small,
predictable surface for committing, pushing, checking pull requests and merging
them. It drives GitHub through the `gh` CLI and Bitbucket, Jira and Confluence
through the Atlassian `twg` CLI, and reports results as structured output with
stable exit codes.

## Requirements

- `git`
- `gh` (GitHub CLI), for GitHub repositories
- `twg` (Atlassian CLI), optional, for Bitbucket, Jira and Confluence

## Install

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/alwatroos/ship/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/alwatroos/ship/main/install.ps1 | iex
```

Set `SHIP_VERSION` to pin a version and `SHIP_INSTALL_DIR` to change the
install directory. Run `install.sh --help` for all options.

## Build from source

```sh
cargo build --release --locked
```

The binary is `target/release/ship` (`target/release/ship.exe` on Windows).
Or install it with Cargo:

```sh
cargo install --git https://github.com/alwatroos/ship --locked
```

Run `ship doctor` to check that your setup is complete.

## Supported platforms

macOS, Linux and Windows.

## License

Apache-2.0, see [LICENSE](LICENSE).
