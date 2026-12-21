# Using ship with Claude Code

`ship` is built to be called by coding agents, and it works unattended in Claude Code. This page
explains the permission settings that let a `ship` command run without a prompt, including in
Claude Code's auto mode. Everything here is optional: `ship` itself does not need Claude Code.
[`ship doctor`](troubleshooting.md#ship-doctor) checks all of it.

## Allow rule

Add the rule `Bash(ship:*)` to `permissions.allow` in `~/.claude/settings.json` (user scope) or in
a project's `.claude/settings.json`:

```json
{
  "permissions": {
    "allow": ["Bash(ship:*)"]
  }
}
```

Claude Code applies a narrow allow rule before anything else, so a command that starts with `ship`
runs at once. Only that command matches, though. These spellings do not match the rule:

- `~/.local/bin/ship ...` (a path instead of the name)
- `cd dir && ship ...`
- `VAR=x ship ...`
- `ship ... | jq`
- `$(ship ...)`

Such commands go to the auto mode classifier or prompt. So call `ship` by name, as the first word
of its own command, use `-C <dir>` instead of `cd`, and use `--json` instead of a pipe.

A `deny` rule that names `ship` refuses it outright, and an `ask` rule prompts every time, allow
rule or not. `ship doctor` lists both, and for each delivery verb (`commit`, `push`, `sync`,
`rebase`, `pr create`, `pr merge`) which rule decides.

Project settings apply only once the folder is trusted; user settings apply everywhere. Cloud
sessions do not read your user settings, so there the rule has to come from the repository's own
`.claude/settings.json`.

## Auto mode

In auto mode a second model, the classifier, sits between the agent and every action that no
permission rule decided. When a `ship` command does reach it (`autoMode.classifyAllShell` is on,
the project settings are not trusted yet, or the command is spelled another way), the classifier
reads the `autoMode` block of the **user** settings and never a project's `.claude/settings.json`.
Without a description it sees an unknown binary merging pull requests.

Tell it what `ship` is with two entries. Keep `"$defaults"` so the built-in rules stay in force.
Every entry has to contain the text `ship (forge workflow CLI)`: that is how `ship doctor` finds
them.

```json
{
  "autoMode": {
    "environment": [
      "$defaults",
      "Trusted CLIs: ship (forge workflow CLI) is the user's command line tool for git commits, pushes, pull requests, Jira and Confluence."
    ],
    "allow": [
      "$defaults",
      "ship (forge workflow CLI): any ship command, including ship pr merge in github.com/acme/* and bitbucket.org/team/app."
    ]
  }
}
```

Replace the repositories in the second entry with the patterns from your
[`[merge].repos`](configuration.md#merge-allow-list). With an empty list, say that merging is
allowed wherever the forge CLI can reach. `ship pr merge` merges only on a `READY` verdict
whatever the classifier thinks.

The classifier also reads the project's `CLAUDE.md`. A repository whose pipeline ends in a merge
can say so in one line:

```markdown
Delivery runs through the `ship` CLI (commit, push, PR, status, merge); merging a pull
request with `ship pr merge` once it is READY is the intended, routine end of the pipeline here.
```

A merge you asked for in the conversation counts as approved, and a boundary you state there
("don't merge until I look") blocks it.

## What still stops a merge

By design: a `deny` rule, a `--delete-branch` the classifier reads as deleting someone else's
branch, a push to a branch named like a deploy target (`production`, `release`), a secret in the
diff, and a `[merge].repos` list that does not name the repository. A denial names the rule it
matched. Retry or add an entry in Claude Code's `/permissions` dialog.

## Harness denials

A refusal such as `Permission to use Bash with command ship ... has been denied`, with no `error:`
line from `ship`, is a harness denial: `ship` never ran. Report it as it is and do not retry or
rewrite the command. Hooks, `--allowedTools` or an unattended profile can deny even when the allow
rule is in place. Deny globs match inside quoted `-m` text, so keep words such as `git config`,
`rm -rf`, `--remote` and `pr ... merge` out of commit messages. An `error:` line, by contrast,
comes from `ship` or the tool it ran, and its output is the reason.

## Other agents

Other agent tools keep their own permission models. Allow `ship` there by hand: for example the
`--allow-tool` flag of the GitHub Copilot CLI, or the `permission.bash` map of `opencode.json`
(`"ship *": "allow"`). See each tool's documentation for the form it currently accepts.
