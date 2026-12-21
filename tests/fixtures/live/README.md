# Live captures (redacted)

Read-only captures of `twg` 1.3.9, taken on 2026-10-28 while reproducing the
failure that stopped a merge of a Bitbucket PR: `ship pr status <PR>` printed

    error: twg did not return JSON when asked to read the pull request: expected value at line 1 column 1

Redacted: workspace -> `team`, repository -> `app`, Jira project -> `APP`,
people -> `Person N`, e-mails -> `user@example.com`, uuids, account ids and
commit hashes -> numbered fakes, every free-text value (including the
Jira description and comment bodies) -> `Example text`, time zones -> `UTC`,
project names -> `Example project`, long lists cut to three items. No token or cookie was ever on screen.

## Root cause

`twg --output json` is not "pure JSON on stdout". Its global option
`--output-summary` defaults to `auto`, and then twg prints a YAML *summary
envelope* instead: `output_files:` (paths of temp files that hold the
payload), `agent_output:` and `stdout_inline:` (a trimmed view). The full JSON
is in the file `output_files.stdout`. The exit code is 0, so the old parser
(`serde_json::from_str` on all of stdout) failed at line 1 column 1 on
`output_files:`; it then threw stdout away, so the message said nothing
about what twg had printed. `ship pr merge` reads the PR first, so the merge
stopped too. `--output json --output-summary none` prints the document alone.
The envelope appears for every command that uses the template flags
`--output json` (`pull-requests get`, `jira workitem get`, `whoami`, …), so
`status`, `checks`, `comments`, `merge`, `sync` were all affected.

Fix: every default template ends in `--output json --output-summary none`;
`twg::run_json` adds `--output-summary none` to a twg command that asks for
JSON and does not say anything about the summary (a config file written by
`ship config init` before this fix pins the old templates); and
`twg::parse_output` follows the envelope to its payload file, skips banners
and ANSI codes, reads NDJSON streams, and reports empty output and JSON
error payloads (`{"ok": false, "error": {"message": …}}`, exit 1 or 0) as
errors that carry stdout and stderr.

## Files

| File | Command (all with `-w team -r app`, exit 0 unless noted) |
| ---- | ------- |
| `pr_get.summary_envelope.yaml` | `twg bitbucket pull-requests get 1057 --output json` — the trigger; shortened |
| `pr_get.json` | the same with `--output-summary none`: one object, no `data` envelope; `source.commit.hash` is the 12-char prefix; `_commits` / `_statuses` carry full hashes, which ship uses to expand the prefix |
| `pr_comments.json` | `pull-requests comment query <n> --output json --output-summary none`: array; `[]` when no comments (`pr_comments_empty.json`) |
| `pipelines.json` | `pipeline query --limit 3`: array; `state.name` + `state.result.name`; `target.commit.hash` is the full hash |
| `jira_get.json` | `jira workitem get KEY --comments`: `{apiVersion, command, request, data: [issue], meta}`; `data` is an array even for one key, issue fields sit on the issue object |
| `confluence_get.json` | `confluence content get ID --detail full --format md`: `data.body.{format,value}`; the default `--detail summary` has no body |
| `transitions.json` | `jira workitem transitions query --id KEY`: `data.transitions[{id,name,toName,category}]` |
| `../twg/pr/mergeability_conflict.json` | `pull-requests conflicts <n> --output json --output-summary none` on a PR that conflicts with its base (twg 1.4.8, 2026-12-01): array of `{path, scenario, message}`, exit 0; paths made up |
| `../twg/pr/mergeability_clean.json` | the same on a clean PR: `[]`. `pull-requests diffstat` has no conflict field, so it is not used |
| `error_no_repo.json` | a command that misses its repository: exit 1, JSON error object |

## What the discovery found about the templates

- Merge and comment/create take the PR as `--pull-request <id>`; `approve`
  and `decline` take it positionally. `pull-requests create` uses
  `--source` / `--dest` (the old template said `--source-branch` /
  `--destination-branch`).
- `twg whoami`, `bitbucket pull-requests comment resolve --pull-request N
  --comment ID` and `jira workitem link workitem --id A --target-id B
  --link-type-id T` exist. `bitbucket pull-requests get --statuses
  --comments` hydrates `_statuses` / `_comments`.
- Plain-text commands (`pull-requests diff`) print the unified diff, exit 0.
