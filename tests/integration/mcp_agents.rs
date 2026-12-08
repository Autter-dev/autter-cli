//! `autter mcp connect` and `autter mcp status` against the files in
//! `tests/fixtures/mcp/<agent>/`, for the agents added with agent-driven
//! setup: Copilot CLI and Zed (written) and Windsurf (never written: the
//! entry is printed for the person). Each agent meets the same seven files:
//! an empty one, one with other servers, one with comments, one that already
//! has the entry, one whose `autter` entry points elsewhere, one whose
//! `autter` entry is on the right URL and signs in with a token of its own,
//! and one that does not parse. What `connect` reports, and the file it
//! leaves, is snapshotted.

use autter::mdm::mcp_servers::{
    Action, AgentReport, ApplyOptions, McpAgent, McpAuth, McpEnv, RunFailure, Status, apply, status,
};
use std::fs;
use std::path::{Path, PathBuf};

const URL: &str = "https://api.autter.dev/mcp";

const CASES: [&str; 7] = [
    "empty",
    "other_servers",
    "with_comments",
    "matching",
    "different",
    "with_auth",
    "invalid",
];

/// The token in the `with_auth` fixtures: it may be read, never repeated.
const FIXTURE_TOKEN: &str = "atr_pat_fixture_never_printed";

fn env(home: &Path) -> McpEnv {
    McpEnv {
        home: home.to_path_buf(),
        claude_dir: home.join(".claude"),
        claude_json: home.join(".claude.json"),
        vscode_user_dir: home.join("vscode-user"),
        opencode_dir: home.join(".config").join("opencode"),
        copilot_dir: home.join(".copilot"),
        zed_dir: home.join(".config").join("zed"),
        devin_dir: home.join(".config").join("devin"),
        on_path: |_| false,
        editor_installed: |_| false,
    }
}

fn no_cli(_: &[String]) -> Result<(), RunFailure> {
    panic!("no agent CLI may run when none is on PATH")
}

/// The fixture, with the line endings git may have given it on Windows undone.
fn fixture(agent: McpAgent, case: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/mcp")
        .join(agent.id())
        .join(format!("{case}.json"));
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// A temporary home in which `agent`'s MCP file holds the fixture.
fn home_with(agent: McpAgent, case: &str) -> (tempfile::TempDir, McpEnv, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path());
    let file = agent.config_files(&env).remove(0);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, fixture(agent, case)).unwrap();
    (home, env, file)
}

fn backups_of(file: &Path) -> usize {
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    fs::read_dir(file.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("{name}.autter-backup-"))
        })
        .count()
}

/// Paths as they read on any machine: the temporary home as `~`, `/` between
/// parts.
fn portable(text: &str, home: &Path) -> String {
    text.replace(&home.display().to_string(), "~")
        .replace('\\', "/")
}

fn connect(agent: McpAgent, env: &McpEnv, force: bool) -> AgentReport {
    apply(
        agent,
        Action::Connect,
        URL,
        env,
        ApplyOptions {
            dry_run: false,
            force,
        },
        &mut no_cli,
    )
}

/// What `status` said before, what `connect` reported, and the file after.
fn connect_case(agent: McpAgent, case: &str) -> String {
    let (home, env, file) = home_with(agent, case);
    let before_text = fs::read_to_string(&file).unwrap();
    let before = status(agent, URL, &env);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        before_text,
        "status must not write"
    );
    let report = connect(agent, &env, false);
    let after_text = fs::read_to_string(&file).unwrap();
    let after = status(agent, URL, &env);

    // The rules every agent's file gets, whatever the snapshot says.
    let changed = after_text != before_text;
    assert_eq!(
        backups_of(&file),
        usize::from(changed),
        "{} {case}: a changed file is backed up once, an unchanged one never",
        agent.id()
    );
    assert_eq!(report.backups.len(), backups_of(&file));
    if agent.manual() {
        assert!(!changed, "{case}: a manual agent's file is never written");
    }
    match case {
        "different" => {
            assert_eq!(report.status, Status::NeedsAttention);
            assert!(!changed, "an entry for another URL is left alone");
        }
        "with_auth" => {
            assert!(before_text.contains(FIXTURE_TOKEN));
            assert!(!changed, "an entry with its own sign-in is left alone");
            assert!(before.registered && before.url_matches);
            assert_eq!(before.auth, Some(McpAuth::Token));
            if agent.manual() {
                // Theirs to write, and it points at this server.
                assert_eq!(report.status, Status::AlreadyConnected);
            } else {
                assert_eq!(report.status, Status::NeedsAttention);
            }
            for said in [format!("{report:?}"), format!("{before:?}")] {
                assert!(!said.contains(FIXTURE_TOKEN), "{said}");
                assert!(!said.contains("Bearer"), "{said}");
            }
        }
        "invalid" => {
            assert!(!changed, "a file that does not parse is never rewritten");
            assert_eq!(before.problems.len(), 1);
            // Where it stops parsing, and nothing of what is there.
            assert!(
                before.problems[0].contains("is not valid JSON (line "),
                "{:?}",
                before.problems
            );
            if !agent.manual() {
                assert_eq!(report.status, Status::Failed);
            }
        }
        "matching" => {
            assert_eq!(report.status, Status::AlreadyConnected);
            assert!(!changed);
        }
        _ => {}
    }
    if changed {
        assert_eq!(report.status, Status::Connected);
        assert!(after.registered && after.url_matches);
        // Only the `autter` entry was added: taking it out again gives a
        // file with the same lines, comments included.
        for line in before_text.lines().filter(|line| line.contains("//")) {
            assert!(after_text.contains(line), "lost the comment line {line:?}");
        }
        // And a second run changes nothing.
        let again = connect(agent, &env, false);
        assert_eq!(again.status, Status::AlreadyConnected);
        assert_eq!(fs::read_to_string(&file).unwrap(), after_text);
        assert_eq!(backups_of(&file), report.backups.len());
    }

    let mut out = String::new();
    out.push_str(&format!(
        "status before: installed={} registered={} url_matches={} auth={:?}\n",
        before.installed, before.registered, before.url_matches, before.auth
    ));
    for problem in &before.problems {
        out.push_str(&format!("  problem: {}\n", portable(problem, home.path())));
    }
    out.push_str(&format!("connect: {}\n", report.status.label()));
    for via in &report.via {
        out.push_str(&format!("  via: {}\n", portable(via, home.path())));
    }
    out.push_str(&format!("  backups: {}\n", report.backups.len()));
    for note in &report.notes {
        out.push_str(&format!("  note: {}\n", portable(note, home.path())));
    }
    if let Some(snippet) = &report.snippet {
        out.push_str("  snippet:\n");
        for line in snippet.lines() {
            out.push_str(&format!("    {line}\n"));
        }
    }
    out.push_str(&format!(
        "status after: registered={} url_matches={} auth={:?}\n",
        after.registered, after.url_matches, after.auth
    ));
    if changed {
        out.push_str("file after:\n");
        out.push_str(&after_text);
    } else {
        out.push_str("file: unchanged\n");
    }
    out
}

#[test]
fn copilot_cli_fixtures() {
    for case in CASES {
        insta::assert_snapshot!(
            format!("mcp_copilot_{case}"),
            connect_case(McpAgent::Copilot, case)
        );
    }
}

#[test]
fn zed_fixtures() {
    for case in CASES {
        insta::assert_snapshot!(format!("mcp_zed_{case}"), connect_case(McpAgent::Zed, case));
    }
}

#[test]
fn windsurf_fixtures() {
    for case in CASES {
        insta::assert_snapshot!(
            format!("mcp_windsurf_{case}"),
            connect_case(McpAgent::Windsurf, case)
        );
    }
}

#[test]
fn force_replaces_only_the_autter_entry_and_backs_the_file_up() {
    for agent in [McpAgent::Copilot, McpAgent::Zed] {
        let (_home, env, file) = home_with(agent, "different");
        let before = fs::read_to_string(&file).unwrap();
        let report = connect(agent, &env, true);
        assert_eq!(report.status, Status::Connected, "{}", agent.id());
        assert_eq!(report.backups.len(), 1);
        assert_eq!(fs::read_to_string(&report.backups[0]).unwrap(), before);
        let after = fs::read_to_string(&file).unwrap();
        assert!(after.contains(URL) && !after.contains("staging.example.test"));
        let found = status(agent, URL, &env);
        assert!(found.registered && found.url_matches);
    }
    // The same for an entry that signs in its own way: forcing leaves the
    // URL alone, and the token only in the backup.
    for agent in [McpAgent::Copilot, McpAgent::Zed] {
        let (_home, env, file) = home_with(agent, "with_auth");
        let before = fs::read_to_string(&file).unwrap();
        let report = connect(agent, &env, true);
        assert_eq!(report.status, Status::Connected, "{}", agent.id());
        assert_eq!(report.backups.len(), 1);
        assert_eq!(fs::read_to_string(&report.backups[0]).unwrap(), before);
        let after = fs::read_to_string(&file).unwrap();
        assert!(
            after.contains(URL) && !after.contains(FIXTURE_TOKEN),
            "{after}"
        );
        assert!(!after.contains("headers"), "{after}");
        for line in before.lines().filter(|line| line.contains("//")) {
            if !line.contains("Authorization") {
                assert!(after.contains(line), "lost the comment line {line:?}");
            }
        }
        let found = status(agent, URL, &env);
        assert!(found.registered && found.url_matches);
        assert_eq!(found.auth, Some(McpAuth::Oauth));
        assert_eq!(connect(agent, &env, false).status, Status::AlreadyConnected);
    }
    // Windsurf's file is the person's: forcing does not write it either.
    let (_home, env, file) = home_with(McpAgent::Windsurf, "different");
    let before = fs::read_to_string(&file).unwrap();
    let report = connect(McpAgent::Windsurf, &env, true);
    assert_eq!(report.status, Status::NeedsAttention);
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
}

#[test]
fn disconnect_takes_out_only_the_autter_entry() {
    for agent in [McpAgent::Copilot, McpAgent::Zed, McpAgent::Windsurf] {
        let (_home, env, file) = home_with(agent, "other_servers");
        let original = fs::read_to_string(&file).unwrap();
        if !agent.manual() {
            assert_eq!(connect(agent, &env, false).status, Status::Connected);
        }
        let report = apply(
            agent,
            Action::Disconnect,
            URL,
            &env,
            ApplyOptions::default(),
            &mut no_cli,
        );
        if agent.manual() {
            assert_eq!(report.status, Status::NotConnected);
        } else {
            assert_eq!(report.status, Status::Disconnected, "{}", agent.id());
        }
        let after = fs::read_to_string(&file).unwrap();
        assert!(!after.contains("autter"), "{after}");
        let squeeze = |text: &str| text.split_whitespace().collect::<String>();
        assert_eq!(
            squeeze(&after),
            squeeze(&original),
            "{}: the other servers are as they were",
            agent.id()
        );
        assert!(!status(agent, URL, &env).registered);
    }
}
