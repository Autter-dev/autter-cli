//! `autter org list` and `autter org use <slug>`: the workspaces of the
//! account signed in on this machine.
//!
//! `list` reads the sign-in's own claims; it asks the server nothing.
//!
//! `use` never moves a browser sign-in to another workspace by itself: that
//! takes a new approval, where the person picks the workspace, and the answer
//! says which command starts one. Only a machine signed in with a personal
//! access token can switch here, by the exchange the CLI already uses to
//! route a repository to its workspace.

use crate::auth::identity::extract_identity_from_access_token;
use crate::auth::{CredentialStore, OAuthClient};
use crate::commands::arg_parser;
use crate::commands::output::{self, ErrorKind};
use crate::commands::setup::{
    ALLOW_CUSTOM_API, Account, Api, Failure, Flow, Next, SignedIn, Workspace, finish,
    live_access_token, next, require_default_api, take_allow_custom_api,
};
use serde::Serialize;

const LIST: &str = "org list";
const USE: &str = "org use";

#[derive(Debug, Clone, Serialize)]
struct WorkspaceEntry {
    id: Option<String>,
    slug: Option<String>,
    name: Option<String>,
    role: Option<String>,
    /// The workspace this machine's sign-in is for.
    current: bool,
}

#[derive(Debug, Clone, Serialize)]
struct OrgDocument {
    command: &'static str,
    /// list: `listed`. use: `current` (already there), `switched`, or
    /// `switch_requires_approval` (nothing changed; see `next.run`).
    state: &'static str,
    api: Api,
    account: Account,
    /// The current workspace.
    workspace: Option<Workspace>,
    workspaces_total: usize,
    workspaces: Vec<WorkspaceEntry>,
    next: Next,
}

fn not_signed_in() -> Failure {
    Failure::new(
        ErrorKind::NotSignedIn,
        "This machine is not signed in to Autter.",
        Next::tell(next::TELL_SIGNED_OUT).and_run(next::RUN_BEGIN),
    )
}

/// The document for the sign-in `access_token` carries.
fn describe(
    command: &'static str,
    state: &'static str,
    access_token: &str,
    next: Next,
) -> OrgDocument {
    let identity = extract_identity_from_access_token(access_token);
    let signed_in = SignedIn::from_identity(&identity, &crate::commands::login::web_app_url());
    let current = identity.active_org().and_then(|org| org.org_id.clone());
    let text = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
    let api = Api::current();
    let next = next.for_api(&api);
    OrgDocument {
        command,
        state,
        api,
        account: signed_in.account,
        workspace: signed_in.workspace,
        workspaces_total: identity.orgs.len(),
        workspaces: identity
            .orgs
            .iter()
            .map(|org| WorkspaceEntry {
                id: text(&org.org_id),
                slug: text(&org.org_slug),
                name: text(&org.org_name),
                role: text(&org.role),
                current: org.org_id.is_some() && org.org_id == current,
            })
            .collect(),
        next,
    }
}

fn render(document: &OrgDocument) -> String {
    let mut out = String::new();
    match document.state {
        "switched" => out.push_str("Switched workspace.\n"),
        "current" => out.push_str("Already using that workspace.\n"),
        "switch_requires_approval" => {
            out.push_str(
                "Changing workspace needs a new approval in the browser. Nothing was changed.\nRun: autter setup begin --switch-workspace",
            );
            if !document.api.default {
                out.push_str(&format!(" {ALLOW_CUSTOM_API}"));
            }
            out.push('\n');
        }
        _ => {}
    }
    for workspace in &document.workspaces {
        out.push_str(&format!(
            "{} {:<24} {:<28} {}\n",
            if workspace.current { "*" } else { " " },
            workspace.slug.as_deref().unwrap_or("-"),
            workspace.name.as_deref().unwrap_or("-"),
            workspace.role.as_deref().unwrap_or("-"),
        ));
    }
    if document.workspaces.is_empty() {
        out.push_str("This sign-in lists no workspaces.\n");
    }
    out
}

fn print(document: &OrgDocument) {
    if arg_parser::json() {
        output::print_json(document);
    } else {
        print!("{}", render(document));
    }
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
    // Reading the sign-in may renew it, which sends it to the API.
    finish(LIST, require_default_api(allow_custom_api));
    let Some(token) = finish(LIST, live_access_token(Flow::Setup)) else {
        finish::<()>(LIST, Err(not_signed_in()));
        return;
    };
    print(&describe(LIST, "listed", &token, Next::default()));
}

/// A slug as a person types it; never echoed into a document.
fn parse_slug(args: &[String]) -> Result<String, Failure> {
    let mut slug = None;
    for arg in args {
        match arg.as_str() {
            "--json" => {}
            other if other.starts_with('-') => {
                return Err(Failure::usage(arg_parser::unknown_option_message(
                    USE, other,
                )));
            }
            other if slug.is_none() => slug = Some(other.trim().to_string()),
            _ => {
                return Err(Failure::usage(
                    "error: `autter org use` takes one workspace slug",
                ));
            }
        }
    }
    slug.filter(|slug| !slug.is_empty()).ok_or_else(|| {
        Failure::usage(
            "error: `autter org use` takes a workspace slug; `autter org list` shows them",
        )
    })
}

fn run_use(args: &[String], allow_custom_api: bool) {
    let slug = finish(USE, parse_slug(args));
    finish(USE, require_default_api(allow_custom_api));
    let Some(token) = finish(USE, live_access_token(Flow::Setup)) else {
        finish::<()>(USE, Err(not_signed_in()));
        return;
    };
    let identity = extract_identity_from_access_token(&token);
    let Some(target) = identity
        .orgs
        .iter()
        .find(|org| org.org_slug.as_deref() == Some(slug.as_str()))
    else {
        finish::<()>(
            USE,
            Err(Failure::new(
                ErrorKind::WorkspaceNotFound,
                "That workspace is not one this account belongs to.",
                Next::tell(next::TELL_WORKSPACE_NOT_FOUND).and_run(next::RUN_ORG_LIST),
            )),
        );
        return;
    };
    let current = identity.active_org().and_then(|org| org.org_id.as_deref());
    if target.org_id.is_some() && target.org_id.as_deref() == current {
        print(&describe(USE, "current", &token, Next::default()));
        return;
    }

    // Only a personal access token can be exchanged for another workspace.
    let (Some(pat), Some(org_id)) = (
        crate::api::client::load_stored_pat(),
        target.org_id.as_deref(),
    ) else {
        print(&describe(
            USE,
            "switch_requires_approval",
            &token,
            Next::tell(next::TELL_SWITCH_NEEDS_APPROVAL).and_run(next::RUN_SWITCH_WORKSPACE),
        ));
        return;
    };
    let api = Api::current();
    let switched = OAuthClient::with_base_url(&api.base)
        .and_then(|client| client.exchange_pat_for_org(&pat, Some(org_id)))
        // What the server said is not echoed.
        .map_err(|_| {
            Failure::new(
                ErrorKind::Runtime,
                "Could not switch workspace with the stored access token. Nothing was changed.",
                Next::run(next::RUN_SWITCH_WORKSPACE),
            )
        })
        .and_then(|creds| {
            CredentialStore::new()
                .store(&creds)
                .map(|()| creds)
                .map_err(|error| {
                    Failure::runtime(format!(
                        "The switch succeeded, but the credentials could not be saved: {error}"
                    ))
                })
        });
    let creds = finish(USE, switched);
    print(&describe(
        USE,
        "switched",
        &creds.access_token,
        Next::tell(next::TELL_SWITCHED_UNTIL_REFRESH),
    ));
}

/// Entry point for `autter org …`.
pub fn handle(args: &[String]) {
    if arg_parser::wants_help(args) {
        arg_parser::print_command_help("org");
        return;
    }
    arg_parser::merge_json_flag_from(args);
    let (args, allow_custom_api) = take_allow_custom_api(args);
    let args = &args;
    let position = args.iter().position(|arg| !arg.starts_with('-'));
    let rest = |skip: usize| -> Vec<String> {
        args.iter()
            .enumerate()
            .filter(|(index, _)| *index != skip)
            .map(|(_, arg)| arg.clone())
            .collect()
    };
    match position.map(|index| (index, args[index].as_str())) {
        Some((index, "list")) => run_list(&rest(index), allow_custom_api),
        Some((index, "use")) => run_use(&rest(index), allow_custom_api),
        _ => {
            eprintln!("error: `autter org` takes a subcommand: list, or use <slug>");
            arg_parser::print_command_help("org");
            output::fail_reported(
                ErrorKind::Usage,
                "`autter org` takes a subcommand: list, or use <slug>",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use serde_json::json;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn token() -> String {
        let claims = json!({
            "email": "ada@example.com",
            "org_id": "org-2",
            "orgs": [
                { "org_id": "org-1", "org_slug": "acme", "org_name": "Acme", "role": "owner" },
                { "org_id": "org-2", "org_slug": "side", "org_name": "Side", "role": "member" },
            ],
        });
        format!(
            "eyJhbGciOiJub25lIn0.{}.sig",
            URL_SAFE_NO_PAD.encode(claims.to_string())
        )
    }

    #[test]
    fn the_list_marks_the_workspace_the_token_is_for() {
        let document = describe(LIST, "listed", &token(), Next::default());
        assert_eq!(document.workspaces_total, 2);
        let current: Vec<_> = document
            .workspaces
            .iter()
            .filter(|w| w.current)
            .map(|w| w.slug.clone().unwrap())
            .collect();
        assert_eq!(current, vec!["side"]);
        assert_eq!(
            document.workspace.as_ref().unwrap().slug.as_deref(),
            Some("side")
        );
        let human = render(&document);
        assert!(human.contains("* side"), "{human}");
        assert!(human.contains("  acme"), "{human}");
    }

    #[test]
    fn use_takes_exactly_one_slug_and_no_secret() {
        assert_eq!(parse_slug(&args(&["acme", "--json"])).unwrap(), "acme");
        for bad in [&[][..], &["--json"], &["a", "b"], &["acme", "--token", "x"]] {
            assert_eq!(
                parse_slug(&args(bad)).unwrap_err().kind,
                ErrorKind::Usage,
                "{bad:?}"
            );
        }
    }
}
