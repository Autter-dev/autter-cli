//! `autter connect list` and `autter connect <id>`: what the workspace has
//! connected (GitHub, repositories, runtime, Slack, issues), and the link
//! where the person finishes one.
//!
//! Read-only. The CLI holds no URL shapes: `action_url` comes from the server
//! and always points at Autter's setup page, and one that is not on the web
//! app's host is dropped. Nothing here takes a secret, and a connection is
//! never made from the command line: the person does that in the browser.

use crate::auth::identity::extract_identity_from_access_token;
use crate::commands::arg_parser;
use crate::commands::output::{self, ErrorKind};
use crate::commands::setup::{
    Api, Failure, Flow, Next, SignedIn, Workspace, finish, live_access_token, next,
    require_default_api, take_allow_custom_api,
};
use crate::commands::setup_status::{
    CONNECTION_IDS, Connection, RemoteStatus, fetch_remote, wait_command,
};
use serde::Serialize;

const LIST: &str = "connect list";
const CONNECT: &str = "connect";
const REQUEST_SECS: u64 = 15;

#[derive(Debug, Clone, Serialize)]
struct ListDocument {
    command: &'static str,
    state: &'static str,
    api: Api,
    workspace: Option<Workspace>,
    connections: Vec<Connection>,
    next: Next,
}

#[derive(Debug, Clone, Serialize)]
struct ConnectDocument {
    command: &'static str,
    /// `connected` (nothing to do), `action_required` (the person opens
    /// `action_url`) or `no_action_url` (their role cannot change it).
    state: &'static str,
    api: Api,
    workspace: Option<Workspace>,
    connection: Connection,
    #[serde(skip_serializing_if = "Option::is_none")]
    action_url: Option<String>,
    /// Whether this command opened the link in a browser.
    opened: bool,
    next: Next,
}

/// The signed-in workspace and its connections, or the failure to report.
fn load() -> Result<(Api, Option<Workspace>, RemoteStatus), Failure> {
    let api = Api::current();
    let Some(token) = live_access_token(Flow::Setup)? else {
        return Err(Failure::new(
            ErrorKind::NotSignedIn,
            "This machine is not signed in to Autter.",
            Next::tell(next::TELL_SIGNED_OUT).and_run(next::RUN_BEGIN),
        ));
    };
    let signed_in = SignedIn::from_identity(
        &extract_identity_from_access_token(&token),
        &crate::commands::login::web_app_url(),
    );
    let Some(slug) = signed_in
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.slug.clone())
    else {
        return Err(Failure::new(
            ErrorKind::WorkspaceNotFound,
            "The sign-in on this machine names no workspace.",
            Next::run(next::RUN_SWITCH_WORKSPACE),
        ));
    };
    match fetch_remote(&api.base, &slug, &token, REQUEST_SECS) {
        Ok(Some(remote)) => Ok((api, signed_in.workspace, remote)),
        Ok(None) => Err(Failure::new(
            ErrorKind::ServerTooOld,
            "This Autter server does not report connections to the CLI.",
            Next::tell(next::TELL_SERVER_TOO_OLD),
        )),
        Err(error) => Err(error.failure(next::RUN_CONNECT_LIST)),
    }
}

fn render_list(connections: &[Connection]) -> String {
    let mut out = String::new();
    for connection in connections {
        out.push_str(&format!(
            "{:<14} {}{}\n",
            connection.id,
            connection.state.replace('_', " "),
            if connection.required {
                ""
            } else {
                " (optional)"
            }
        ));
    }
    out.push_str("\nFinish one in the browser with: autter connect <name>\n");
    out
}

fn run_list(args: &[String], allow_custom_api: bool) {
    for arg in args {
        if arg != "--json" {
            finish::<()>(
                LIST,
                Err(Failure::usage(arg_parser::unknown_option_message(
                    LIST, arg,
                ))),
            );
        }
    }
    // The stored sign-in is sent to the API this machine is set to.
    finish(LIST, require_default_api(allow_custom_api));
    let (api, workspace, remote) = finish(LIST, load());
    if arg_parser::json() {
        output::print_json(&ListDocument {
            command: LIST,
            state: "listed",
            api,
            workspace,
            connections: remote.connections,
            next: Next::default(),
        });
    } else {
        print!("{}", render_list(&remote.connections));
    }
}

fn usage() -> Failure {
    Failure::usage(format!(
        "error: `autter connect` takes `list` or a connection: {}",
        CONNECTION_IDS.join(", ")
    ))
}

/// `(connection id, --no-browser)`.
fn parse_connect(args: &[String]) -> Result<(String, bool), Failure> {
    let mut id = None;
    let mut no_browser = false;
    for arg in args {
        match arg.as_str() {
            "--json" => {}
            "--no-browser" => no_browser = true,
            other if other.starts_with('-') => {
                return Err(Failure::usage(arg_parser::unknown_option_message(
                    CONNECT, other,
                )));
            }
            other if id.is_none() => {
                let name = other.trim().to_ascii_lowercase();
                if !CONNECTION_IDS.contains(&name.as_str()) {
                    return Err(usage());
                }
                id = Some(name);
            }
            _ => return Err(usage()),
        }
    }
    id.map(|id| (id, no_browser)).ok_or_else(usage)
}

fn run_connect(args: &[String], allow_custom_api: bool) {
    let (id, no_browser) = finish(CONNECT, parse_connect(args));
    finish(CONNECT, require_default_api(allow_custom_api));
    let (api, workspace, remote) = finish(CONNECT, load());
    let Some(connection) = remote.connection(&id).cloned() else {
        finish::<()>(
            CONNECT,
            Err(Failure::new(
                ErrorKind::ServerTooOld,
                "This Autter server does not report that connection.",
                Next::tell(next::TELL_SERVER_TOO_OLD).and_run(next::RUN_CONNECT_LIST),
            )),
        );
        return;
    };

    let action_url = connection.action_url.clone();
    let (state, next) = match (connection.state.as_str(), &action_url) {
        ("connected", _) => ("connected", Next::default()),
        (_, Some(_)) => (
            "action_required",
            Next::tell(next::TELL_OPEN_ACTION_URL).and_run(wait_command(&id)),
        ),
        (_, None) => ("no_action_url", Next::tell(next::TELL_NO_ACTION_URL)),
    };
    // A browser only when a person is at a terminal.
    let opened = state == "action_required"
        && !no_browser
        && crate::ui::is_interactive()
        && action_url
            .as_deref()
            .is_some_and(|link| crate::commands::login::open_browser(link).is_ok());

    if arg_parser::json() {
        output::print_json(&ConnectDocument {
            command: CONNECT,
            state,
            workspace,
            connection,
            action_url,
            opened,
            next: next.for_api(&api),
            api,
        });
        return;
    }
    match (state, &action_url) {
        ("connected", _) => println!("{id} is connected."),
        (_, Some(link)) => {
            println!(
                "{id} is {}. Finish it here:",
                connection.state.replace('_', " ")
            );
            println!("  {link}");
            if opened {
                println!("Opened in your browser.");
            }
        }
        _ => println!(
            "{id} is {}. Your role in this workspace cannot change it; ask an admin.",
            connection.state.replace('_', " ")
        ),
    }
}

/// Entry point for `autter connect …`.
pub fn handle(args: &[String]) {
    if arg_parser::wants_help(args) {
        arg_parser::print_command_help("connect");
        return;
    }
    arg_parser::merge_json_flag_from(args);
    let (args, allow_custom_api) = take_allow_custom_api(args);
    let args = &args;
    match args.iter().position(|arg| arg == "list") {
        // `list` only as the first word: it is not a connection.
        Some(index) if args[..index].iter().all(|arg| arg.starts_with('-')) => {
            let rest: Vec<String> = args
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != index)
                .map(|(_, arg)| arg.clone())
                .collect();
            run_list(&rest, allow_custom_api);
        }
        _ => run_connect(args, allow_custom_api),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn connect_takes_one_known_connection_and_no_secret() {
        assert_eq!(
            parse_connect(&args(&["github", "--json"])).unwrap(),
            ("github".to_string(), false)
        );
        assert_eq!(
            parse_connect(&args(&["--no-browser", "Slack"])).unwrap(),
            ("slack".to_string(), true)
        );
        for bad in [
            &[][..],
            &["--json"],
            &["jira"],
            &["github", "slack"],
            &["github", "--token", "x"],
            &["https://evil.example"],
        ] {
            let failure = parse_connect(&args(bad)).unwrap_err();
            assert_eq!(failure.kind, ErrorKind::Usage, "{bad:?}");
            assert!(!failure.message.contains("evil"), "{bad:?}");
        }
    }
}
