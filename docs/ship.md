# Command reference

`ship` is a small, cross-platform binary that does the git, forge and Atlassian
mechanics of a delivery workflow in one non-interactive call each: commit, push,
open a pull request, read it (state, diff, checks, logs, comments), review it,
approve, reply and resolve threads, merge, close or retarget it, bring a branch
up to date with its base, read and write Jira work items and Confluence pages,
set up worktrees and check experiment records.

It exists for two reasons. **Autonomy**: a harness such as Claude Code asks for
permission per shell command, and `git push`, `gh pr merge` and
`twg bitbucket pull-requests merge` each prompt, so `ship` is one binary that
can be allow-listed once (see [Claude Code](claude-code.md)). **Parity**: GitHub
and Bitbucket answer with the same fields, verdicts and exit codes, so a caller
never branches on the forge and never parses `gh` or `twg` output itself.

Which forge a command talks to is never guessed. A PR link decides:
`github.com/<owner>/<repo>/pull/<n>` runs `gh`,
`bitbucket.org/<workspace>/<repo>/pull-requests/<n>` runs `twg`. Where there is
no link yet (`commit`, `push`, `pr create`, `pr list`, `whoami`) the origin
remote decides, in any spelling (`git@...:`, `ssh://`, `https://user@...`). Any
other host exits 5 and names the host; a GitHub Enterprise or extra Bitbucket
host goes into the [configuration](configuration.md). Jira and Confluence always
go through `twg`. `gh` and `twg` run under the user's own login: `ship` holds no
token and makes no REST call of its own. Every child process runs without
prompts, a pager, colour or an update notice (`GH_PROMPT_DISABLED`,
`GH_PAGER=cat`, `NO_COLOR`, ...). See [Forges](forges.md) for the setup of each
forge CLI.

Every command answers `ship <command> --help`, which has at least two examples.
Examples below use `URL` for a PR link.

## Global options

These options are accepted by every command.

| Option | Meaning |
| --- | --- |
| `-C <DIR>` | Run as if started in `DIR`, like `git -C`. A relative path in a command starts there |
| `--json` | Print one JSON object instead of the text block. Also `SHIP_JSON=1` (see [environment variables](configuration.md#environment-variables)). A non-TTY stdout does **not** switch JSON on |
| `--dry-run` | Print the `git`/`gh`/`twg` command a mutating step would run; run nothing |
| `-v`, `--verbose` | Echo every command to stderr |
| `-h`, `--help` | Print help |
| `-V`, `--version` | Print the version (top level only) |

A body (comment, review summary, description) is always a file: `--body-file F`,
with `-` meaning stdin.

## Output and errors

**Text mode**: line 1 is `STATE: <VERDICT>`, then `Key: value` lines, list items
as `  - ...`.

**JSON mode**: one object whose first keys are `schema`
(`ship/<group>.<command>@1`) and `verdict`, then the payload fields listed per
command below. An absent value is `null`, never a missing key. Payload types
(`Person`, `Check`, `Comment`, ...) are the same on both forges.

**Errors.** Text mode prints `error: ...` and `hint: ...` on stderr. When a
wrapped tool or a git hook fails, the error carries its output verbatim under
`stderr:` and `stdout:` labels, each shown when it has text; a stream over 60
lines keeps its first 10 lines, a `... N lines omitted ...` marker and its last
50. Under `--json` the error is an object on stdout:

```json
{"schema":"ship/error@1","verdict":"ERROR","kind":"bad_output",
 "error":"twg did not return JSON when asked to read the pull request: ...",
 "hint":"re-run with ship -v; check the template with `twg help describe \"<command>\"` and the matching [bitbucket] key in the ship config",
 "command":["twg","bitbucket","pull-requests","get","7"],
 "exit_code":1,"stderr":null,"stdout":"<first 2000 bytes of what twg printed>"}
```

| `kind` | Exit | Meaning |
| --- | --- | --- |
| `usage`, `invalid_input` | 2 | bad flags, a path that is not a PR link, an empty body, an unknown transition name (the hint lists the names) |
| `conflict` | 3 | a merge conflict |
| `refused_state` | 4 | not mergeable, the repository is not on `[merge].repos`, a diff over the size budget, or a worktree that is dirty, locked or in the way |
| `tool_missing`, `unsupported_host`, `unsupported_operation` | 5 | `gh`/`twg` absent, a host that is neither forge, a config template that is empty (the hint names the key) |
| `forge_cli_failed`, `bad_output`, `twg_reported_error`, `not_found`, `io`, other | 1 | a tool failed or printed something `ship` could not read; `stderr` and `stdout` (clipped like the text above, `null` when empty) are carried; for `bad_output`, `stdout` is the first 2000 bytes; a `twg_reported_error` carries `stdout: null` |

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | done |
| `1` | error |
| `2` | usage or invalid input |
| `3` | merge conflict |
| `4` | not mergeable or a refused state: a blocked `evidence gate`, a diff over the size budget (`ship size`), a `pr lgtm` that is not `LGTM`, a repository not on `[merge].repos` |
| `5` | unsupported forge, operation or missing CLI |

Read-only commands exit 0 whatever the verdict (`pr status` and `pr checks` say
`FAILED` in `STATE`, not in the exit code). `evidence gate` (exit 4 on
`BLOCKED`), `ship size` (exit 4 over budget) and `pr lgtm` (exit 4 unless
`LGTM`) are the exceptions, so they work as guards. Where it can, a write is
idempotent and says so with an `ALREADY_*`, `UNCHANGED` or `EXISTS` verdict and
exit 0. For failures see [Troubleshooting](troubleshooting.md).

## Commands

### Repository and branch

| Command | What it does | Verdicts |
| --- | --- | --- |
| `ship detect [URL] [--remote R]` | the forge, repository and PR number a link points at, or the remote's | `OK` |
| `ship default-branch [--remote R]` | the remote's default branch, asked of the remote (`git ls-remote --symref`), never a guessed `main` | `OK` |
| `ship commit [-m MSG]... [-F FILE] [--all-tracked] [--allow-empty] [--bypass-hooks] [PATH...]` | stage the named paths (`--all-tracked` for every modified or deleted tracked file; never `-A`), drop AI or agent attribution lines, commit. `-m` repeats for more paragraphs; `-F -` reads stdin. Refuses anything under `.agent-work/` | `COMMITTED` |
| `ship push [--branch B] [--remote R] [--retries N] [--bypass-hooks] [--budget N [--base B] [--over-budget REASON]]` | `git push -u <remote> <branch>`, retried with backoff on a network error, never forced; a rejected push says to sync instead. With `--budget` the branch is measured as `ship size` does, just before the push (see [Size gate](#size-gate)) | `PUSHED` |
| `ship sync [--base B] [--remote R] [--no-push] [--budget N [--over-budget REASON]]` | fetch and merge `<remote>/B` into the current branch with a merge commit, then push; a conflict is aborted, its paths listed, exit 3, tree left clean. With `--budget` the merged branch is measured against `--base` just before the push; without `--base` the gate is skipped. A sync refused over budget undoes its merge (`git reset --keep`, uncommitted work stays), so the same command with `--over-budget` merges again and pushes | `SYNCED`, `UP_TO_DATE`, `CONFLICT` |
| `ship rebase --onto B --from REV [--remote R] [--no-push] [--base P] [--budget N [--over-budget REASON]]` | move the current branch onto `<remote>/B` after its parent branch was merged (see below) | `REBASED`, `UP_TO_DATE`, `CONFLICT`, `STALE_LEASE` |
| `ship size [--base B] [--remote R] [--budget N]` | the net changed lines of this branch against its base, without lockfiles, snapshots and generated files; exit 4 over budget. Read-only (see [Size gate](#size-gate)) | `WITHIN_BUDGET`, `OVER_BUDGET` |
| `ship config init [--force]`, `show`, `path` | the optional config file, see [Configuration](configuration.md) | |
| `ship doctor` | read-only check of this machine, always exits 0; see [`ship doctor`](troubleshooting.md#ship-doctor) | `OK`, `FIX_NEEDED` |

`ship rebase` runs `git rebase --onto <remote>/B REV`, then pushes with
`--force-with-lease=<branch>:<sha this clone last saw>`. It is the only force
push in `ship`. `REV` is the old parent tip (never derived: a squash merge would
replay the parent's commits). The push happens whenever the remote branch is not
at the result, so after `--no-push` or a failed push the same command pushes the
already rebased branch. The push is made only when this branch already contains
the sha the remote branch is at, or once had it (the remote branch holds no
commit this branch lacks): otherwise it exits 4 (`refused_state`). It also
refuses a dirty tree (untracked files too), the remote's default branch and `B`
itself (exit 4). A `REV` that is not an ancestor or leaves no commit of the
branch to move, an unknown `--remote`, or an option-like value is
`invalid_input` (2). A conflict is aborted, exit 3, tree left clean. A stale
lease is refused, exit 4: the branch stays rebased locally and nothing remote is
overwritten. To keep the teammate's commit, `git reset --hard <pre-rebase tip>`
(`previous_head`, or `git reflog`), `git fetch`, `git merge <remote>/<branch>`,
then run the same `ship rebase` again.

JSON payloads: `detect` `forge tool host owner repo number url source`;
`default-branch` `remote default_branch`; `commit` `commit branch files
dropped_attribution`; `push` `pushed remote branch head size over_budget`;
`sync` `state branch base merge_commit conflicts pushed size over_budget`;
`rebase` `state branch onto from previous_head head conflicts pushed size
over_budget`; `size` `remote base total budget over files`.

### Size gate

The size gate applies to `ship push`, `ship pr create`, `ship sync` and
`ship rebase`. `--budget N` holds the branch to `N` changed lines against
`--base` (for `pr create` the PR base, default the remote's default branch),
measured as `ship size` does, just before anything is published. The budget of
`ship size` itself is 1000 unless `--budget` is given. Without `--budget` there
is no gate.

- Changed lines are added plus deleted (`git diff --numstat <remote>/B...HEAD`),
  without lockfiles, snapshots and generated files, matched by basename:
  `*.lock`, `*-lock.*`, `*.lock.*`, `go.sum`, `*.snap`, `*.generated.*`.
- With a budget but no `--base` on `push`, `sync` or `rebase`, the gate prints
  `size gate skipped: no base declared` and publishes.
- A `--base` that is gone from the remote falls back to the default branch, with
  a warning.
- `pr create` measures its head (the local branch, else `<remote>/<head>`).
  `sync` and `rebase` run the gate only when about to push, not on a conflict, up
  to date or `--no-push`, and skip it with a notice under `--dry-run`.

Over budget is exit 4 (`refused_state`, `OVER BUDGET: <n>/<budget> ...`) and
nothing is published. The hint names the options: split the change, or as a last
resort `--over-budget "<reason>"` (needs `--budget`; a blank reason is exit 2,
checked before `sync` or `rebase` change anything). That publishes and prints
`OVER BUDGET ACCEPTED: <n>/<budget> (<reason>)` on stderr; `pr create` also ends
the body with `Over the diff budget: <n> of <budget> changed lines (<reason>)`.
The JSON payloads carry `size` (`{total, budget, base, over}`, `null` without a
measure) and `over_budget` (the reason, only when over and accepted, else
`null`).

The measure is the net diff against the base only, and a PR already accepted
over budget refuses every later push unless `--over-budget` is passed again.

### Pull requests

```
ship pr create --title T (--body B | --body-file F) [--base B] [--head H] [--draft] [--remote R] [--budget N [--over-budget REASON]]
ship pr edit URL [--title T] [--body-file F]
ship pr status URL [--wait [--timeout S] [--interval S]] [--optional-check PATTERN]...
ship pr merge URL [--method squash|merge|rebase] [--delete-branch] [--wait [--timeout S] [--interval S]] [--no-check] [--optional-check PATTERN]...
ship pr view URL
ship pr diff URL [--name-only] [--out FILE]
ship pr list [--repo URL] [--head B] [--base B] [--state open|merged|closed|all] [--limit 50]
ship pr checks URL [--optional-check PATTERN]...
ship pr logs URL [--check NAME|RUN_ID] [--lines 200]
ship pr rerun URL
ship pr comments URL [--open]
ship pr lgtm URL --head SHA [--reviewer LOGIN]
ship pr comment URL --body-file F [--path P --line N [--side left|right] [--start-line N]]
ship pr review URL --body-file F [--comments-file C.json] [--approve]
ship pr approve URL
ship pr reply URL --thread ID --body-file F
ship pr resolve URL --thread ID
ship pr close URL
ship pr retarget URL --base B
```

`--timeout` defaults to 3600 seconds and `--interval` to 30. `--state` defaults to
`open`, `--side` to `right`.

| Command | Verdicts (exit) | JSON payload |
| --- | --- | --- |
| `pr create` | `CREATED`, `EXISTS` (0; an open PR for that head and base is already there); over budget without `--over-budget` is exit 4, nothing created | `url forge head base draft size over_budget`; text prints `PR: <url>` |
| `pr edit` | `UPDATED` (0); nothing to change is `invalid_input` (2) | `url fields` (`title`, `body`) |
| `pr status` | `READY CI_FAILED CI_PENDING CONFLICT REVIEW_OPEN NOT_MERGEABLE MERGED CLOSED` (0) | `forge url number title state draft head_branch base_branch head_sha ci ci_failed ci_pending ci_manual ci_optional review mergeable merge_state verdict reasons` |
| `pr merge` | `MERGED` (0); any other status verdict, `NOT_ALLOWED`, `NOT_MERGED` (4); `CONFLICT` (3) | the status fields, or `url method merge_commit` |
| `pr view` | `OK` | `forge url number title body state draft author head_branch base_branch head_sha created_at updated_at` |
| `pr diff` | `OK` | `files:[{path,status}]`, `diff` (`null` with `--name-only` or `--out`), `out` |
| `pr list` | `OK`, `EMPTY` | `items:[PrItem]`, `truncated` |
| `pr checks` | `GREEN FAILED PENDING NONE UNKNOWN` (0) | `head_sha`, `checks:[{name,state,url,run_id}]`, `manual`, `optional`; `state` is `success failure pending skipped cancelled manual` |
| `pr logs` | `OK`, `NONE` (nothing failed) | `logs:[{check,run_id,text,truncated,total_lines}]`, failed checks only; `available` is `null`, or the check list (`name`, `run_id`, `state`) when `--check` matched nothing |
| `pr rerun` | `RERUN`, `NONE` (nothing failed), `NOT_RERUN` (0) | `head_sha`, `rerun:[{check,run_id}]`, `skipped:[{check,reason}]` |
| `pr comments` | `OK`, `EMPTY` | `comments:[Comment]`, `threads:[Thread]`, `truncated`, `open_only`, `hidden` |
| `pr lgtm` | `LGTM` (0); `HEAD_MOVED`, `OPEN_THREADS`, `NOT_LGTM`, `NO_REVIEW` (4) | `head_sha reviewed_head reviewer summary_id summary_at summary_verdict open_threads:[{id,path}] summaries_by:[login]` |
| `pr comment` | `POSTED` | `id url` |
| `pr review` | `POSTED`, `APPROVED` | `posted:[id]`, `folded:[{path,line}]` |
| `pr approve` | `APPROVED`, `ALREADY_APPROVED` (0) | `url` |
| `pr reply` / `pr resolve` | `POSTED` / `RESOLVED`, `ALREADY_RESOLVED` | `thread id` |
| `pr close` | `CLOSED`, `ALREADY_CLOSED` (0); `MERGED` (4) | `url` |
| `pr retarget` | `RETARGETED` (0); an empty or option-like `--base` is `invalid_input` (2); a merged or closed PR is refused by the forge (`forge_cli_failed`); Bitbucket with `[bitbucket].dest_args = []` exits 5 | `url base` |

Details that are not obvious from the table:

- `pr logs` shows the lines around the first failure marker plus the last
  `--lines` of each failed log, under a `(log: N lines; showing ...; more with
  --lines)` notice; `--lines 0` prints the whole log. A log that cannot be read is
  replaced by a note with the error chain. `--check` matches a check name by
  case-insensitive substring, or a run id exactly.
- `pr rerun` starts one rerun per failed run of the head commit
  (`gh run rerun <id> --failed`, `[bitbucket].pipeline_rerun`) and leaves
  optional checks alone.
- `pr comments` is paged to the end. `--open` leaves out resolved threads and
  their comments (`hidden` counts them); comments outside a thread always stay.
- `pr merge` with `NOT_MERGED`: Bitbucket took the merge call but the pull request
  is still open (for example it was put in a merge queue). Look at the queue, or
  merge by hand.
- `head_sha` (in `pr status`, `pr view`, `pr checks`) is the full 40-character
  hash. On Bitbucket `twg` reports a 12-character prefix, so `ship` expands it
  from the PR reply or, failing that, from the local repository; when neither has
  it, the prefix stays and a note or a `warning:` on stderr says so.
- `PrItem` is `url number title state draft head_branch base_branch author`.
  `Person` is `login name id`. `Comment` is `id thread_id kind author body
  created_at path line side review_state resolved in_reply_to`, with `kind` one
  of `general review inline` and `side` `left` or `right`. `Thread` is `id path
  line resolved comment_ids`.
- The `C.json` of `pr review` is an array of `{"path", "line", "side"?,
  "start_line"?, "body"}`. An inline comment the forge refuses to anchor is
  folded into the summary as a `path:line` bullet and listed under `folded`. On
  Bitbucket a review posts the inline comments one by one (a failure folds that
  comment into the summary), then the summary, then approves. A comment's `side`
  and `start_line` are used on GitHub only; the default Bitbucket templates anchor
  on `path` and `line`.
- `pr diff` lists file names parsed from the diff text on both forges.

#### Checks: manual and optional

A check that waits for a person (a GitHub job waiting for a deployment approval,
a Bitbucket pipeline paused on a manual step) is `manual`: not pending, not
failed. A check whose name matches a `[ci].optional` pattern or a
`--optional-check` pattern (`*` glob, case ignored, repeatable) is optional and
does not count whatever its state. So `--wait` returns as soon as only manual or
optional checks are left, and the status says which:

```
STATE: READY
CI: green (manual, not started: deploy #13)
Note: manual steps wait for a person and are not counted: deploy #13
Note: optional checks are not counted: perf-nightly
```

When every check is manual or optional, `CI:` is `none` with a note. A required
manual check still shows up as branch protection on GitHub (`NOT_MERGEABLE`), so
it is never merged around.

#### Merge verdicts

`pr status` and `pr merge` share the verdicts, drawn in this order of precedence
from the forge's own fields: `READY`, `CI_FAILED`, `CI_PENDING`, `CONFLICT`,
`REVIEW_OPEN`, `NOT_MERGEABLE` (draft, branch protection, missing approval),
`MERGED`, `CLOSED`. `pr merge` refuses a repository outside `[merge].repos`
(`STATE: NOT_ALLOWED`, exit 4; see the
[allow-list](configuration.md#merge-allow-list)), re-reads the verdict, picks the
method the repository allows and merges; exit 3 on a conflict, 4 when not
mergeable. `--no-check` skips the readiness check but never the allow-list.

The merge message is checked: attribution in the PR title is refused; in the
description or (squash) the branch commits it is stripped and passed as `--body`;
in a branch commit under `merge` or `rebase` it is refused (exit 1; `--method
squash` drops it). Bitbucket refuses an attributed title or description.

#### Review verdict: `pr lgtm`

`pr lgtm` is read-only. It reads review summaries written in a fixed shape: a
general or review comment (never inline) whose first non-empty line is
`Automatic review.` and which has a `- **Verdict:**` bullet. The verdict is
`LGTM` when the value starts with `LGTM` (leading backticks, `*`, `_` and spaces
are ignored) and no letter or digit follows. Only the reviewer's summaries count,
and the newest by time decides. The reviewer is `--reviewer`, else the signed-in
user. A summary written by anyone else is never adopted: with none from the
reviewer the verdict is `NO_REVIEW`, and a `Note:` lists the other accounts that
posted one (`summaries_by` in JSON) so the caller can pass `--reviewer LOGIN` on
purpose. `--head` is the head the caller saw `LGTM` on; it must match the PR's
current head (a prefix of at least 7 characters is enough), else the verdict is
`HEAD_MOVED`.

On an `LGTM` on the current head, a blocking thread stops the merge:
`OPEN_THREADS`. A thread blocks when all of these hold:

- it is unresolved and inline (it has a path, so a Bitbucket general reply under
  the summary does not count);
- its root comment (the first without `in_reply_to`) was written by the reviewer;
- the root body, trimmed at the start, does not begin with `nit:` (case-sensitive,
  so `Nit:` blocks);
- it is not addressed, meaning its last comment is the reviewer's and begins with
  `Addressed`.

A thread with no comment found blocks. Threads of other authors are not judged.
The verdict is the first rule that matches: `NO_REVIEW`, `NOT_LGTM`, `HEAD_MOVED`,
`OPEN_THREADS`, `LGTM`. When the forge's comment or thread list is truncated, an
`LGTM` is reported as `NOT_LGTM` (the review state cannot be decided).
`open_threads` is filled for every verdict. Text mode prints `Open threads: <n>`
and one `  - <id> <path or ->` line per thread; a comment body is never printed.

### Identity

`ship whoami [URL]` prints the authenticated user on the forge of a link (or of
the origin remote). Verdict `OK`; payload `forge login name id`. Compare it with a
comment's `author` before resolving a thread.

### Jira (through `twg`)

```
ship jira get KEY|URL [--comments]
ship jira query --jql Q [--limit 50]
ship jira transitions KEY
ship jira transition KEY --to NAME
ship jira comment KEY --body-file F
ship jira create --project P --type T --summary S [--description-file F] [--parent KEY]
ship jira edit KEY [--summary S] [--description-file F]
ship jira link KEY --to KEY --type T
```

| Command | Verdicts | JSON payload |
| --- | --- | --- |
| `jira get` | `OK` | `key url summary status issue_type assignee reporter description parent subtasks links:[{link_type,direction,key}] comments:[Comment] raw` (`raw` is what `twg` returned) |
| `jira query` | `OK`, `EMPTY` | `issues:[{key,url,summary,status,issue_type,assignee}]`, `truncated` |
| `jira transitions` | `OK` | `key`, `transitions:[{id,name,to}]` |
| `jira transition` | `TRANSITIONED`, `UNCHANGED` (already there) | `key from to`; an unknown name is `invalid_input` and the hint lists the names; a name that matches a transition or its target status is accepted |
| `jira comment` | `POSTED` | `key id` |
| `jira create` | `CREATED` | `key url` |
| `jira edit` | `UPDATED` | `key fields` |
| `jira link` | `LINKED`, `ALREADY_LINKED` | `from to type` |

Descriptions and comments are Markdown. `--type` for `jira link` is the link type
name, for example `Blocks`, `Relates`, `Duplicate`.

### Confluence (through `twg`)

```
ship confluence get ID|URL [--body-format md|html]
ship confluence search --cql Q [--limit 25]
ship confluence create --space KEY --title T --body-file F [--format md] [--parent ID]
ship confluence update ID --title T --body-file F [--format md] [--version N]
ship confluence comment ID|URL --body-file F [--format md]
```

| Command | Verdicts | JSON payload |
| --- | --- | --- |
| `confluence get` | `OK` | `id title space version url parent_id body body_format raw` |
| `confluence search` | `OK`, `EMPTY` | `results:[{id,title,space,url,kind}]`, `truncated` |
| `confluence create` | `CREATED` | `id url version` |
| `confluence update` | `UPDATED` | `id url version`; without `--version` the current one is read first |
| `confluence comment` | `POSTED` | `page id url`; a footer comment |

## Worktrees

One call instead of fetch, exclude and `git worktree add`. A worktree lives at
`<main worktree root>/.agent-work/worktrees/<ID>`; the main root comes from
`git rev-parse --git-common-dir`, so the commands give the same answers from
inside any worktree of the repository.

```
ship worktree add ID (--branch B [--base BASE] | --at COMMIT) [--remote origin]
ship worktree list
ship worktree remove ID
```

| Command | Verdicts (exit) | JSON payload |
| --- | --- | --- |
| `worktree add` | `CREATED`, `EXISTS` (0; that path is already a worktree, nothing changed) | `id path branch base head detached` |
| `worktree list` | `OK`, `EMPTY` | `items:[{id,path,branch,head,detached}]`, only those under `.agent-work/worktrees/` |
| `worktree remove` | `REMOVED`, `ALREADY_REMOVED` (0; not registered) | `id path branch`; `branch` is what the tree was on, and it stays |

`--branch` fetches `<remote>/<base>` (`--base`, else the remote's default branch)
and starts the new branch from it, never from `HEAD` or a local branch. `--at`
checks a commit out detached, to pin a code state: no branch, and no fetch unless
the commit is missing here, then one `git fetch <remote>`. `ID` is letters,
digits, `.`, `_`, `-`. Before the worktree is added, `.agent-work/` goes into
`<common dir>/info/exclude` unless it is there already or git ignores it. Under
`EXISTS` the payload describes the worktree that is there, whatever was asked
for, and `base` is `null`. Exit 4: the branch already exists, the path is taken
by something else, or the tree is registered but its directory is gone
(`worktree remove` clears that). A value that starts with `-` is `invalid_input`:
it would reach git as an option.

`worktree remove` runs `git worktree remove` without `--force`, then
`git worktree prune`. A dirty or locked tree is `refused_state`, exit 4, with
`git -C <path> status --short` in the hint and the tree untouched. Ignored files
in a clean tree go with it, as in git. It never deletes the branch.

## Evidence

Deterministic, read-only checks for experiment records and for text on its way
out.

```
ship evidence manifest DIR [--out FILE]
ship evidence scan PATH...
ship evidence gate FILE... [--public] [--allow-host HOST]...
ship evidence step --exit N --out FILE --err FILE --abort-if EXPR
```

| Command | Verdicts (exit) | JSON payload |
| --- | --- | --- |
| `evidence manifest` | `OK`, `EMPTY` (0) | `dir file_count bytes digest out`, `files:[{path,bytes,lines,sha256}]`, `skipped:[{path,reason}]` |
| `evidence scan` | `CLEAN`, `FOUND` (0) | `scanned`, `findings:[{path,line,rule}]`, `skipped:[{path,reason}]`, `truncated` |
| `evidence gate` | `CLEAN` (0), `BLOCKED` (4) | `audience scanned`, `findings:[{path,line,rule}]`, `rules`, `skipped:[{path,reason}]`, `truncated` |
| `evidence step` | `CONTINUE`, `ABORT`, `SECRET` (0) | `exit`, `out:{path,bytes,lines}`, `err:{path,bytes,lines}`, `abort_if`, `condition`, `findings:[{path,line,rule}]`, `skipped:[{path,reason}]`, `truncated` |

**`evidence manifest`** walks `DIR` with sorted, relative paths; symlinks are not
followed and are listed under `skipped`. `lines` counts an unterminated last
line. `digest` is the sha256 over the sorted `<path> <sha256>` lines, so it
depends on content and relative paths, not on where `DIR` is. Text mode prints
`Files`, `Bytes`, `Digest` and `Out` only, never the per-file list. `--out FILE`
writes the JSON document to `FILE` and leaves `FILE` out of the walk; it is the
only write this group makes, and `--dry-run` skips it.

**`evidence scan`** takes files or directories (recursive; links inside a
directory are not followed) and reports `path`, `line` and `rule`, never the
value, in any mode. Rules: `aws_access_key`, `private_key`, `bearer_token`,
`jwt`, `github_token`, `slack_token`, `aws_session_token`, `url_password`,
`assigned_secret`. Placeholders (`<redacted>`, `[REDACTED]`, `${VAR}`, `$VAR`,
`xxx...`, `***`) do not count. A binary file (NUL in the first 8 KiB) and a file
over 20 MiB are not scanned; `skipped` lists them with `reason` `binary` or
`too_large` (also `symlink`, `special`, `unreadable`). A `FOUND` still exits 0:
read the `STATE`. Text mode lists at most 50 findings as `  - path:line rule`;
`truncated` is `true` when it had to cut the list, and `--json` always holds
every finding. A missing path is `invalid_input`, and a relative path starts at
`-C`.

**`evidence gate`** checks the text of files about to be posted, with the same
secret rules as `scan` plus:

- `local_path`: `/Users/`, `/home/`, `~/`, `file://`, `C:\Users\` and the like,
  after any character outside letters, digits and `. % / + -` (so `_/tmp/x_` is
  caught, and a URL path almost always stays quiet);
- `agent_work`: `.agent-work`;
- `ai_attribution`: what `ship commit` drops, plus attribution to an agent
  anywhere in a line, inside markup, list numbers or table cells; it is checked
  after leading markdown markers (`*`, `_`, `>`, `-`, `+`, `#`) are dropped, so
  `_Generated with X_` is caught;
- `internal_host`, only with `--public`: `localhost`, private IPv4 ranges,
  `.internal`, `.local`, `.lan`, `.corp` and kin.

`--allow-host HOST` lets a host the user named through; without `--public` it has
no effect and is accepted. Any hit is `BLOCKED` with exit 4, and so is a file that
could not be scanned (`skipped`: binary, too large, unreadable), because nothing
unscanned should go out. Text mode adds `Audience` and `Rules`. Findings never
carry the value.

**`evidence step`** judges one experiment step from what it left: its exit code
and the files its stdout and stderr went to. It evaluates the step's `Abort if`,
runs the `evidence scan` rules over both files and prints one verdict. It never
runs the step (the caller does) and writes nothing. Output is never printed: no
line of either file and no matched substring, in any mode. `--exit` is the step's
exit code; `--abort-if` is the `Abort if` expression, verbatim. It always exits
0: read the `STATE`.

| Verdict | When |
| --- | --- |
| `SECRET` | a rule hits in either file (wins over the others); the payload names `path`, `line`, `rule` |
| `ABORT` | a condition of `Abort if` holds, the implicit rule fires, or a file is skipped by the scan (`binary`, `too_large`; it wins over every condition and none is evaluated): `condition` is `not scanned: <path> (<reason>)`. An unreadable file is `invalid_input`. The payload and the text always list `skipped` |
| `CONTINUE` | none of the above |

### Abort if

The machine-readable stop condition of a step, passed to `evidence step`. This is
its only definition.

```
expr   := "none" | cond { " or " cond }
cond   := "exit" OP INT | STREAM "contains" STR | STREAM "matches" STR
        | "count" STREAM STR OP INT
STREAM := "out" | "err"      OP := "==" | "!=" | "<" | "<=" | ">" | ">="
STR    := '"' { any char but '"' and '\' | '\"' | '\\' } '"'
```

- Tokens are separated by whitespace; keywords are lowercase. `\|` is read as `|`
  (a Markdown table cell), also inside a `STR`. A `'` anywhere is a parse error:
  a runner is expected to single-quote the expression on the command line.
- `contains`: some line holds `STR` literally. `matches`: some line matches `STR`
  as a Rust `regex`. `count`: the number of lines holding `STR` literally,
  compared with `INT`.
- Implicit rule: a non-zero exit with no `exit` condition in `expr` aborts, with
  condition `exit != 0 (implicit)`. With an `exit` condition, the author has said
  which codes are fine.
- Conditions are evaluated left to right; the first that holds is reported,
  except that the implicit rule, when it applies, comes before the listed
  conditions (`count` adds `(count <n>)` in text mode).
- Example: `exit != 0 or out contains "AccessDenied"`. `none` parses (only the
  implicit rule applies).
- An expression that does not parse, or a bad regex, is `invalid_input` (exit 2),
  the message naming the token position and never echoing file content. A missing
  `.out` or `.err` is `invalid_input` as well.

## What it never does

- Amend, rebase or force-push, with one exception: `ship rebase` rebases the
  current non-default branch and pushes it with an explicit
  `--force-with-lease=<branch>:<sha>`, and refuses a dirty tree.
- Pass `--no-verify` or set `HUSKY=0` unless `--bypass-hooks` was given.
- `git add -A`.
- Merge on anything but `READY` (unless told `--no-check`), or in a repository
  not on the [allow-list](configuration.md#merge-allow-list).
- Commit or post attribution: a `Co-Authored-By` naming an AI, a "Generated with"
  line, a session link or a bot signature in a commit message or a PR title or
  description is dropped and reported on stderr
  (`[commit].strip_attribution = false` is parsed but ignored), and a message or
  title that was nothing but attribution is refused. Human co-authors stay.
- Run an arbitrary user command: there is no `ship run`, because an allow-listed
  `ship` would then bypass the harness's permission check.

`--bypass-hooks` (`ship commit` and `ship push`, off by default) passes
`--no-verify` to git and sets `HUSKY=0` for that one command, so the
repository's commit and push hooks do not run; `ship commit` also adds the
trailer `Hooks-bypassed: --no-verify, HUSKY=0 (ship commit --bypass-hooks)` to
the commit message. It is for a hook or local test that fails for a reason the
change did not cause; CI verifies, and no CI check is ever skipped or loosened.

Allow-listing `Bash(ship:*)` pre-approves every command above, including
`pr approve`, `pr close`, `pr comment`, `pr review` and the Jira writes, which
would otherwise prompt as raw `gh` or `twg`. Decide that deliberately, and see
[Claude Code](claude-code.md#auto-mode) for the settings and
[Configuration](configuration.md#merge-allow-list) for the merge allow-list.
