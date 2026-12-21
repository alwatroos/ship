# Troubleshooting

## ship doctor

`ship doctor` checks that `ship` can run unprompted on this machine. It is read-only: it reads the
Claude Code settings files, the [ship configuration](configuration.md) and `PATH`, runs no network
command, changes nothing and always exits 0. The `STATE:` line is `OK` or `FIX_NEEDED`; each failed
check prints a `FIX` row with the next step.

```sh
ship doctor
ship --json doctor
```

| Check | Passes when | If it fails |
| ----- | ----------- | ----------- |
| `binary` | `ship` on `PATH` is the binary that is running. | Put the directory of the `ship` you installed first on `PATH`, or remove the other copy. |
| `gh` | `gh` is on `PATH`. | Install the [GitHub CLI](https://cli.github.com) and run `gh auth login`. |
| `twg` | `twg` is found on `PATH` or in `~/.local/bin`. | Always reported as OK; it matters only for Bitbucket, Jira and Confluence. Install `twg` and run `twg login` if you use them. |
| `settings` | Every Claude Code settings file that exists is valid JSON. | Fix the JSON. Claude Code ignores a file it cannot parse. |
| `allow rule` | A settings file has `Bash(ship:*)` under `permissions.allow`. | Add the [allow rule](claude-code.md#allow-rule). |
| `ask/deny rules` | No `ask` or `deny` rule names `ship`. | Remove the rule or narrow it. |
| `verb ship <verb>` | Informational: which rule decides each of `commit`, `push`, `sync`, `rebase`, `pr create`, `pr merge`. | Nothing to fix. |
| `harness denials` | Informational note on refusals that come without an `error:` line. | See [harness denials](claude-code.md#harness-denials). |
| `classifyAllShell` | Shown only when it is on: every `ship` command goes to the classifier. | Make sure the auto mode entries below are in place. |
| `auto mode entries` | The user settings have an `autoMode.environment` and an `autoMode.allow` entry containing `ship (forge workflow CLI)`. | Add the [auto mode entries](claude-code.md#auto-mode). |
| `merge repos` | Informational: the `[merge].repos` list, or that it is empty. | Set the list to scope unattended merges. |
| `repository` | The `origin` remote's repository is on `[merge].repos` (or the list is empty). | Add the repository to [`[merge].repos`](configuration.md#merge-allow-list) and to the auto mode allow entry. |

Settings are read from the user file (`$CLAUDE_CONFIG_DIR/settings.json`, else
`~/.claude/settings.json`) and, inside a git repository, from `.claude/settings.json` and
`.claude/settings.local.json` of the repository.

## Common failures

**`ship: command not found`.** The install directory is not on `PATH`. The installer prints the
line to add: `export PATH="$HOME/.local/bin:$PATH"` on macOS and Linux, or a
`[Environment]::SetEnvironmentVariable('Path', ...)` command on Windows. Open a new terminal
afterwards. See [installation](installation.md).

**The installer returns 404.** The release or version in the URL does not exist. Check the version you passed, or
[build from source](installation.md#from-source).

**Checksum mismatch or missing checksum.** The installer stops without installing. Retry; if it
persists, download the archive and `SHA256SUMS` by hand and compare them.

**`gh` is not authenticated.** Run `gh auth login` (and `gh auth status` to check). GitHub
commands fail with the error `gh` printed.

**`twg` is missing, or exit 5.** Bitbucket, Jira and Confluence need the Atlassian `twg` CLI:
install it and run `twg login`. Exit 5 also means a command template is empty: the hint names the
configuration key. See [forges](forges.md#bitbucket-jira-and-confluence-through-twg).

**A Bitbucket template fails after a `twg` update.** `twg` flags move between releases. Compare the
template with `twg help describe "bitbucket pull-requests merge"` and override it in your
configuration, or run `ship config init --force` to take today's defaults.

**`STATE: NOT_ALLOWED` (exit 4).** The repository is not on `[merge].repos`. Edit the list, which
only you should do; see [merge allow-list](configuration.md#merge-allow-list).

**Every command prompts in Claude Code.** Run `ship doctor`: it names the missing allow rule, or
the `ask` rule that overrides it. See [Claude Code](claude-code.md).

**Other exit codes.** `ship` uses 0 to 5; the meaning of each is in [exit codes](ship.md#exit-codes).
Run any command with `--json` for the error `kind`, the `hint` (the next command to run) and the
captured output of the tool that failed, and with `-v` to echo every command it runs.
