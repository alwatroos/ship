# Configuration

`ship` works without a configuration file. Every key has a default, and you only write down what
you want to change.

## The configuration file

The file is TOML. `ship` reads it from the first of these:

1. the path in `SHIP_CONFIG`
2. `$XDG_CONFIG_HOME/ship/config.toml`
3. `~/.config/ship/config.toml` (`%USERPROFILE%\.config\ship\config.toml` on Windows)

A missing file means defaults. An unknown key or an invalid value is an error that names the file.

| Command | What it does |
| ------- | ------------ |
| `ship config path` | Print the path the configuration is read from. |
| `ship config show` | Print the effective configuration, defaults included. |
| `ship config init` | Write the defaults, with comments, to the file when none exists. |
| `ship config init --force` | Overwrite the file with the current defaults. |

`ship config init` writes every key, and every key it writes pins that value. Prefer a short file
that holds only your changes.

## Environment variables

| Variable | Effect |
| -------- | ------ |
| `SHIP_CONFIG` | Path of the configuration file. |
| `XDG_CONFIG_HOME` | Base directory of the configuration file when `SHIP_CONFIG` is not set. |
| `SHIP_JSON` | `1` prints JSON on stdout like `--json` does. |
| `CLAUDE_CONFIG_DIR` | Directory of the Claude Code user settings, read by [`ship doctor`](troubleshooting.md#ship-doctor). Default `~/.claude`. |

The install variables (`SHIP_VERSION`, `SHIP_INSTALL_DIR`, `SHIP_UNINSTALL`) belong to the
[installers](installation.md).

## Sections

| Section | Purpose |
| ------- | ------- |
| `[github]` | `hosts` (default `["github.com"]`; add a GitHub Enterprise host) and `merge_methods`, the preference order when `--method` is not given (default `["squash", "merge", "rebase"]`; the first one the repository allows wins). |
| `[bitbucket]` | `hosts` (default `["bitbucket.org"]`) and the `twg` command templates for Bitbucket. See [forges](forges.md#bitbucket-jira-and-confluence-through-twg). |
| `[jira]` | `twg` command templates for Jira. |
| `[confluence]` | `twg` command templates for Confluence. |
| `[push]` | `remote` (default `"origin"`) and `retries` (default `4`), the retries after a network failure with 2 s, 4 s, 8 s, ... backoff. |
| `[merge]` | `repos`, the [merge allow-list](#merge-allow-list). |
| `[ci]` | `optional`, check names that never block a verdict or a `--wait`. |
| `[commit]` | `strip_attribution` is ignored and kept only so older files still parse: AI attribution lines are always removed from commit messages and PR titles and descriptions. |

Run `ship config show` for every key of the template sections; the keys, their placeholders and
their defaults are also documented in the file `ship config init` writes.

## Optional CI checks

`[ci].optional` lists check names that never block the verdict of `ship pr status` or a
`--wait`. `*` matches any run of characters and case is ignored:

```toml
[ci]
optional = ["deploy-*", "*nightly*"]
```

`--optional-check` adds names for a single call. Checks that wait for a person, such as manual
steps and deployment approvals, never block either.

## Merge allow-list

`[merge].repos` lists the repositories where `ship pr merge` may merge. Each entry is a
`host/owner/repo` pattern in which `*` matches any run of characters (slashes included), compared
without regard to case. A pattern without a host, such as `acme/widgets`, matches that repository
on any host.

```toml
[merge]
repos = ["github.com/acme/*", "bitbucket.org/team/app"]
```

- An empty list, the default, allows every repository the forge CLI can reach.
- With a list, `ship pr merge` on a pull request anywhere else prints `STATE: NOT_ALLOWED`, names
  the repository and the configuration path, and exits 4 (see
  [exit codes](ship.md#exit-codes)). It decides before `gh` or `twg` is asked, and `--no-check`
  does not override it.
- The list belongs to the person who owns the machine. Tools and agents that meet `NOT_ALLOWED`
  report it and stop; they never edit the file.

When you run `ship` from Claude Code's auto mode, the same repositories should be named in the
auto mode allow entry; see [Claude Code](claude-code.md#auto-mode). `ship doctor` reports the
list and whether the current repository is on it.

## Upgrading an existing file

Command templates written by older `ship` releases carry flags the `twg` CLI later changed. `ship`
recognises the `get`, `merge` and `create` templates that earlier releases wrote as "the defaults"
and uses today's defaults in their place. A template you changed yourself is kept as it is.

To clean a file up anyway, run:

```sh
ship config init --force
```

or delete the pinned keys, or the whole file, so the defaults apply. Keep `[merge].repos` and any
host entries when you re-create the file by hand.
