# Let your coding agent set up Autter

## Summary

Setting Autter up meant running an installer, answering its questions and then adding the MCP server to each agent. Now you can paste one prompt into your coding agent and it does the work: it installs the CLI, shows you one link to approve, and connects your agents after you agree. The CLI has a set of commands made for this. Each prints one JSON document, says what to do next, and never waits on a prompt.

The prompt:

```text
Set up Autter for me. Follow https://autter.dev/auth.md exactly. Ask me before changing any coding agent's configuration, and finish by telling me what is connected, what you verified and what is still pending.
```

## Added

- **`autter setup begin|wait|apply|status`**, the steps an agent runs. With `--json` each prints one document with a `state` and a `next` object (`tell_user`, `ask_user`, `run`, `offer`). None reads stdin, opens a browser or waits past its timeout. No command prints the device code or a token.
  - `autter setup begin --json [--agent <id>] [--switch-workspace]` says who is signed in on this machine. When nobody is, it starts one browser approval and prints its link. A request that is still open is shown again, not replaced. It refuses a sign-in link that is not on Autter's web app (`unexpected_verification_host`).
  - Every `setup` subcommand, `autter org`, `autter connect` and `autter login --json` stop when the CLI points at a non-default API or web app address (`non_default_api`, exit 1) unless `--allow-custom-api` is passed: no request is made, nothing is changed and no link is printed. An address that equals the default one does not count. Once the flag is passed, the command in `next.run` ends in `--allow-custom-api` too. Plain `autter login`, `autter mcp` and `autter onboard` have no such rule. A `signed_in` answer lists the coding agents found on this machine in `agents`, the last `--agent` id is remembered for a `setup begin` without it, and the questions before `setup apply` say that it turns on connected mode.
  - `autter setup wait --json [--timeout <seconds>]` waits for that approval (default 90 seconds, at most 600). It answers `signed_in`, or `approval_pending` when time runs out. A denied or expired request is an error (`approval_denied`, `approval_expired`). It can return up to 15 seconds after `--timeout`: the last check is given that long, so an approval the server answers slowly at the deadline is not lost. A server error (5xx) or a rate limit (429) does not end the request: the command polls again, honouring `Retry-After`, and if no answer came for the whole wait it exits 1 with `network` or `rate_limited` and the same `setup wait` in `next.run`. A poll the server refuses outright forgets the request and asks before starting a new one.
  - A sign-in request left on disk is removed once the machine is signed in. On Windows its file is restricted to your account before the device code is written, and two `setup begin` commands started at once make one request and show the same link.
  - `autter setup apply --json --yes [--agents <a,b>] [--no-hooks] [--no-mcp] [--no-skills] [--force]` adds Autter to the agents on this machine in five steps: connected mode, capture hooks (with git's trace2 settings), the skills, the `autter` MCP entry, and a restart of the background service. Each step reports `done`, `unchanged`, `skipped` or `failed`, and running it again is safe. Without `--yes` nothing changes (`consent_required`, exit 2). It exits 1 (`step_failed`) when a step failed. Your telemetry choice is left alone unless you pass `--telemetry` or `--no-telemetry`. It never saves `API_BASE` or `API_KEY` from the environment to `~/.autter/config.json`; `autter onboard`, `autter install-hooks` and the installers still do, as before. A program a step starts (an agent's or editor's own CLI, `git`) gets no input and a time limit, and one that does not finish is stopped and fails its step.
  - `autter setup status --json [--wait <connection>] [--timeout <seconds>]` reports the sign-in, the mode, hooks and MCP entries per agent, and what the workspace has connected: GitHub, repositories, runtime, Slack and issues. It lists what is still pending and who does it; each item has a `source`, `cli` for the items the CLI writes and `server` for text the server reports, which is shown to the person and is never a command to run. `--timeout` counts from the start of the command. `--wait github` reads again every 5 seconds until GitHub is connected or time runs out. On an Autter server without the endpoint it shows this machine's part and `"remote": "unavailable"`.
  - `autter setup` with no subcommand is `autter onboard`, as before.
- **Install-only installers**, for an agent that continues with `autter setup begin`. The binary is installed and nothing else happens: no sign-in, no `autter onboard`, no questions. The last line printed is `autter <version> installed at <path>`.
  - macOS, Linux, WSL: `curl -fsSL https://api.autter.dev/install.sh | bash -s -- --install-only`, or `AUTTER_INSTALL_ONLY=1`.
  - Windows: set `AUTTER_INSTALL_ONLY=1` before running `install.ps1`, or fetch `https://api.autter.dev/install.ps1?install_only=1`.
  - npm installs only the binary already; its closing message now names `autter setup begin` beside `autter onboard`.
- **`autter login --no-browser`** prints the link and never opens a browser from the CLI.
- **`autter login --json`** signs in in two calls, one JSON document each. The first prints the approval link and exits. The same command run again waits (`--timeout`, default 90 seconds) and signs in once you approve.
- **`autter mcp status [--agent <name>]... [--json]`** says, for each agent, whether it is installed, whether `autter` is registered, whether the entry points at this server, and how it signs in (OAuth, or a token header). It runs no agent and changes nothing.
- **More agents for `autter mcp connect`:**

  | Agent | `--agent` | How |
  |---|---|---|
  | Copilot CLI | `copilot` | `mcpServers.autter = {"type": "http", "url"}` in `~/.copilot/mcp-config.json` |
  | Zed | `zed` | `context_servers.autter = {"url"}` in Zed's `settings.json` |
  | Windsurf | `windsurf` | Detected, not written. The entry is printed for you to add by hand (status `manual`). |

- **`claude-code` names Claude Code.** `--agent` and `--agents` take `claude-code` as well as `claude`, and the setup commands report the agent as `claude-code`.
- **`autter org list [--json]`** lists the workspaces of the account signed in on this machine and marks the one it is signed in to.
- **`autter org use <slug> [--json]`** uses another workspace. A browser sign-in is for one workspace, so the answer names the command that starts a new approval (`autter setup begin --switch-workspace`). A machine signed in with a personal access token switches straight away.
- **`autter connect list [--json]`** shows GitHub, repositories, runtime, Slack and issues: connected, pending, not started or needs attention.
- **`autter connect <connection> [--no-browser] [--json]`** prints the link to Autter's setup page where you finish that connection, and opens it when run at a terminal. A connection is made in the browser. No command here takes a token or a key.
- **JSON Schema and error codes.** `docs/schemas/autter-cli.schema.json` has an entry for every new document. New `error.code` values: `approval_denied`, `approval_expired`, `no_pending_request`, `unexpected_verification_host`, `non_default_api`, `network`, `rate_limited`, `consent_required`, `server_too_old`, `workspace_not_found` and `step_failed`. `docs/scripting.md` lists them.

## Changed

- **`autter mcp connect` leaves an `autter` entry that points at another URL alone.** It used to replace the entry. Now the agent is reported as `needs_attention` (in text, "needs attention"), nothing is written, and the command still exits 0. Run `autter mcp connect --agent <name> --force` to replace the entry. `autter setup apply` follows the same rule and takes `--force` too. If a script relied on `mcp connect` to repoint an old entry, add `--force`.
- **`autter mcp connect` leaves an `autter` entry that signs in its own way alone.** An entry on Autter's URL that carries headers (for example `Authorization: Bearer <token>`), a token variable or an `env` block used to be rewritten to the URL alone, which removed the token. Now it is `needs_attention` as well, and the note says so without printing the header. `--force` replaces it with the URL alone. An entry the CLI wrote itself is still "already connected".
- **`autter mcp connect` gives an agent's own CLI 30 seconds and no input.** `claude mcp add` and the like are stopped if they do not finish (on Windows with their child processes); the agent is then `failed`, its note names the command, and the file is not edited behind the CLI's back.
- **A config file that does not parse is reported by line and column.** `autter mcp connect`, `disconnect`, `status` and `setup apply` used to print the parser's message, which for TOML quotes the line (and so a token on it). The note is now `<file> is not valid TOML (line 3, column 9)`, and the same for JSON.
- **Config files keep their permissions when autter rewrites them.** The replacement file takes the mode of the file it replaces on macOS and Linux and keeps its ACL on Windows, and each write uses its own temporary file next to the target.
- **`autter mcp connect --json` and `autter mcp disconnect --json` follow the standard JSON contract.** The document gains `schema_version` (1) and `command` (`mcp connect` or `mcp disconnect`), and each agent gains a `sign_in` hint. The fields that were there before keep their names and meaning. A run where an agent failed still exits 1, and under `--json` its document now carries an `error` object (`runtime_error`) next to the report.
- **`autter setup --help` is its own page.** It lists the four subcommands. `autter onboard --help` is unchanged.
- The `repo-memory` skill tells agents that `autter setup begin` starts the full setup, beside `autter mcp connect`.
