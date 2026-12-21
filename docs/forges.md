# Forges

`ship` talks to a forge through the forge's own command line tool. It stores no credentials and
makes no HTTP calls itself.

| Forge | Tool | Setup |
| ----- | ---- | ----- |
| GitHub, GitHub Enterprise | `gh` | `gh auth login` |
| Bitbucket Cloud | `twg` | `twg login --product bitbucket` |
| Jira | `twg` | `twg login` |
| Confluence | `twg` | `twg login` |

`ship` picks the forge from the repository's remote URL, or from the URL you pass to a command.
`ship doctor` reports which tools are missing.

## GitHub

GitHub works through `gh`: install it from <https://cli.github.com> and run `gh auth login`. A
GitHub Enterprise host goes into `[github].hosts` in the [configuration](configuration.md), next to
the default `github.com`.

The merge method comes from `--method`, or else from `[github].merge_methods`: the first method
the repository allows wins.

## Where it may merge

`[merge].repos` limits where `ship pr merge` runs. See the
[merge allow-list](configuration.md#merge-allow-list).

## Bitbucket, Jira and Confluence through twg

The Atlassian `twg` CLI is in early access and its flags move between releases, so `ship` does not
hard-code them. Every `twg` call is an argv template in the configuration (`[bitbucket]`, `[jira]`,
`[confluence]`), filled from placeholders such as `{id}`, `{workspace}`, `{repo}`, `{key}`,
`{jql}`, `{title}`, `{body}`, `{head}`, `{base}` and `{strategy}`. Braces inside a value, for
example a comment body that contains `{x}`, are data and never expanded again.

- A template that is `[]` means "unsupported": the command exits 5 and the hint names the key.
- Optional parts are separate keys, such as `merge_strategy_args`, `draft_args`, `list_state_args`
  and `comments_args`. They are appended when the caller gave the value.
- The defaults follow `twg help describe` of `twg` 1.3.9. Check one against your release with
  `twg help describe "bitbucket pull-requests merge"` and override it in your configuration when
  it differs.
- `ship config show` prints the templates in effect.

Hosts other than `bitbucket.org` and `github.com` go into `[bitbucket].hosts` or `[github].hosts`.
`ship` serves GitHub and Bitbucket remotes only.

### Reading twg output

`twg --output json` is not always pure JSON. Unless told `--output-summary none`, `twg` prints a
YAML summary envelope (`output_files:` and so on), writes the real document to a temporary file
and exits 0. Every default template therefore ends in `--output json --output-summary none`, and a
template that asks for JSON without a summary flag gets one added.

`ship` also skips banners and ANSI codes, reads a JSON stream, follows a summary envelope to its
file, unwraps `data` and `result`, joins pages and turns an error payload (an `error` object with
exit 0, a Jira `errorMessages` list) or empty output into an error that carries the `stdout` and
`stderr` of `twg`.

### Bitbucket CI

CI comes from `[bitbucket].statuses` when it is set, and otherwise from the pipelines of the head
commit (`pipelines`; the newest pipeline per trigger):

| Pipeline state | Verdict |
| -------------- | ------- |
| `PENDING`, `IN_PROGRESS` | pending |
| `PAUSED` (or the `PAUSED` stage of `IN_PROGRESS`) | manual |
| `SUCCESSFUL` | success |
| anything else | failure |

A pipeline still in progress is read once more through `[bitbucket].pipeline_steps`. When every
automatic step has passed, nothing runs and the next step is manual, it counts as manual. If that
read fails, the pipeline stays pending. Commit statuses cannot tell a manual step apart, so list
such a check in `[ci].optional`.

A head with no pipeline reports `CI: unknown`. A failing CI read degrades to `unknown` with a
note instead of failing `ship pr status`. A failed pipeline blocks the merge.

### Bitbucket mergeability

Mergeability comes from `[bitbucket].mergeability` (`twg bitbucket pull-requests conflicts`): an
empty list is `yes`, and entries with a `path` are `conflicting`, with `reasons` naming the files.

When the template is empty, the call fails or the reply has another shape, `ship` checks locally.
It fetches the two branches from the remote of the current clone that points at the pull request's
repository and runs `git merge-tree --write-tree` (git 2.38 or later; exit 1 with `CONFLICT` lines
is `conflicting`). It first checks that the fetched head branch is the pull request's head commit.

The result stays `unknown`, with the reason in `reasons`, when there is no such clone, the fetch
fails, the head is not the pull request's (a fork, or a branch that moved), `git merge-tree` fails
or `--dry-run` is on. Only an open pull request is checked. `ship pr merge` merges on `READY`
only, so a conflict stops it with exit 3.

Sample reply of `twg bitbucket pull-requests conflicts <id> -w team -r app --output json
--output-summary none` for a pull request with conflicts. A clean one prints `[]`. `ship` reads
the `path` of each entry and nothing else:

```json
[
  {"path": "docs/guide.md", "scenario": "content", "message": "File modified in both source and destination"},
  {"path": "src/app.ts", "scenario": "content", "message": "File modified in both source and destination"}
]
```

## Jira and Confluence

The `ship jira` and `ship confluence` commands (see the [command reference](ship.md#commands)) use
the `[jira]` and `[confluence]` templates. Jira issue keys look like `APP-1`; Confluence commands
take a space key such as `ENG` or a page id. Both need `twg` signed in to your Atlassian site
(for example `team.atlassian.net`).
