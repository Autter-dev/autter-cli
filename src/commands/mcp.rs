//! `autter mcp connect|disconnect|status`: register Autter's MCP server with
//! every coding agent on this machine, take it out again, or say where it is
//! registered.
//!
//! The server is `<api base>/mcp` (the API this CLI talks to) and signs people
//! in with OAuth, so only its URL is written; each agent asks the person to
//! sign in the first time it uses it. See `crate::mdm::mcp_servers` for each
//! agent's file and format.
use crate::commands::arg_parser::{self, ScanMode};
use crate::commands::output::{self, ErrorKind};
use crate::config::Config;
use crate::error::AutterError;
use crate::mdm::mcp_servers::{
    self, Action, AgentReport, AgentStatus, ApplyOptions, McpAgent, McpAuth, McpEnv, Status,
};
use serde::Serialize;
use std::path::Path;

/// What `autter mcp <subcommand>` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subcommand {
    Connect,
    Disconnect,
    /// Read-only.
    Status,
}

impl Subcommand {
    /// The `command` field of the `--json` document.
    fn command(self) -> &'static str {
        match self {
            Subcommand::Connect => "mcp connect",
            Subcommand::Disconnect => "mcp disconnect",
            Subcommand::Status => "mcp status",
        }
    }
}

#[derive(Debug, PartialEq)]
struct Options {
    subcommand: Subcommand,
    agents: Vec<McpAgent>,
    dry_run: bool,
    force: bool,
}

/// `autter mcp connect|disconnect --json`.
#[derive(Serialize)]
struct ChangeDocument<'a> {
    command: &'static str,
    url: &'a str,
    dry_run: bool,
    agents: &'a [AgentReport],
}

/// `autter mcp status --json`.
#[derive(Serialize)]
struct StatusDocument<'a> {
    command: &'static str,
    url: &'a str,
    agents: &'a [AgentStatus],
}

fn agent_names() -> String {
    McpAgent::ALL
        .iter()
        .map(|agent| agent.id())
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_options(args: &[String]) -> Result<Options, String> {
    let mut subcommand = None;
    let mut agents: Vec<McpAgent> = Vec::new();
    let mut dry_run = false;
    let mut force = false;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--dry-run" => dry_run = true,
            "--force" => force = true,
            "--agent" => {
                let value = args
                    .get(index + 1)
                    .filter(|value| !value.starts_with("--"))
                    .ok_or("--agent requires a value")?;
                for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                    let agent = McpAgent::parse(name).ok_or_else(|| {
                        format!("unknown agent {name}; --agent takes: {}", agent_names())
                    })?;
                    if !agents.contains(&agent) {
                        agents.push(agent);
                    }
                }
                index += 1;
            }
            "connect" if subcommand.is_none() => subcommand = Some(Subcommand::Connect),
            "disconnect" if subcommand.is_none() => subcommand = Some(Subcommand::Disconnect),
            "status" if subcommand.is_none() => subcommand = Some(Subcommand::Status),
            other if other.starts_with('-') => {
                return Err(format!("unknown option for mcp: {other}"));
            }
            other if subcommand.is_none() => {
                return Err(format!("unknown mcp subcommand: {other}"));
            }
            other => return Err(format!("unexpected argument: {other}")),
        }
        index += 1;
    }
    let subcommand = subcommand.ok_or("mcp needs a subcommand: connect, disconnect or status")?;
    if force && subcommand != Subcommand::Connect {
        return Err("--force only applies to mcp connect".into());
    }
    if dry_run && subcommand == Subcommand::Status {
        return Err("--dry-run does not apply to mcp status, which changes nothing".into());
    }
    if agents.is_empty() {
        agents = McpAgent::ALL.to_vec();
    }
    Ok(Options {
        subcommand,
        agents,
        dry_run,
        force,
    })
}

/// `path` with the home directory shown as `~`.
fn tilde(path: &str, home: &Path) -> String {
    let home = home.to_string_lossy();
    match path.strip_prefix(home.as_ref()) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

/// A note, with the home directory shown as `~` wherever it is named.
fn tilde_note(note: &str, home: &Path) -> String {
    let home = home.to_string_lossy();
    if home.is_empty() {
        note.to_owned()
    } else {
        note.replace(home.as_ref(), "~")
    }
}

fn supported_agents() -> String {
    McpAgent::ALL
        .iter()
        .map(|agent| agent.name())
        .collect::<Vec<_>>()
        .join(", ")
}

fn render(url: &str, options: &Options, reports: &[AgentReport], home: &Path) -> String {
    let width = reports
        .iter()
        .map(|report| report.name.chars().count())
        .max()
        .unwrap_or(0);
    let indent = " ".repeat(width + 4);
    let mut out = format!("Autter MCP server: {url}\n\n");
    for report in reports {
        let mut line = format!("  {:<width$}  {}", report.name, report.status.label());
        let via: Vec<String> = report.via.iter().map(|v| tilde(v, home)).collect();
        if !via.is_empty() && report.status != Status::NotInstalled {
            line.push_str(&format!("  ({})", via.join("; ")));
        }
        out.push_str(&line);
        out.push('\n');
        for backup in &report.backups {
            out.push_str(&format!(
                "{indent}backup: {}\n",
                tilde(&backup.display().to_string(), home)
            ));
        }
        for note in &report.notes {
            out.push_str(&format!("{indent}{}\n", tilde_note(note, home)));
        }
        if let Some(snippet) = &report.snippet {
            for snippet_line in snippet.lines() {
                out.push_str(&format!("{indent}  {snippet_line}\n"));
            }
        }
        if let Some(diff) = &report.diff {
            for diff_line in diff.lines() {
                out.push_str(&format!("{indent}{}\n", tilde(diff_line, home)));
            }
        }
    }
    let touched = reports
        .iter()
        .any(|report| report.status != Status::NotInstalled);
    if !touched {
        out.push_str(&format!(
            "\nNo supported agent found. `autter mcp` configures: {}.\n",
            supported_agents()
        ));
    } else if options.dry_run {
        out.push_str("\nDry run: nothing was changed.\n");
    } else if options.subcommand == Subcommand::Connect {
        out.push_str(
            "\nThe server signs you in with your Autter account (OAuth); autter writes no token.\n",
        );
    }
    out
}

/// One agent's line in `autter mcp status`.
fn status_label(status: &AgentStatus) -> &'static str {
    match (status.installed, status.registered, status.url_matches) {
        (false, _, _) => "not installed",
        (true, false, _) => "not registered",
        (true, true, false) => "registered for another URL",
        (true, true, true) => match status.auth {
            Some(McpAuth::Token) => "registered (token)",
            _ => "registered (OAuth sign-in)",
        },
    }
}

fn render_status(url: &str, statuses: &[AgentStatus], home: &Path) -> String {
    let width = statuses
        .iter()
        .map(|status| status.name.chars().count())
        .max()
        .unwrap_or(0);
    let indent = " ".repeat(width + 4);
    let mut out = format!("Autter MCP server: {url}\n\n");
    for status in statuses {
        let mut line = format!("  {:<width$}  {}", status.name, status_label(status));
        if !status.files.is_empty() {
            let files: Vec<String> = status
                .files
                .iter()
                .map(|file| tilde(&file.display().to_string(), home))
                .collect();
            line.push_str(&format!("  ({})", files.join("; ")));
        }
        out.push_str(&line);
        out.push('\n');
        if status.registered && status.url_matches && status.auth == Some(McpAuth::Oauth) {
            out.push_str(&format!("{indent}{}\n", status.sign_in));
        }
        if status.registered && !status.url_matches {
            let fix = if status.manual {
                "edit the file to point `autter` at the URL above".to_string()
            } else {
                format!(
                    "replace it with: autter mcp connect --agent {} --force",
                    status.agent
                )
            };
            out.push_str(&format!("{indent}{fix}\n"));
        }
        if status.installed && !status.registered && status.manual {
            out.push_str(&format!(
                "{indent}added by hand: autter mcp connect --agent {} prints the entry\n",
                status.agent
            ));
        }
        for problem in &status.problems {
            out.push_str(&format!("{indent}{}\n", tilde_note(problem, home)));
        }
    }
    if !statuses.iter().any(|status| status.installed) {
        out.push_str(&format!(
            "\nNo supported agent found. `autter mcp` configures: {}.\n",
            supported_agents()
        ));
    } else if statuses
        .iter()
        .any(|status| status.installed && !status.registered && !status.manual)
    {
        out.push_str("\nRegister the missing agents with: autter mcp connect\n");
    }
    out
}

/// `status`: read each agent's files and report. Never fails on what it finds.
fn run_status(options: &Options, url: &str, env: &McpEnv) {
    let statuses = mcp_servers::status_all(&options.agents, url, env);
    if arg_parser::json() {
        print_document(&StatusDocument {
            command: options.subcommand.command(),
            url,
            agents: &statuses,
        });
    } else {
        print!("{}", render_status(url, &statuses, &env.home));
    }
}

fn print_document<T: Serialize>(document: &T) {
    match output::document_pretty(document) {
        Ok(text) => println!("{text}"),
        Err(error) => output::fail(
            ErrorKind::Runtime,
            format!("failed to serialize JSON output: {error}"),
        ),
    }
}

fn run(options: &Options) -> Result<(), AutterError> {
    let url = mcp_servers::mcp_url(Config::get().api_base_url())?;
    let env = McpEnv::system();
    let action = match options.subcommand {
        Subcommand::Connect => Action::Connect,
        Subcommand::Disconnect => Action::Disconnect,
        Subcommand::Status => {
            run_status(options, &url, &env);
            return Ok(());
        }
    };
    let mut runner = mcp_servers::run_command;
    let reports = mcp_servers::apply_all(
        &options.agents,
        action,
        &url,
        &env,
        ApplyOptions {
            dry_run: options.dry_run,
            force: options.force,
        },
        &mut runner,
    );
    if !options.dry_run {
        mcp_servers::record_registrations(&reports, chrono::Utc::now().timestamp());
    }
    let document = ChangeDocument {
        command: options.subcommand.command(),
        url: &url,
        dry_run: options.dry_run,
        agents: &reports,
    };
    let failed: Vec<&str> = reports
        .iter()
        .filter(|report| report.status == Status::Failed)
        .map(|report| report.name)
        .collect();
    if !arg_parser::json() {
        print!("{}", render(&url, options, &reports, &env.home));
    }
    if !failed.is_empty() {
        // Under --json this prints the one document, with the report in it.
        output::fail_with(
            ErrorKind::Runtime,
            format!(
                "Autter's MCP server could not be configured for: {}",
                failed.join(", ")
            ),
            Some(&document),
        );
    }
    if arg_parser::json() {
        print_document(&document);
    }
    Ok(())
}

pub fn handle(args: &[String]) {
    let parsed = arg_parser::pre_parse(args, ScanMode::Full, false).unwrap_or_else(|error| {
        eprintln!("error: {error}");
        std::process::exit(2);
    });
    arg_parser::merge_global_flags(&parsed.flags);
    if parsed.flags.help {
        arg_parser::print_command_help("mcp");
        return;
    }
    let options = parse_options(&parsed.rest).unwrap_or_else(|error| {
        eprintln!("error: {error}");
        arg_parser::print_command_help("mcp");
        output::fail_reported(ErrorKind::Usage, error);
    });
    if let Err(error) = run(&options) {
        let message = match error {
            AutterError::Generic(message) => message,
            other => other.to_string(),
        };
        eprintln!("error: {message}");
        output::fail_reported(ErrorKind::Runtime, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn report(agent: McpAgent, status: Status) -> AgentReport {
        AgentReport {
            agent: agent.id(),
            name: agent.name(),
            status,
            via: vec![],
            backups: vec![],
            notes: vec![],
            sign_in: agent.sign_in_hint(),
            diff: None,
            snippet: None,
        }
    }

    #[test]
    fn connect_defaults_to_every_agent_and_takes_filters() {
        let all = parse_options(&args(&["connect"])).unwrap();
        assert_eq!(all.subcommand, Subcommand::Connect);
        assert_eq!(all.agents, McpAgent::ALL.to_vec());
        assert!(!all.dry_run);
        assert!(!all.force);
        let some = parse_options(&args(&[
            "disconnect",
            "--agent",
            "claude",
            "--agent",
            "cursor,vscode",
            "--agent",
            "claude-code",
            "--dry-run",
        ]))
        .unwrap();
        assert_eq!(some.subcommand, Subcommand::Disconnect);
        assert_eq!(
            some.agents,
            vec![McpAgent::ClaudeCode, McpAgent::Cursor, McpAgent::VsCode]
        );
        assert!(some.dry_run);
        let forced = parse_options(&args(&["connect", "--force", "--agent", "zed"])).unwrap();
        assert!(forced.force);
        assert_eq!(forced.agents, vec![McpAgent::Zed]);
    }

    #[test]
    fn status_is_a_subcommand_that_takes_only_agents() {
        let status = parse_options(&args(&["status"])).unwrap();
        assert_eq!(status.subcommand, Subcommand::Status);
        assert_eq!(status.agents, McpAgent::ALL.to_vec());
        let some = parse_options(&args(&["status", "--agent", "windsurf,copilot"])).unwrap();
        assert_eq!(some.agents, vec![McpAgent::Windsurf, McpAgent::Copilot]);
        assert!(parse_options(&args(&["status", "--dry-run"])).is_err());
        assert!(parse_options(&args(&["status", "--force"])).is_err());
        assert_eq!(Subcommand::Status.command(), "mcp status");
        assert_eq!(Subcommand::Connect.command(), "mcp connect");
        assert_eq!(Subcommand::Disconnect.command(), "mcp disconnect");
    }

    #[test]
    fn bad_usage_is_refused() {
        assert!(parse_options(&args(&[])).is_err());
        assert!(parse_options(&args(&["--dry-run"])).is_err());
        assert!(parse_options(&args(&["verify"])).is_err());
        assert!(parse_options(&args(&["connect", "--agent"])).is_err());
        assert!(parse_options(&args(&["connect", "--agent", "jetbrains"])).is_err());
        assert!(parse_options(&args(&["connect", "--token", "x"])).is_err());
        assert!(parse_options(&args(&["connect", "disconnect"])).is_err());
        assert!(parse_options(&args(&["disconnect", "--force"])).is_err());
    }

    #[test]
    fn each_agent_gets_a_result_line() {
        let home = PathBuf::from("/home/ana");
        let options = parse_options(&args(&["connect"])).unwrap();
        let reports = vec![
            AgentReport {
                via: vec![
                    "ran: claude mcp add --transport http --scope user autter https://api.autter.dev/mcp"
                        .into(),
                ],
                backups: vec![PathBuf::from("/home/ana/.claude.json.autter-backup-20261103-090000")],
                notes: vec!["sign in: run /mcp in Claude Code and choose autter".into()],
                ..report(McpAgent::ClaudeCode, Status::Connected)
            },
            AgentReport {
                via: vec!["/home/ana/.cursor/mcp.json".into()],
                ..report(McpAgent::Cursor, Status::AlreadyConnected)
            },
            report(McpAgent::Gemini, Status::NotInstalled),
            AgentReport {
                notes: vec![
                    "/home/ana/.config/zed/settings.json: `autter` points at another URL; left unchanged (run again with --force to replace it)"
                        .into(),
                ],
                ..report(McpAgent::Zed, Status::NeedsAttention)
            },
            AgentReport {
                notes: vec!["add this to /home/ana/.codeium/windsurf/mcp_config.json yourself:".into()],
                snippet: Some("{\n  \"mcpServers\": {}\n}".into()),
                ..report(McpAgent::Windsurf, Status::Manual)
            },
        ];
        assert_eq!(
            render("https://api.autter.dev/mcp", &options, &reports, &home),
            "Autter MCP server: https://api.autter.dev/mcp\n\n\
             \x20 Claude Code  connected  (ran: claude mcp add --transport http --scope user autter https://api.autter.dev/mcp)\n\
             \x20              backup: ~/.claude.json.autter-backup-20261103-090000\n\
             \x20              sign in: run /mcp in Claude Code and choose autter\n\
             \x20 Cursor       already connected  (~/.cursor/mcp.json)\n\
             \x20 Gemini CLI   not installed\n\
             \x20 Zed          needs attention\n\
             \x20              ~/.config/zed/settings.json: `autter` points at another URL; left unchanged (run again with --force to replace it)\n\
             \x20 Windsurf     add by hand\n\
             \x20              add this to ~/.codeium/windsurf/mcp_config.json yourself:\n\
             \x20                {\n\
             \x20                  \"mcpServers\": {}\n\
             \x20                }\n\
             \nThe server signs you in with your Autter account (OAuth); autter writes no token.\n"
        );
    }

    #[test]
    fn status_says_where_each_agent_stands() {
        let home = PathBuf::from("/home/ana");
        let status = |agent: McpAgent, installed, registered, url_matches, auth| AgentStatus {
            agent: agent.id(),
            name: agent.name(),
            installed,
            registered,
            url_matches,
            auth,
            manual: agent.manual(),
            sign_in: agent.sign_in_hint(),
            files: if registered {
                vec![PathBuf::from("/home/ana/config.json")]
            } else {
                vec![]
            },
            problems: vec![],
        };
        let statuses = vec![
            status(McpAgent::ClaudeCode, true, true, true, Some(McpAuth::Oauth)),
            status(McpAgent::Codex, true, true, true, Some(McpAuth::Token)),
            status(McpAgent::Cursor, true, false, false, None),
            status(McpAgent::Zed, true, true, false, Some(McpAuth::Oauth)),
            status(McpAgent::Windsurf, true, false, false, None),
            status(McpAgent::Gemini, false, false, false, None),
        ];
        assert_eq!(
            render_status("https://api.autter.dev/mcp", &statuses, &home),
            "Autter MCP server: https://api.autter.dev/mcp\n\n\
             \x20 Claude Code  registered (OAuth sign-in)  (~/config.json)\n\
             \x20              sign in: run /mcp in Claude Code and choose autter\n\
             \x20 Codex        registered (token)  (~/config.json)\n\
             \x20 Cursor       not registered\n\
             \x20 Zed          registered for another URL  (~/config.json)\n\
             \x20              replace it with: autter mcp connect --agent zed --force\n\
             \x20 Windsurf     not registered\n\
             \x20              added by hand: autter mcp connect --agent windsurf prints the entry\n\
             \x20 Gemini CLI   not installed\n\
             \nRegister the missing agents with: autter mcp connect\n"
        );
    }

    #[test]
    fn the_json_documents_name_their_command_and_keep_the_old_fields() {
        let reports = vec![report(McpAgent::Cursor, Status::AlreadyConnected)];
        let text = output::document_pretty(&ChangeDocument {
            command: Subcommand::Connect.command(),
            url: "https://api.autter.dev/mcp",
            dry_run: false,
            agents: &reports,
        })
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "schema_version": 1,
                "command": "mcp connect",
                "url": "https://api.autter.dev/mcp",
                "dry_run": false,
                "agents": [{
                    "agent": "cursor",
                    "name": "Cursor",
                    "status": "already_connected",
                    "via": [],
                    "backups": [],
                    "notes": [],
                    "sign_in": "Cursor asks you to sign in to Autter the first time it connects",
                }],
            })
        );
    }
}
