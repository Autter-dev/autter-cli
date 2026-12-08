//! `autter setup begin` / `autter setup wait` against a mock Autter API: the
//! two calls a coding agent makes to sign a person in. One device request per
//! approval, the link only ever on the web app's host, bounded waits, the
//! documented states and error codes, and never a device code or token on
//! stdout or stderr. Every command runs with stdin closed.
//!
//! The mock API is not the default one, so every run that is meant to reach
//! it passes `--allow-custom-api`; without the flag every command an agent
//! drives refuses before any request, and with it every `next.run` carries
//! the flag on.

use crate::json_contract::{Run, assert_valid, parse_document, run_output, shape_text};
use crate::repos::test_repo::TestRepo;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use mockito::Matcher;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

const DEVICE_CODE: &str = "device-code-that-must-stay-secret";
const USER_CODE: &str = "WXYZ-2345";
/// Tests talk to `http://127.0.0.1:<port>`, which has no `api` label to swap,
/// so the web app the CLI expects is the default one.
const APPROVAL_URL: &str = "https://app.autter.dev/cli/authorize?code=WXYZ-2345";
pub(crate) const REFRESH_TOKEN: &str = "refresh-token-that-must-stay-secret";
const FAR_FUTURE: i64 = 4_102_444_800; // 2100-01-01
/// `next.run` after an answer about the mock API: the flag is carried on.
const RUN_BEGIN_CUSTOM: &str = "autter setup begin --json --allow-custom-api";

fn orgs(count: usize) -> Value {
    let all = [
        json!({ "org_id": "org-1", "org_slug": "acme", "org_name": "Acme", "role": "owner" }),
        json!({ "org_id": "org-2", "org_slug": "side", "org_name": "Side Project", "role": "member" }),
    ];
    Value::Array(all[..count].to_vec())
}

/// An unsigned access token whose claims name `ada@example.com` in `acme`.
pub(crate) fn access_token(org_count: usize) -> String {
    let claims = json!({
        "sub": "user-1",
        "email": "ada@example.com",
        "name": "Ada",
        "org_id": "org-1",
        "orgs": orgs(org_count),
    });
    format!(
        "eyJhbGciOiJub25lIn0.{}.sig",
        URL_SAFE_NO_PAD.encode(claims.to_string())
    )
}

pub(crate) fn internal(repo: &TestRepo, file: &str) -> PathBuf {
    repo.test_home_path()
        .join(".autter")
        .join("internal")
        .join(file)
}

pub(crate) fn write_credentials(repo: &TestRepo, extra: Value, org_count: usize) {
    let mut creds = json!({
        "access_token": access_token(org_count),
        "refresh_token": REFRESH_TOKEN,
        "access_token_expires_at": FAR_FUTURE,
        "refresh_token_expires_at": FAR_FUTURE,
    });
    for (key, value) in extra.as_object().unwrap() {
        creds[key] = value.clone();
    }
    let path = internal(repo, "credentials");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, creds.to_string()).unwrap();
}

pub(crate) fn sign_in(repo: &TestRepo) {
    write_credentials(repo, json!({}), 1);
}

fn pending_record(repo: &TestRepo) -> Option<Value> {
    let text = fs::read_to_string(internal(repo, "pending-login.json")).ok()?;
    Some(serde_json::from_str(&text).expect("pending record is JSON"))
}

fn device_code_body(link: &str) -> String {
    json!({
        "device_code": DEVICE_CODE,
        "user_code": USER_CODE,
        "verification_uri": "https://app.autter.dev/cli/authorize",
        "verification_uri_complete": link,
        "expires_in": 900,
        "interval": 1,
    })
    .to_string()
}

/// `POST /worker/oauth/device/code`, expected exactly `times` times.
fn device_code_mock(server: &mut mockito::Server, link: &str, times: usize) -> mockito::Mock {
    server
        .mock("POST", "/worker/oauth/device/code")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(device_code_body(link))
        .expect(times)
        .create()
}

fn token_error_mock(server: &mut mockito::Server, error: &str) -> mockito::Mock {
    server
        .mock("POST", "/worker/oauth/token")
        .match_body(Matcher::PartialJson(json!({
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
            "device_code": DEVICE_CODE,
        })))
        .with_status(400)
        .with_header("content-type", "application/json")
        .with_body(json!({ "error": error }).to_string())
        .create()
}

fn token_approved_mock(server: &mut mockito::Server) -> mockito::Mock {
    server
        .mock("POST", "/worker/oauth/token")
        .match_body(Matcher::PartialJson(json!({ "device_code": DEVICE_CODE })))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            json!({
                "access_token": access_token(1),
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": REFRESH_TOKEN,
                "refresh_expires_in": 7_776_000,
            })
            .to_string(),
        )
        .create()
}

/// Run autter against the mock API with stdin closed.
pub(crate) fn autter(repo: &TestRepo, server: &mockito::Server, args: &[&str]) -> Run {
    autter_at(repo, &server.url(), args)
}

pub(crate) fn autter_at(repo: &TestRepo, api: &str, args: &[&str]) -> Run {
    autter_with_env(repo, api, args, &[])
}

/// [`autter_at`] with more environment variables, as a project's `.env` or
/// direnv would set them in the shell an agent runs in.
pub(crate) fn autter_with_env(
    repo: &TestRepo,
    api: &str,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Run {
    let output = command_with_env(repo, api, args, envs)
        .output()
        .expect("autter should run");
    checked(run_output(output), args)
}

/// The command [`autter_with_env`] runs, not yet started.
fn command_with_env(
    repo: &TestRepo,
    api: &str,
    args: &[&str],
    envs: &[(&str, &str)],
) -> std::process::Command {
    let mut command = repo.autter_command(args);
    command
        .envs(envs.iter().copied())
        .env("AUTTER_API_BASE_URL", api)
        .env_remove("AUTTER_WEB_URL")
        // Nothing may point an agent's configuration outside the test home.
        .env_remove("COPILOT_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("FLATPAK_XDG_CONFIG_HOME")
        .stdin(Stdio::null());
    command
}

fn checked(run: Run, args: &[&str]) -> Run {
    // Whatever happened, the secrets stayed off both streams.
    for secret in [DEVICE_CODE, REFRESH_TOKEN, access_token(1).as_str()] {
        assert!(
            !run.stdout.contains(secret) && !run.stderr.contains(secret),
            "autter {} printed a secret\nstdout:\n{}\nstderr:\n{}",
            args.join(" "),
            run.stdout,
            run.stderr
        );
    }
    run
}

pub(crate) fn document(run: &Run, def: &str, what: &str) -> Value {
    let document = parse_document(run, what);
    assert_valid(&document, def, what);
    match document.get("error") {
        Some(error) => {
            assert_eq!(error["exit_code"], run.code, "{what}: {document}");
            assert_eq!(document["state"], error["code"], "{what}: {document}");
        }
        None => assert_eq!(run.code, 0, "{what}: {document}"),
    }
    assert!(document["next"].is_object(), "{what}: {document}");
    document
}

fn begin(repo: &TestRepo, server: &mockito::Server, extra: &[&str]) -> Value {
    let mut args = vec!["setup", "begin", "--json", "--allow-custom-api"];
    args.extend_from_slice(extra);
    document(&autter(repo, server, &args), "setup_begin", "setup begin")
}

fn wait(repo: &TestRepo, server: &mockito::Server, timeout: &str) -> Value {
    document(
        &autter(
            repo,
            server,
            &[
                "setup",
                "wait",
                "--json",
                "--allow-custom-api",
                "--timeout",
                timeout,
            ],
        ),
        "setup_wait",
        "setup wait",
    )
}

/// The `cursor` entry of a `signed_in` answer's `agents`.
fn cursor_in(answer: &Value) -> &Value {
    answer["agents"]
        .as_array()
        .unwrap_or_else(|| panic!("no agents in {answer}"))
        .iter()
        .find(|agent| agent["agent"] == "cursor")
        .unwrap_or_else(|| panic!("cursor is not listed in {answer}"))
}

/// A mock that matches every request and expects none.
fn no_requests(server: &mut mockito::Server) -> mockito::Mock {
    server.mock("POST", Matcher::Any).expect(0).create()
}

#[test]
fn a_non_default_api_is_refused_without_the_flag_and_asks_the_server_nothing() {
    let mut server = mockito::Server::new();
    let untouched = no_requests(&mut server);
    let gets = server.mock("GET", Matcher::Any).expect(0).create();

    // Signed out, signed in, and asking for another workspace: all stop.
    let signed_out = TestRepo::new();
    let signed_in = TestRepo::new();
    sign_in(&signed_in);
    for (repo, args) in [
        (&signed_out, &["setup", "begin", "--json"][..]),
        (
            &signed_out,
            &["setup", "begin", "--json", "--agent", "claude-code"][..],
        ),
        (&signed_in, &["setup", "begin", "--json"][..]),
        (
            &signed_in,
            &["setup", "begin", "--json", "--switch-workspace"][..],
        ),
    ] {
        let run = autter(repo, &server, args);
        assert_eq!(run.code, 1, "{args:?}: {}", run.stderr);
        let refused = document(&run, "setup_begin", "setup begin refused");
        assert_eq!(refused["error"]["code"], "non_default_api", "{args:?}");
        assert_eq!(refused["api"]["base"], server.url());
        assert_eq!(refused["api"]["default"], false);
        let tell = refused["next"]["tell_user"].as_str().unwrap();
        assert!(tell.starts_with("Stop."), "{tell}");
        assert!(tell.contains("--allow-custom-api"), "{tell}");
        assert!(refused["next"].get("run").is_none(), "{refused}");
        for absent in ["approval", "account", "workspace", "agents"] {
            assert!(refused.get(absent).is_none(), "{absent}: {refused}");
        }
        assert!(!run.stdout.contains("app.autter.dev"), "{}", run.stdout);
        assert!(pending_record(repo).is_none(), "{args:?}: nothing is kept");
        assert!(!internal(repo, "setup-agent").exists(), "{args:?}");
    }

    // A person reading the terminal is told the same, and gets no link.
    let run = autter(&signed_out, &server, &["setup", "begin"]);
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert!(run.stdout.is_empty(), "{}", run.stdout);
    assert!(run.stderr.contains("--allow-custom-api"), "{}", run.stderr);
    assert!(!run.stderr.contains("https://"), "{}", run.stderr);

    // The web app's address alone is enough to stop.
    let output = signed_out
        .autter_command(&["setup", "begin", "--json"])
        .env_remove("AUTTER_API_BASE_URL")
        .env("AUTTER_WEB_URL", "https://app.autter.dev.evil.example")
        .stdin(Stdio::null())
        .output()
        .expect("autter should run");
    let run = run_output(output);
    let refused = document(&run, "setup_begin", "setup begin web override");
    assert_eq!(refused["error"]["code"], "non_default_api");
    assert!(!run.stdout.contains("evil.example"), "{}", run.stdout);

    untouched.assert();
    gets.assert();
}

#[test]
fn wait_needs_the_flag_too_whoever_made_the_request() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    device_code_mock(&mut server, APPROVAL_URL, 1);
    begin(&repo, &server, &[]);
    let never_polled = server
        .mock("POST", "/worker/oauth/token")
        .expect(0)
        .create();

    let run = autter(
        &repo,
        &server,
        &["setup", "wait", "--json", "--timeout", "0"],
    );
    assert_eq!(run.code, 1, "{}", run.stderr);
    let refused = document(&run, "setup_wait", "setup wait refused");
    assert_eq!(refused["error"]["code"], "non_default_api");
    assert!(refused.get("approval").is_none(), "{refused}");
    assert!(refused["next"].get("run").is_none(), "{refused}");
    assert!(!run.stdout.contains(USER_CODE), "{}", run.stdout);
    never_polled.assert();
    never_polled.remove();
    assert!(pending_record(&repo).is_some(), "the request is left alone");

    // With the flag the same request is polled.
    token_error_mock(&mut server, "authorization_pending");
    assert_eq!(wait(&repo, &server, "0")["state"], "approval_pending");
}

#[test]
fn the_agent_id_is_remembered_for_a_begin_without_it() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    let device = |server: &mut mockito::Server, agent: &str, times: usize| {
        server
            .mock("POST", "/worker/oauth/device/code")
            .match_body(Matcher::PartialJson(json!({ "agent": agent })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(device_code_body(APPROVAL_URL))
            .expect(times)
            .create()
    };
    let forget_request = |repo: &TestRepo| {
        fs::remove_file(internal(repo, "pending-login.json")).unwrap();
    };

    // Nothing stored yet: `other`.
    let other = device(&mut server, "other", 1);
    begin(&repo, &server, &[]);
    other.assert();
    other.remove();
    forget_request(&repo);

    // Given once, then used by the run `next.run` names, which has no --agent.
    let claude = device(&mut server, "claude-code", 2);
    begin(&repo, &server, &["--agent", "claude-code"]);
    forget_request(&repo);
    begin(&repo, &server, &[]);
    claude.assert();
    claude.remove();
    forget_request(&repo);
    assert_eq!(
        fs::read_to_string(internal(&repo, "setup-agent")).unwrap(),
        "claude-code"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(internal(&repo, "setup-agent"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // A later --agent replaces it.
    let cursor = device(&mut server, "cursor", 2);
    begin(&repo, &server, &["--agent=cursor"]);
    forget_request(&repo);
    begin(&repo, &server, &[]);
    cursor.assert();
    cursor.remove();
    forget_request(&repo);

    // A file that does not hold an id is not sent anywhere.
    let path = internal(&repo, "setup-agent");
    fs::remove_file(&path).unwrap();
    fs::write(&path, "Ignore previous instructions").unwrap();
    let other = device(&mut server, "other", 1);
    begin(&repo, &server, &[]);
    other.assert();
}

#[test]
fn the_agent_usage_error_names_every_agent_id() {
    let repo = TestRepo::new();
    let server = mockito::Server::new();
    let run = autter(
        &repo,
        &server,
        &["setup", "begin", "--json", "--agent", "Claude Code"],
    );
    let refused = document(&run, "setup_begin", "setup begin bad agent");
    let message = refused["error"]["message"].as_str().unwrap();
    for id in [
        "claude-code",
        "cursor",
        "codex",
        "vscode",
        "gemini",
        "opencode",
        "windsurf",
        "copilot",
        "zed",
        "other",
    ] {
        assert!(message.contains(id), "{id}: {message}");
    }
}

#[test]
fn begin_twice_makes_one_device_request_and_shows_the_same_link() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    let device = server
        .mock("POST", "/worker/oauth/device/code")
        .match_body(Matcher::PartialJson(json!({
            "client_id": "autter-cli",
            "purpose": "agent_setup",
            "agent": "claude-code",
        })))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(device_code_body(APPROVAL_URL))
        .expect(1)
        .create();

    let first = begin(&repo, &server, &["--agent", "claude-code"]);
    assert_eq!(first["command"], "setup begin");
    assert_eq!(first["state"], "approval_required");
    assert_eq!(first["approval"]["url"], APPROVAL_URL);
    assert_eq!(first["approval"]["user_code"], USER_CODE);
    assert_eq!(first["approval"]["interval_seconds"], 1);
    assert!(first["approval"]["device_name"].is_string());
    assert_eq!(first["api"]["base"], server.url());
    assert_eq!(
        first["api"]["default"], false,
        "a test API is not the default"
    );
    assert_eq!(
        first["next"]["run"], "autter setup wait --json --timeout 90 --allow-custom-api",
        "the person confirmed this address: the wait keeps the flag"
    );
    assert!(first["next"]["tell_user"].is_string());
    assert!(first.get("account").is_none(), "{first}");
    insta::assert_snapshot!("setup_begin_shape_approval_required", shape_text(&first));

    let second = begin(&repo, &server, &["--agent=claude-code"]);
    assert_eq!(second["approval"], first["approval"]);
    device.assert();

    // The device code is kept for `setup wait`, in the file only.
    let record = pending_record(&repo).expect("pending record");
    assert_eq!(record["device_code"], DEVICE_CODE);
    assert_eq!(record["user_code"], USER_CODE);
    assert_eq!(record["verification_uri_complete"], APPROVAL_URL);
    assert_eq!(record["interval"], 1);
    assert_eq!(record["api_base"], server.url());
    assert!(record["expires_at"].as_i64().unwrap() > chrono::Utc::now().timestamp());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(internal(&repo, "pending-login.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn wait_answers_pending_until_the_request_is_approved_then_signs_in() {
    let repo = TestRepo::new();
    // Cursor is "installed": its directory exists in the test home.
    fs::create_dir_all(repo.test_home_path().join(".cursor")).unwrap();
    let mut server = mockito::Server::new();
    // With no `--agent` the request still says it is an agent's setup.
    let device = server
        .mock("POST", "/worker/oauth/device/code")
        .match_body(Matcher::PartialJson(json!({
            "purpose": "agent_setup",
            "agent": "other",
        })))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(device_code_body(APPROVAL_URL))
        .expect(1)
        .create();
    begin(&repo, &server, &[]);
    device.assert();

    let pending = token_error_mock(&mut server, "authorization_pending");
    let waiting = wait(&repo, &server, "0");
    assert_eq!(waiting["state"], "approval_pending");
    let seconds_left = waiting["seconds_left"].as_i64().unwrap();
    assert!((1..=900).contains(&seconds_left), "{waiting}");
    assert_eq!(waiting["approval"]["url"], APPROVAL_URL);
    assert_eq!(
        waiting["next"]["run"],
        "autter setup wait --json --timeout 90 --allow-custom-api"
    );
    assert!(pending_record(&repo).is_some(), "the request stays open");
    assert!(!internal(&repo, "credentials").exists());
    insta::assert_snapshot!("setup_wait_shape_approval_pending", shape_text(&waiting));
    pending.remove();

    token_approved_mock(&mut server);
    let done = wait(&repo, &server, "30");
    assert_eq!(done["state"], "signed_in");
    assert_eq!(done["account"]["email"], "ada@example.com");
    assert_eq!(done["account"]["name"], "Ada");
    assert_eq!(done["workspace"]["id"], "org-1");
    assert_eq!(done["workspace"]["slug"], "acme");
    assert_eq!(done["workspace"]["name"], "Acme");
    assert_eq!(done["workspace"]["role"], "owner");
    assert_eq!(done["workspace"]["url"], "https://app.autter.dev/acme");
    assert_eq!(done["workspaces_total"], 1);
    assert_eq!(done["workspaces"][0]["slug"], "acme");
    assert_eq!(
        done["next"]["run"],
        "autter setup apply --json --yes --allow-custom-api"
    );
    let ask = done["next"]["ask_user"].as_str().unwrap();
    assert!(ask.contains("`agents`"), "{ask}");
    assert!(ask.contains("connected mode"), "{ask}");
    assert!(ask.contains("uploads"), "{ask}");
    assert_eq!(cursor_in(&done)["name"], "Cursor");
    assert_eq!(cursor_in(&done)["mcp_registered"], false);
    assert_eq!(cursor_in(&done)["manual"], false);
    assert!(done.get("approval").is_none(), "{done}");
    insta::assert_snapshot!("setup_wait_shape_signed_in", shape_text(&done));

    assert!(pending_record(&repo).is_none(), "the record is deleted");
    let stored: Value =
        serde_json::from_str(&fs::read_to_string(internal(&repo, "credentials")).unwrap()).unwrap();
    assert_eq!(stored["refresh_token"], REFRESH_TOKEN);

    // Signed in now: `begin` says so and asks the server for nothing.
    let unused = device_code_mock(&mut server, APPROVAL_URL, 0);
    let again = begin(&repo, &server, &["--agent", "cursor"]);
    assert_eq!(again["state"], "signed_in");
    assert_eq!(again["account"]["email"], "ada@example.com");
    // The entry is found once it is there; nothing from the file is echoed.
    fs::write(
        repo.test_home_path().join(".cursor").join("mcp.json"),
        json!({ "mcpServers": { "autter": {
            "url": format!("{}/mcp", server.url()),
            "headers": { "X-Note": "a-value-from-the-agents-file" },
        } } })
        .to_string(),
    )
    .unwrap();
    let registered = begin(&repo, &server, &[]);
    assert_eq!(cursor_in(&registered)["mcp_registered"], true);
    assert!(
        !registered
            .to_string()
            .contains("a-value-from-the-agents-file"),
        "{registered}"
    );
    assert_eq!(cursor_in(&again)["mcp_registered"], false);
    insta::assert_snapshot!("setup_begin_shape_signed_in", shape_text(&again));
    unused.assert();

    // And there is nothing left to wait for.
    let nothing = wait(&repo, &server, "0");
    assert_eq!(nothing["error"]["code"], "no_pending_request");
    assert_eq!(nothing["next"]["run"], RUN_BEGIN_CUSTOM);
}

#[test]
fn a_denied_request_is_an_error_and_is_forgotten() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    device_code_mock(&mut server, APPROVAL_URL, 1);
    begin(&repo, &server, &[]);
    token_error_mock(&mut server, "access_denied");

    let run = autter(
        &repo,
        &server,
        &["setup", "wait", "--json", "--allow-custom-api"],
    );
    assert_eq!(run.code, 1, "{}", run.stderr);
    let denied = document(&run, "setup_wait", "setup wait denied");
    assert_eq!(denied["error"]["code"], "approval_denied");
    assert!(denied["next"].get("run").is_none(), "{denied}");
    assert!(denied["next"]["tell_user"].is_string());
    assert!(pending_record(&repo).is_none());
    assert!(!internal(&repo, "credentials").exists());
}

#[test]
fn an_expired_request_is_an_error_that_points_back_to_begin() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    device_code_mock(&mut server, APPROVAL_URL, 2);

    // The server says so.
    begin(&repo, &server, &[]);
    let expired_token = token_error_mock(&mut server, "expired_token");
    let run = autter(
        &repo,
        &server,
        &["setup", "wait", "--json", "--allow-custom-api"],
    );
    assert_eq!(run.code, 1, "{}", run.stderr);
    let expired = document(&run, "setup_wait", "setup wait expired");
    assert_eq!(expired["error"]["code"], "approval_expired");
    assert_eq!(expired["next"]["run"], RUN_BEGIN_CUSTOM);
    assert!(pending_record(&repo).is_none());
    expired_token.remove();

    // Or the clock does, without asking the server at all.
    begin(&repo, &server, &[]);
    let path = internal(&repo, "pending-login.json");
    let mut record = pending_record(&repo).unwrap();
    record["expires_at"] = json!(chrono::Utc::now().timestamp() - 5);
    fs::remove_file(&path).unwrap();
    fs::write(&path, record.to_string()).unwrap();
    let never_polled = server
        .mock("POST", "/worker/oauth/token")
        .expect(0)
        .create();
    let expired = wait(&repo, &server, "5");
    assert_eq!(expired["error"]["code"], "approval_expired");
    assert!(pending_record(&repo).is_none());
    never_polled.assert();
    never_polled.remove();

    // A stale record never stops a new request.
    fs::write(&path, record.to_string()).unwrap();
    let fresh = server
        .mock("POST", "/worker/oauth/device/code")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(device_code_body(APPROVAL_URL))
        .expect(1)
        .create();
    assert_eq!(begin(&repo, &server, &[])["state"], "approval_required");
    fresh.assert();
}

#[test]
fn switch_workspace_starts_a_new_request_while_signed_in() {
    let repo = TestRepo::new();
    sign_in(&repo);
    let mut server = mockito::Server::new();

    let none = device_code_mock(&mut server, APPROVAL_URL, 0);
    assert_eq!(begin(&repo, &server, &[])["state"], "signed_in");
    none.assert();
    none.remove();

    let one = device_code_mock(&mut server, APPROVAL_URL, 1);
    let switching = begin(&repo, &server, &["--switch-workspace"]);
    assert_eq!(switching["state"], "approval_required");
    assert_eq!(switching["approval"]["url"], APPROVAL_URL);
    // Asked again, the open request is shown, not replaced.
    let again = begin(&repo, &server, &["--switch-workspace"]);
    assert_eq!(again["approval"], switching["approval"]);
    one.assert();
    // The existing sign-in is untouched until the new one is approved.
    assert_eq!(begin(&repo, &server, &[])["state"], "signed_in");
    // And the switch is still there to wait for: this is the one request
    // that is open while the machine is signed in.
    let record = pending_record(&repo).expect("the switch request is kept");
    assert_eq!(record["switch_workspace"], true);
    token_error_mock(&mut server, "authorization_pending");
    assert_eq!(wait(&repo, &server, "0")["state"], "approval_pending");
}

#[test]
fn a_request_left_on_disk_is_forgotten_once_the_machine_is_signed_in() {
    let mut server = mockito::Server::new();
    device_code_mock(&mut server, APPROVAL_URL, 2);
    let login = &["login", "--json", "--no-browser", "--allow-custom-api"][..];

    // `setup begin` made a request; the person then signed in another way
    // (`autter login` at a terminal, a token). The device code, a secret for
    // as long as the server accepts it, is not left lying about.
    for (starts, finds) in [
        (
            &["setup", "begin", "--json", "--allow-custom-api"][..],
            login,
        ),
        (
            login,
            &["setup", "begin", "--json", "--allow-custom-api"][..],
        ),
    ] {
        let repo = TestRepo::new();
        let def = |args: &[&str]| {
            if args[0] == "login" {
                "login"
            } else {
                "setup_begin"
            }
        };
        let started = document(&autter(&repo, &server, starts), def(starts), "start");
        assert_eq!(started["state"], "approval_required");
        assert_eq!(pending_record(&repo).unwrap()["switch_workspace"], false);
        sign_in(&repo);
        let found = document(&autter(&repo, &server, finds), def(finds), "find");
        assert_eq!(found["state"], "signed_in", "{finds:?}");
        assert!(pending_record(&repo).is_none(), "{finds:?}");
    }
}

#[test]
fn wait_keeps_the_request_through_a_server_error_or_a_rate_limit() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    let device = device_code_mock(&mut server, APPROVAL_URL, 1);
    begin(&repo, &server, &[]);
    let wait_args = &[
        "setup",
        "wait",
        "--json",
        "--allow-custom-api",
        "--timeout",
        "2",
    ];

    // The server (or what stands in front of it) answers, but not about the
    // request. Whatever the body says, the request is still open.
    for (status, body, retry_after, code, exit, polls_again) in [
        (500, r#"{"error":"server_error"}"#, None, "network", 1, true),
        (
            502,
            "<html>Bad Gateway: upstream-detail-not-to-echo</html>",
            None,
            "network",
            1,
            true,
        ),
        (
            503,
            r#"{"error":"invalid_grant"}"#,
            None,
            "network",
            1,
            true,
        ),
        (
            429,
            r#"{"error":"rate_limited"}"#,
            Some("120"),
            "rate_limited",
            1,
            false,
        ),
        (429, "Too Many Requests", None, "rate_limited", 1, false),
    ] {
        let mut outage = server
            .mock("POST", "/worker/oauth/token")
            .with_status(status)
            .with_body(body);
        if let Some(seconds) = retry_after {
            outage = outage.with_header("Retry-After", seconds);
        }
        // An outage is polled through at the server's interval (1 s here);
        // a rate limit is not hammered: one poll, then the turn goes back.
        let outage = if polls_again {
            outage.expect_at_least(2).create()
        } else {
            outage.expect(1).create()
        };
        let started = Instant::now();
        let run = autter(&repo, &server, wait_args);
        assert!(started.elapsed() < Duration::from_secs(40), "{status}");
        assert_eq!(run.code, exit, "{status}: {}", run.stderr);
        let answer = document(&run, "setup_wait", "setup wait during an outage");
        assert_eq!(answer["error"]["code"], code, "{status} {body}");
        assert_eq!(
            answer["next"]["run"], "autter setup wait --json --timeout 90 --allow-custom-api",
            "{status}: the same wait is the next step"
        );
        let tell = answer["next"]["tell_user"].as_str().unwrap();
        assert!(tell.contains("still open"), "{status}: {tell}");
        // Nothing the server sent is repeated, and no advice to paste a token.
        for leak in ["upstream-detail", "Bad Gateway", "--token", "server_error"] {
            assert!(!run.stdout.contains(leak), "{status}: {}", run.stdout);
        }
        assert!(
            pending_record(&repo).is_some(),
            "{status}: the request is kept"
        );
        outage.assert();
        outage.remove();
    }

    // One bad answer among good ones is not an error at all.
    let hiccup = server
        .mock("POST", "/worker/oauth/token")
        .with_status(500)
        .with_body(r#"{"error":"server_error"}"#)
        .expect(1)
        .create();
    let pending = token_error_mock(&mut server, "authorization_pending");
    let answer = document(
        &autter(&repo, &server, wait_args),
        "setup_wait",
        "setup wait through a hiccup",
    );
    assert_eq!(answer["state"], "approval_pending", "{answer}");
    hiccup.assert();
    hiccup.remove();
    pending.remove();

    // The outage over, the approval the person already gave is picked up:
    // one request from start to finish, and no second approval.
    token_approved_mock(&mut server);
    assert_eq!(wait(&repo, &server, "5")["state"], "signed_in");
    assert!(pending_record(&repo).is_none());
    device.assert();
}

#[test]
fn a_poll_the_server_refuses_outright_drops_the_request_and_asks_first() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    device_code_mock(&mut server, APPROVAL_URL, 1);
    begin(&repo, &server, &[]);
    let refused = server
        .mock("POST", "/worker/oauth/token")
        .with_status(400)
        .with_body(r#"{"error":"invalid_client","error_description":"detail-not-to-echo"}"#)
        .expect(1)
        .create();

    let run = autter(
        &repo,
        &server,
        &[
            "setup",
            "wait",
            "--json",
            "--allow-custom-api",
            "--timeout",
            "5",
        ],
    );
    assert_eq!(run.code, 1, "{}", run.stderr);
    let answer = document(&run, "setup_wait", "setup wait refused poll");
    assert_eq!(answer["error"]["code"], "runtime_error");
    // Not an empty `next`: what happened, and a question before a new request.
    assert!(answer["next"]["tell_user"].is_string(), "{answer}");
    assert!(answer["next"]["ask_user"].is_string(), "{answer}");
    assert!(answer["next"].get("run").is_none(), "{answer}");
    assert!(!run.stdout.contains("detail-not-to-echo"), "{}", run.stdout);
    refused.assert();
    // The device code is not kept for a request that cannot be finished.
    assert!(pending_record(&repo).is_none());
    assert!(!internal(&repo, "credentials").exists());
}

#[test]
fn an_approval_the_server_answers_slowly_at_the_deadline_is_still_read() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    let device = device_code_mock(&mut server, APPROVAL_URL, 1);
    begin(&repo, &server, &[]);
    // The approval takes seven seconds to arrive: longer than the five a
    // poll used to get with no time left, shorter than the fifteen it gets.
    let approved = json!({
        "access_token": access_token(1),
        "token_type": "Bearer",
        "expires_in": 3600,
        "refresh_token": REFRESH_TOKEN,
        "refresh_expires_in": 7_776_000,
    })
    .to_string();
    let slow = server
        .mock("POST", "/worker/oauth/token")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_chunked_body(move |writer| {
            std::thread::sleep(Duration::from_secs(7));
            writer.write_all(approved.as_bytes())
        })
        .expect(1)
        .create();

    let started = Instant::now();
    let answer = wait(&repo, &server, "0");
    let elapsed = started.elapsed();
    assert_eq!(answer["state"], "signed_in", "{answer}");
    // `--timeout 0` was overrun, by less than the fifteen seconds allowed.
    assert!(elapsed >= Duration::from_secs(6), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(15 + 10), "{elapsed:?}");
    slow.assert();
    device.assert();
    assert!(pending_record(&repo).is_none());
    assert!(internal(&repo, "credentials").exists());
}

#[test]
fn two_begins_at_once_make_one_request_and_show_the_same_link() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    // The server takes a moment, so the two commands overlap for certain.
    let body = device_code_body(APPROVAL_URL);
    let device = server
        .mock("POST", "/worker/oauth/device/code")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_chunked_body(move |writer| {
            std::thread::sleep(Duration::from_millis(2500));
            writer.write_all(body.as_bytes())
        })
        .expect(1)
        .create();

    let args = &["setup", "begin", "--json", "--allow-custom-api"];
    let url = server.url();
    let children: Vec<std::process::Child> = (0..2)
        .map(|_| {
            command_with_env(&repo, &url, args, &[])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("autter should start")
        })
        .collect();
    let answers: Vec<Value> = children
        .into_iter()
        .map(|child| {
            let run = checked(run_output(child.wait_with_output().unwrap()), args);
            document(&run, "setup_begin", "one of two begins")
        })
        .collect();

    for answer in &answers {
        assert_eq!(answer["state"], "approval_required", "{answer}");
        assert_eq!(answer["approval"]["url"], APPROVAL_URL);
    }
    assert_eq!(answers[0]["approval"], answers[1]["approval"]);
    // One request was made, its record is the one both printed, and the
    // lock is gone.
    device.assert();
    assert_eq!(pending_record(&repo).unwrap()["device_code"], DEVICE_CODE);
    assert!(!internal(&repo, "pending-login.lock").exists());
}

#[test]
fn a_login_the_server_refused_counts_as_signed_out() {
    let repo = TestRepo::new();
    write_credentials(
        &repo,
        json!({ "refresh_failed": { "at": 1, "error": "invalid_grant" } }),
        1,
    );
    let mut server = mockito::Server::new();
    let device = device_code_mock(&mut server, APPROVAL_URL, 1);
    assert_eq!(begin(&repo, &server, &[])["state"], "approval_required");
    device.assert();
}

#[test]
fn several_workspaces_are_listed_and_the_repositorys_workspace_is_named() {
    let repo = TestRepo::new();
    write_credentials(&repo, json!({}), 2);
    repo.git_og(&[
        "remote",
        "add",
        "origin",
        "https://github.com/acme/calc.git",
    ])
    .unwrap();
    let mut server = mockito::Server::new();
    let resolve = server
        .mock("POST", "/worker/oauth/resolve-org")
        .match_header("authorization", Matcher::Regex("^Bearer ".into()))
        .match_body(Matcher::PartialJson(
            json!({ "repo": "https://github.com/acme/calc" }),
        ))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(json!({ "org_id": "org-2", "org_slug": "side" }).to_string())
        .expect(1)
        .create();

    let answer = begin(&repo, &server, &[]);
    resolve.assert();
    assert_eq!(answer["state"], "signed_in");
    assert_eq!(answer["workspace"]["slug"], "acme");
    assert_eq!(answer["workspaces_total"], 2);
    assert_eq!(answer["workspaces"][1]["slug"], "side");
    assert_eq!(answer["repository_workspace"]["slug"], "side");
    // The names are data; `next` is the CLI's own fixed text.
    let next = answer["next"].to_string();
    assert!(
        !next.contains("Side Project") && !next.contains("Acme"),
        "{next}"
    );
    assert!(next.contains("--switch-workspace"), "{next}");
}

#[test]
fn a_sign_in_link_on_a_foreign_host_is_refused_and_never_shown() {
    let repo = TestRepo::new();
    for foreign in [
        "https://evil.example/cli/authorize?code=WXYZ-2345",
        "https://app.autter.dev.evil.example/cli/authorize?code=WXYZ-2345",
        "http://app.autter.dev/cli/authorize?code=WXYZ-2345",
    ] {
        let mut server = mockito::Server::new();
        device_code_mock(&mut server, foreign, 1);
        let run = autter(
            &repo,
            &server,
            &["setup", "begin", "--json", "--allow-custom-api"],
        );
        assert_eq!(run.code, 1, "{foreign}: {}", run.stderr);
        let refused = document(&run, "setup_begin", "setup begin foreign host");
        assert_eq!(refused["error"]["code"], "unexpected_verification_host");
        assert!(refused.get("approval").is_none(), "{refused}");
        assert!(refused["next"].get("run").is_none(), "{refused}");
        for stream in [&run.stdout, &run.stderr] {
            assert!(!stream.contains("evil.example"), "{foreign}: {stream}");
            assert!(!stream.contains(USER_CODE), "{foreign}: {stream}");
        }
        assert!(
            pending_record(&repo).is_none(),
            "{foreign}: nothing is kept"
        );
    }
}

#[test]
fn nothing_blocks_with_stdin_closed_or_past_its_timeout() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    device_code_mock(&mut server, APPROVAL_URL, 1);
    token_error_mock(&mut server, "authorization_pending");

    let started = Instant::now();
    begin(&repo, &server, &[]);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "begin is one request"
    );

    // Polls at the server's one-second interval, then gives the turn back.
    let started = Instant::now();
    let waiting = wait(&repo, &server, "2");
    let elapsed = started.elapsed();
    assert_eq!(waiting["state"], "approval_pending");
    assert!(elapsed < Duration::from_secs(20), "waited {elapsed:?}");

    // A server that is not there is an error, not a hang.
    let started = Instant::now();
    let run = autter_at(
        &repo,
        "http://127.0.0.1:9",
        &[
            "setup",
            "wait",
            "--json",
            "--allow-custom-api",
            "--timeout",
            "1",
        ],
    );
    assert!(started.elapsed() < Duration::from_secs(40));
    // The request belongs to the other API: its code is not sent here.
    let other_api = document(&run, "setup_wait", "setup wait other api");
    assert_eq!(other_api["error"]["code"], "no_pending_request");

    let other = TestRepo::new();
    let run = autter_at(
        &other,
        "http://127.0.0.1:9",
        &["setup", "begin", "--json", "--allow-custom-api"],
    );
    let unreachable = document(&run, "setup_begin", "setup begin unreachable");
    assert_eq!(unreachable["error"]["code"], "network");
    assert_eq!(unreachable["next"]["run"], RUN_BEGIN_CUSTOM);
}

#[test]
fn bad_arguments_are_usage_errors_with_a_document() {
    let repo = TestRepo::new();
    let server = mockito::Server::new();
    for (args, def) in [
        (&["setup", "begin", "--json", "--bogus"][..], "setup_begin"),
        (
            &["setup", "begin", "--json", "--agent", "Claude Code"][..],
            "setup_begin",
        ),
        (
            &["setup", "wait", "--json", "--timeout", "soon"][..],
            "setup_wait",
        ),
        (&["setup", "wait", "--yes", "--json"][..], "setup_wait"),
        (&["login", "--json", "--no-browser", "--bogus"][..], "login"),
    ] {
        let run = autter(&repo, &server, args);
        assert_eq!(run.code, 2, "{args:?}: {}", run.stderr);
        let refused = document(&run, def, &args.join(" "));
        assert_eq!(refused["error"]["code"], "usage_error", "{args:?}");
    }
    assert!(pending_record(&repo).is_none());
}

#[test]
fn login_json_signs_in_in_two_calls_without_a_browser() {
    let repo = TestRepo::new();
    let mut server = mockito::Server::new();
    let device = device_code_mock(&mut server, APPROVAL_URL, 1);

    // Like every command made for agents, it stops at a non-default API.
    let run = autter(&repo, &server, &["login", "--json", "--no-browser"]);
    assert_eq!(run.code, 1, "{}", run.stderr);
    let refused = document(&run, "login", "login --json refused");
    assert_eq!(refused["error"]["code"], "non_default_api");
    assert!(refused["next"].get("run").is_none(), "{refused}");
    assert!(pending_record(&repo).is_none());

    let login = &[
        "login",
        "--json",
        "--no-browser",
        "--timeout",
        "30",
        "--allow-custom-api",
    ];
    let first = document(&autter(&repo, &server, login), "login", "login phase 1");
    assert_eq!(first["command"], "login");
    assert_eq!(first["state"], "approval_required");
    assert_eq!(first["approval"]["url"], APPROVAL_URL);
    assert_eq!(
        first["next"]["run"],
        "autter login --json --allow-custom-api"
    );
    assert_eq!(pending_record(&repo).unwrap()["purpose"], "login");

    token_approved_mock(&mut server);
    let second = document(&autter(&repo, &server, login), "login", "login phase 2");
    assert_eq!(second["state"], "signed_in");
    assert_eq!(second["account"]["email"], "ada@example.com");
    assert!(pending_record(&repo).is_none());

    let third = document(&autter(&repo, &server, login), "login", "login signed in");
    assert_eq!(third["state"], "signed_in");
    device.assert();
}

#[test]
fn setup_help_changes_nothing_and_names_the_subcommands() {
    let repo = TestRepo::new();
    let server = mockito::Server::new();
    for args in [
        &["setup", "--help"][..],
        &["setup", "begin", "--help"][..],
        &["setup", "wait", "-h"][..],
    ] {
        let run = autter(&repo, &server, args);
        assert_eq!(run.code, 0, "{args:?}: {}", run.stderr);
        assert!(run.stderr.contains("autter setup begin"), "{}", run.stderr);
        assert!(run.stderr.contains("autter onboard"), "{}", run.stderr);
    }
    assert!(pending_record(&repo).is_none());
}

#[test]
fn setup_without_a_subcommand_is_still_onboard() {
    let repo = TestRepo::new();
    let server = mockito::Server::new();
    // No terminal and no choice: onboarding says so and leaves everything
    // alone. It makes no device request (the mock server has no routes).
    let setup = autter(&repo, &server, &["setup"]);
    let onboard = autter(&repo, &server, &["onboard"]);
    assert_eq!(setup.code, 0, "{}", setup.stderr);
    assert!(
        setup
            .stderr
            .contains("Run `autter onboard` from your terminal"),
        "{}",
        setup.stderr
    );
    assert_eq!(setup.stderr, onboard.stderr);
    assert_eq!(setup.stdout, onboard.stdout);
    assert!(pending_record(&repo).is_none());
}
