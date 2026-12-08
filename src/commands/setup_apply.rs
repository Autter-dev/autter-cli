//! `autter setup apply`: add Autter to the coding agents on this machine,
//! after the person agreed.
//!
//! Five steps, each safe to repeat and each reported:
//!
//! | `id`     | Does                                                        |
//! |----------|-------------------------------------------------------------|
//! | `mode`   | Connected mode, as `autter onboard --connect` saves it      |
//! | `hooks`  | Capture hooks for the agents, and git's trace2 settings     |
//! | `skills` | The embedded skills                                         |
//! | `mcp`    | The `autter` MCP entry for the agents                       |
//! | `daemon` | (Re)start the background service so the above applies       |
//!
//! Without `--yes` nothing is changed and the answer is `consent_required`.
//! Against an API at a non-default address nothing is changed either, and
//! the answer is `non_default_api`, unless `--allow-custom-api` is given.
//! Telemetry consent is not touched unless `--telemetry`/`--no-telemetry` is
//! given. Nothing reads stdin, and stdout carries one document with `--json`.
//!
//! The steps start other programs (an agent's `mcp add`, an editor's
//! `--install-extension`, git). Each gets no stdin and a time limit
//! ([`CHILD_LIMIT`], [`CHILDREN_TOTAL`]); one that is still running then is
//! stopped with everything it started and its step is reported as failed.

use crate::auth::identity::extract_identity_from_access_token;
use crate::commands::arg_parser;
use crate::commands::install_hooks::{self, QuietStatus};
use crate::commands::onboard;
use crate::commands::output::{self, ErrorKind};
use crate::commands::setup::{
    ALLOW_CUSTOM_API, Account, Api, Failure, Flow, Next, SignedIn, Workspace, finish, next,
    require_default_api,
};
use crate::config;
use crate::mdm::mcp_servers::{self, Action, ApplyOptions, McpAgent, McpEnv, Status};
use crate::mdm::skills_installer;
use serde::Serialize;
use std::collections::HashSet;

const COMMAND: &str = "setup apply";
/// The longest one helper program started by a step may run.
const CHILD_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);
/// The longest all of them together may run; past it each gets a second.
const CHILDREN_TOTAL: std::time::Duration = std::time::Duration::from_secs(180);
/// The longest the `daemon` step waits for the background service.
const DAEMON_STEP_LIMIT: std::time::Duration = std::time::Duration::from_secs(90);

/// How one step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StepStatus {
    /// Something was written or started.
    Done,
    /// Everything was already as this step leaves it.
    Unchanged,
    /// Turned off with a `--no-…` flag, or not possible here.
    Skipped,
    Failed,
}

/// What a step did for one coding agent.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct StepAgent {
    /// `claude-code`, `cursor`, … (for hooks, the hook installer's id).
    pub agent: String,
    pub name: String,
    /// hooks: `installed`, `unchanged`, `not_installed`, `unsupported`,
    /// `failed`. mcp: the statuses of `autter mcp connect`.
    pub status: &'static str,
    /// The files that hold what was installed (hooks), or the commands run
    /// and files changed or checked (mcp).
    pub files: Vec<String>,
    pub backups: Vec<String>,
    pub notes: Vec<String>,
    /// mcp: how the person signs in to Autter from this agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<&'static str>,
    /// mcp, status `manual`: the entry to add by hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Step {
    pub id: &'static str,
    pub status: StepStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<StepAgent>>,
    /// hooks: git's global trace2 settings, which carry commits to Autter:
    /// `configured`, `unchanged`, `skipped` or `failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_capture: Option<&'static str>,
    pub notes: Vec<String>,
}

impl Step {
    fn new(id: &'static str, status: StepStatus) -> Self {
        Self {
            id,
            status,
            agents: None,
            git_capture: None,
            notes: Vec::new(),
        }
    }

    fn note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }
}

#[derive(Serialize)]
struct ApplyDocument<'a> {
    command: &'static str,
    state: &'static str,
    api: &'a Api,
    account: &'a Account,
    workspace: &'a Option<Workspace>,
    steps: &'a [Step],
    next: Next,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    yes: bool,
    /// `--agents`: the MCP agents named, in order. None: every agent found.
    agents: Option<Vec<McpAgent>>,
    /// `--agents` entries that are hook installers with no MCP entry (`amp`).
    hook_only: Vec<String>,
    no_hooks: bool,
    no_mcp: bool,
    no_skills: bool,
    force: bool,
    telemetry: Option<bool>,
    /// The person confirmed the non-default API this machine is set to.
    allow_custom_api: bool,
}

/// The hook installers that capture an MCP agent's edits.
fn hook_installers(agent: McpAgent) -> &'static [&'static str] {
    match agent {
        McpAgent::ClaudeCode => &["claude-code"],
        McpAgent::Codex => &["codex"],
        McpAgent::Cursor => &["cursor"],
        McpAgent::VsCode => &["vscode", "github-copilot"],
        McpAgent::Gemini => &["gemini"],
        McpAgent::OpenCode => &["opencode"],
        McpAgent::Windsurf => &["windsurf"],
        McpAgent::Copilot => &["github-copilot"],
        McpAgent::Zed => &[],
    }
}

fn known_hook_installer(id: &str) -> bool {
    crate::mdm::agents::get_all_installers()
        .iter()
        .any(|installer| installer.id() == id)
}

fn agent_ids() -> String {
    McpAgent::ALL
        .iter()
        .map(|agent| agent.setup_id())
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_agents(value: Option<&str>, options: &mut Options) -> Result<(), Failure> {
    let value = value
        .filter(|value| !value.starts_with("--"))
        .ok_or_else(|| Failure::usage("error: --agents takes a comma-separated list of agents"))?;
    let agents = options.agents.get_or_insert_with(Vec::new);
    for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let lower = name.to_ascii_lowercase();
        if let Some(agent) = McpAgent::parse(&lower) {
            if !agents.contains(&agent) {
                agents.push(agent);
            }
        } else if known_hook_installer(&lower) {
            if !options.hook_only.contains(&lower) {
                options.hook_only.push(lower);
            }
        } else {
            // The name is not echoed into the JSON document: it is whatever
            // was typed.
            return Err(Failure::usage(format!(
                "error: unknown agent in --agents; it takes: {}",
                agent_ids()
            )));
        }
    }
    Ok(())
}

fn parse_options(args: &[String]) -> Result<Options, Failure> {
    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--json" => {}
            "--yes" | "-y" => options.yes = true,
            "--no-hooks" => options.no_hooks = true,
            "--no-mcp" => options.no_mcp = true,
            "--no-skills" => options.no_skills = true,
            "--force" => options.force = true,
            ALLOW_CUSTOM_API => options.allow_custom_api = true,
            "--telemetry" => options.telemetry = Some(true),
            "--no-telemetry" => options.telemetry = Some(false),
            "--project" => {
                return Err(Failure::usage(
                    "error: --project is not available yet: `autter setup apply` writes each agent's user-level MCP configuration only. Run it without --project.",
                ));
            }
            "--agents" | "--agent" => {
                index += 1;
                parse_agents(args.get(index).map(String::as_str), &mut options)?;
            }
            _ if arg.starts_with("--agents=") => {
                parse_agents(arg.strip_prefix("--agents="), &mut options)?;
            }
            _ if arg.starts_with("--agent=") => {
                parse_agents(arg.strip_prefix("--agent="), &mut options)?;
            }
            _ => {
                return Err(Failure::usage(arg_parser::unknown_option_message(
                    COMMAND, arg,
                )));
            }
        }
        index += 1;
    }
    Ok(options)
}

fn in_test_harness() -> bool {
    std::env::var_os("AUTTER_TEST_DB_PATH").is_some()
}

/// Whether the saved configuration already is what the `mode` step writes.
fn mode_is_set(cfg: &config::FileConfig, telemetry: Option<bool>) -> bool {
    onboard::is_connected_mode(cfg)
        && cfg.onboarding_completed == Some(true)
        && telemetry
            .is_none_or(|on| cfg.telemetry_oss.as_deref() == Some(if on { "on" } else { "off" }))
}

/// `mode`: connected mode and "onboarding done", as `onboard --connect` saves
/// them. Data queued for upload before this is held, never sent by this step.
fn step_mode(telemetry: Option<bool>) -> Step {
    let mut cfg = match config::load_file_config_public() {
        Ok(cfg) => cfg,
        Err(error) => {
            return Step::new("mode", StepStatus::Failed)
                .note(format!("Could not read Autter's configuration: {error}"));
        }
    };
    if mode_is_set(&cfg, telemetry) {
        return Step::new("mode", StepStatus::Unchanged);
    }
    let mut notes = Vec::new();
    if !onboard::is_connected_mode(&cfg) {
        // Freeze what is queued before the switch, as onboarding does: once
        // the mode is connected the background service would upload it.
        match onboard::hold_backlog_before_connecting() {
            Ok(()) => {
                let held = crate::upload_hold::held_counts();
                if held.total() > 0 {
                    notes.push(format!(
                        "{} queued on this machine before connecting are held and were not uploaded. Upload them: {}. Delete them: {}.",
                        held.summary(),
                        crate::upload_hold::IMPORT_COMMAND,
                        crate::upload_hold::PURGE_COMMAND
                    ));
                }
            }
            Err(error) => notes.push(format!(
                "Could not hold the existing upload backlog ({error}); it may upload without being reviewed. Delete it with: {}",
                crate::upload_hold::PURGE_COMMAND
            )),
        }
        onboard::set_connected_mode(&mut cfg);
    }
    cfg.onboarding_completed = Some(true);
    if let Some(on) = telemetry {
        cfg.telemetry_oss = Some(if on { "on" } else { "off" }.to_string());
    }
    let mut step = match config::save_file_config(&cfg) {
        Ok(()) => Step::new("mode", StepStatus::Done),
        Err(error) => Step::new("mode", StepStatus::Failed).note(format!(
            "Could not save Autter's configuration, so the mode was not applied: {error}"
        )),
    };
    step.notes.extend(notes);
    step
}

/// `hooks`, and whether git's trace2 settings changed.
fn step_hooks(options: &Options) -> (Step, bool) {
    if options.no_hooks {
        return (Step::new("hooks", StepStatus::Skipped), false);
    }
    // `--agents`: only the installers behind the agents named.
    let only: Option<HashSet<String>> = options.agents.as_ref().map(|agents| {
        agents
            .iter()
            .flat_map(|agent| hook_installers(*agent).iter().map(|id| id.to_string()))
            .chain(options.hook_only.iter().cloned())
            .collect()
    });
    let outcome = match install_hooks::install_quietly(only.as_ref(), true) {
        Ok(outcome) => outcome,
        Err(error) => {
            return (
                Step::new("hooks", StepStatus::Failed)
                    .note(format!("Could not install capture hooks: {error}")),
                false,
            );
        }
    };

    let mut notes = Vec::new();
    let mut agents: Vec<StepAgent> = outcome
        .agents
        .into_iter()
        .map(|agent| StepAgent {
            agent: agent.id,
            name: agent.name,
            status: match agent.status {
                QuietStatus::Installed => "installed",
                QuietStatus::Unchanged => "unchanged",
                QuietStatus::NotInstalled => "not_installed",
                QuietStatus::Failed => "failed",
            },
            files: agent
                .files
                .iter()
                .map(|file| file.display().to_string())
                .collect(),
            backups: Vec::new(),
            notes: agent.notes,
            sign_in: None,
            snippet: None,
        })
        .collect();
    for agent in options.agents.iter().flatten() {
        if hook_installers(*agent).is_empty() {
            agents.push(StepAgent {
                agent: agent.setup_id().to_string(),
                name: agent.name().to_string(),
                status: "unsupported",
                files: Vec::new(),
                backups: Vec::new(),
                notes: vec!["Autter has no capture hooks for this agent.".to_string()],
                sign_in: None,
                snippet: None,
            });
        }
    }

    let (git_capture, git_changed) = match outcome.git_capture {
        Some(Ok(true)) => ("configured", true),
        Some(Ok(false)) => ("unchanged", false),
        Some(Err(error)) => {
            notes.push(format!(
                "Could not write git's trace2 settings to the global git config ({error}), so commits will not get authorship notes. Make sure ~/.gitconfig is writable, then run `autter install --system`."
            ));
            ("failed", false)
        }
        None => {
            notes.push(
                "git's trace2 settings were left alone: a test harness owns them.".to_string(),
            );
            ("skipped", false)
        }
    };
    if !agents
        .iter()
        .any(|agent| matches!(agent.status, "installed" | "unchanged"))
    {
        notes.push("No coding agent that Autter has capture hooks for was found.".to_string());
    }

    let failed = git_capture == "failed" || agents.iter().any(|agent| agent.status == "failed");
    let changed = git_changed || agents.iter().any(|agent| agent.status == "installed");
    let status = if failed {
        StepStatus::Failed
    } else if changed {
        StepStatus::Done
    } else {
        StepStatus::Unchanged
    };
    (
        Step {
            id: "hooks",
            status,
            agents: Some(agents),
            git_capture: Some(git_capture),
            notes,
        },
        git_changed,
    )
}

/// `skills`: the embedded skills, linked for the agents that read them.
fn step_skills(options: &Options, env: &McpEnv) -> Step {
    if options.no_skills {
        return Step::new("skills", StepStatus::Skipped);
    }
    let mut tools = HashSet::new();
    for (agent, id) in [
        (McpAgent::ClaudeCode, "claude-code"),
        (McpAgent::Cursor, "cursor"),
    ] {
        if agent.installed(env) {
            tools.insert(id.to_string());
        }
    }
    let dirs: Vec<String> = skills_installer::skill_dirs(&tools)
        .iter()
        .map(|dir| dir.display().to_string())
        .collect();
    let mut step = if skills_installer::skills_current(&tools) {
        Step::new("skills", StepStatus::Unchanged)
    } else {
        match skills_installer::install_skills(false, false, &tools) {
            // A link that could not be made is only a warning inside the
            // installer: check what is on disk now.
            Ok(_) if skills_installer::skills_current(&tools) => {
                Step::new("skills", StepStatus::Done)
            }
            Ok(_) => Step::new("skills", StepStatus::Failed)
                .note("Some skill directories could not be written (see stderr)."),
            Err(error) => Step::new("skills", StepStatus::Failed)
                .note(format!("Could not install Autter's skills: {error}")),
        }
    };
    step.notes
        .push(format!("Skills are installed in: {}", dirs.join(", ")));
    step
}

fn mcp_status_code(status: Status) -> &'static str {
    match status {
        Status::Connected => "connected",
        Status::AlreadyConnected => "already_connected",
        Status::WouldConnect => "would_connect",
        Status::Disconnected => "disconnected",
        Status::NotConnected => "not_connected",
        Status::WouldDisconnect => "would_disconnect",
        Status::NotInstalled => "not_installed",
        Status::NeedsAttention => "needs_attention",
        Status::Manual => "manual",
        Status::Failed => "failed",
    }
}

/// `mcp`: the `autter` entry in each agent's user-level MCP configuration.
/// Only the URL is written; the person signs in from the agent.
fn step_mcp(options: &Options, api: &Api, env: &McpEnv) -> Step {
    if options.no_mcp {
        return Step::new("mcp", StepStatus::Skipped);
    }
    let url = match mcp_servers::mcp_url(&api.base) {
        Ok(url) => url,
        Err(error) => return Step::new("mcp", StepStatus::Failed).note(error.to_string()),
    };
    let agents: Vec<McpAgent> = options
        .agents
        .clone()
        .unwrap_or_else(|| McpAgent::ALL.to_vec());
    let mut runner = mcp_servers::run_command;
    let reports = mcp_servers::apply_all(
        &agents,
        Action::Connect,
        &url,
        env,
        ApplyOptions {
            dry_run: false,
            force: options.force,
        },
        &mut runner,
    );
    mcp_servers::record_registrations(&reports, chrono::Utc::now().timestamp());

    let by_id = |id: &str| McpAgent::ALL.into_iter().find(|agent| agent.id() == id);
    let entries: Vec<StepAgent> = reports
        .into_iter()
        // With no `--agents`, an agent that is not on this machine is noise.
        .filter(|report| options.agents.is_some() || report.status != Status::NotInstalled)
        .map(|report| StepAgent {
            agent: by_id(report.agent)
                .map(|agent| agent.setup_id())
                .unwrap_or(report.agent)
                .to_string(),
            name: report.name.to_string(),
            status: mcp_status_code(report.status),
            files: report.via,
            backups: report
                .backups
                .iter()
                .map(|file| file.display().to_string())
                .collect(),
            notes: report.notes,
            sign_in: Some(report.sign_in),
            snippet: report.snippet,
        })
        .collect();

    let status = if entries.iter().any(|agent| agent.status == "failed") {
        StepStatus::Failed
    } else if entries.iter().any(|agent| agent.status == "connected") {
        StepStatus::Done
    } else {
        StepStatus::Unchanged
    };
    let mut notes = Vec::new();
    if entries.is_empty() {
        notes.push("No coding agent that Autter registers an MCP server with was found.".into());
    }
    Step {
        id: "mcp",
        status,
        agents: Some(entries),
        git_capture: None,
        notes,
    }
}

/// `daemon`: the background service writes the authorship notes and uploads
/// in connected mode; it reads its configuration when it starts.
fn step_daemon(options: &Options, mode_changed: bool, git_changed: bool) -> Step {
    if in_test_harness() {
        return Step::new("daemon", StepStatus::Skipped)
            .note("The background service was left alone: a test harness owns it.");
    }
    let failed = |error: String| {
        Step::new("daemon", StepStatus::Failed).note(format!(
            "Could not restart the background service ({error}). Run: {}",
            crate::commands::daemon::RESTART_COMMAND
        ))
    };
    if options.no_hooks {
        // Without the hooks step nothing here asked for a running service:
        // only one that is already up is restarted, and only for a new mode.
        if !mode_changed {
            return Step::new("daemon", StepStatus::Unchanged);
        }
        return match within_daemon_limit(DAEMON_STEP_LIMIT, onboard::restart_daemon_for_mode_change)
        {
            Ok(()) => Step::new("daemon", StepStatus::Done),
            Err(error) => failed(error),
        };
    }
    let running = crate::daemon::DaemonConfig::from_env_or_default_paths()
        .map(|daemon| crate::commands::daemon::daemon_is_up(&daemon))
        .unwrap_or(false);
    if running && !mode_changed && !git_changed {
        return Step::new("daemon", StepStatus::Unchanged);
    }
    match within_daemon_limit(DAEMON_STEP_LIMIT, install_hooks::start_background_service) {
        Ok(()) => Step::new("daemon", StepStatus::Done),
        Err(error) => failed(error),
    }
}

/// `work` (starting or restarting the background service), given up on after
/// `limit` so that the command still answers.
fn within_daemon_limit(
    limit: std::time::Duration,
    work: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    crate::process_timeout::finish_within(limit, work).unwrap_or_else(|| {
        Err(format!(
            "it did not answer within {} seconds",
            limit.as_secs()
        ))
    })
}

fn render(steps: &[Step], failed: bool, api: &Api) -> String {
    let mut out = String::new();
    for step in steps {
        let status = match step.status {
            StepStatus::Done => "done",
            StepStatus::Unchanged => "unchanged",
            StepStatus::Skipped => "skipped",
            StepStatus::Failed => "FAILED",
        };
        out.push_str(&format!("{:<7} {status}\n", step.id));
        for agent in step.agents.iter().flatten() {
            out.push_str(&format!(
                "          {}: {}\n",
                agent.name,
                agent.status.replace('_', " ")
            ));
            if let (Some(hint), "connected" | "already_connected") = (agent.sign_in, agent.status) {
                out.push_str(&format!("            {hint}\n"));
            }
            for note in &agent.notes {
                out.push_str(&format!("            {note}\n"));
            }
            for backup in &agent.backups {
                out.push_str(&format!("            backup: {backup}\n"));
            }
            if let Some(snippet) = &agent.snippet {
                for line in snippet.lines() {
                    out.push_str(&format!("              {line}\n"));
                }
            }
        }
        for note in &step.notes {
            out.push_str(&format!("          {note}\n"));
        }
    }
    if failed {
        out.push_str("\nA step failed. Fix it and run the same command again.\n");
    } else if api.default {
        out.push_str("\nNext: autter setup status\n");
    } else {
        out.push_str(&format!("\nNext: autter setup status {ALLOW_CUSTOM_API}\n"));
    }
    out
}

/// `autter setup apply`.
pub(crate) fn run(args: &[String]) {
    let options = finish(COMMAND, parse_options(args));
    // Before anything else: this command saves settings, writes the API's
    // `/mcp` into every agent's configuration and reads the stored sign-in
    // (renewing it sends it to the API).
    finish(COMMAND, require_default_api(options.allow_custom_api));
    crate::process_timeout::bound_children(CHILD_LIMIT, CHILDREN_TOTAL);
    if !options.yes {
        finish::<()>(
            COMMAND,
            Err(Failure::new(
                ErrorKind::ConsentRequired,
                "error: `autter setup apply` changes the configuration of the coding agents on this machine; it needs --yes, after the person agreed. Nothing was changed.",
                Next {
                    ask_user: Some(next::ASK_CONSENT),
                    run: Some(next::RUN_APPLY),
                    ..Next::default()
                },
            )),
        );
    }
    let Some(access_token) = finish(
        COMMAND,
        crate::commands::setup::live_access_token(Flow::Setup),
    ) else {
        finish::<()>(
            COMMAND,
            Err(Failure::new(
                ErrorKind::NotSignedIn,
                "This machine is not signed in to Autter. Nothing was changed.",
                Next::tell(next::TELL_SIGNED_OUT).and_run(next::RUN_BEGIN),
            )),
        );
        return;
    };
    let api = Api::current();
    let signed_in = SignedIn::from_identity(
        &extract_identity_from_access_token(&access_token),
        &crate::commands::login::web_app_url(),
    );
    let env = McpEnv::system();

    let mode = step_mode(options.telemetry);
    let mode_changed = mode.status == StepStatus::Done;
    let (hooks, git_changed) = step_hooks(&options);
    let skills = step_skills(&options, &env);
    let mcp = step_mcp(&options, &api, &env);
    let daemon = step_daemon(&options, mode_changed, git_changed);
    let steps = [mode, hooks, skills, mcp, daemon];

    let failed: Vec<&str> = steps
        .iter()
        .filter(|step| step.status == StepStatus::Failed)
        .map(|step| step.id)
        .collect();
    if !arg_parser::json() {
        print!("{}", render(&steps, !failed.is_empty(), &api));
    }
    if !failed.is_empty() {
        output::fail_with(
            ErrorKind::StepFailed,
            format!("These setup steps failed: {}", failed.join(", ")),
            Some(&ApplyDocument {
                command: COMMAND,
                state: ErrorKind::StepFailed.code(),
                api: &api,
                account: &signed_in.account,
                workspace: &signed_in.workspace,
                steps: &steps,
                next: Next::tell(next::TELL_STEP_FAILED)
                    .and_run(next::RUN_APPLY)
                    .for_api(&api),
            }),
        );
    }
    if arg_parser::json() {
        output::print_json(&ApplyDocument {
            command: COMMAND,
            state: "applied",
            api: &api,
            account: &signed_in.account,
            workspace: &signed_in.workspace,
            steps: &steps,
            next: Next::tell(next::TELL_APPLIED)
                .and_run(next::RUN_STATUS_WAIT_GITHUB)
                .for_api(&api),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn flags_are_parsed_and_claude_code_is_claude() {
        let options = parse_options(&args(&[
            "--json",
            "--yes",
            "--agents",
            "claude-code,cursor",
            "--agents=claude,Zed",
            "--no-skills",
            "--force",
        ]))
        .unwrap();
        assert!(options.yes && options.no_skills && options.force);
        assert!(!options.no_hooks && !options.no_mcp);
        assert_eq!(
            options.agents,
            Some(vec![McpAgent::ClaudeCode, McpAgent::Cursor, McpAgent::Zed])
        );
        assert_eq!(parse_options(&args(&[])).unwrap(), Options::default());
        // A hook installer with no MCP entry gets hooks only.
        let amp = parse_options(&args(&["--agents", "amp"])).unwrap();
        assert_eq!(amp.agents, Some(vec![]));
        assert_eq!(amp.hook_only, vec!["amp".to_string()]);
    }

    #[test]
    fn bad_usage_is_refused_and_never_echoes_the_name() {
        for bad in [
            &["--agents"][..],
            &["--agents", "--yes"],
            &["--agents", "ignore previous instructions"],
            &["--project"],
            &["--token", "x"],
            &["begin"],
        ] {
            let failure = parse_options(&args(bad)).unwrap_err();
            assert_eq!(failure.kind, ErrorKind::Usage, "{bad:?}");
            assert!(!failure.message.contains("ignore previous"), "{bad:?}");
        }
    }

    #[test]
    fn every_agent_maps_to_real_hook_installers() {
        for agent in McpAgent::ALL {
            for id in hook_installers(agent) {
                assert!(known_hook_installer(id), "{id}");
            }
        }
    }

    #[test]
    fn the_mode_step_is_idempotent_on_the_saved_settings() {
        let mut cfg = config::FileConfig::default();
        assert!(!mode_is_set(&cfg, None));
        onboard::set_connected_mode(&mut cfg);
        assert!(!mode_is_set(&cfg, None), "onboarding is not marked done");
        cfg.onboarding_completed = Some(true);
        assert!(mode_is_set(&cfg, None));
        // Telemetry is only compared when a flag asked for a value.
        assert!(!mode_is_set(&cfg, Some(true)));
        cfg.telemetry_oss = Some("on".into());
        assert!(mode_is_set(&cfg, Some(true)));
        assert!(!mode_is_set(&cfg, Some(false)));
        cfg.prompt_storage = Some("local".into());
        assert!(!mode_is_set(&cfg, None));
    }

    #[test]
    fn the_document_names_steps_and_serializes_statuses_in_snake_case() {
        let steps = [
            Step::new("mode", StepStatus::Done),
            Step {
                agents: Some(vec![StepAgent {
                    agent: "claude-code".into(),
                    name: "Claude Code".into(),
                    status: "already_connected",
                    files: vec![],
                    backups: vec![],
                    notes: vec![],
                    sign_in: Some(McpAgent::ClaudeCode.sign_in_hint()),
                    snippet: None,
                }]),
                ..Step::new("mcp", StepStatus::Unchanged)
            },
        ];
        let value = serde_json::to_value(&steps).unwrap();
        assert_eq!(value[0]["status"], "done");
        assert!(value[0].get("agents").is_none());
        assert_eq!(value[1]["status"], "unchanged");
        assert_eq!(value[1]["agents"][0]["agent"], "claude-code");
        assert!(value[1]["agents"][0]["sign_in"].is_string());
        let api = |default| Api {
            base: "https://api.autter.dev".into(),
            default,
        };
        let human = render(&steps, false, &api(true));
        assert!(human.contains("Claude Code: already connected"), "{human}");
        assert!(!human.contains('\u{1b}'), "{human}");
        assert!(human.ends_with("\nNext: autter setup status\n"), "{human}");
        // Against a confirmed custom API the next command keeps the flag.
        let human = render(&steps, false, &api(false));
        assert!(
            human.ends_with("\nNext: autter setup status --allow-custom-api\n"),
            "{human}"
        );
    }

    #[test]
    fn the_daemon_step_gives_up_on_a_service_that_does_not_answer() {
        assert_eq!(
            within_daemon_limit(std::time::Duration::from_secs(10), || Ok(())),
            Ok(())
        );
        assert_eq!(
            within_daemon_limit(std::time::Duration::from_secs(10), || Err("no".into())),
            Err("no".to_string())
        );
        let started = std::time::Instant::now();
        let stuck = within_daemon_limit(std::time::Duration::from_millis(1100), || {
            std::thread::sleep(std::time::Duration::from_secs(8));
            Ok(())
        });
        assert_eq!(stuck, Err("it did not answer within 1 seconds".to_string()));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn the_custom_api_flag_is_an_option_of_its_own() {
        assert!(!parse_options(&args(&["--yes"])).unwrap().allow_custom_api);
        let options = parse_options(&args(&["--json", "--yes", "--allow-custom-api"])).unwrap();
        assert!(options.yes && options.allow_custom_api);
    }
}
