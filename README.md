<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/docs/brand/autter-logo-dark.png">
  <img src="assets/docs/brand/autter-logo-light.png" alt="autter" width="380">
</picture>

<h1>autter CLI</h1>

**git blame for AI.** Know which agent, model and prompt wrote every line.

[![Discussions](https://img.shields.io/github/discussions/Autter-dev/autter-cli?style=flat-square)](https://github.com/Autter-dev/autter-cli/discussions)
[![Release](https://img.shields.io/github/v/release/Autter-dev/autter-cli?style=flat-square)](https://github.com/Autter-dev/autter-cli/releases)
[![npm](https://img.shields.io/npm/v/@autter/cli?style=flat-square)](https://www.npmjs.com/package/@autter/cli)
[![License](https://img.shields.io/badge/license-Apache_2.0-blue?style=flat-square)](LICENSE)

</div>

```bash
curl -fsSL https://api.autter.dev/install.sh | bash
```

Windows, npm and other options are under [Install](#install). No account needed: the CLI works fully offline, and connects to [Autter](https://autter.dev) when you want team features.

<p align="center">
  <img src="assets/docs/autter-blame.gif" width="860"
       alt="autter blame marks each line as human or AI and lists the agent, model and prompt behind the AI lines; autter blame --why then shows the prompt that wrote one line">
</p>

<img src="assets/docs/brand/autter-harbour.jpg" width="240" align="right" alt="Captain Patch, the Autter otter, waving from the harbor">

Thanks for stopping by. We built autter because the reasoning behind AI-written code kept getting lost in chat windows, and we wanted it to live in the repository, next to the code it explains. If that idea clicks for you, come see what we're building around it at [autter.dev](https://autter.dev). And if something breaks, confuses you, or you just want to say hi, find us in [Discussions](https://github.com/Autter-dev/autter-cli/discussions).

Captain Patch and the Autter team

<br clear="all" />

The **autter CLI** is an open source git extension that records which lines of your code were written by AI. Each AI line is tied to the **agent, model and prompt** that produced it, in Git Notes that travel with the repository, so the reasoning behind the code stays with the code instead of in a chat window. You keep prompting and committing the way you already do.

- `autter blame <file>` is `git blame` with AI attribution on every line.
- `autter blame --why <file>:<line>` shows the agent, model, commit and prompt behind one line.
- `autter show-prompt <ref>` prints the full prompt record.
- `autter stats` reports the AI share of a commit or range.

On commit, Autter prints the split for that commit:

```
[hooks-doctor 0afe44b2] wsl compat check
2 files changed, 81 insertions(+), 3 deletions(-)

you  ██░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░ ai
     6%                                  94%
```

## Two ways to use it

The CLI works on its own, offline. Connecting it to Autter is optional, and you can switch either way at any time with `autter onboard`.

| | **Offline (local-only)** | **With Autter** |
|---|---|---|
| Set up | `autter onboard --local` | `autter onboard`, then pick "connect" (or `autter login`) |
| Account | None | Your Autter organization |
| Where data lives | Git Notes in your repository (`refs/notes/ai`) and on this machine | Notes and prompt transcripts in your organization's own database |
| What you get | `blame`, `blame --why`, `show-prompt`, `stats`, `diff`, `log`, `wrapped`, `verify` | Everything offline gives you, plus cross-repository dashboards, prompt search, team and contributor analytics, and [More commands](#more-commands) such as `ask`, `memory`, `context` and `lineage` |
| Network | None. Notes travel with `git push` and `git fetch` to your own remote | Authenticated Autter API |

### Offline

```bash
autter onboard --local
# prompt, commit as usual, then:
autter blame src/main.rs
autter stats HEAD~10..HEAD
```

Attribution, blame and stats run entirely on your machine; no code, prompts or usage data leave it. Prompt transcripts stay on the machine that made the commit.

### With Autter

```bash
autter onboard          # pick "connect" and approve the device in your browser
autter whoami
```

Attribution keeps working the same way; Autter adds the organization-wide view on top. To go back to offline: `autter logout && autter onboard --local --force`. Details are in [Connect to the Autter platform](#connect-to-the-autter-platform-optional).

## Install

**Mac, Linux, Windows (WSL)**

```bash
curl -fsSL https://api.autter.dev/install.sh | bash
```

**Windows (PowerShell, Command Prompt, or Git Bash)**

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -Command "iex (irm https://api.autter.dev/install.ps1)"
```

Use the `api.autter.dev` URL exactly as shown (other hosts serve the website, which fails with parse errors). Afterwards, open a new terminal so `autter` is on your `PATH`; the installer also prints the full path to `autter.exe` if you want to run it right away.

**npm (any platform, Node.js 18+)**

```bash
npm install -g @autter/cli
autter onboard
```

The npm package is a thin bootstrapper: it downloads the same release binary into `~/.autter/bin` and verifies its checksum, so hooks and self-updates work identically to the script installs.

**System requirements:** git 2.22+, Linux glibc 2.35+ (Ubuntu 22.04+), macOS 11+, Windows 10+, Node.js 18+ for the npm path. See [INSTALL.md](INSTALL.md) for details including Docker-based setup on older Linux distros.

> **Git Bash is not WSL.** The bash installer needs a real Linux environment, so on Windows it only runs inside [WSL](https://learn.microsoft.com/windows/wsl/about) — in Git Bash it exits with instructions. Use the Windows command instead (it works from Git Bash too), and install the CLI where your coding agents actually run: agents launched from Windows need the native install, agents inside WSL need the WSL install.

Signed in to Autter? [**Settings → CLI setup**](https://app.autter.dev/cli/install) in the dashboard generates a single-use command that runs this same installer **and signs the machine in automatically** via a short-lived signed token — no separate login step.

The installer is the only setup step. There are **no per-repo hooks to wire up and no git config to edit** — commit with the Agent, the git CLI, or any git client and attribution lands on the commit automatically.

Installation lets you choose **local-only** mode or **connect to the Autter platform**, and the choice is reversible at any time with `autter onboard`. Local-only attribution, blame, and stats run entirely on your machine — no code, prompts, or usage data ever leave it.

For verification steps, privacy controls, everyday commands, and troubleshooting, read the **[full installation and setup guide](INSTALL.md)**.

### Let your coding agent set up Autter

Paste this into Claude Code, Cursor, Codex or another coding agent:

```text
Set up Autter for me. Follow https://autter.dev/auth.md exactly. Ask me before changing any coding agent's configuration, and finish by telling me what is connected, what you verified and what is still pending.
```

The agent installs the CLI, shows you one link to approve in the browser, and asks before it changes any agent's configuration. It runs these commands, which you can also run yourself:

```bash
autter setup begin --json        # who is signed in; if nobody, an approval link
autter setup wait --json         # waits for you to approve, then signs in
autter setup apply --json --yes  # connected mode, capture hooks, skills, the MCP server
autter setup status --json       # what is set up, what is connected, what is pending
```

Each prints one JSON document with a `next` object that names the next step. None reads stdin or opens a browser, and `apply` changes nothing without `--yes`. `autter connect <connection>` prints the link where you finish GitHub, Slack and the other connections, and `autter org list` shows your workspaces. An agent installs the CLI with the [install-only](INSTALL.md#install-only-for-coding-agents-and-scripts) form of the installer, which only places the binary.

## Works with

Agents that support the [Autter standard](https://github.com/autter-dev/autter-cli/blob/main/specs/autter_standard_v3.0.0.md):

![Claude Code](https://img.shields.io/badge/Claude_Code-555?style=for-the-badge)
![Codex](https://img.shields.io/badge/Codex-555?style=for-the-badge)
![Cursor](https://img.shields.io/badge/Cursor-555?style=for-the-badge)
![GitHub Copilot](https://img.shields.io/badge/GitHub_Copilot-555?style=for-the-badge)
![OpenCode](https://img.shields.io/badge/OpenCode-555?style=for-the-badge)
![Pi](https://img.shields.io/badge/Pi-555?style=for-the-badge)
![Windsurf](https://img.shields.io/badge/Windsurf-555?style=for-the-badge)
![Droid](https://img.shields.io/badge/Droid-555?style=for-the-badge)
![Amp](https://img.shields.io/badge/Amp-555?style=for-the-badge)
![Gemini](https://img.shields.io/badge/Gemini-555?style=for-the-badge)
![Continue](https://img.shields.io/badge/Continue-555?style=for-the-badge)
![Junie](https://img.shields.io/badge/Junie-555?style=for-the-badge)
![Rovo Dev](https://img.shields.io/badge/Rovo_Dev-555?style=for-the-badge)
![Firebender](https://img.shields.io/badge/Firebender-555?style=for-the-badge)
[![+ Add an Agent](https://img.shields.io/badge/+_Add_an_Agent-1f6feb?style=for-the-badge)](https://autter.dev/docs/guides/add-your-agent)

## AI Blame

`autter blame` is a drop-in replacement for `git blame` that adds AI attribution to every line. It accepts [all standard `git blame` flags](https://git-scm.com/docs/git-blame).

```bash
autter blame --date short ratelimit.py
```

```
human 9de4cdcd (Maya Chen <maya@example.com> 2026-11-03  7)         self.tokens = burst
human 9de4cdcd (Maya Chen <maya@example.com> 2026-11-03  8)         self.last = time.monotonic()
AI    56f25769 (claude                       2026-11-10  9)
AI    56f25769 (claude                       2026-11-10 10)     def allow(self, cost=1):
AI    56f25769 (claude                       2026-11-10 11)         now = time.monotonic()
AI    56f25769 (claude                       2026-11-10 12)         elapsed = now - self.last
...
AI    94964f12 (cursor                       2026-11-18 21)     def wait_time(self, cost=1):
AI    94964f12 (cursor                       2026-11-18 22)         need = cost - self.tokens

Prompts behind the AI lines:
  s_0e786784  claude  claude-sonnet-4-5  lines 9-19
  s_ce3f86d1  cursor  gpt-5-codex        lines 20-23
Details: autter show-prompt s_0e786784  |  autter blame --why ratelimit.py:9
```

The first column marks each line: `AI` for lines an agent wrote, `human` for lines typed in an editor with the Autter extension, and `untracked` for changes made outside both.

### From a line to the prompt that wrote it

1. **`autter blame <file>`** shows who wrote each line. On a terminal it ends with a legend of the prompts behind the AI lines: a short reference (`s_3f9a2c1d`), the agent, the model and the lines. `--show-prompt` puts the reference on every AI line, and prints the legend even when piped.
2. **`autter blame --why <file>:<line>`** explains one line: agent, model, the prompt reference, the agent's own session ID, the commit, and the prompt transcript, or why there is none.
3. **`autter show-prompt <ref>`** prints the full prompt record as JSON: agent, model, session, line counts, the commit whose note holds it, and the transcript. It takes the short reference, a full session ID (`s_` + 14 hex), an older 16-hex prompt hash, any unique prefix of 4+ hex characters, or the agent's own session ID. `autter show-prompt --help` lists where each ID appears.
4. **`git show <commit>`** is the change itself.

`autter lineage <file>:<line>` is the same as `autter blame --why <file>:<line>`. From a production error instead of a line, `autter lineage <issue-id>` walks a Runtime issue back to its release, commit, PR and owner, and says which failing frames an AI agent wrote (see [System investigations](docs/system-investigations.md)).

Transcripts are read from this machine first, then from the Autter platform when you are connected and signed in. When one can't be shown, `--why` and `show-prompt` (in `transcript.reason`) say why: none was recorded, it stayed on the machine that made the commit (local mode), or you need to sign in. Notes made on other machines arrive with `autter fetch-notes`. The web app has no page per prompt or session yet, so there is no link to one.

<img align="right" width="350" alt="Autter VS Code extension showing color-coded AI blame in the gutter" src="https://github.com/user-attachments/assets/94e332e7-5d96-4e5c-8757-63ac0e2f88e0" />

Community plugins surface this attribution directly in popular IDEs, color-coded by agent session. Hover a line to read the underlying prompt or its summary.

**Supported Editors**

- [VS Code](https://marketplace.visualstudio.com/items?itemName=autter.autter-vscode)
- [Cursor](https://marketplace.visualstudio.com/items?itemName=autter.autter-vscode)
- [Windsurf](https://marketplace.visualstudio.com/items?itemName=autter.autter-vscode)
- [Antigravity](https://marketplace.visualstudio.com/items?itemName=autter.autter-vscode)
- [Emacs magit](https://github.com/jwiegley/magit-ai) (community, via magit-ai)
- *Added support for another editor? [Open a PR](https://github.com/autter-dev/autter-cli/pulls)*

<br clear="all" />

## Attribution Stats

Line-level attribution lets you follow AI code across the whole SDLC. Measure how much AI code is accepted, committed, survives review, and reaches production — so you can tell which tools and practices actually work.

```bash
autter stats --json
autter stats <start_sha>..<end_sha> --json
```

It computes % AI code, AI lines generated vs committed, acceptance rates, and human overrides, broken down by tool and model. More in the [stats command reference](https://autter.dev/docs/cli/commit-stats).

### Scripting and CI

Every reporting command (`stats`, `status`, `log`, `show`, `blame`, `diff`, `whoami`, `doctor`, `sync status`) takes `--json` and prints exactly one JSON document on stdout, with a `schema_version` and, on failure, an `error` object. Fields are only ever added. With `--strict` (or `AUTTER_STRICT=1`), `stats` and `status` fail when autter has no record of the lines that were added (capture missed them; a recorded commit typed by hand passes) and `doctor` fails when capture is broken:

| Exit code | Meaning |
|---|---|
| 0 | Success |
| 1 | Runtime error |
| 2 | Usage error (bad flags, outside a repository) |
| 3 | Nothing captured: autter has no record of the added lines (`stats`, `status`; only with `--strict`) |
| 4 | Capture is broken (`doctor`; only with `--strict`) |
| 5 | A note failed the integrity check (`verify`), or was carried by a rewrite from one that did |

```bash
autter stats "$BASE..$HEAD" --json --strict | jq '.percent.ai'
```

In CI (`CI=true`) or when output is not a terminal, autter prints no color, prompts or spinners. `autter verify origin/main..HEAD --strict` checks that each commit's authorship note was written for that commit and has not been changed since (an integrity check); stats and blame count the lines of a note that fails as unknown. See [Scripting and CI](docs/scripting.md) for the JSON Schema, error codes and a GitHub Actions workflow that fails a pull request when nothing was captured or the AI share is too high.

<details>
<summary>Example JSON output</summary>

```json
{
  "schema_version": 1,
  "commit": "3f2a9c1e…",
  "human_additions": 28,
  "unknown_additions": 0,
  "ai_additions": 76,
  "ai_accepted": 47,
  "git_diff_deleted_lines": 34,
  "git_diff_added_lines": 104,
  "tool_model_breakdown": {
    "claude_code/claude-sonnet-4-5-20250929": {
      "ai_additions": 76,
      "ai_accepted": 47
    }
  },
  "lines": { "added": 104, "deleted": 34, "ai": 76, "human": 28, "untracked": 0, "unknown": 0 },
  "percent": { "ai": 73.1, "human": 26.9, "untracked": 0.0, "unknown": 0.0 },
  "capture": { "status": "captured", "note_present": true }
}
```

</details>

### Year in review

For a year at a glance, `autter wrapped` draws a screenshot-ready card of your AI-assisted coding in the repository: AI share by month, top agent and model, most-prompted file, longest prompt, streak and busiest weekday. `--json` prints the same numbers, and `--share` publishes the card as a page with a share image. Prompt text never leaves the machine unless you pass `--include-prompt-text`.

## Why Autter

- 🪄 **Zero workflow change** — prompt and commit exactly as you do today; attribution metadata is attached to every commit for you.
- ⚡ **No overhead** — Autter avoids Git hooks (slow and painful to set up per repo) and never wraps the git binary, so your git commands run at full speed.
- 💻 **Local-first** — works offline and needs no login.
- 🔒 **Safe prompt storage** — each AI line traces back to the prompt that produced it. Sessions are scanned, redacted, and stored outside git, keeping repos lean, enabling access control, and stopping PII or secrets from leaking.
- 🌐 **Git-native and open** — Autter authored the [open standard](https://github.com/autter-dev/autter-cli/blob/main/specs/autter_standard_v3.0.0.md) for tracking AI-generated code in Git Notes.

Want a closer look?

<a href="https://cal.com/sagnik-autter/15min" target="_blank"><img src="assets/docs/buttons/meet-the-maintainers.svg" alt="Meet the maintainers" height="40" /></a>

## Connect to the Autter platform (optional)

You never need an account to use Autter. Connecting simply links a machine to your Autter organization so attribution and prompt history can drive cross-repository dashboards, prompt search, team and contributor analytics, and audit history.

Start with the guided browser flow:

```bash
autter onboard
```

Pick "connect" and authorize the device in your browser. To sign in again later without re-running onboarding:

```bash
autter login
```

That opens a browser, shows a one-time code, and waits until you approve the device. If the browser flow is unavailable, mint a **Personal Access Token (PAT)** under **Org Settings → Access Tokens** and register it directly:

```bash
autter login --token autter_pat_xxxxxxxx

autter whoami
```

Once a machine is connected:

- **Authorship notes** (the AI-vs-human breakdown per commit) and **prompt transcripts** are written on commit to **your organization's own database** through the authenticated Autter API. The CLI never receives or stores a database connection URL.
- A token is bound to your account. If you belong to more than one organization, each push is routed to whichever org owns the repository (resolved from its git remote), with your default org as the fallback.
- Tokens can be managed or revoked, and CLI activity (token created, sign-in, data pushed) reviewed, under **Settings → Access Tokens** in the dashboard.

Return to local-only mode whenever you like:

```bash
autter logout                 # clear stored credentials
autter onboard --local --force
```

On connected machines, repository prompt-sharing rules also apply to streamed session content. For example, `autter config --add exclude_prompts_in_repositories "https://github.com/acme/private-*"` keeps matching repositories' session content out of the upload queue. When repository restrictions are configured, streams without enough repository context to apply those rules are not uploaded.

After upgrading, session and trace events queued by older versions are held once for consent, since those rows do not record whether repository sharing was permitted when captured. Inspect them with `autter sync status`; use `autter sync import --yes` only if you intend to upload that history, or `autter sync purge --force` to discard the upload backlog.

### Configuration

`autter` reads `~/.autter/config.json`. The defaults target the hosted platform; override them per machine for self-hosting or CI:

| Field | Default | Purpose |
|-------|---------|---------|
| `api_base_url` | `https://api.autter.dev` | Auth + token exchange |
| `notes_backend.kind` | `git_notes` (local) / `http` (connected) | Where authorship notes go |
| `notes_backend.backend_url` | `https://cli.autter.dev` | API endpoint used for authenticated notes, prompt, metrics, and attribution sync |
| `prompt_storage` | `local` / `default` (connected) | `default` uploads prompts, `local` keeps them on-device |
| `telemetry_oss` | `on` | `off` disables all anonymous usage analytics and error reporting |

Environment overrides: `AUTTER_API_BASE_URL`, `AUTTER_WEB_URL`, `AUTTER_NOTES_BACKEND_KIND`, `AUTTER_NOTES_BACKEND_URL`, `AUTTER_API_KEY` (for CI).

### Telemetry

Autter reports **anonymous** usage analytics and error data so the tool can improve. Telemetry is **off until you opt in** during `autter onboard` (or with `autter telemetry on`), and is built to be safe and fully auditable:

- **Never any personal data** — no code, prompts, file paths, repo names, usernames, or IP addresses.
- **Only coarse, anonymous signals** — a random install ID, device info (OS, CPU architecture, core count), the Autter version, and error/exception messages.
- **A local mirror of everything sent** lives at `~/.autter/internal/telemetry.log` (one JSON object per event) so you can see exactly what left the machine.

Inspect or change it anytime:

```bash
autter telemetry status      # is it on/off + where the audit log lives
autter telemetry log         # show everything that has been sent (last 50)
autter telemetry log --all   # show the full audit log
autter telemetry off         # disable telemetry
autter telemetry on          # re-enable telemetry
```

You can also disable it by setting `"telemetry_oss": "off"` in `~/.autter/config.json`, or re-run the prompt with `autter onboard --force` (non-interactive installs accept `--telemetry` / `--no-telemetry`).

## More commands

These commands use your Autter organization's data, so most need a connected machine.

### System investigations

Use `autter ask` for evidence-backed system questions ("why did this happen and what is the impact"), `autter lineage <issue-id>` to go from a Runtime issue to the release, commit, PR, owner and AI authorship behind it, `autter logs` for structured Runtime log queries, and `autter threads` to search and resume the same private debugging history as Dashboard Ask. See [usage and examples](docs/system-investigations.md).

### Repository memory

Use `autter memory search "<question>"` to rank what Autter knows about the repository you're in (its shared memory pages, learnings, production lessons, team rules, past findings, wiki and code) by meaning, `autter memory for [<file>...]` to read the memory's area pages for the files you're editing (with what worked and what didn't there), and `autter memory show`, `areas` and `ledger` to browse it. Add `--json` for coding agents. Nothing is sent in local mode or for repositories excluded from sharing.

For coding agents, `autter context "<task>"` is the one call to start with: the memory facts (with `rmf_…` ids to cite), wiki pages and code structure that matter for the task, ranked and cut to a token budget, as Markdown. It is the CLI form of the `get_context` MCP tool, and the `repo-memory` skill tells agents to use it when the Autter MCP server isn't connected. `autter memory skills install` writes the repository's memory skill into the checkout (`.agents/skills/autter-repo-memory/SKILL.md` and a Cursor rule) so teammates' agents get it from git.

### Generated tests

When a review's generated tests catch a bug, the failing test is not committed to the PR. On the PR's branch, `autter tests run` writes the failing tests Autter kept into your checkout and runs them with their framework's command (it asks first: the tests are model-written and run with your environment). `autter tests list` shows what Autter wrote and why each failed, and `autter tests clean` removes the files again. A test that used Autter's temporary database runs only with `--database-url` pointing at a scratch database.

### Connect your agents to Autter's MCP server

`autter mcp connect` adds Autter's MCP server to every installed agent's user-level config (Claude Code, Codex, Cursor, VS Code, Gemini CLI, OpenCode, Copilot CLI, Zed). Only the URL is written; each agent signs you in with your Autter account the first time it uses it. Windsurf is detected, and its entry is printed for you to add by hand. An `autter` entry that points at another URL is left as it is and reported as "needs attention"; `--force` replaces it. `--dry-run` shows the changes, `--agent <name>` picks agents, `autter mcp status` shows where each agent stands without changing anything, and `autter mcp disconnect` removes the entry again.

## For teams and enterprises

<a href="https://cal.com/sagnik-autter/15min" target="_blank"><img src="assets/docs/buttons/get-early-access.svg" alt="Get early access" height="40" /></a>

**Autter for Teams** rolls Autter out across your whole organization. Connect GitHub, GitLab, Bitbucket, or Azure DevOps to get aggregate insight across every repository, plus the full trace of each agent session — from the first prompt to production.

- **Provenance** — line-level AI vs. human authorship across every repo, with the share of AI-written lines rolled up by pull request, repo, team, and contributor.
- **Analytics** — measure **% AI** and token cost, and track agent autonomy, token efficiency, and how much rework AI code needs before and after deploy.
- **Lifecycle** — follow AI code through your release pipelines and environments, see how much actually reaches production, and trace incidents back to the AI session that caused them.
- **Codebase scans** — agent-driven security, dependency, secret-detection, and code-quality scans across your codebase.
- **PR review & automation** — automatic AI pull-request reviews, generated PR descriptions, and after-review fix agents you can tune or build yourself.
- **Repo wikis** — auto-generated, always-current documentation for every repository.
- **Prompt store** — keep the prompt and full session behind every generated hunk for harness engineering and review.

<p align="center">
  <img src="assets/docs/dashboard.png" width="860" alt="Autter dashboard: AI vs. human contribution share, AI spend by tool, daily, weekly and monthly active agents, and how long AI-written code survives compared with human code">
</p>

**Autter for Enterprise** runs entirely in your own cloud. Deploy into a customer-owned AWS account from versioned container images and Terraform modules — your VPC, data stores, object storage, KMS keys, and IAM roles — with audit logs and scoped access tokens. Nothing leaves your boundary.

## FAQs

#### How does it work?

1. Coding agents call `autter checkpoint` whenever they write code or change files via bash scripts.
1. On commit, Autter records line-level attribution in Git Notes, tying every AI line to the agent, model, and session behind it. Run `git log --show-notes="ai"` to view it.
1. When you `squash`, `merge`, `reset`, `rebase`, `stash`, or `cherry-pick`, Autter moves and merges those attributions so tracking stays accurate.

<p align="center">
  <img src="assets/docs/checkpoint.png" width="860" alt="Edits between checkpoints: human diffs, then a Claude Code diff marked by an AI checkpoint, then more human diffs. On commit, they become one authorship log for the new commit.">
</p>

*Autter never uses AI or heuristics to "guess" which code is AI — the agents report exactly which lines they wrote, giving the most accurate, explicit attribution possible.*

#### Does the agent have to commit for attribution to work?
No. Autter works no matter how a commit is created — your git client, the git CLI, and your own git aliases are all supported.

#### Notes attach to commits — how do attributions survive a rebase, squash, stash, or cherry-pick?
Autter inspects the final state of the code once the operation finishes and copies or merges attributions into a Git Note for every resulting commit. It is eventually consistent: the note is written 5–100 ms after the operation completes.

#### Can I use this solo?
Yes. Autter is free and open source, runs locally, and needs no login or team setup.

#### Is there a performance impact?
No. Autter uses no Git hooks and does not wrap git, so your git commands carry no added overhead.

#### Do I need to set up agent hooks?
No — Autter manages the agent hooks and checks them daily. To trigger that yourself (for example after installing a new agent), run `autter install-hooks`.

#### Who uses this?
Hundreds of engineering teams, including many in the Fortune 100, use Autter to understand their AI usage and make agents more effective in their codebases.

#### What's the difference between the open source CLI and the [teams version](https://autter.dev)?
The CLI accurately attributes AI code on every commit. The teams version adds a secure prompt store and joins data from across the SDLC — tying token spend to individual pull requests, computing % AI by PR, team, and repo, surfacing signals like rework during review, and tracing incidents back to the AI session that caused them. It also layers on agent-driven workflows: codebase security scans, automatic PR reviews and descriptions, after-review fix agents, and auto-generated repo wikis. Connect your SCM for aggregate stats across thousands of repos plus full observability into everything your agents do. Run it in our cloud, or deploy Autter for Enterprise entirely inside your own AWS account so nothing leaves your boundary.

#### What's supported, and what isn't?
Autter provides line-level attribution for AI-generated code whether it was written through an edit tool or a bash command. During a history rewrite (`rebase`, `stash`, `squash --merge`, and so on) Autter moves and merges attributions so nothing is lost.

**Which agents and editors checkpoint, and what does each path require?**

| Capture surface                                                  | How it's captured | Requirements / notes                                                          |
| ---------------------------------------------------------------- | ------ | ---------------------------------------------------------------------------- |
| CLI / terminal agents (Claude Code, Codex, Gemini, Amp, OpenCode, Droid, Pi, Continue, Copilot CLI, ...) | Agent hook configs written by `autter install-hooks` | Re-run `autter install-hooks` after installing a new agent. |
| VS Code built-in Copilot agent (agent mode)                      | VS Code ≥ 1.109.3: VS Code's native agent hooks (Preview) run autter from `~/.copilot/hooks/autter.json`; older VS Code: the autter extension detects agent edits itself | `autter install-hooks` writes the hook file and enables `~/.copilot/hooks` in the `chat.hookFilesLocations` setting. Restart VS Code afterwards. |
| Cursor / Windsurf / other agent IDEs                             | Their own hook configs written by `autter install-hooks` | |
| AI inline/tab completions in VS Code                             | autter extension (experimental) | OFF by default — enable the `autter.experiments.aiTabTracking` setting; without it, accepted completions count as untracked. |
| Manual (human) edits                                             | autter editor extensions (VS Code family, JetBrains, Visual Studio) fire a `known_human` checkpoint on save | Requires the extension. Edits made without an autter extension (e.g. vim, `sed`) are committed as untracked — still counted as non-AI, just not explicitly human-attested. |
| Remote dev (SSH / WSL / devcontainers / Codespaces)              | Same as above, but everything runs on the remote host | Install autter **on the remote host** and run `autter install-hooks` there; a local-only install looks healthy while capturing nothing. |

Run `autter debug` and read the **AI Agent Capture** section to see, per agent, whether the capture chain on this machine is complete.

Every supported agent and editor, its integration type, what is and is not captured, and the command that checks it end to end (`autter doctor --agent <name>`, which simulates the agent's hook calls) are listed in [docs/agents.md](docs/agents.md).

Here is the full breakdown of what is supported today:

| Capability                                                      | Status | Notes                                                                        |
| --------------------------------------------------------------- | ------ | ---------------------------------------------------------------------------- |
| Edit / Write / Patch tools                                      | ✅      | Line-level attribution recorded automatically.                               |
| Files created via Bash                                          | ✅      | May not work if the agent is not operating from the repository root.         |
| Git worktrees                                                   | ✅      | Attribution maintained across linked worktrees.                              |
| Background Agents                                               | ✅      | Run the [install script](https://autter.dev/docs/cli/install) in the agent environment's setup step. |
| Attribute lines from multiple Agent Sessions in the same commit | ✅      |                                                                              |
| Record which lines a human overrode                             | ✅      |                                                                              |
| Attribute sessions that produced no code                        | ✅      | Records token usage and session activity even when no code is accepted.      |
| Accepted rate per session                                       | ✅      |                                                                              |
| Added and deleted lines per session                             | ✅      |                                                                              |
| Tool-call level attribution                                     | ✅      | Resolves attributed lines to the tool call that generated them.              |
| Tokens and cost per commit and PR                               | ✅      | Aggregates token usage and cost across the sessions behind each commit/PR.   |
| Formatters                                                      | ✅      | Formatting will not change attribution to human.                             |
| Multi-repo root                                                 | ⚠️     | If you run an agent that edits multiple repos, Bash attributions only work when the agent runs each command with its cwd inside that repo. |

Git rewrite operations:

| Operation                                                       | Status | Notes                                                                        |
| --------------------------------------------------------------- | ------ | ---------------------------------------------------------------------------- |
| `git rebase`                                                    | ✅      | Attribution preserved. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/authorship/rebase_authorship.rs#L1810) |
| `git cherry-pick`                                               | ✅      | Attribution preserved. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/authorship/rebase_authorship.rs#L3364) |
| `git stash` / `git stash pop`                                  | ✅      | Attribution preserved. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/daemon.rs#L3516) |
| `git merge --squash`                                            | ✅      | Attribution preserved. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/authorship/rebase_authorship.rs#L374) |
| `git reset --soft`                                              | ✅      | Attribution preserved. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/authorship/rebase_authorship.rs#L4602) |
| `git reset --mixed`                                            | ✅      | Attribution preserved. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/authorship/rebase_authorship.rs#L4602) |
| `git reset --hard`                                              | ✅      | Attribution preserved for commits that remain in history. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/daemon.rs#L4489) |
| `git merge` (merge commit)                                      | ✅      | Attribution preserved. |
| `git commit --amend`                                            | ✅      | Attribution preserved, including unstaged and partially staged changes. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/authorship/rebase_authorship.rs#L4322) |
| `git checkout` / `git switch` (branches)                       | ✅      | Attribution follows the working tree across branch changes. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/daemon.rs#L2012) |
| `git pull` (fast-forward / `--rebase`)                          | ✅      | Attribution preserved, including autostashed changes. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/daemon.rs#L1962) |
| `git push` / `git pull` / `git fetch` / `git clone`            | ✅      | Attribution notes synced to/from the remote. Fetched notes are merged with local ones, never replace them. [View Code](https://github.com/Autter-dev/autter-cli/blob/19ce8af399dcb3879d23205beb2c2206611cb560/src/daemon.rs#L1830) |
| `git mv`                                                        | ✅      | Attribution follows the moved file, including through rebases and blame.     |
| `git filter-branch` / `git filter-repo`                        | ❌      | Bulk history rewrites are not tracked.                                        |
| `git replace`                                                  | ❌      | Object replacements are not tracked.                                         |

GitHub, GitLab, Bitbucket, Azure DevOps:

| Capability                                                      | Status | Notes                                                                        |
| --------------------------------------------------------------- | ------ | ---------------------------------------------------------------------------- |
| Squash and Merge                                                | ✅      | Requires [Autter for Teams](https://cal.com/sagnik-autter/15min) or [Open Source CI Actions](https://autter.dev/docs/cli/command-reference#ci) to preserve attribution. |
| Rebase and Merge                                                | ✅      | Requires [Autter for Teams](https://cal.com/sagnik-autter/15min) or [Open Source CI Actions](https://autter.dev/docs/cli/command-reference#ci) to preserve attribution. |

## Documentation

- [CI Actions](https://autter.dev/docs/cli/command-reference#ci) — preserve attribution through Rebase and Merge and Squash and Merge.
- [How Autter Works](https://autter.dev/docs/cli/how-autter-works)
- [Stats command](https://autter.dev/docs/cli/commit-stats) — aggregate % AI stats across commits.
- [Scripting and CI](docs/scripting.md) — `--json` output, exit codes, `--strict`, and a GitHub Actions example.
- [AI Blame](https://autter.dev/docs/cli/ai-blame)
- [Config](https://autter.dev/docs/cli/configuration)
- [Add support for an agent in Autter](https://autter.dev/docs/guides/add-your-agent)
- Install Autter in background agents (Claude Code on the web, Codex Cloud, Cursor background agents, Devin): run the [install script](https://autter.dev/docs/cli/install) in the agent environment's setup step. There are no agent-specific guides yet.
- [Supported agents and editors](docs/agents.md)
- [System investigations](docs/system-investigations.md)
- [Full install and setup guide](INSTALL.md)

## Acknowledgments

Autter builds on the foundation laid by the original authors of **[git-ai](https://github.com/git-ai-project/git-ai)**, who first showed that AI-code attribution could live natively inside a repository rather than in an external service. Their work is the starting point everything here grew from, and we're grateful for it.

The key idea we carried forward and built on is **Git Notes**. Git Notes let you attach metadata to a commit *after* it already exists, without rewriting the commit or touching its tree — so attribution can be recorded, moved, and merged independently of the code itself. Autter stores its line-level authorship data in a dedicated `refs/notes/ai` namespace, which is what makes attribution survive `rebase`, `squash`, `stash`, `cherry-pick`, and the other history rewrites, and what lets the same data sync across machines and the platform. We took that primitive and extended it into the full [Autter standard](https://github.com/autter-dev/autter-cli/blob/main/specs/autter_standard_v3.0.0.md) for tracking AI-generated code.

## License

[Apache 2.0](LICENSE)
