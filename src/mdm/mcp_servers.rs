//! Register (or remove) Autter's MCP server in each coding agent's user-level
//! MCP configuration, for `autter mcp connect|disconnect|status`.
//!
//! The entry is named `autter` and carries only the server URL: the server
//! authenticates with OAuth, so each agent signs the person in on first use
//! and no token is ever written. Formats, from each agent's documentation
//! (the first six checked 2026-11-03, the last three 2026-12-07):
//!
//! | Agent | File | Entry |
//! |---|---|---|
//! | Claude Code | `claude mcp add --transport http --scope user` when `claude` is on PATH, else `~/.claude.json` (`$CLAUDE_CONFIG_DIR/.claude.json` when set) | `mcpServers.autter = {"type":"http","url":…}` |
//! | Codex CLI | `codex mcp add autter --url` when `codex` is on PATH, else `~/.codex/config.toml` | `[mcp_servers.autter] url = "…"` |
//! | Cursor | `~/.cursor/mcp.json` | `mcpServers.autter = {"url":…}` |
//! | VS Code | `<user dir>/mcp.json` (and each profile's existing `mcp.json`) | `servers.autter = {"type":"http","url":…}` |
//! | Gemini CLI | `~/.gemini/settings.json` | `mcpServers.autter = {"httpUrl":…}` |
//! | OpenCode | `~/.config/opencode/opencode.json` (or an existing `opencode.jsonc`) | `mcp.autter = {"type":"remote","url":…,"enabled":true}` |
//! | Copilot CLI | `~/.copilot/mcp-config.json` (`$COPILOT_HOME` when set) | `mcpServers.autter = {"type":"http","url":…,"tools":["*"]}` |
//! | Zed | `~/.config/zed/settings.json` (Linux: `$XDG_CONFIG_HOME/zed`; Windows: `%APPDATA%\Zed`) | `context_servers.autter = {"url":…}` |
//! | Windsurf | not written, see below | |
//!
//! Windsurf became Devin Desktop in 2026 and its documentation no longer
//! agrees with itself on the file (`~/.codeium/windsurf/mcp_config.json` with
//! `serverUrl`, or `~/.config/devin/mcp_config.json` with `url`). Until that
//! can be confirmed Windsurf is a "manual" agent: `connect` prints the entry
//! for the person to add and writes nothing; `status` and `disconnect` still
//! read (and remove) an `autter` entry in either file.
//!
//! `connect` never replaces an `autter` entry that points at another URL, or
//! one that signs in its own way (a header, a token variable, an `env`
//! block: what a headless or CI setup writes), unless it is forced: the agent
//! is reported as `needs_attention`.
//!
//! JSON files are edited through the jsonc concrete syntax tree, so comments,
//! key order and indentation stay as written; `config.toml` through
//! `toml_edit`, for the same reason. Every file is backed up before it is
//! written, and an existing `autter` entry is replaced, never duplicated.

use crate::error::AutterError;
use crate::mdm::utils::{
    backup_file, binary_exists, claude_config_dir, generate_diff, home_dir, resolve_editor_cli,
    write_atomic,
};
use crate::process_timeout::{is_timeout, output_with_timeout};
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstRootNode};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The entry's name in every agent's configuration.
pub const SERVER_NAME: &str = "autter";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpAgent {
    ClaudeCode,
    Codex,
    Cursor,
    VsCode,
    Gemini,
    OpenCode,
    Windsurf,
    Copilot,
    Zed,
}

impl McpAgent {
    pub const ALL: [McpAgent; 9] = [
        McpAgent::ClaudeCode,
        McpAgent::Codex,
        McpAgent::Cursor,
        McpAgent::VsCode,
        McpAgent::Gemini,
        McpAgent::OpenCode,
        McpAgent::Windsurf,
        McpAgent::Copilot,
        McpAgent::Zed,
    ];

    /// The name `--agent` takes.
    pub fn id(self) -> &'static str {
        match self {
            McpAgent::ClaudeCode => "claude",
            McpAgent::Codex => "codex",
            McpAgent::Cursor => "cursor",
            McpAgent::VsCode => "vscode",
            McpAgent::Gemini => "gemini",
            McpAgent::OpenCode => "opencode",
            McpAgent::Windsurf => "windsurf",
            McpAgent::Copilot => "copilot",
            McpAgent::Zed => "zed",
        }
    }

    /// The id the setup commands and Autter's server use: `claude-code` where
    /// [`Self::id`] says `claude`. `--agent` takes either.
    pub fn setup_id(self) -> &'static str {
        match self {
            McpAgent::ClaudeCode => "claude-code",
            other => other.id(),
        }
    }

    /// Whether an MCP client that registered itself with Autter under
    /// `client` is this agent. Letters and digits only, case ignored; a
    /// longer name that starts with one of the agent's (a version, a host
    /// name) still matches when the agent's name is long enough to be
    /// unmistakable.
    pub fn matches_client_name(self, client: &str) -> bool {
        let client: String = client
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let names: &[&str] = match self {
            McpAgent::ClaudeCode => &["claudecode"],
            McpAgent::Codex => &["codex", "codexcli", "openaicodex", "codexmcpclient"],
            McpAgent::Cursor => &["cursor"],
            McpAgent::VsCode => &["vscode", "visualstudiocode", "code"],
            McpAgent::Gemini => &["gemini", "geminicli"],
            McpAgent::OpenCode => &["opencode"],
            McpAgent::Windsurf => &["windsurf"],
            McpAgent::Copilot => &["copilotcli", "githubcopilotcli", "githubcopilot", "copilot"],
            McpAgent::Zed => &["zed", "zededitor"],
        };
        names
            .iter()
            .any(|name| client == *name || (name.len() >= 6 && client.starts_with(name)))
    }

    pub fn name(self) -> &'static str {
        match self {
            McpAgent::ClaudeCode => "Claude Code",
            McpAgent::Codex => "Codex",
            McpAgent::Cursor => "Cursor",
            McpAgent::VsCode => "VS Code",
            McpAgent::Gemini => "Gemini CLI",
            McpAgent::OpenCode => "OpenCode",
            McpAgent::Windsurf => "Windsurf",
            McpAgent::Copilot => "Copilot CLI",
            McpAgent::Zed => "Zed",
        }
    }

    /// An agent by the name a person types (`--agent`).
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claudecode" => McpAgent::ClaudeCode,
            "codex" | "codex-cli" => McpAgent::Codex,
            "cursor" => McpAgent::Cursor,
            "vscode" | "vs-code" | "code" => McpAgent::VsCode,
            "gemini" | "gemini-cli" => McpAgent::Gemini,
            "opencode" | "open-code" => McpAgent::OpenCode,
            "windsurf" => McpAgent::Windsurf,
            "copilot" | "copilot-cli" | "github-copilot-cli" => McpAgent::Copilot,
            "zed" => McpAgent::Zed,
            _ => return None,
        })
    }

    /// The agent's own CLI that manages its MCP servers, when it has one.
    fn cli(self) -> Option<&'static str> {
        match self {
            McpAgent::ClaudeCode => Some("claude"),
            McpAgent::Codex => Some("codex"),
            _ => None,
        }
    }

    /// Whether Autter leaves this agent's file to the person: its format could
    /// not be confirmed against the vendor's documentation, so `connect`
    /// prints the entry instead of writing a guess.
    pub fn manual(self) -> bool {
        matches!(self, McpAgent::Windsurf)
    }

    /// How the person signs in to Autter from this agent.
    pub fn sign_in_hint(self) -> &'static str {
        match self {
            McpAgent::ClaudeCode => "sign in: run /mcp in Claude Code and choose autter",
            McpAgent::Codex => "sign in: codex mcp login autter",
            McpAgent::Cursor => "Cursor asks you to sign in to Autter the first time it connects",
            McpAgent::VsCode => {
                "VS Code asks you to sign in to Autter when the server first starts"
            }
            McpAgent::Gemini => "sign in: /mcp auth autter in Gemini CLI",
            McpAgent::OpenCode => {
                "OpenCode asks you to sign in on first use (or run: opencode mcp auth autter)"
            }
            McpAgent::Windsurf => {
                "Windsurf asks you to sign in to Autter the first time it connects"
            }
            McpAgent::Copilot => {
                "Copilot CLI asks you to sign in to Autter the first time it connects"
            }
            McpAgent::Zed => "Zed asks you to sign in to Autter the first time it connects",
        }
    }

    /// Installed: its binary is on PATH (or, for an editor, the app is there)
    /// or its configuration directory exists. Mirrors the hook installers.
    pub fn installed(self, env: &McpEnv) -> bool {
        let on_path = env.on_path;
        let home = &env.home;
        match self {
            McpAgent::ClaudeCode => {
                on_path("claude") || env.claude_dir.exists() || env.claude_json.exists()
            }
            McpAgent::Codex => on_path("codex") || home.join(".codex").exists(),
            McpAgent::Cursor => {
                on_path("cursor")
                    || (env.editor_installed)("cursor")
                    || home.join(".cursor").exists()
            }
            McpAgent::VsCode => {
                on_path("code")
                    || (env.editor_installed)("code")
                    || home.join(".vscode").exists()
                    || env.vscode_user_dir.exists()
            }
            McpAgent::Gemini => on_path("gemini") || home.join(".gemini").exists(),
            McpAgent::OpenCode => on_path("opencode") || env.opencode_dir.exists(),
            McpAgent::Windsurf => {
                on_path("windsurf")
                    || (env.editor_installed)("windsurf")
                    || home.join(".codeium").join("windsurf").exists()
                    || env.devin_dir.exists()
            }
            McpAgent::Copilot => on_path("copilot") || env.copilot_dir.exists(),
            McpAgent::Zed => on_path("zed") || on_path("zeditor") || env.zed_dir.exists(),
        }
    }

    /// The user-level files that hold the agent's MCP servers.
    pub fn config_files(self, env: &McpEnv) -> Vec<PathBuf> {
        match self {
            McpAgent::ClaudeCode => vec![env.claude_json.clone()],
            McpAgent::Codex => vec![env.home.join(".codex").join("config.toml")],
            McpAgent::Cursor => vec![env.home.join(".cursor").join("mcp.json")],
            McpAgent::VsCode => {
                // The default profile's file, and the file of each profile
                // that already keeps its own MCP servers.
                let mut files = vec![env.vscode_user_dir.join("mcp.json")];
                if let Ok(entries) = fs::read_dir(env.vscode_user_dir.join("profiles")) {
                    let mut profiles: Vec<PathBuf> = entries
                        .flatten()
                        .map(|entry| entry.path().join("mcp.json"))
                        .filter(|path| path.is_file())
                        .collect();
                    profiles.sort();
                    files.extend(profiles);
                }
                files
            }
            McpAgent::Gemini => vec![env.home.join(".gemini").join("settings.json")],
            McpAgent::OpenCode => {
                let json = env.opencode_dir.join("opencode.json");
                let jsonc = env.opencode_dir.join("opencode.jsonc");
                vec![if !json.exists() && jsonc.exists() {
                    jsonc
                } else {
                    json
                }]
            }
            // The file Windsurf read before it became Devin Desktop, then the
            // one Devin Desktop documents. Only read, never written.
            McpAgent::Windsurf => vec![
                env.home
                    .join(".codeium")
                    .join("windsurf")
                    .join("mcp_config.json"),
                env.devin_dir.join("mcp_config.json"),
            ],
            McpAgent::Copilot => vec![env.copilot_dir.join("mcp-config.json")],
            McpAgent::Zed => vec![env.zed_dir.join("settings.json")],
        }
    }

    /// The entry this agent's files carry for Autter.
    fn format(self, url: &str) -> Format {
        let entry = |pairs: &[(&'static str, Value)]| Format::Json {
            parent: match self {
                McpAgent::VsCode => "servers",
                McpAgent::OpenCode => "mcp",
                McpAgent::Zed => "context_servers",
                _ => "mcpServers",
            },
            entry: pairs.to_vec(),
        };
        match self {
            McpAgent::ClaudeCode | McpAgent::VsCode => {
                entry(&[("type", json!("http")), ("url", json!(url))])
            }
            McpAgent::Codex => Format::Toml,
            McpAgent::Cursor | McpAgent::Zed => entry(&[("url", json!(url))]),
            // The entry `connect` prints for the person; never written.
            McpAgent::Windsurf => entry(&[("serverUrl", json!(url))]),
            McpAgent::Copilot => entry(&[
                ("type", json!("http")),
                ("url", json!(url)),
                ("tools", json!(["*"])),
            ]),
            McpAgent::Gemini => entry(&[("httpUrl", json!(url))]),
            McpAgent::OpenCode => entry(&[
                ("type", json!("remote")),
                ("url", json!(url)),
                ("enabled", json!(true)),
            ]),
        }
    }

    /// The agent's own command that adds the server.
    pub fn cli_add(self, url: &str) -> Option<Vec<String>> {
        let argv: &[&str] = match self {
            McpAgent::ClaudeCode => &[
                "claude",
                "mcp",
                "add",
                "--transport",
                "http",
                "--scope",
                "user",
                SERVER_NAME,
                url,
            ],
            McpAgent::Codex => &["codex", "mcp", "add", SERVER_NAME, "--url", url],
            _ => return None,
        };
        Some(argv.iter().map(|s| s.to_string()).collect())
    }

    /// The agent's own command that removes the server.
    pub fn cli_remove(self) -> Option<Vec<String>> {
        let argv: &[&str] = match self {
            McpAgent::ClaudeCode => &["claude", "mcp", "remove", SERVER_NAME, "--scope", "user"],
            McpAgent::Codex => &["codex", "mcp", "remove", SERVER_NAME],
            _ => return None,
        };
        Some(argv.iter().map(|s| s.to_string()).collect())
    }
}

/// Where agents keep their configuration, and how to look for programs; tests
/// point all of it at a temporary directory.
pub struct McpEnv {
    pub home: PathBuf,
    /// `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
    pub claude_dir: PathBuf,
    /// Claude Code's user configuration (user-scope MCP servers).
    pub claude_json: PathBuf,
    /// VS Code's `User` directory (default profile).
    pub vscode_user_dir: PathBuf,
    /// OpenCode's global configuration directory.
    pub opencode_dir: PathBuf,
    /// Copilot CLI's configuration directory: `$COPILOT_HOME`, else `~/.copilot`.
    pub copilot_dir: PathBuf,
    /// Zed's configuration directory (holds `settings.json`).
    pub zed_dir: PathBuf,
    /// Devin Desktop's (Windsurf's) configuration directory.
    pub devin_dir: PathBuf,
    /// Whether a program is on PATH (and so whether an agent's CLI is used).
    pub on_path: fn(&str) -> bool,
    /// Whether an editor app is installed even without its CLI on PATH.
    pub editor_installed: fn(&str) -> bool,
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn vscode_user_dir(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        non_empty_env("APPDATA")
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join("Code")
            .join("User")
    }
    #[cfg(target_os = "macos")]
    {
        home.join("Library")
            .join("Application Support")
            .join("Code")
            .join("User")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        home.join(".config").join("Code").join("User")
    }
}

/// The per-user configuration directory `name` of an app that follows XDG on
/// Linux, uses `~/.config` on macOS too, and `%APPDATA%\<windows_name>` on
/// Windows (Zed: `crates/paths` in its source; Devin Desktop: its MCP docs).
fn dot_config_dir(home: &Path, name: &str, windows_name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = name;
        non_empty_env("APPDATA")
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join(windows_name)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = windows_name;
        home.join(".config").join(name)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = windows_name;
        non_empty_env("FLATPAK_XDG_CONFIG_HOME")
            .or_else(|| non_empty_env("XDG_CONFIG_HOME"))
            .unwrap_or_else(|| home.join(".config"))
            .join(name)
    }
}

impl McpEnv {
    /// This machine's locations.
    pub fn system() -> Self {
        let home = home_dir();
        let claude_dir = claude_config_dir();
        let claude_json = if non_empty_env("CLAUDE_CONFIG_DIR").is_some() {
            claude_dir.join(".claude.json")
        } else {
            home.join(".claude.json")
        };
        let opencode_dir = non_empty_env("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("opencode");
        Self {
            vscode_user_dir: vscode_user_dir(&home),
            copilot_dir: non_empty_env("COPILOT_HOME").unwrap_or_else(|| home.join(".copilot")),
            zed_dir: dot_config_dir(&home, "zed", "Zed"),
            devin_dir: dot_config_dir(&home, "devin", "devin"),
            home,
            claude_dir,
            claude_json,
            opencode_dir,
            on_path: binary_exists,
            editor_installed: |name| resolve_editor_cli(name).is_some(),
        }
    }
}

/// How an agent's file holds the entry.
#[derive(Debug, Clone)]
enum Format {
    /// `<parent>.autter = {entry}` in a JSON (or JSONC) object.
    Json {
        parent: &'static str,
        entry: Vec<(&'static str, Value)>,
    },
    /// `[mcp_servers.autter] url = "…"` in TOML.
    Toml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Connect,
    Disconnect,
}

/// The `autter` entry in a file, compared with the one Autter writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryState {
    Absent,
    Same,
    /// Our URL, written another way (other fields): `connect` rewrites it.
    Different,
    /// Our URL, with a sign-in of its own (a header, a token variable, an
    /// `env` block): `connect` leaves it unless forced, because rewriting it
    /// to the URL alone would throw the token away.
    WithAuth,
    /// Another server's URL: `connect` leaves it unless forced.
    OtherUrl,
}

impl EntryState {
    /// An entry `connect` only replaces when it is forced.
    fn kept_unless_forced(self) -> bool {
        matches!(self, EntryState::WithAuth | EntryState::OtherUrl)
    }
}

fn same_url(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

/// The URL a JSON entry points at, under whichever key its agent uses.
fn json_entry_url(entry: &Value) -> Option<&str> {
    ["url", "httpUrl", "serverUrl"]
        .iter()
        .find_map(|key| entry.get(key).and_then(Value::as_str))
}

/// Whether a field of an `autter` entry, by its name alone, says how the
/// entry signs in: `headers`, `http_headers`, `env`, `bearer_token_env_var`,
/// `authorization`, `oauth`, `apiKey` and the like, in any agent's spelling.
/// None of the fields Autter writes (`type`, `url`, `httpUrl`, `serverUrl`,
/// `tools`, `enabled`) is one. Only the name is looked at, never the value.
fn auth_bearing_key(key: &str) -> bool {
    let key: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    key == "env"
        || [
            "header",
            "auth",
            "token",
            "bearer",
            "secret",
            "password",
            "credential",
            "apikey",
            "cookie",
        ]
        .iter()
        .any(|part| key.contains(part))
}

/// Whether a JSON `autter` entry carries a sign-in of its own.
fn json_entry_carries_auth(entry: &Value) -> bool {
    entry
        .as_object()
        .is_some_and(|map| map.keys().any(|key| auth_bearing_key(key)))
}

fn to_cst(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(items) => CstInputValue::Array(items.iter().map(to_cst).collect()),
        Value::Object(map) => CstInputValue::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), to_cst(value)))
                .collect(),
        ),
    }
}

/// Why a file did not parse: where, and nothing of what is there. The text
/// ends up in `--json` output that a coding agent reads into its transcript,
/// and the line that does not parse may be the one that holds a token.
fn parse_problem(format: &str, position: Option<(usize, usize)>) -> String {
    match position {
        Some((line, column)) => format!("is not valid {format} (line {line}, column {column})"),
        None => format!("is not valid {format}"),
    }
}

/// The 1-based line and column of byte `offset` in `text`.
fn line_and_column(text: &str, offset: usize) -> (usize, usize) {
    let mut end = offset.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let before = &text[..end];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |last| last.chars().count())
        + 1;
    (line, column)
}

fn parse_json(text: &str) -> Result<CstRootNode, String> {
    let input = if text.trim().is_empty() { "{}" } else { text };
    // The parser's own message can quote the text (an invalid escape), so
    // only its position is passed on.
    let root = CstRootNode::parse(input, &ParseOptions::default())
        .map_err(|e| parse_problem("JSON", Some((e.line_display(), e.column_display()))))?;
    if let Some(value) = root.value()
        && value.as_object().is_none()
    {
        return Err("is not a JSON object".into());
    }
    Ok(root)
}

/// `<parent>.<name>` as written, if present.
fn json_entry(text: &str, parent: &str, name: &str) -> Result<Option<Value>, String> {
    let root = parse_json(text)?;
    let Some(object) = root.object_value() else {
        return Ok(None);
    };
    Ok(object
        .get(parent)
        .and_then(|prop| prop.value())
        .and_then(|value| value.as_object())
        .and_then(|servers| servers.get(name))
        .and_then(|prop| prop.value())
        .and_then(|value| value.to_serde_value()))
}

/// Set `<parent>.<name>` to `entry`, keeping everything else as written.
/// None when it already holds exactly that.
fn json_with_entry(
    text: &str,
    parent: &str,
    name: &str,
    entry: &[(&'static str, Value)],
) -> Result<Option<String>, String> {
    let desired = Value::Object(
        entry
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    );
    let input = CstInputValue::Object(
        entry
            .iter()
            .map(|(key, value)| (key.to_string(), to_cst(value)))
            .collect(),
    );
    let root = parse_json(text)?;
    let object = root.object_value_or_set();
    match object.get(parent) {
        Some(prop) => {
            let servers = prop
                .value()
                .and_then(|value| value.as_object())
                .ok_or_else(|| format!("`{parent}` is not an object"))?;
            match servers.get(name) {
                Some(existing) => {
                    if existing.value().and_then(|v| v.to_serde_value()) == Some(desired) {
                        return Ok(None);
                    }
                    existing.set_value(input);
                }
                None => {
                    servers.append(name, input);
                }
            }
        }
        None => {
            object.append(
                parent,
                CstInputValue::Object(vec![(name.to_string(), input)]),
            );
        }
    }
    let mut out = root.to_string();
    if !out.ends_with('\n') && (text.is_empty() || text.ends_with('\n')) {
        out.push('\n');
    }
    Ok(Some(out))
}

/// Remove `<parent>.<name>`, keeping everything else as written. None when absent.
fn json_without_entry(text: &str, parent: &str, name: &str) -> Result<Option<String>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let root = parse_json(text)?;
    let Some(prop) = root
        .object_value()
        .and_then(|object| object.get(parent))
        .and_then(|prop| prop.value())
        .and_then(|value| value.as_object())
        .and_then(|servers| servers.get(name))
    else {
        return Ok(None);
    };
    prop.remove();
    Ok(Some(root.to_string()))
}

fn parse_toml(text: &str) -> Result<toml_edit::DocumentMut, String> {
    // toml_edit's own message prints the line that does not parse.
    text.parse::<toml_edit::DocumentMut>().map_err(|e| {
        parse_problem(
            "TOML",
            e.span().map(|span| line_and_column(text, span.start)),
        )
    })
}

fn toml_entry_state(text: &str, name: &str, url: &str) -> Result<EntryState, String> {
    let doc = parse_toml(text)?;
    let Some(entry) = doc
        .get("mcp_servers")
        .and_then(|item| item.as_table_like())
        .and_then(|servers| servers.get(name))
    else {
        return Ok(EntryState::Absent);
    };
    let entry_url = entry
        .as_table_like()
        .and_then(|table| table.get("url"))
        .and_then(|u| u.as_str());
    let same = entry
        .as_table_like()
        .is_some_and(|table| table.len() == 1 && entry_url == Some(url));
    let carries_auth = entry
        .as_table_like()
        .is_some_and(|table| table.iter().any(|(key, _)| auth_bearing_key(key)));
    Ok(if same {
        EntryState::Same
    } else if !entry_url.is_some_and(|found| same_url(found, url)) {
        EntryState::OtherUrl
    } else if carries_auth {
        EntryState::WithAuth
    } else {
        EntryState::Different
    })
}

/// Set `[mcp_servers.<name>]` to just `url`, keeping everything else as
/// written. None when it already holds exactly that.
fn toml_with_server(text: &str, name: &str, url: &str) -> Result<Option<String>, String> {
    if toml_entry_state(text, name, url)? == EntryState::Same {
        return Ok(None);
    }
    let mut doc = parse_toml(text)?;
    let servers = doc.entry("mcp_servers").or_insert_with(|| {
        let mut table = toml_edit::Table::new();
        table.set_implicit(true);
        toml_edit::Item::Table(table)
    });
    let servers = servers
        .as_table_like_mut()
        .ok_or_else(|| "`mcp_servers` is not a table".to_string())?;
    if let Some(toml_edit::Item::Table(existing)) = servers.get_mut(name) {
        // Replace in place, so the section stays where it was.
        existing.clear();
        existing.insert("url", toml_edit::value(url));
    } else {
        let mut table = toml_edit::Table::new();
        table.insert("url", toml_edit::value(url));
        servers.insert(name, toml_edit::Item::Table(table));
    }
    Ok(Some(doc.to_string()))
}

/// Remove `[mcp_servers.<name>]`. None when absent.
fn toml_without_server(text: &str, name: &str) -> Result<Option<String>, String> {
    let mut doc = parse_toml(text)?;
    let removed = doc
        .get_mut("mcp_servers")
        .and_then(|item| item.as_table_like_mut())
        .and_then(|servers| servers.remove(name))
        .is_some();
    Ok(removed.then(|| doc.to_string()))
}

fn entry_state(format: &Format, text: &str, url: &str) -> Result<EntryState, String> {
    match format {
        Format::Json { parent, entry } => {
            let desired = Value::Object(
                entry
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.clone()))
                    .collect(),
            );
            Ok(match json_entry(text, parent, SERVER_NAME)? {
                None => EntryState::Absent,
                // What Autter itself writes, to the letter.
                Some(value) if value == desired => EntryState::Same,
                Some(value) if !json_entry_url(&value).is_some_and(|u| same_url(u, url)) => {
                    EntryState::OtherUrl
                }
                Some(value) if json_entry_carries_auth(&value) => EntryState::WithAuth,
                Some(_) => EntryState::Different,
            })
        }
        Format::Toml => toml_entry_state(text, SERVER_NAME, url),
    }
}

/// The file's new text for `action`, or None when it needs no change.
fn edited(
    format: &Format,
    action: Action,
    text: &str,
    url: &str,
) -> Result<Option<String>, String> {
    match (format, action) {
        (Format::Json { parent, entry }, Action::Connect) => {
            json_with_entry(text, parent, SERVER_NAME, entry)
        }
        (Format::Json { parent, .. }, Action::Disconnect) => {
            json_without_entry(text, parent, SERVER_NAME)
        }
        (Format::Toml, Action::Connect) => toml_with_server(text, SERVER_NAME, url),
        (Format::Toml, Action::Disconnect) => toml_without_server(text, SERVER_NAME),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Connected,
    AlreadyConnected,
    WouldConnect,
    Disconnected,
    NotConnected,
    WouldDisconnect,
    NotInstalled,
    /// An `autter` entry points at another URL, or signs in its own way (a
    /// header, a token); nothing was changed.
    NeedsAttention,
    /// Installed, but the person adds the entry: see `snippet`.
    Manual,
    Failed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Connected => "connected",
            Status::AlreadyConnected => "already connected",
            Status::WouldConnect => "would connect",
            Status::Disconnected => "disconnected",
            Status::NotConnected => "not connected",
            Status::WouldDisconnect => "would disconnect",
            Status::NotInstalled => "not installed",
            Status::NeedsAttention => "needs attention",
            Status::Manual => "add by hand",
            Status::Failed => "failed",
        }
    }
}

/// What `connect` or `disconnect` did for one agent.
#[derive(Debug, Clone, Serialize)]
pub struct AgentReport {
    pub agent: &'static str,
    pub name: &'static str,
    pub status: Status,
    /// The commands run (or that would run) and the files changed (or not).
    pub via: Vec<String>,
    pub backups: Vec<PathBuf>,
    pub notes: Vec<String>,
    /// How the person signs in to Autter from this agent.
    pub sign_in: &'static str,
    /// For `--dry-run`: the planned file changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// For `manual`: the JSON to add to the agent's MCP file by hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// How `connect` and `disconnect` run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyOptions {
    /// Report what would change; write and run nothing.
    pub dry_run: bool,
    /// Replace an `autter` entry that points at another URL or carries a
    /// sign-in of its own.
    pub force: bool,
}

/// Why an agent's CLI did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFailure {
    pub message: String,
    /// The command was still running at its time limit and was stopped.
    pub timed_out: bool,
}

impl From<String> for RunFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            timed_out: false,
        }
    }
}

impl From<&str> for RunFailure {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

impl std::fmt::Display for RunFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Runs an agent's CLI; `Err` carries why it failed.
pub type Runner<'a> = dyn FnMut(&[String]) -> Result<(), RunFailure> + 'a;

/// How long an agent's own CLI gets for one `mcp add` or `mcp remove`. They
/// take a second or two; one that is still running after this is waiting for
/// an answer nobody will give.
const AGENT_CLI_TIMEOUT: Duration = Duration::from_secs(30);

/// Run a command, quietly, for an agent's own MCP management: no stdin, and
/// stopped (with everything it started) when it takes too long.
pub fn run_command(argv: &[String]) -> Result<(), RunFailure> {
    run_command_within(argv, AGENT_CLI_TIMEOUT)
}

fn run_command_within(argv: &[String], timeout: Duration) -> Result<(), RunFailure> {
    let (program, args) = argv.split_first().ok_or("no command")?;
    // npm-installed CLIs are `.cmd` shims on Windows, which only cmd runs.
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd");
        command.arg("/C").arg(program).args(args);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new(program);
        command.args(args);
        command
    };
    let output = match output_with_timeout(&mut command, timeout) {
        Ok(output) => output,
        Err(error) if is_timeout(&error) => {
            return Err(RunFailure {
                message: error.to_string(),
                timed_out: true,
            });
        }
        Err(error) => return Err(format!("could not run {program}: {error}").into()),
    };
    if output.status.success() {
        return Ok(());
    }
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    Err(text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("exited with {}", output.status))
        .into())
}

/// Characters that would need quoting for a shell or `cmd /C`.
fn cli_safe(url: &str) -> bool {
    !url.chars()
        .any(|c| c.is_whitespace() || "&|<>^\"'%`$;()".contains(c))
}

fn command_text(argv: &[String]) -> String {
    argv.join(" ")
}

impl AgentReport {
    fn new(agent: McpAgent, status: Status) -> Self {
        Self {
            agent: agent.id(),
            name: agent.name(),
            status,
            via: Vec::new(),
            backups: Vec::new(),
            notes: Vec::new(),
            sign_in: agent.sign_in_hint(),
            diff: None,
            snippet: None,
        }
    }
}

fn other_url_note(file: &Path, hint: &str) -> String {
    format!(
        "{}: `{SERVER_NAME}` points at another URL; left unchanged ({hint})",
        file.display()
    )
}

/// The same, for an entry on our URL that signs in its own way. Nothing of
/// the entry is repeated: not the header, not its value.
fn with_auth_note(file: &Path, hint: &str) -> String {
    format!(
        "{}: `{SERVER_NAME}` signs in with its own header or token; left unchanged ({hint})",
        file.display()
    )
}

/// The note for an entry `connect` keeps unless forced.
fn kept_note(state: EntryState, file: &Path, hint: &str) -> String {
    match state {
        EntryState::WithAuth => with_auth_note(file, hint),
        _ => other_url_note(file, hint),
    }
}

const FORCE_HINT: &str = "run again with --force to replace it";
/// For an entry with its own sign-in: say what forcing loses.
const FORCE_AUTH_HINT: &str =
    "run again with --force to replace it with the URL alone, which removes that sign-in";

fn force_hint(state: EntryState) -> &'static str {
    match state {
        EntryState::WithAuth => FORCE_AUTH_HINT,
        _ => FORCE_HINT,
    }
}

/// Connect or disconnect one agent. `run` executes the agent's own CLI.
pub fn apply(
    agent: McpAgent,
    action: Action,
    url: &str,
    env: &McpEnv,
    options: ApplyOptions,
    run: &mut Runner<'_>,
) -> AgentReport {
    if !agent.installed(env) {
        return AgentReport::new(agent, Status::NotInstalled);
    }
    let format = agent.format(url);
    let files = agent.config_files(env);
    if agent.manual() && action == Action::Connect {
        return manual_connect(agent, url, &format, &files);
    }
    let mut notes = Vec::new();
    let mut backups = Vec::new();

    if let (Some(cli), Some(file)) = (agent.cli(), files.first())
        && (env.on_path)(cli)
        && cli_safe(url)
    {
        let state = fs::read_to_string(file)
            .ok()
            .map(|text| entry_state(&format, &text, url));
        match cli_step(agent, action, url, file, state, options, run) {
            Ok(report) => return report,
            Err((failure, made)) => {
                notes.push(failure);
                backups.extend(made);
            }
        }
    }

    let mut report = edit_files(agent, action, url, &format, &files, options);
    notes.append(&mut report.notes);
    report.notes = notes;
    backups.append(&mut report.backups);
    report.backups = backups;
    report
}

/// [`apply`] for each of `agents`, in order.
pub fn apply_all(
    agents: &[McpAgent],
    action: Action,
    url: &str,
    env: &McpEnv,
    options: ApplyOptions,
    run: &mut Runner<'_>,
) -> Vec<AgentReport> {
    agents
        .iter()
        .map(|agent| apply(*agent, action, url, env, options, run))
        .collect()
}

/// The entry as the person would paste it into the agent's MCP file.
fn snippet(format: &Format) -> Option<String> {
    let Format::Json { parent, entry } = format else {
        return None;
    };
    let entry: serde_json::Map<String, Value> = entry
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect();
    serde_json::to_string_pretty(&json!({ *parent: { SERVER_NAME: entry } })).ok()
}

/// `connect` for an agent whose file Autter does not write: say whether the
/// person has already added the entry, and print it when they have not.
fn manual_connect(agent: McpAgent, url: &str, format: &Format, files: &[PathBuf]) -> AgentReport {
    let mut report = AgentReport::new(agent, Status::Manual);
    let mut found_ours = false;
    let mut found_other = false;
    for file in files {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        match entry_state(format, &text, url) {
            Ok(EntryState::Absent) => {}
            // Theirs to write, and it points at this server: however it
            // signs in, it is connected.
            Ok(EntryState::Same | EntryState::Different | EntryState::WithAuth) => {
                found_ours = true;
                report.via.push(file.display().to_string());
            }
            Ok(EntryState::OtherUrl) => {
                found_other = true;
                report
                    .notes
                    .push(other_url_note(file, "edit the file to change it"));
            }
            Err(error) => report
                .notes
                .push(format!("{}: {error}; left unchanged", file.display())),
        }
    }
    if found_other {
        report.status = Status::NeedsAttention;
    } else if found_ours {
        report.status = Status::AlreadyConnected;
        report.notes.push(agent.sign_in_hint().to_string());
    } else {
        report.notes.push(format!(
            "autter does not write {}'s MCP file: its format could not be confirmed",
            agent.name()
        ));
        if let Some(file) = files.first() {
            report
                .notes
                .push(format!("add this to {} yourself:", file.display()));
        }
        report.snippet = snippet(format);
    }
    report
}

/// The agent's own CLI does the change. `Err` (a note, and any backup made)
/// means "edit the file instead".
fn cli_step(
    agent: McpAgent,
    action: Action,
    url: &str,
    file: &Path,
    state: Option<Result<EntryState, String>>,
    options: ApplyOptions,
    run: &mut Runner<'_>,
) -> Result<AgentReport, (String, Vec<PathBuf>)> {
    let (Some(add), Some(remove)) = (agent.cli_add(url), agent.cli_remove()) else {
        return Err((format!("{} has no MCP command", agent.name()), Vec::new()));
    };
    // Unreadable or unparsable: let the CLI decide.
    let state = match state {
        None => EntryState::Absent,
        Some(Ok(state)) => state,
        Some(Err(_)) => EntryState::Different,
    };
    let commands: Vec<Vec<String>> = match (action, state) {
        (Action::Connect, EntryState::Same) => {
            let mut report = AgentReport::new(agent, Status::AlreadyConnected);
            report.via.push(file.display().to_string());
            report.notes.push(agent.sign_in_hint().to_string());
            return Ok(report);
        }
        (Action::Disconnect, EntryState::Absent) => {
            let mut report = AgentReport::new(agent, Status::NotConnected);
            report.via.push(file.display().to_string());
            return Ok(report);
        }
        (Action::Connect, kept) if kept.kept_unless_forced() && !options.force => {
            let mut report = AgentReport::new(agent, Status::NeedsAttention);
            report.notes.push(kept_note(kept, file, force_hint(kept)));
            return Ok(report);
        }
        (Action::Connect, EntryState::Absent) => vec![add],
        (Action::Connect, EntryState::Different | EntryState::WithAuth | EntryState::OtherUrl) => {
            vec![remove, add]
        }
        (Action::Disconnect, _) => vec![remove],
    };
    let (done, planned) = match action {
        Action::Connect => (Status::Connected, Status::WouldConnect),
        Action::Disconnect => (Status::Disconnected, Status::WouldDisconnect),
    };
    if options.dry_run {
        let mut report = AgentReport::new(agent, planned);
        report.via = commands
            .iter()
            .map(|argv| format!("would run: {}", command_text(argv)))
            .collect();
        return Ok(report);
    }
    let mut report = AgentReport::new(agent, done);
    match backup_file(file) {
        Ok(Some(backup)) => report.backups.push(backup),
        Ok(None) => {}
        Err(error) => {
            let mut failed = AgentReport::new(agent, Status::Failed);
            failed.notes.push(error.to_string());
            return Ok(failed);
        }
    }
    let last = commands.len() - 1;
    for (index, argv) in commands.iter().enumerate() {
        match run(argv) {
            Ok(()) => report.via.push(format!("ran: {}", command_text(argv))),
            // Stopped at its time limit: it was waiting for something, and
            // what it did until then is unknown. The file is not edited
            // behind its back; the agent is reported as failed.
            Err(failure) if failure.timed_out => {
                let mut failed = AgentReport::new(agent, Status::Failed);
                failed.via = std::mem::take(&mut report.via);
                failed.backups = std::mem::take(&mut report.backups);
                failed.notes.push(format!(
                    "`{}` {failure}; {} was not edited. Run that command yourself to see what it is waiting for, then run this one again.",
                    command_text(argv),
                    file.display()
                ));
                return Ok(failed);
            }
            // Removing an old entry before adding ours may fail harmlessly.
            Err(_) if index < last => {}
            Err(error) => {
                return Err((
                    format!(
                        "`{}` failed ({error}); edited {} instead",
                        command_text(argv),
                        file.display()
                    ),
                    std::mem::take(&mut report.backups),
                ));
            }
        }
    }
    if action == Action::Connect {
        report.notes.push(agent.sign_in_hint().to_string());
    }
    Ok(report)
}

/// Edit each of the agent's files directly.
fn edit_files(
    agent: McpAgent,
    action: Action,
    url: &str,
    format: &Format,
    files: &[PathBuf],
    options: ApplyOptions,
) -> AgentReport {
    let dry_run = options.dry_run;
    let mut report = AgentReport::new(agent, Status::NotConnected);
    let mut changed = false;
    let mut needs_attention = false;
    let mut diffs = Vec::new();
    for file in files {
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if action == Action::Disconnect {
                    continue;
                }
                String::new()
            }
            Err(error) => {
                report.status = Status::Failed;
                report.notes.push(format!("{}: {error}", file.display()));
                continue;
            }
        };
        if action == Action::Connect
            && !options.force
            && let Ok(kept) = entry_state(format, &text, url)
            && kept.kept_unless_forced()
        {
            needs_attention = true;
            report.notes.push(kept_note(kept, file, force_hint(kept)));
            continue;
        }
        let new_text = match edited(format, action, &text, url) {
            Ok(Some(new_text)) => new_text,
            Ok(None) => {
                report.via.push(file.display().to_string());
                continue;
            }
            Err(error) => {
                report.status = Status::Failed;
                report
                    .notes
                    .push(format!("{}: {error}; left unchanged", file.display()));
                continue;
            }
        };
        report.via.push(file.display().to_string());
        changed = true;
        if dry_run {
            diffs.push(generate_diff(file, &text, &new_text));
            continue;
        }
        let written = backup_file(file).and_then(|backup| {
            report.backups.extend(backup);
            write_atomic(file, new_text.as_bytes())
        });
        if let Err(error) = written {
            report.status = Status::Failed;
            report.notes.push(error.to_string());
        }
    }
    if report.status == Status::Failed {
        return report;
    }
    if !diffs.is_empty() {
        report.diff = Some(diffs.join("\n"));
    }
    if needs_attention {
        report.status = Status::NeedsAttention;
        return report;
    }
    report.status = match (action, changed, dry_run) {
        (Action::Connect, true, false) => Status::Connected,
        (Action::Connect, true, true) => Status::WouldConnect,
        (Action::Connect, false, _) => Status::AlreadyConnected,
        (Action::Disconnect, true, false) => Status::Disconnected,
        (Action::Disconnect, true, true) => Status::WouldDisconnect,
        (Action::Disconnect, false, _) => Status::NotConnected,
    };
    if action == Action::Connect && !dry_run {
        report.notes.push(agent.sign_in_hint().to_string());
    }
    report
}

/// How an agent's `autter` entry authenticates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAuth {
    /// Only the URL: the agent signs the person in with OAuth.
    Oauth,
    /// The entry signs in its own way: headers, a token variable, an `env`
    /// block.
    Token,
}

/// What `autter mcp status` says about one agent. Read from the agent's
/// files; nothing is run or written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentStatus {
    pub agent: &'static str,
    pub name: &'static str,
    pub installed: bool,
    /// An `autter` entry is in the agent's user-level MCP configuration.
    pub registered: bool,
    /// Every `autter` entry found points at this CLI's MCP URL.
    pub url_matches: bool,
    /// None when not registered.
    pub auth: Option<McpAuth>,
    /// `connect` prints the entry for this agent instead of writing it.
    pub manual: bool,
    /// How the person signs in to Autter from this agent.
    pub sign_in: &'static str,
    /// The files that hold an `autter` entry.
    pub files: Vec<PathBuf>,
    /// Files that could not be read or parsed, with why.
    pub problems: Vec<String>,
}

/// `(points at url, carries a token)` for the `autter` entry in `text`.
fn inspect_entry(format: &Format, text: &str, url: &str) -> Result<Option<(bool, bool)>, String> {
    match format {
        Format::Json { parent, .. } => Ok(json_entry(text, parent, SERVER_NAME)?.map(|entry| {
            (
                json_entry_url(&entry).is_some_and(|found| same_url(found, url)),
                json_entry_carries_auth(&entry),
            )
        })),
        Format::Toml => {
            let doc = parse_toml(text)?;
            let Some(entry) = doc
                .get("mcp_servers")
                .and_then(|item| item.as_table_like())
                .and_then(|servers| servers.get(SERVER_NAME))
                .and_then(|entry| entry.as_table_like())
            else {
                return Ok(None);
            };
            let matches = entry
                .get("url")
                .and_then(|u| u.as_str())
                .is_some_and(|found| same_url(found, url));
            let token = entry.iter().any(|(key, _)| auth_bearing_key(key));
            Ok(Some((matches, token)))
        }
    }
}

/// Whether `agent` is installed and has Autter's MCP server registered, from
/// its user-level files alone. Read-only: no agent CLI runs, nothing is
/// written, and no value from the entry (URL, header) is returned.
pub fn status(agent: McpAgent, url: &str, env: &McpEnv) -> AgentStatus {
    let mut status = AgentStatus {
        agent: agent.id(),
        name: agent.name(),
        installed: agent.installed(env),
        registered: false,
        url_matches: false,
        auth: None,
        manual: agent.manual(),
        sign_in: agent.sign_in_hint(),
        files: Vec::new(),
        problems: Vec::new(),
    };
    if !status.installed {
        return status;
    }
    let format = agent.format(url);
    let mut all_match = true;
    let mut token = false;
    for file in agent.config_files(env) {
        let text = match fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                status.problems.push(format!("{}: {error}", file.display()));
                continue;
            }
        };
        match inspect_entry(&format, &text, url) {
            Ok(Some((matches, has_token))) => {
                all_match &= matches;
                token |= has_token;
                status.files.push(file);
            }
            Ok(None) => {}
            Err(error) => status.problems.push(format!("{}: {error}", file.display())),
        }
    }
    status.registered = !status.files.is_empty();
    status.url_matches = status.registered && all_match;
    status.auth = status.registered.then_some(if token {
        McpAuth::Token
    } else {
        McpAuth::Oauth
    });
    status
}

/// [`status`] for each of `agents`, in order.
pub fn status_all(agents: &[McpAgent], url: &str, env: &McpEnv) -> Vec<AgentStatus> {
    agents
        .iter()
        .map(|agent| status(*agent, url, env))
        .collect()
}

/// When this CLI last wrote each agent's `autter` entry, by agent id, as Unix
/// seconds: `~/.autter/internal/mcp-registrations.json`. `setup status` reads
/// it to tell a sign-in that happened after the entry was written from an
/// older one. Holds no URL and no secret.
fn registrations_path() -> Option<PathBuf> {
    crate::config::internal_dir_path().map(|dir| dir.join("mcp-registrations.json"))
}

fn read_registrations() -> std::collections::BTreeMap<String, i64> {
    registrations_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Remember what `reports` changed: an agent just connected gets `now`, an
/// agent just disconnected is forgotten. Best-effort; a failure only means
/// `setup status` falls back to "used at all".
pub fn record_registrations(reports: &[AgentReport], now: i64) {
    let mut known = read_registrations();
    let before = known.clone();
    for report in reports {
        match report.status {
            Status::Connected => {
                known.insert(report.agent.to_string(), now);
            }
            Status::Disconnected => {
                known.remove(report.agent);
            }
            _ => {}
        }
    }
    if known == before {
        return;
    }
    let Some(path) = registrations_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(&known) {
        let _ = write_atomic(&path, text.as_bytes());
    }
}

/// When this CLI wrote `agent`'s entry, if it did.
pub fn registered_at(agent: McpAgent) -> Option<i64> {
    read_registrations().get(agent.id()).copied()
}

/// `<api base>/mcp`: the MCP server lives on the same host as the API the CLI calls.
pub fn mcp_url(api_base: &str) -> Result<String, AutterError> {
    let url = format!("{}/mcp", api_base.trim().trim_end_matches('/'));
    match url::Url::parse(&url) {
        Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => Ok(url),
        _ => Err(AutterError::Generic(format!(
            "The Autter API address ({api_base}) is not an http(s) URL; check `autter config api_base_url`."
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    const URL: &str = "https://api.autter.dev/mcp";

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

    fn connect(agent: McpAgent, env: &McpEnv) -> AgentReport {
        apply(
            agent,
            Action::Connect,
            URL,
            env,
            ApplyOptions::default(),
            &mut no_cli,
        )
    }

    fn disconnect(agent: McpAgent, env: &McpEnv) -> AgentReport {
        apply(
            agent,
            Action::Disconnect,
            URL,
            env,
            ApplyOptions::default(),
            &mut no_cli,
        )
    }

    fn read_json(path: &Path) -> Value {
        let text = fs::read_to_string(path).unwrap();
        parse_json(&text).unwrap().to_serde_value().unwrap()
    }

    fn backups_of(path: &Path) -> usize {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{name}.autter-backup-"))
            })
            .count()
    }

    #[test]
    fn agents_parse_by_their_common_names() {
        assert_eq!(McpAgent::parse("Claude-Code"), Some(McpAgent::ClaudeCode));
        assert_eq!(McpAgent::parse("code"), Some(McpAgent::VsCode));
        assert_eq!(McpAgent::parse("gemini-cli"), Some(McpAgent::Gemini));
        assert_eq!(McpAgent::parse("windsurf"), Some(McpAgent::Windsurf));
        assert_eq!(McpAgent::parse("copilot-cli"), Some(McpAgent::Copilot));
        assert_eq!(McpAgent::parse("jetbrains"), None);
        for agent in McpAgent::ALL {
            assert_eq!(McpAgent::parse(agent.id()), Some(agent));
        }
    }

    #[test]
    fn setup_ids_and_client_names() {
        assert_eq!(McpAgent::ClaudeCode.setup_id(), "claude-code");
        assert_eq!(McpAgent::Cursor.setup_id(), "cursor");
        for agent in McpAgent::ALL {
            assert_eq!(McpAgent::parse(agent.setup_id()), Some(agent));
            assert_eq!(McpAgent::parse(agent.id()), Some(agent));
        }
        let who = |client: &str| -> Vec<McpAgent> {
            McpAgent::ALL
                .into_iter()
                .filter(|agent| agent.matches_client_name(client))
                .collect()
        };
        assert_eq!(who("Claude Code"), vec![McpAgent::ClaudeCode]);
        assert_eq!(who("claude-code (ada-laptop)"), vec![McpAgent::ClaudeCode]);
        assert_eq!(who("CURSOR"), vec![McpAgent::Cursor]);
        assert_eq!(who("Visual Studio Code"), vec![McpAgent::VsCode]);
        assert_eq!(who("Codex"), vec![McpAgent::Codex]);
        assert_eq!(who("Gemini CLI"), vec![McpAgent::Gemini]);
        assert_eq!(who("Zed"), vec![McpAgent::Zed]);
        // Claude's desktop app and a stranger are nobody's.
        assert!(who("Claude").is_empty());
        assert!(who("Zedboard").is_empty());
        assert!(who("My Script").is_empty());
    }

    #[test]
    fn the_url_is_the_api_base_plus_mcp() {
        assert_eq!(
            mcp_url("https://api.autter.dev").unwrap(),
            "https://api.autter.dev/mcp"
        );
        assert_eq!(
            mcp_url("http://localhost:3000/").unwrap(),
            "http://localhost:3000/mcp"
        );
        assert!(mcp_url("not a url").is_err());
    }

    #[test]
    fn agents_that_are_not_installed_are_left_alone() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        for agent in McpAgent::ALL {
            let report = connect(agent, &env);
            assert_eq!(report.status, Status::NotInstalled, "{}", agent.name());
        }
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn claude_code_without_its_cli_gets_the_entry_in_claude_json() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home.path().join(".claude.json");
        fs::write(
            &file,
            "{\n  \"numStartups\": 12,\n  \"mcpServers\": {\n    \"other\": { \"type\": \"stdio\", \"command\": \"x\" }\n  },\n  \"projects\": {}\n}\n",
        )
        .unwrap();
        let report = connect(McpAgent::ClaudeCode, &env);
        assert_eq!(report.status, Status::Connected);
        assert_eq!(report.backups.len(), 1);
        let value = read_json(&file);
        assert_eq!(
            value["mcpServers"]["autter"],
            json!({ "type": "http", "url": URL })
        );
        assert_eq!(value["mcpServers"]["other"]["command"], "x");
        assert_eq!(value["numStartups"], 12);
        // Key order is kept: numStartups still comes first.
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("{\n  \"numStartups\": 12,"), "{text}");
        // Idempotent: a second run changes nothing and backs up nothing.
        let again = connect(McpAgent::ClaudeCode, &env);
        assert_eq!(again.status, Status::AlreadyConnected);
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        assert_eq!(backups_of(&file), 1);
        // Disconnect removes only autter.
        let report = disconnect(McpAgent::ClaudeCode, &env);
        assert_eq!(report.status, Status::Disconnected);
        let value = read_json(&file);
        assert!(value["mcpServers"].get("autter").is_none());
        assert_eq!(value["mcpServers"]["other"]["command"], "x");
        assert_eq!(
            disconnect(McpAgent::ClaudeCode, &env).status,
            Status::NotConnected
        );
    }

    #[test]
    fn claude_code_with_its_cli_runs_claude_mcp() {
        let home = TempDir::new().unwrap();
        let mut env = env(home.path());
        env.on_path = |name| name == "claude";
        let mut ran: Vec<String> = Vec::new();
        let mut runner = |argv: &[String]| -> Result<(), RunFailure> {
            ran.push(argv.join(" "));
            Ok(())
        };
        let report = apply(
            McpAgent::ClaudeCode,
            Action::Connect,
            URL,
            &env,
            ApplyOptions::default(),
            &mut runner,
        );
        assert_eq!(report.status, Status::Connected);
        assert_eq!(
            ran,
            vec![format!(
                "claude mcp add --transport http --scope user autter {URL}"
            )]
        );
        // An entry for another URL is left alone unless forced.
        fs::write(
            home.path().join(".claude.json"),
            r#"{"mcpServers":{"autter":{"type":"http","url":"https://old.example/mcp"}}}"#,
        )
        .unwrap();
        let report = apply(
            McpAgent::ClaudeCode,
            Action::Connect,
            URL,
            &env,
            ApplyOptions::default(),
            &mut no_cli,
        );
        assert_eq!(report.status, Status::NeedsAttention);
        assert!(report.notes[0].contains("--force"), "{:?}", report.notes);
        assert!(report.backups.is_empty());
        // Forced, it is removed first, then added again.
        ran.clear();
        let mut runner = |argv: &[String]| -> Result<(), RunFailure> {
            ran.push(argv.join(" "));
            Ok(())
        };
        let report = apply(
            McpAgent::ClaudeCode,
            Action::Connect,
            URL,
            &env,
            ApplyOptions {
                dry_run: false,
                force: true,
            },
            &mut runner,
        );
        assert_eq!(report.status, Status::Connected);
        assert_eq!(report.backups.len(), 1);
        assert_eq!(ran.len(), 2);
        assert_eq!(ran[0], "claude mcp remove autter --scope user");
        // Dry run only says what it would run.
        let report = apply(
            McpAgent::ClaudeCode,
            Action::Disconnect,
            URL,
            &env,
            ApplyOptions {
                dry_run: true,
                force: false,
            },
            &mut no_cli,
        );
        assert_eq!(report.status, Status::WouldDisconnect);
        assert_eq!(
            report.via,
            vec!["would run: claude mcp remove autter --scope user"]
        );
    }

    #[test]
    fn a_failing_agent_cli_falls_back_to_editing_the_file() {
        let home = TempDir::new().unwrap();
        let mut env = env(home.path());
        env.on_path = |name| name == "codex";
        fs::create_dir_all(home.path().join(".codex")).unwrap();
        let mut runner =
            |_: &[String]| -> Result<(), RunFailure> { Err("unexpected argument '--url'".into()) };
        let report = apply(
            McpAgent::Codex,
            Action::Connect,
            URL,
            &env,
            ApplyOptions::default(),
            &mut runner,
        );
        assert_eq!(report.status, Status::Connected);
        assert!(report.notes[0].contains("--url"), "{:?}", report.notes);
        let text = fs::read_to_string(home.path().join(".codex/config.toml")).unwrap();
        assert_eq!(
            toml_entry_state(&text, SERVER_NAME, URL).unwrap(),
            EntryState::Same
        );
    }

    #[test]
    fn codex_config_toml_keeps_comments_and_other_servers() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home.path().join(".codex").join("config.toml");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let original = "# my settings\nmodel = \"gpt-5\"\n\n[mcp_servers.docs]\ncommand = \"docs-mcp\" # local\n\n[mcp_servers.autter]\nurl = \"https://old.example/mcp\"\nbearer_token_env_var = \"X\"\n\n[profiles.fast]\nmodel = \"gpt-5-mini\"\n";
        fs::write(&file, original).unwrap();
        // Another URL: nothing changes until it is forced.
        let report = connect(McpAgent::Codex, &env);
        assert_eq!(report.status, Status::NeedsAttention);
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        assert_eq!(backups_of(&file), 0);
        let before = status(McpAgent::Codex, URL, &env);
        assert!(before.registered && !before.url_matches);
        assert_eq!(before.auth, Some(McpAuth::Token));
        let report = apply(
            McpAgent::Codex,
            Action::Connect,
            URL,
            &env,
            ApplyOptions {
                dry_run: false,
                force: true,
            },
            &mut no_cli,
        );
        assert_eq!(report.status, Status::Connected);
        assert_eq!(report.backups.len(), 1);
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            text.starts_with("# my settings\nmodel = \"gpt-5\"\n"),
            "{text}"
        );
        assert!(text.contains("command = \"docs-mcp\" # local"), "{text}");
        assert!(
            text.contains(&format!("[mcp_servers.autter]\nurl = \"{URL}\"\n")),
            "{text}"
        );
        assert!(!text.contains("bearer_token_env_var"), "{text}");
        assert!(text.contains("[profiles.fast]"), "{text}");
        assert_eq!(text.matches("[mcp_servers.autter]").count(), 1);
        assert_eq!(
            connect(McpAgent::Codex, &env).status,
            Status::AlreadyConnected
        );

        let report = disconnect(McpAgent::Codex, &env);
        assert_eq!(report.status, Status::Disconnected);
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("autter"), "{text}");
        assert!(text.contains("[mcp_servers.docs]"), "{text}");

        // A config without any servers gets the table.
        fs::write(&file, "model = \"gpt-5\"\n").unwrap();
        connect(McpAgent::Codex, &env);
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(
            toml_entry_state(&text, SERVER_NAME, URL).unwrap(),
            EntryState::Same
        );
        assert!(text.starts_with("model = \"gpt-5\"\n"), "{text}");
    }

    #[test]
    fn cursor_gets_a_url_entry_in_its_global_mcp_json() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        fs::create_dir_all(home.path().join(".cursor")).unwrap();
        let report = connect(McpAgent::Cursor, &env);
        assert_eq!(report.status, Status::Connected);
        // A new file: nothing to back up.
        assert!(report.backups.is_empty());
        let file = home.path().join(".cursor/mcp.json");
        assert_eq!(
            read_json(&file),
            json!({ "mcpServers": { "autter": { "url": URL } } })
        );
        assert_eq!(
            connect(McpAgent::Cursor, &env).status,
            Status::AlreadyConnected
        );
        assert_eq!(
            disconnect(McpAgent::Cursor, &env).status,
            Status::Disconnected
        );
        assert_eq!(read_json(&file), json!({ "mcpServers": {} }));
    }

    #[test]
    fn vscode_gets_a_servers_entry_in_each_profile_that_has_one() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let user = home.path().join("vscode-user");
        let profile = user.join("profiles").join("abc123");
        fs::create_dir_all(&profile).unwrap();
        // JSONC with a comment and a trailing comma, as VS Code allows.
        fs::write(
            profile.join("mcp.json"),
            "{\n\t// mine\n\t\"servers\": {\n\t\t\"gh\": { \"type\": \"http\", \"url\": \"https://gh.example/mcp\" },\n\t},\n}\n",
        )
        .unwrap();
        let report = connect(McpAgent::VsCode, &env);
        assert_eq!(report.status, Status::Connected, "{:?}", report.notes);
        assert_eq!(report.via.len(), 2);
        assert_eq!(
            read_json(&user.join("mcp.json"))["servers"]["autter"],
            json!({ "type": "http", "url": URL })
        );
        let text = fs::read_to_string(profile.join("mcp.json")).unwrap();
        assert!(text.contains("// mine"), "{text}");
        let value = read_json(&profile.join("mcp.json"));
        assert_eq!(value["servers"]["autter"]["url"], URL);
        assert_eq!(value["servers"]["gh"]["url"], "https://gh.example/mcp");
        // A profile without its own mcp.json is not given one.
        fs::create_dir_all(user.join("profiles").join("empty")).unwrap();
        assert_eq!(
            connect(McpAgent::VsCode, &env).status,
            Status::AlreadyConnected
        );
        assert!(!user.join("profiles/empty/mcp.json").exists());
    }

    #[test]
    fn gemini_gets_an_http_url_entry_next_to_its_hooks() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home.path().join(".gemini").join("settings.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            "{\n  \"hooks\": { \"BeforeTool\": [] },\n  \"theme\": \"Dracula\"\n}\n",
        )
        .unwrap();
        assert_eq!(connect(McpAgent::Gemini, &env).status, Status::Connected);
        let value = read_json(&file);
        assert_eq!(value["mcpServers"]["autter"], json!({ "httpUrl": URL }));
        assert_eq!(value["theme"], "Dracula");
        assert_eq!(value["hooks"], json!({ "BeforeTool": [] }));
    }

    #[test]
    fn opencode_gets_a_remote_entry_and_prefers_an_existing_jsonc() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let dir = home.path().join(".config").join("opencode");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("opencode.jsonc"),
            "{\n  // theme\n  \"$schema\": \"https://opencode.ai/config.json\"\n}\n",
        )
        .unwrap();
        assert_eq!(connect(McpAgent::OpenCode, &env).status, Status::Connected);
        assert!(!dir.join("opencode.json").exists());
        let value = read_json(&dir.join("opencode.jsonc"));
        assert_eq!(
            value["mcp"]["autter"],
            json!({ "type": "remote", "url": URL, "enabled": true })
        );
        assert_eq!(value["$schema"], "https://opencode.ai/config.json");
        assert!(
            fs::read_to_string(dir.join("opencode.jsonc"))
                .unwrap()
                .contains("// theme")
        );
    }

    #[test]
    fn dry_run_shows_the_change_and_writes_nothing() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home.path().join(".gemini").join("settings.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{}\n").unwrap();
        let report = apply(
            McpAgent::Gemini,
            Action::Connect,
            URL,
            &env,
            ApplyOptions {
                dry_run: true,
                force: false,
            },
            &mut no_cli,
        );
        assert_eq!(report.status, Status::WouldConnect);
        assert!(report.diff.as_deref().unwrap().contains("httpUrl"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "{}\n");
        assert_eq!(backups_of(&file), 0);
    }

    #[test]
    fn a_file_that_is_not_an_object_is_left_alone() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home.path().join(".cursor").join("mcp.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{ \"mcpServers\": [] }").unwrap();
        let report = connect(McpAgent::Cursor, &env);
        assert_eq!(report.status, Status::Failed);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ \"mcpServers\": [] }");
        fs::write(&file, "{ not json").unwrap();
        assert_eq!(connect(McpAgent::Cursor, &env).status, Status::Failed);
    }

    #[test]
    fn copilot_cli_gets_an_http_entry_with_every_tool() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home.path().join(".copilot").join("mcp-config.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let report = connect(McpAgent::Copilot, &env);
        assert_eq!(report.status, Status::Connected);
        assert_eq!(report.sign_in, McpAgent::Copilot.sign_in_hint());
        assert_eq!(
            read_json(&file),
            json!({ "mcpServers": { "autter": { "type": "http", "url": URL, "tools": ["*"] } } })
        );
        assert_eq!(
            connect(McpAgent::Copilot, &env).status,
            Status::AlreadyConnected
        );
        assert_eq!(
            disconnect(McpAgent::Copilot, &env).status,
            Status::Disconnected
        );
        assert_eq!(read_json(&file), json!({ "mcpServers": {} }));
    }

    #[test]
    fn zed_gets_a_context_server_in_its_settings() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home
            .path()
            .join(".config")
            .join("zed")
            .join("settings.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let original =
            "// Zed settings\n{\n  \"theme\": \"One Dark\", // mine\n  \"vim_mode\": true,\n}\n";
        fs::write(&file, original).unwrap();
        let report = connect(McpAgent::Zed, &env);
        assert_eq!(report.status, Status::Connected, "{:?}", report.notes);
        assert_eq!(report.backups.len(), 1);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("// Zed settings\n{\n  \"theme\": \"One Dark\", // mine\n"));
        let value = read_json(&file);
        assert_eq!(value["context_servers"]["autter"], json!({ "url": URL }));
        assert_eq!(value["vim_mode"], true);
        assert_eq!(
            connect(McpAgent::Zed, &env).status,
            Status::AlreadyConnected
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        assert_eq!(disconnect(McpAgent::Zed, &env).status, Status::Disconnected);
        assert!(read_json(&file)["context_servers"].get("autter").is_none());
    }

    #[test]
    fn windsurf_is_never_written_and_gets_the_entry_to_paste() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let dir = home.path().join(".codeium").join("windsurf");
        fs::create_dir_all(&dir).unwrap();
        let report = connect(McpAgent::Windsurf, &env);
        assert_eq!(report.status, Status::Manual);
        let snippet: Value = serde_json::from_str(report.snippet.as_deref().unwrap()).unwrap();
        assert_eq!(
            snippet,
            json!({ "mcpServers": { "autter": { "serverUrl": URL } } })
        );
        assert!(!dir.join("mcp_config.json").exists());
        assert!(!env.devin_dir.exists());
        // Added by hand, under either key, in either file: connected.
        fs::create_dir_all(&env.devin_dir).unwrap();
        let devin = env.devin_dir.join("mcp_config.json");
        let by_hand = format!(
            "{{ \"mcpServers\": {{ \"autter\": {{ \"url\": \"{URL}\", \"transport\": \"http\" }} }} }}"
        );
        fs::write(&devin, &by_hand).unwrap();
        let report = connect(McpAgent::Windsurf, &env);
        assert_eq!(report.status, Status::AlreadyConnected);
        assert!(report.snippet.is_none());
        assert_eq!(fs::read_to_string(&devin).unwrap(), by_hand);
        let found = status(McpAgent::Windsurf, URL, &env);
        assert!(found.manual && found.registered && found.url_matches);
        assert_eq!(found.files, vec![devin.clone()]);
        // Disconnect only removes the `autter` key, so it is safe here too.
        assert_eq!(
            disconnect(McpAgent::Windsurf, &env).status,
            Status::Disconnected
        );
        assert_eq!(read_json(&devin), json!({ "mcpServers": {} }));
    }

    #[test]
    fn an_entry_for_another_url_needs_attention_until_forced() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home.path().join(".cursor").join("mcp.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let original =
            "{ \"mcpServers\": { \"autter\": { \"url\": \"https://old.example/mcp\" } } }\n";
        fs::write(&file, original).unwrap();
        let report = connect(McpAgent::Cursor, &env);
        assert_eq!(report.status, Status::NeedsAttention);
        assert!(report.notes[0].contains("--force"), "{:?}", report.notes);
        // The other URL is never repeated.
        assert!(!format!("{report:?}").contains("old.example"));
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        assert_eq!(backups_of(&file), 0);
        let forced = ApplyOptions {
            dry_run: true,
            force: true,
        };
        let report = apply(
            McpAgent::Cursor,
            Action::Connect,
            URL,
            &env,
            forced,
            &mut no_cli,
        );
        assert_eq!(report.status, Status::WouldConnect);
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        let forced = ApplyOptions {
            dry_run: false,
            force: true,
        };
        let report = apply(
            McpAgent::Cursor,
            Action::Connect,
            URL,
            &env,
            forced,
            &mut no_cli,
        );
        assert_eq!(report.status, Status::Connected);
        assert_eq!(backups_of(&file), 1);
        assert_eq!(read_json(&file)["mcpServers"]["autter"]["url"], URL);
    }

    #[test]
    fn status_reads_each_agent_and_changes_nothing() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        // Nothing installed.
        for found in status_all(&McpAgent::ALL, URL, &env) {
            assert!(!found.installed && !found.registered, "{}", found.name);
            assert_eq!(found.auth, None);
        }
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);

        // Installed, not registered.
        let cursor = home.path().join(".cursor").join("mcp.json");
        fs::create_dir_all(cursor.parent().unwrap()).unwrap();
        let found = status(McpAgent::Cursor, URL, &env);
        assert!(found.installed && !found.registered && !found.url_matches);
        assert!(!cursor.exists());

        // Registered by `connect`: OAuth.
        connect(McpAgent::Cursor, &env);
        let found = status(McpAgent::Cursor, URL, &env);
        assert!(found.registered && found.url_matches);
        assert_eq!(found.auth, Some(McpAuth::Oauth));
        assert_eq!(found.files, vec![cursor.clone()]);
        assert_eq!(found.sign_in, McpAgent::Cursor.sign_in_hint());

        // A bearer header: token. The header's value is never reported.
        let with_token = format!(
            "{{ \"mcpServers\": {{ \"autter\": {{ \"url\": \"{URL}/\", \"headers\": {{ \"authorization\": \"Bearer secret-value\" }} }} }} }}"
        );
        fs::write(&cursor, &with_token).unwrap();
        let found = status(McpAgent::Cursor, URL, &env);
        assert!(found.registered && found.url_matches);
        assert_eq!(found.auth, Some(McpAuth::Token));
        assert!(!serde_json::to_string(&found).unwrap().contains("secret"));
        assert_eq!(fs::read_to_string(&cursor).unwrap(), with_token);

        // Another URL.
        fs::write(
            &cursor,
            "{ \"mcpServers\": { \"autter\": { \"url\": \"https://old.example/mcp\" } } }",
        )
        .unwrap();
        let found = status(McpAgent::Cursor, URL, &env);
        assert!(found.registered && !found.url_matches);
        assert!(
            !serde_json::to_string(&found)
                .unwrap()
                .contains("old.example")
        );

        // A file that does not parse is a problem, not a registration.
        fs::write(&cursor, "{ not json").unwrap();
        let found = status(McpAgent::Cursor, URL, &env);
        assert!(found.installed && !found.registered);
        assert_eq!(found.problems.len(), 1);
        assert_eq!(fs::read_to_string(&cursor).unwrap(), "{ not json");
    }

    /// Stands in for a personal access token in an entry somebody wrote.
    const SECRET: &str = "atr_pat_unit_test_value";

    fn forced() -> ApplyOptions {
        ApplyOptions {
            dry_run: false,
            force: true,
        }
    }

    #[test]
    fn field_names_that_say_how_an_entry_signs_in() {
        for key in [
            "headers",
            "Headers",
            "http_headers",
            "env_http_headers",
            "requestHeaders",
            "env",
            "ENV",
            "bearer_token_env_var",
            "Authorization",
            "auth",
            "oauth",
            "apiKey",
            "api_key",
            "api-key",
            "access_token",
            "clientSecret",
            "password",
            "credentials",
            "cookie",
        ] {
            assert!(auth_bearing_key(key), "{key}");
        }
        // Everything Autter writes for any agent, and a few neighbours.
        for key in [
            "type",
            "url",
            "httpUrl",
            "serverUrl",
            "tools",
            "enabled",
            "disabled",
            "timeout",
            "environment_id",
            "command",
            "args",
        ] {
            assert!(!auth_bearing_key(key), "{key}");
        }
    }

    #[test]
    fn a_json_entry_with_its_own_sign_in_needs_attention_until_forced() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home.path().join(".cursor").join("mcp.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        for entry in [
            format!(r#"{{ "url": "{URL}", "headers": {{ "Authorization": "Bearer {SECRET}" }} }}"#),
            // The same URL written with a trailing slash, and a token variable.
            format!(r#"{{ "url": "{URL}/", "env": {{ "AUTTER_TOKEN": "{SECRET}" }} }}"#),
            format!(r#"{{ "url": "{URL}", "requestHeaders": {{ "X-Api-Key": "{SECRET}" }} }}"#),
            format!(r#"{{ "url": "{URL}", "apiKey": "{SECRET}" }}"#),
        ] {
            let original = format!("{{ \"mcpServers\": {{ \"autter\": {entry} }} }}\n");
            fs::write(&file, &original).unwrap();
            let report = connect(McpAgent::Cursor, &env);
            assert_eq!(report.status, Status::NeedsAttention, "{entry}");
            assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
            assert!(
                report.notes[0].contains("signs in with its own header or token")
                    && report.notes[0].contains("--force"),
                "{:?}",
                report.notes
            );
            // Nothing of the entry is repeated, least of all the token.
            assert!(!format!("{report:?}").contains(SECRET), "{report:?}");
            assert!(!format!("{report:?}").contains("Authorization"));
            assert_eq!(fs::read_to_string(&file).unwrap(), original);
            assert_eq!(backups_of(&file), 0);
            let found = status(McpAgent::Cursor, URL, &env);
            assert!(found.registered && found.url_matches, "{entry}");
            assert_eq!(found.auth, Some(McpAuth::Token), "{entry}");
            assert!(!serde_json::to_string(&found).unwrap().contains(SECRET));
        }
        // Forced: the entry becomes the URL alone, and the file as it was is
        // kept as a backup.
        let report = apply(
            McpAgent::Cursor,
            Action::Connect,
            URL,
            &env,
            forced(),
            &mut no_cli,
        );
        assert_eq!(report.status, Status::Connected);
        assert_eq!(backups_of(&file), 1);
        assert!(
            fs::read_to_string(&report.backups[0])
                .unwrap()
                .contains(SECRET)
        );
        let entry = &read_json(&file)["mcpServers"]["autter"];
        assert_eq!(entry["url"], URL);
        assert!(!fs::read_to_string(&file).unwrap().contains(SECRET));
        // What `connect` wrote itself is never "its own sign-in".
        assert_eq!(
            connect(McpAgent::Cursor, &env).status,
            Status::AlreadyConnected
        );
        assert_eq!(backups_of(&file), 1);
    }

    #[test]
    fn what_connect_writes_is_already_connected_the_next_time() {
        for agent in McpAgent::ALL {
            if agent.manual() {
                continue;
            }
            let home = TempDir::new().unwrap();
            let env = env(home.path());
            for file in agent.config_files(&env) {
                fs::create_dir_all(file.parent().unwrap()).unwrap();
            }
            let first = connect(agent, &env);
            if first.status == Status::NotInstalled {
                continue;
            }
            assert_eq!(first.status, Status::Connected, "{}", agent.id());
            let again = connect(agent, &env);
            assert_eq!(again.status, Status::AlreadyConnected, "{}", agent.id());
            assert_eq!(status(agent, URL, &env).auth, Some(McpAuth::Oauth));
        }
    }

    #[test]
    fn a_jsonc_entry_with_its_own_sign_in_is_left_with_its_comments() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let user = home.path().join("vscode-user");
        fs::create_dir_all(&user).unwrap();
        let file = user.join("mcp.json");
        // Comments and trailing commas, as VS Code allows.
        let original = format!(
            "{{\n\t// set up by IT: do not edit\n\t\"servers\": {{\n\t\t\"autter\": {{\n\t\t\t\"type\": \"http\",\n\t\t\t\"url\": \"{URL}\",\n\t\t\t\"headers\": {{ \"Authorization\": \"Bearer {SECRET}\" }}, // rotated monthly\n\t\t}},\n\t}},\n}}\n"
        );
        fs::write(&file, &original).unwrap();
        let report = connect(McpAgent::VsCode, &env);
        assert_eq!(report.status, Status::NeedsAttention, "{:?}", report.notes);
        assert!(
            report.notes[0].contains("signs in with its own header or token"),
            "{:?}",
            report.notes
        );
        assert!(!format!("{report:?}").contains(SECRET));
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        assert_eq!(backups_of(&file), 0);
        assert_eq!(
            status(McpAgent::VsCode, URL, &env).auth,
            Some(McpAuth::Token)
        );

        let report = apply(
            McpAgent::VsCode,
            Action::Connect,
            URL,
            &env,
            forced(),
            &mut no_cli,
        );
        assert_eq!(report.status, Status::Connected, "{:?}", report.notes);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("// set up by IT: do not edit"), "{text}");
        assert!(!text.contains(SECRET), "{text}");
        assert_eq!(
            read_json(&file)["servers"]["autter"],
            json!({ "type": "http", "url": URL })
        );
    }

    #[test]
    fn a_toml_entry_with_its_own_sign_in_needs_attention_until_forced() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());
        let file = home.path().join(".codex").join("config.toml");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        for auth in [
            "bearer_token_env_var = \"AUTTER_TOKEN\"".to_string(),
            format!("http_headers = {{ Authorization = \"Bearer {SECRET}\" }}"),
            "env_http_headers = { Authorization = \"AUTTER_AUTH\" }".to_string(),
            format!("\n[mcp_servers.autter.http_headers]\nAuthorization = \"Bearer {SECRET}\""),
            format!("\n[mcp_servers.autter.env]\nAUTTER_TOKEN = \"{SECRET}\""),
        ] {
            let original = format!(
                "# my settings\nmodel = \"gpt-5\"\n\n[mcp_servers.autter]\nurl = \"{URL}\" # ours\n{auth}\n\n[profiles.fast]\nmodel = \"gpt-5-mini\"\n"
            );
            fs::write(&file, &original).unwrap();
            assert_eq!(
                toml_entry_state(&original, SERVER_NAME, URL).unwrap(),
                EntryState::WithAuth,
                "{auth}"
            );
            let report = connect(McpAgent::Codex, &env);
            assert_eq!(report.status, Status::NeedsAttention, "{auth}");
            assert!(
                report.notes[0].contains("signs in with its own header or token")
                    && report.notes[0].contains("--force"),
                "{:?}",
                report.notes
            );
            assert!(!format!("{report:?}").contains(SECRET), "{report:?}");
            assert_eq!(fs::read_to_string(&file).unwrap(), original);
            assert_eq!(backups_of(&file), 0);
            let found = status(McpAgent::Codex, URL, &env);
            assert!(found.registered && found.url_matches);
            assert_eq!(found.auth, Some(McpAuth::Token), "{auth}");
        }
        // Another field that is not a sign-in is still just rewritten.
        let plain = format!("[mcp_servers.autter]\nurl = \"{URL}\"\nstartup_timeout_sec = 20\n");
        assert_eq!(
            toml_entry_state(&plain, SERVER_NAME, URL).unwrap(),
            EntryState::Different
        );
        // Forced.
        let report = apply(
            McpAgent::Codex,
            Action::Connect,
            URL,
            &env,
            forced(),
            &mut no_cli,
        );
        assert_eq!(report.status, Status::Connected, "{:?}", report.notes);
        assert_eq!(report.backups.len(), 1);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# my settings\n"), "{text}");
        assert!(
            !text.contains(SECRET) && !text.contains("AUTTER_TOKEN"),
            "{text}"
        );
        assert_eq!(
            toml_entry_state(&text, SERVER_NAME, URL).unwrap(),
            EntryState::Same
        );
        assert_eq!(
            connect(McpAgent::Codex, &env).status,
            Status::AlreadyConnected
        );
    }

    #[test]
    fn an_agent_cli_is_not_run_over_an_entry_with_its_own_sign_in() {
        let home = TempDir::new().unwrap();
        let mut env = env(home.path());
        env.on_path = |name| name == "claude";
        let file = home.path().join(".claude.json");
        let original = format!(
            "{{\"mcpServers\":{{\"autter\":{{\"type\":\"http\",\"url\":\"{URL}\",\"headers\":{{\"Authorization\":\"Bearer {SECRET}\"}}}}}}}}"
        );
        fs::write(&file, &original).unwrap();
        // `no_cli` panics if anything is run.
        let report = connect(McpAgent::ClaudeCode, &env);
        assert_eq!(report.status, Status::NeedsAttention);
        assert!(
            report.notes[0].contains("signs in with its own header or token")
                && report.notes[0].contains("removes that sign-in"),
            "{:?}",
            report.notes
        );
        assert!(!format!("{report:?}").contains(SECRET));
        assert!(report.backups.is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), original);

        // Forced, the CLI removes it and adds ours.
        let mut ran: Vec<String> = Vec::new();
        let mut runner = |argv: &[String]| -> Result<(), RunFailure> {
            ran.push(argv.join(" "));
            Ok(())
        };
        let report = apply(
            McpAgent::ClaudeCode,
            Action::Connect,
            URL,
            &env,
            forced(),
            &mut runner,
        );
        assert_eq!(report.status, Status::Connected);
        assert_eq!(report.backups.len(), 1);
        assert_eq!(ran.len(), 2, "{ran:?}");
        assert_eq!(ran[0], "claude mcp remove autter --scope user");
    }

    #[test]
    fn a_file_that_does_not_parse_is_reported_by_position_only() {
        let home = TempDir::new().unwrap();
        let env = env(home.path());

        // JSON: the broken line is the one that holds the token.
        let cursor = home.path().join(".cursor").join("mcp.json");
        fs::create_dir_all(cursor.parent().unwrap()).unwrap();
        let broken = format!(
            "{{\n  \"mcpServers\": {{\n    \"gh\": {{ \"headers\": {{ \"Authorization\": \"Bearer {SECRET}\\q\" \"x\" }} }}\n  }}\n}}\n"
        );
        fs::write(&cursor, &broken).unwrap();
        let found = status(McpAgent::Cursor, URL, &env);
        assert_eq!(found.problems.len(), 1);
        assert!(
            found.problems[0].ends_with("is not valid JSON (line 3, column 44)")
                || found.problems[0].contains("is not valid JSON (line 3, column "),
            "{:?}",
            found.problems
        );
        assert!(!found.problems[0].contains(SECRET), "{:?}", found.problems);
        assert!(
            !found.problems[0].contains("Bearer"),
            "{:?}",
            found.problems
        );
        let report = connect(McpAgent::Cursor, &env);
        assert_eq!(report.status, Status::Failed);
        let said = format!("{report:?}");
        assert!(
            said.contains("is not valid JSON (line 3, column "),
            "{said}"
        );
        assert!(!said.contains(SECRET) && !said.contains("Bearer"), "{said}");
        assert_eq!(fs::read_to_string(&cursor).unwrap(), broken);

        // An escape that is not one: the parser's own message would quote it.
        assert_eq!(
            parse_json("{ \"a\": \"\\uZZ9Z secret\" }")
                .map(|_| ())
                .unwrap_err(),
            "is not valid JSON (line 1, column 9)"
        );

        // TOML: toml_edit's own message prints the whole line.
        let codex = home.path().join(".codex").join("config.toml");
        fs::create_dir_all(codex.parent().unwrap()).unwrap();
        let broken = format!(
            "model = \"gpt-5\"\n\n[mcp_servers.gh]\nhttp_headers = {{ Authorization = \"Bearer {SECRET}\" \n"
        );
        fs::write(&codex, &broken).unwrap();
        let found = status(McpAgent::Codex, URL, &env);
        assert_eq!(found.problems.len(), 1);
        assert!(
            found.problems[0].contains("is not valid TOML (line 4, column "),
            "{:?}",
            found.problems
        );
        assert!(!found.problems[0].contains(SECRET), "{:?}", found.problems);
        assert!(
            !found.problems[0].contains("http_headers"),
            "{:?}",
            found.problems
        );
        let report = connect(McpAgent::Codex, &env);
        assert_eq!(report.status, Status::Failed);
        let said = format!("{report:?}");
        assert!(
            said.contains("is not valid TOML (line 4, column "),
            "{said}"
        );
        assert!(
            !said.contains(SECRET) && !said.contains("http_headers"),
            "{said}"
        );
        assert_eq!(fs::read_to_string(&codex).unwrap(), broken);
    }

    #[test]
    fn positions_are_one_based_lines_and_columns_in_characters() {
        assert_eq!(line_and_column("abc", 0), (1, 1));
        assert_eq!(line_and_column("abc\ndef", 5), (2, 2));
        assert_eq!(line_and_column("a\r\nb = ", 7), (2, 5));
        // Past the end, and inside a character: never a panic.
        assert_eq!(line_and_column("é", 1), (1, 1));
        assert_eq!(line_and_column("é = ", 99), (1, 5));
    }

    /// A command that never finishes on its own, started through a shell the
    /// way an npm-installed CLI is on Windows.
    fn hanging_command() -> Vec<String> {
        let argv: &[&str] = if cfg!(windows) {
            &["ping", "-n", "60", "127.0.0.1"]
        } else {
            &["sh", "-c", "sleep 60; true"]
        };
        argv.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn an_agent_cli_that_never_finishes_is_stopped() {
        let started = std::time::Instant::now();
        let failure = run_command_within(&hanging_command(), Duration::from_secs(1)).unwrap_err();
        assert!(failure.timed_out, "{failure}");
        assert!(
            failure
                .message
                .contains("did not finish within 1 seconds and was stopped"),
            "{failure}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        // An ordinary failure is not a timeout.
        let missing = run_command_within(
            &["autter-test-no-such-program".to_string()],
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(!missing.timed_out, "{missing}");
    }

    #[test]
    fn a_timed_out_agent_cli_is_a_failed_step_and_the_file_is_not_edited() {
        let home = TempDir::new().unwrap();
        let mut env = env(home.path());
        env.on_path = |name| name == "codex";
        fs::create_dir_all(home.path().join(".codex")).unwrap();
        let mut runner = |_: &[String]| -> Result<(), RunFailure> {
            Err(RunFailure {
                message: "did not finish within 30 seconds and was stopped".to_string(),
                timed_out: true,
            })
        };
        let report = apply(
            McpAgent::Codex,
            Action::Connect,
            URL,
            &env,
            ApplyOptions::default(),
            &mut runner,
        );
        assert_eq!(report.status, Status::Failed);
        assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
        assert!(
            report.notes[0].starts_with("`codex mcp add ")
                && report.notes[0].contains("did not finish within 30 seconds and was stopped")
                && report.notes[0].contains("was not edited"),
            "{:?}",
            report.notes
        );
        // Unlike a CLI that fails, there is no fallback to editing the file.
        assert!(!home.path().join(".codex/config.toml").exists());
    }
}
