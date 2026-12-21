# Installation

`ship` is a single static-ish binary. Prebuilt archives exist for macOS, Linux and Windows, on
x86_64 and arm64. The installers download the right archive, verify it against the release
checksums and copy the binary into a directory under your home folder. No `sudo` is needed.

> No release is published yet, so the one-liners below return a 404 until the first release
> exists. Until then, [build from source](#from-source).

## Requirements

- `git`
- `gh`, the GitHub CLI, for GitHub repositories (run `gh auth login` once)
- `twg`, the Atlassian CLI, optional: only for Bitbucket, Jira and Confluence
- Rust 1.88 or later, only to build from source

## macOS and Linux

```sh
curl -fsSL https://raw.githubusercontent.com/alwatroos/ship/main/install.sh | sh
```

The default directory is `$HOME/.local/bin`. If it is not on your `PATH`, the installer prints the
line to add to your shell profile.

| Flag | Environment variable | Meaning |
| ---- | -------------------- | ------- |
| `--version X.Y.Z` | `SHIP_VERSION` | Install this version instead of the latest (a leading `v` is accepted). |
| `--dir PATH` | `SHIP_INSTALL_DIR` | Install into `PATH` instead of `$HOME/.local/bin`. |
| `--uninstall` | `SHIP_UNINSTALL=1` | Remove `ship` from the install directory. |
| `-h`, `--help` | | Show the usage text. |

Flags go after `sh -s --` when you pipe the script:

```sh
curl -fsSL https://raw.githubusercontent.com/alwatroos/ship/main/install.sh | sh -s -- --version 0.1.0 --dir "$HOME/bin"
```

`SHIP_INSTALL_BASE_URL` overrides the releases URL. It exists for the installer's own tests and
for mirrors.

## Windows

In PowerShell 5.1 or 7:

```powershell
irm https://raw.githubusercontent.com/alwatroos/ship/main/install.ps1 | iex
```

The default directory is `%LOCALAPPDATA%\Programs\ship\bin`. If it is not on your user `PATH`, the
installer prints the command that adds it.

| Parameter | Environment variable | Meaning |
| --------- | -------------------- | ------- |
| `-Version X.Y.Z` | `SHIP_VERSION` | Install this version instead of the latest. |
| `-InstallDir PATH` | `SHIP_INSTALL_DIR` | Install into `PATH`. |
| `-Uninstall` | `SHIP_UNINSTALL=1` | Remove `ship.exe` from the install directory. |

To pass parameters, download the script and run it:

```powershell
irm https://raw.githubusercontent.com/alwatroos/ship/main/install.ps1 -OutFile install.ps1
./install.ps1 -Version 0.1.0 -InstallDir "$HOME\bin"
```

The environment variables work with the one-liner as well:

```powershell
$env:SHIP_VERSION = '0.1.0'; irm https://raw.githubusercontent.com/alwatroos/ship/main/install.ps1 | iex
```

## What gets downloaded

Release assets carry no version in their name. Each archive holds `ship` (`ship.exe` on Windows),
`LICENSE` and `README.md`.

| Platform | Target | Asset |
| -------- | ------ | ----- |
| macOS, Apple silicon | `aarch64-apple-darwin` | `ship-aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `x86_64-apple-darwin` | `ship-x86_64-apple-darwin.tar.gz` |
| Linux, x86_64 (static, musl) | `x86_64-unknown-linux-musl` | `ship-x86_64-unknown-linux-musl.tar.gz` |
| Linux, arm64 (static, musl) | `aarch64-unknown-linux-musl` | `ship-aarch64-unknown-linux-musl.tar.gz` |
| Windows, x86_64 | `x86_64-pc-windows-msvc` | `ship-x86_64-pc-windows-msvc.zip` |
| Windows, arm64 | `aarch64-pc-windows-msvc` | `ship-aarch64-pc-windows-msvc.zip` |

The assets live at `https://github.com/alwatroos/ship/releases/latest/download/<asset>` or
`https://github.com/alwatroos/ship/releases/download/vX.Y.Z/<asset>`. A single `SHA256SUMS` file
(in `sha256sum` format) lists the checksum of every archive. The installers download it, compare
the checksum and stop without installing anything when the checksum is missing or does not match.
The macOS binaries are signed and notarized; see [releasing](releasing.md).

To install by hand, download the archive and `SHA256SUMS`, check the sum, unpack the archive and
copy the binary to a directory on your `PATH`.

## Verify

```sh
ship --version
ship doctor
```

`ship --version` prints `ship X.Y.Z`. [`ship doctor`](troubleshooting.md#ship-doctor) checks that
`ship` resolves on `PATH`, that `gh` and `twg` are installed and, for Claude Code users, that the
permission settings are in place.

## Upgrade

Run the installer again. It replaces the binary in the install directory; pass a version to move
to, or back to, a specific release. Your [configuration file](configuration.md) is not touched.

## Uninstall

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/alwatroos/ship/main/install.sh | sh -s -- --uninstall
```

Windows:

```powershell
$env:SHIP_UNINSTALL = '1'; irm https://raw.githubusercontent.com/alwatroos/ship/main/install.ps1 | iex
```

Pass the same `--dir` or `-InstallDir` you installed with when it was not the default. The
uninstaller removes only the binary. To remove your settings as well, delete the
[configuration file](configuration.md#the-configuration-file). If you installed with Cargo, run
`cargo uninstall ship`.

## From source

You need Rust 1.88 or later.

```sh
cargo install --git https://github.com/alwatroos/ship --locked
```

Or from a clone:

```sh
git clone https://github.com/alwatroos/ship
cd ship
cargo build --release --locked
```

The binary is `target/release/ship` (`target/release/ship.exe` on Windows). Copy it to a directory
on your `PATH`.
