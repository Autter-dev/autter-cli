# Scripting autter and using it in CI

Every reporting command can print machine-readable output and exits with a
code a pipeline can act on. This page is the contract.

## `--json`

These commands accept `--json`: `stats`, `status`, `log`, `show`, `blame`,
`diff`, `whoami`, `doctor` and `sync status`. The flag can go before or after
the subcommand (`autter --json stats` and `autter stats --json` are the same).

- **Stdout carries exactly one JSON document and nothing else.** Warnings,
  progress and diagnostics go to stderr. (`blame --json` is pretty-printed over
  several lines; every other command prints one line.)
- **Every document has `schema_version`** (currently `1`). Fields are only ever
  added. A change that would break a reader (a removed or retyped field) bumps
  the version.
- **A failure still prints one document**, with an `error` object, and exits
  non-zero:

  ```json
  {"schema_version":1,"error":{"code":"not_a_repository","message":"`autter stats` must be run inside a git repository (or pass -C <path>).","exit_code":2}}
  ```

  This holds for every way a command can fail, including the ones that happen
  before the command itself runs: a flag or subcommand that does not exist
  (`autter sync bogus --json`), a command that does not exist
  (`autter stat --json`), a `-C` path that cannot be entered, and a background
  service that cannot be reached. `error.exit_code` is always the process exit
  code, and `error.message` is one line.

  When the command got far enough to build its report (for example
  `stats --strict` on a commit with nothing captured, or `whoami` on a machine
  that is not signed in), the report's fields are kept next to `error`, so you
  can read both. The message is also printed to stderr, so it shows in CI
  logs; text that follows it there (usage help, a hint to run `autter doctor`)
  is not part of the document.

The JSON Schema for every document is in
[`docs/schemas/autter-cli.schema.json`](schemas/autter-cli.schema.json), one
entry under `$defs` per command (`stats`, `stats_range`, `status`, `log`,
`show`, `blame`, `diff`, `whoami`, `doctor`, `sync_status`, the setup
commands below, and `error_only` for a command that failed before producing
anything). The codes `error.code`
can take are listed in the schema's `error` entry and below.

### Error codes

| `error.code` | Exit | When |
|---|---|---|
| `usage_error` | 2 | Bad flags or arguments: an unknown option, command or subcommand, a missing or extra argument, an option value that does not parse |
| `not_a_repository` | 2 | `stats`, `status`, `log`, `show`, `blame` or `diff` run outside a git repository |
| `revision_not_found` | 1 | A commit, revision or range that does not resolve (`stats`, `log`, `show`, `diff`, and `blame --ignore-rev`) |
| `service_unreachable` | 1 | The background service could not be reached, so the command did not run (`stats`, `status`, `log`, `show`, `blame`, `diff`) |
| `note_pending` | 1 | `stats --wait` gave up before the authorship note was written |
| `not_signed_in` | 1 | `whoami` on a machine that is not signed in |
| `sync_unhealthy` | 1 | `sync status` found an upload problem |
| `check_failed` | 1 | `doctor` found a failed check |
| `approval_denied` | 1 | `setup wait`, `login --json`: the sign-in request was denied in the browser |
| `approval_expired` | 1 | `setup wait`, `login --json`: the sign-in request expired before it was approved |
| `no_pending_request` | 1 | `setup wait`: no sign-in request is open on this machine |
| `unexpected_verification_host` | 1 | `setup begin`, `login --json`: the server's sign-in link is not on Autter's web app, so it was not printed |
| `non_default_api` | 1 | `setup begin`, `setup wait`, `setup apply`, `setup status`, `org`, `connect`, `login --json`: this machine points at a non-default API or web app address and `--allow-custom-api` was not passed; no request was made, nothing was changed and no link was printed |
| `network` | 1 | The setup commands, `org`, `connect`: Autter's API could not be reached. `setup wait`: it also answered only with server errors for the whole wait; the sign-in request is kept |
| `rate_limited` | 1 | The setup commands, `connect`: Autter's API is refusing requests from this network for now. `setup wait`: for the whole wait; the sign-in request is kept |
| `consent_required` | 2 | `setup apply` without `--yes`: nothing was changed |
| `step_failed` | 1 | `setup apply`: a step failed; `steps` says which |
| `server_too_old` | 1 | `connect`: the Autter server does not report what the workspace has connected |
| `workspace_not_found` | 1 | `org use`, `connect`: the workspace is not one this account belongs to |
| `runtime_error` | 1 | Anything else that went wrong (a file `blame` cannot find, a repository with no commits, a `-C` path that does not exist) |
| `nothing_captured` | 3 | `--strict`: lines were added and autter has no record of them |
| `capture_broken` | 4 | `--strict`: capture is broken (`doctor`) |
| `integrity_failed` | 5 | `verify`: an authorship note belongs to another commit or was changed after autter wrote it |

The exit code is the same with and without `--json`. `whoami`, `doctor` and
`sync status` do not read a repository and do not need the background service,
so they run outside a repository and while the service is down (`doctor`
reports the service as a failed check). `autter log` passes the options it
does not render itself to `git log`; one that git rejects is a `usage_error`,
and a revision git cannot resolve is `revision_not_found`. New codes may be
added; treat a code you do not know as a failure with the given `exit_code`.

### Line labels

`stats`, `status` and `log` report added lines under the same four labels the
terminal output uses:

| Field | Meaning |
|---|---|
| `lines.ai` | Written by an AI agent |
| `lines.human` | Typed by a known human (editor extension) |
| `lines.untracked` | The commit has an authorship note, but it does not attest these lines |
| `lines.unknown` | The commit has no authorship note at all, so autter has no data |

`lines.ai + lines.human + lines.untracked + lines.unknown = lines.added`.
`percent` has each label's share of the added lines with one decimal. The
original fields (`ai_additions`, `human_additions`, `unknown_additions`, …)
are still there for existing readers. `autter stats` also has `record`, which
says whether the commit has an Autter record and, if not, why; lines without
attribution are Untracked when it is recorded and Unknown when it is not.

The label follows the commit that added the line, in every command. In a range
(`autter stats <a>..<b>`) a line added by a commit with no authorship note is
`unknown` even when other commits in the range have one, the same as
`autter stats <that commit>` and `autter blame` report it.

`autter status` counts every uncommitted line a commit of the whole working
tree would add: edits to tracked files and new files git does not track yet
(ignored files excluded), whether or not a checkpoint saw them, so
`lines.added` equals `stats.git_diff_added_lines`. A line no checkpoint
attributes is `untracked`. With no checkpoints at all it is `untracked` while
the background service is running and `unknown` when it is not, because a
commit made then would get no record.

`capture.status` says whether autter has a record of what was added:

| `capture.status` | Meaning |
|---|---|
| `captured` | Autter has a record for at least one added line: it is `ai`, `human` or `untracked` |
| `nothing_captured` | Lines were added and every one of them is `unknown`: capture missed them. `--strict` exits 3 |
| `no_additions` | Nothing was added |

A commit typed entirely by hand while capture was working has a record and
only `untracked` lines: it is `captured`. To require AI or known-human lines,
check `lines.ai` and `lines.human` yourself.

### `blame --json`

`lines` maps the AI lines to the prompt that wrote them, as `"<line>"` or
`"<start>-<end>"` keys. `line_categories` covers every blamed line with the
same keys and the label names above (`ai`, `human`, `untracked`, `unknown`),
and `category_counts` has the number of lines under each label. In `prompts`,
`accepted_lines` and the other line counts are the ones in the commit's
authorship note.

```json
{
  "schema_version": 1,
  "lines": { "3-4": "s_405e2e0215c7c0::t_856b3232f4045d" },
  "line_categories": { "1": "untracked", "2": "human", "3-4": "ai", "5": "untracked", "6-7": "unknown" },
  "category_counts": { "ai": 2, "human": 1, "untracked": 2, "unknown": 2 },
  "prompts": { "s_405e2e0215c7c0::t_856b3232f4045d": { "accepted_lines": 2, "…": "…" } },
  "metadata": { "is_logged_in": false, "current_user": "Ada <ada@example.com>" }
}
```

```json
{
  "schema_version": 1,
  "commit": "3f2a…",
  "human_additions": 1, "unknown_additions": 0, "ai_additions": 2, "ai_accepted": 2,
  "git_diff_deleted_lines": 0, "git_diff_added_lines": 3,
  "tool_model_breakdown": { "claude::claude-sonnet-4-5": { "ai_additions": 2, "ai_accepted": 2 } },
  "lines": { "added": 3, "deleted": 0, "ai": 2, "human": 1, "untracked": 0, "unknown": 0 },
  "percent": { "ai": 66.7, "human": 33.3, "untracked": 0.0, "unknown": 0.0 },
  "capture": { "status": "captured", "note_present": true },
  "record": { "status": "recorded" }
}
```

## Setup commands for coding agents

These commands let a coding agent (or a script) install, sign in and connect
Autter without a prompt. With `--json` each prints one document that has
`schema_version`, `command`, a `state` and a `next` object. None reads stdin,
and none waits longer than its `--timeout` (default 90 seconds, at most 600),
with one exception: `setup wait` and `login --json` can return up to 15
seconds after it, because the last check of the approval is given that long
(an approval the server answers slowly at the deadline would otherwise be
used up and lost). `setup status --timeout` counts from the start of the
command. A program these commands start (an agent's or editor's own CLI,
`git`) gets no input and a time limit of its own; one that does not finish is
stopped, and its step or agent is reported as `failed`.
`setup` never opens a browser. No document carries the device code or a token.

| Command | What it does | `state` on success |
|---|---|---|
| `autter setup begin --json [--agent <id>] [--switch-workspace] [--allow-custom-api]` | Says who is signed in, with the coding agents found on this machine in `agents`. When nobody is, starts one browser approval and prints its link in `approval.url`; a request that is still open is shown again. The last `--agent` id is remembered for a run without it | `signed_in`, `approval_required` |
| `autter setup wait --json [--timeout <s>] [--allow-custom-api]` | Waits for that approval and signs the machine in | `signed_in`, `approval_pending` (time ran out, the request is still open) |
| `autter setup apply --json --yes [--agents <a,b>] [--no-hooks] [--no-mcp] [--no-skills] [--force] [--allow-custom-api]` | Connected mode, capture hooks, skills, the `autter` MCP entry, a restart of the background service. One entry in `steps` per step, each `done`, `unchanged`, `skipped` or `failed`. It never saves `API_BASE` or `API_KEY` from the environment to the config file | `applied` |
| `autter setup status --json [--wait <connection>] [--timeout <s>] [--allow-custom-api]` | What is set up on this machine and what the workspace has connected (`github`, `repositories`, `runtime`, `slack`, `issues`), with a `pending` list and `complete` | `signed_out`, `pending`, `complete` |
| `autter login --json [--no-browser] [--timeout <s>] [--allow-custom-api]` | Sign-in alone, in two calls: the first prints the approval link, the same command run again waits | `approval_required`, `approval_pending`, `signed_in` |
| `autter org list --json`, `autter org use <slug> --json`, each with `[--allow-custom-api]` | The account's workspaces and the one this machine uses | `listed`; `current`, `switched`, `switch_requires_approval` |
| `autter connect list --json`, `autter connect <connection> [--no-browser] --json`, each with `[--allow-custom-api]` | The workspace's connections; the link (`action_url`) where a person finishes one | `listed`; `connected`, `action_required`, `no_action_url` |
| `autter mcp connect\|disconnect\|status [--agent <name>]... --json` | Adds, removes or reads the `autter` MCP entry per agent | no `state`; each entry in `agents` has its own `status` |

`next` holds up to four fields: `tell_user` (say this to the person),
`ask_user` (ask this and wait for the answer), `run` (the command to run
next) and `offer` (things to suggest once setup is done). Their text is fixed
in the CLI; it is never built from a name the server or a repository supplied.

When one of these commands fails, the document keeps its fields, gains an
`error` object, and `state` is the error's code. Every command in the table
but `mcp` stops with `non_default_api` (exit 1) when `api.default` is false,
that is when `AUTTER_API_BASE_URL`, `AUTTER_WEB_URL` or the config file points
the CLI somewhere else (an address equal to the default one does not count):
nothing is requested, changed or printed as a link. Pass `--allow-custom-api`
if you set that address yourself; from then on the command in `next.run` ends
in `--allow-custom-api` too, so following `next.run` keeps working. Plain
`autter login`, `autter mcp` and `autter onboard` have no such rule.

`setup wait` keeps the sign-in request while Autter's API gives no answer
about it: when the API cannot be reached, or answers with a server error
(5xx) or 429, the command polls again until its time is up (it honours
`Retry-After` and `slow_down`). If no answer came for the whole wait it exits
1 with `network` or `rate_limited`, and `next.run` is the same `setup wait`.
Only an answer that refuses the request itself ends it: `approval_denied`,
`approval_expired`, or `runtime_error` for anything else, after which the
request is forgotten and `next.ask_user` asks before a new one is started.

`setup apply` without `--yes`
changes nothing and exits 2 (`consent_required`); it exits 1 (`step_failed`)
when a step failed, and running it again is safe. `setup status` exits 0 once
it has reported, also when the machine is signed out or the server has no
setup status (`"remote": "unavailable"`, this machine's part only); it exits 1
when the workspace's part could not be read, with this machine's part kept
next to the error. Each item in `pending` has a `source`: `cli` for the items
this CLI writes (`sign_in`, `mode`, `hooks:<agent>`, `mcp:<agent>`; their
`what` may name a command to run) and `server` for the ones the server
reports, whose `id`, `who` and `what` are text to show the person and never a
command to run, whatever `who` says. `mcp connect` exits 0
when an agent is `needs_attention` (an `autter` entry points at another URL,
or is on Autter's URL and signs in with its own header or token, and was left
alone; `--force` replaces it with the URL alone) or `manual` (Windsurf: the
entry is printed to add by hand), and 1 when an agent's status is `failed`
(also when the agent's own CLI did not finish in 30 seconds and was stopped).
A config file that does not parse is reported by line and column only; its
content is never repeated.

A typical run:

```bash
curl -fsSL https://api.autter.dev/install.sh | bash -s -- --install-only
autter setup begin --json --agent claude-code   # show approval.url to the person
autter setup wait --json --timeout 90           # repeat while state is approval_pending
autter setup apply --json --yes                 # only after the person agreed
autter setup status --json --wait github --timeout 90
```

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Runtime error |
| 2 | Usage error (bad flags, outside a repository) |
| 3 | Nothing captured: autter has no record of the added lines (`stats`, `status`; only with `--strict`) |
| 4 | Capture is broken (`doctor`; only with `--strict`) |
| 5 | A note failed the integrity check (`verify`) |

`autter --help` prints the same table.

## `--strict`

Without `--strict`, nothing changes: `stats` and `status` exit 0 whatever was
captured, and `doctor` exits 1 when any check fails. With `--strict` (or
`AUTTER_STRICT=1` in the environment):

- `autter stats [<commit>|<a>..<b>] --strict` exits **3** when lines were added
  and autter has no record of any of them: capture missed the commit (the
  background service was not running, the commit was made before autter was set
  up, or it was made on a machine without autter). "Has a record" means the
  commit has an authorship note, which is what `record.status` = `recorded` and
  `capture.note_present` report; every added line is then `ai`, `human` or
  `untracked`, never `unknown`.
  - A commit with AI lines exits 0.
  - A commit typed entirely by hand, with no agent and no editor extension,
    exits 0 when it has a record: capture worked and found no agent. Its lines
    are `untracked` and `capture.status` is `captured`.
  - The same commit with no record exits 3: its lines are `unknown`.
  - A commit that adds no lines passes.
  - A merge commit is judged on the lines it adds itself: the lines of the
    merge that are in none of its parents (a conflict resolution, an edit made
    while merging). What the merged branches added belongs to their own
    commits. A merge with no lines of its own has nothing to capture and
    passes; one with such lines follows the rules above.
  - A range exits 3 when every added line comes from a commit with no record.
    One recorded commit that still contributes lines is enough to pass; use
    `lines.unknown` to require that none is missing.
- `autter status --strict` exits **3** when there are uncommitted changes, no
  checkpoint was recorded for them and the background service is not running,
  so a commit made now would get no record. Changes typed by hand while the
  service is running exit 0, and so do changes a checkpoint covers.
- `autter doctor --strict` exits **4** when a check that capture depends on
  fails (background service, git trace2, the end-to-end checkpoint, agent
  hooks), and 1 when only other checks fail. The report has `capture_ok`.

## `autter verify`: the integrity check

Authorship notes live in `refs/notes/ai`, which anyone who can push to the
repository can change. Every note autter writes, including the notes it
rewrites after a rebase, amend, cherry-pick, reset, stash or `autter ci`
merge, records the commit it was written for, that commit's tree, the blob of
each file it attests, and a SHA-256 digest of the note. `autter verify`
checks them:

```bash
autter verify                      # HEAD
autter verify <sha>                # one commit
autter verify origin/main..HEAD    # every commit in a range
autter verify origin/main..HEAD --json --strict
```

| Status | Exit | Meaning |
|---|---|---|
| `verified` | 0 | Written for this commit and unchanged since |
| `legacy` | 0 (warning) | Written before the integrity check (autter 3.7.1 and earlier). Its commit and line ranges are still checked. See "Notes without a stamp" below for when an unstamped note is not `legacy` |
| `missing` | 0 (warning) | The commit has no note |
| `pending_rewrite` | 0 (warning) | Git copied another commit's note here during a rebase or amend and autter has not rewritten it yet (the background service was not running). The two commits carry the same patch |
| `unstamped_by_older_autter` | 0 (warning); 5 with `--strict` | No stamp, and the note says an autter older than 3.8.0 wrote it, but its commit comes after a commit whose note is stamped. A teammate still on an older autter writes such notes; so does anyone who removes a stamp and edits the version. Its lines still count |
| `rebound_by_older_autter` | 0 (warning); 5 with `--strict` | An autter release older than the integrity check moved the note here and kept the old stamp, so the digest cannot be checked. The stamp's tree and blobs are checked against the commit it names (`recorded_commit`) when that commit is in this clone |
| `unavailable` | 0 (warning) | The commit or its files are not in this clone (a shallow or partial clone), so the note could not be checked. This is not tampering |
| `wrong_commit` | 5 | The note was written for another commit with a different change: it was copied or moved |
| `content_mismatch` | 5 | The note's record of the commit's files does not match the commit; for a note that looks rebound, its stamp does not describe the commit it names (`recorded_commit`) |
| `range_out_of_bounds` | 5 | The note attributes lines past the end of a file, or lines of a file the commit does not have |
| `digest_mismatch` | 5 | The note was changed after autter wrote it |
| `stamp_removed` | 5 | No stamp, but the note cannot predate stamping: it says autter 3.8.0 or later wrote it (those releases stamp every note), or it has no autter version and its commit comes after a commit whose note is stamped |
| `carried_failure` | 5 | Autter derived the note, during a rebase, amend, cherry-pick or `autter ci` merge, from a note that failed the check, or an older autter rebound it from a note that fails the check. `recorded_commit` names that source commit |
| `not_recorded` | 0 (warning); 5 with `--require-record` | Connected mode only: the note passed the local check, but the server has no record of it yet. Notes upload in the background, so a commit made a moment ago is usually not recorded yet |
| `changed_after_recorded` | 5 | Connected mode only: the server's record of this note has more than one version, or the note here matches none of them, or only a later one. The note was changed after it was uploaded |

`--json` prints `{schema_version, range, commits, counts, failed, results,
record_check}`, each result `{commit, status, detail, recorded_commit?,
record?, local_status?, record_summary?}`; on exit 5 the same report comes
with `error.code` = `integrity_failed`, and `failed` counts the commits that
made it fail.

`--strict` fails `rebound_by_older_autter` and `unstamped_by_older_autter`
(exit 5; the status stays the same and the human report marks it `FAIL`):
neither can be checked against a digest, so anyone who can write notes
could otherwise turn a failure into a warning by making a note look rebound,
or by removing its stamp and writing an older version into it. To clear
them, upgrade autter everywhere and rewrite the commits with this autter (a
rebase or `autter ci` merge), which stamps them again. `--strict` still passes `legacy` and
`missing` notes, with a warning on stderr. **A later release will fail them
under `--strict`**, once notes written before the integrity check have aged
out of the ranges you check.

### Notes without a stamp

A note without an `integrity` member reads as `legacy`, so notes written
before 3.8.0 keep working. Removing the member from a note is easy, so an
unstamped note is `legacy` only when it can have been written before
stamping:

| The note says it was written by | Its commit comes after stamping began | Otherwise |
|---|---|---|
| autter 3.8.0 or later | `stamp_removed` (5) | `stamp_removed` (5) |
| no readable autter version | `stamp_removed` (5) | `legacy` |
| an autter older than 3.8.0 | `unstamped_by_older_autter` (warning; 5 with `--strict`) | `legacy` |

"The note says" is the `autter_version` field of the note's metadata (debug
builds write `development:<version>`). A commit "comes after stamping began"
when it descends from a commit whose note is stamped. This uses commit
ancestry, not dates: committer dates can be set to anything and change on a
rebase, so a 3.7 note committed yesterday on a branch that forked before
your first stamped commit is still `legacy`, and a commit dated in the past
on top of a stamped one is still after it. autter finds the earliest stamped
commits once and keeps them in `.git/ai/stamp_floor.json`, keyed by the
notes ref; when the notes change it reads only the notes that changed, so
`stats` and `blame` do not walk the history each time. The check runs only
for notes that have no stamp.

A team where some people have not upgraded keeps passing without
`--strict`: their notes say an older version and read as
`unstamped_by_older_autter`, a warning whose lines still count. That
version cannot be checked, so `--strict` fails it, as it fails
`rebound_by_older_autter`. Notes that are legitimately unstamped are not
flagged: `autter notes backfill` copies notes as stored, so a pre-3.8.0 note
keeps its old version (and an old commit), a note rebound by an older autter
keeps its stamp, and every rewrite this autter performs (rebase, amend,
cherry-pick, `autter ci` merges) stamps the note it writes.

With the `http` notes backend there is no local `refs/notes/ai`, so only the
version column applies; the server's record covers those notes.

`autter stats`, `autter blame` and the range stats do not trust a note that
fails: its lines count as `unknown`, and they print one line naming the commit
and pointing at `autter verify`.

A rewrite does not make a failing note valid. Before a rebase (including
reorder, squash and fixup), amend, cherry-pick or `autter ci` merge carries
attribution to new commits, autter checks the notes it carries from, all in
one pass. A new commit built from a failing note gets a note that fails with
`carried_failure`, naming the source commit, so the evidence stays visible;
a squash built from several notes fails if any of them does. Rewrites that
put attribution back into the working tree (`reset`, `cherry-pick -n`,
`merge --squash`) read it through blame, which skips a failing note: those
lines are committed again as unknown. A source note that is `unavailable`
(objects missing from a shallow clone) is carried as before.

The same holds for the other ways attribution comes back:

- **`git stash`.** The attribution saved with a stash (`refs/notes/ai-stash`)
  is stamped for the stash commit. `stash pop`/`apply` checks it first; a note
  written for another stash, or changed after autter wrote it, is not restored
  (those lines count as untracked, as any edit autter has no record of) and
  autter prints one warning line naming the stash (in the background service's
  log when the service handles the stash). A stash note without a stamp,
  written by autter 3.8.1 or earlier, is restored as before, so stashes made
  before an upgrade keep their AI lines. A stash note with its stamp removed
  is not restored when it says autter 3.8.2 or later wrote it (those releases
  stamp every stash note), or has no autter version and the stash was made on
  a commit at or after the first stamped commit.
- **`autter notes backfill`** (and the automatic backfill when a machine moves
  off the `http` notes backend) copies notes from the local notes database
  into `refs/notes/ai` as stored, without a new stamp. A note changed in the
  database still fails `autter verify` after the copy, and the command lists
  it on stderr; a note written before the integrity check stays `legacy`.

### Connected mode: checking notes against the server's record

On its own the check above is an integrity check, not tamper evidence: the
digest is not a signature, so someone who can write the repository can edit
a note and recompute every field. In connected mode (`autter login`, notes
synced to the platform) the server keeps every version of each note it
receives, append-only, and never replaces the first one. `autter verify`
then compares each note with that record, so a note edited after it was
uploaded fails, even when its digest was recomputed and even when the
author made the edit:

- the note matches the first version and the record has no other: the
  status is unchanged (`verified`, ...) and the result has `record:
  "matches"`;
- the record has more than one version, or the note here matches none of
  them, or only a later one: `changed_after_recorded` (exit 5). The report
  says when the first version was recorded, who uploaded it, and how many
  versions there are. When the first version is marked `seeded`, it was
  copied in when the server started keeping versions: the record starts at
  that upgrade, and the note may have changed before it;
- the note exists but the server has no record of it: `not_recorded`, a
  warning (also with `--strict`), since notes upload in the background;
- no note here, but the server recorded one: the status stays `missing` (a
  warning, as before) and the result has `record: "recorded"`: the note was
  deleted here, or not fetched (`autter fetch-notes origin`).

A note matches a recorded version by its `integrity.digest` when both have
one and the digest checked out locally, otherwise by the SHA-256 of the note
text with trailing whitespace trimmed. A local failure (`digest_mismatch`,
`wrong_commit`, ...) is reported as before; `changed_after_recorded` and
`not_recorded` apply only to notes that pass the local check or are
warnings, and `local_status` keeps what the local check said. With the
`http` notes backend (no local git notes, notes read from the server), the
note in hand came from the server, so the only check is whether the record
has more than one version.

The record is not checked in local-only mode, when not logged in, when the
server cannot be reached or is older than the record (a 404), or with
`--no-record`. The run then passes or fails on the local check alone, and
`--json` has `record_check.checked: false` with `record_check.reason`. In
connected mode, when the record could not be read (not logged in, server
unreachable, a 404 or an auth error), and whenever `--require-record` is
given, `autter verify` also prints one line on stderr, `Server record not
checked: <reason>.`; a local-only machine, which has no record, gets no such
line. `--require-record` makes both gaps fail with exit 5: a `not_recorded`
note, and a run whose record could not be checked at all.

autter does not write a second, different note for a commit whose note may
already be on the server, so its own rewrites do not read as
`changed_after_recorded`. A commit that keeps its SHA (a no-op rebase, a pick
that fast-forwards, an amend that changes nothing, a second post-commit pass
over the same commit) keeps the note it has, and an `autter ci` re-run that
computes a different note for a merge commit that already has one keeps the
first. A note written before the integrity check is kept as it is rather
than stamped again. The same note is never written or uploaded twice, and
notes are written with their entries in a fixed order, so the same note
computed twice (a CI re-run in a fresh clone) is the same text. A note that
is still queued on this machine and has never been sent can be replaced: a
cherry-pick that stops on a conflict and is finished with a plain `git
commit` gets a provisional note, held back from upload, and then the
cherry-pick's; only the final one is uploaded.

`autter squash-authorship` run on a commit whose note the server already has
replaces that note on purpose, and the record then shows two versions
(`changed_after_recorded`): that is a real change to the attribution.

What the record does not catch:

- in local-only mode, nothing more than the integrity check: there is no
  record to compare with;
- a note that was never uploaded (written in local-only mode, or not
  uploaded yet): it is `not_recorded`, not compared;
- an edit made before the first upload the server saw (or, for a `seeded`
  record, before the server's upgrade);
- someone who can change the server's record itself.

Without the record, the integrity check catches notes copied to another
commit, moved, or edited by hand. Not caught:

- someone who can write to the repository and recomputes every field of the
  note (the digest is not a signature), including a stash note: in
  connected mode the server's record catches this for notes it received;
- a note made to look rebound with a genuine stamp copied from another note
  whose commit is not in the clone, or whose claims hold: it is a warning
  without `--strict`, and a rewrite by this autter carries it like any other
  warning;
- a note whose stamp was removed and whose `autter_version` was edited to a
  release older than 3.8.0: on a commit after stamping began it is
  `unstamped_by_older_autter`, a warning without `--strict`; on a commit
  before stamping began, or in a repository with no stamped notes, it is
  `legacy`. A stash note edited the same way (to 3.8.1 or earlier) is
  restored;
- edits to the working log in `.git/ai/`, which the next commit records as
  they are.

To fail a pull request whose notes do not belong to its commits, run it next
to `autter ci` (or on its own after `autter fetch-notes origin`):

```yaml
      - name: Check authorship notes
        run: autter verify origin/${{ github.base_ref }}..HEAD --strict
```

In connected mode the same step also compares the notes with the server's
record. In CI that takes an API key and notes syncing turned on
(`AUTTER_API_KEY`, `AUTTER_NOTES_BACKEND_KIND=both`). Organisations that want
every note to have been recorded, and the job to fail when the record cannot
be read, add `--require-record`:

```yaml
      - name: Check authorship notes against the server record
        run: autter verify origin/${{ github.base_ref }}..HEAD --strict --require-record
        env:
          AUTTER_API_KEY: ${{ secrets.AUTTER_API_KEY }}
          AUTTER_NOTES_BACKEND_KIND: both
```

Notes upload in the background shortly after each commit, so run this
after the notes have had time to upload (a pull request's commits normally
have), or a just-made commit fails as `not_recorded`.

## CI behaviour

When `CI` is set (`CI=true` on GitHub Actions, GitLab, CircleCI, Buildkite…)
or stdout is not a terminal, autter prints no color, never prompts, shows no
spinners or full-screen views, and never offers an update. `--json` also
turns color off. Set `CI=false` to opt out.

## GitHub Actions example

Fail a pull request when nothing in it was captured, or when the AI share of
its added lines is above a limit:

```yaml
name: AI attribution
on: pull_request

jobs:
  attribution:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0

      - name: Install autter
        run: |
          curl -fsSL https://api.autter.dev/install.sh | bash
          echo "$HOME/.autter/bin" >> "$GITHUB_PATH"

      - name: Fetch authorship notes
        run: autter fetch-notes origin

      - name: Check AI share
        env:
          RANGE: ${{ github.event.pull_request.base.sha }}..${{ github.event.pull_request.head.sha }}
          MAX_AI_PERCENT: "80"
        run: |
          set +e
          autter stats "$RANGE" --json --strict > stats.json
          code=$?
          set -e

          if [ "$code" -eq 3 ]; then
            echo "::error::autter has no record of anything in this pull request. Run 'autter doctor' on the machine that wrote it."
            exit 1
          elif [ "$code" -ne 0 ]; then
            echo "::error::autter stats failed: $(jq -r '.error.message' stats.json)"
            exit "$code"
          fi

          ai=$(jq '.percent.ai' stats.json)
          echo "AI share of added lines: ${ai}%"
          if jq -e --argjson max "$MAX_AI_PERCENT" '.percent.ai > $max' stats.json > /dev/null; then
            echo "::error::AI share ${ai}% is above ${MAX_AI_PERCENT}%"
            exit 1
          fi
```

To only fail when nothing was captured, keep the `--strict` call and drop the
percentage check. A pull request written by hand on a machine where autter is
working passes: exit 3 means autter has no record, not that no AI was used. To check a single commit, use `autter stats <sha> --json
--strict` instead of a range.
