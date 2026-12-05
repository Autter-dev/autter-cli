//! Bridge AI prompt transcripts into the CAS (content-addressed storage) queue.
//!
//! Each AI checkpoint records the path to the agent's transcript file in its
//! `agent_metadata` (`"transcript_path"`). At post-commit time we read that
//! transcript, redact secrets, and enqueue it as a CAS object keyed by the hash
//! of its canonicalized content. The resulting `cas:<hash>` reference is written
//! onto the matching [`PromptRecord::messages_url`] / [`SessionRecord::messages_url`]
//! so the authorship note can point back at the full conversation that produced
//! each AI attribution.
//!
//! In connected mode the durable queue (`cas_sync_queue` in the internal DB)
//! is drained and uploaded by the daemon's telemetry flush loop. In local
//! mode transcripts go only to the local `cas_cache` and are never queued.
//!
//! This is best-effort: any failure for a single session is swallowed so that
//! note generation is never blocked by transcript handling.

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use crate::api::client::{ApiClient, ApiContext};
use crate::api::types::CasMessagesObject;
use crate::authorship::authorship_log::{PromptRecord, SessionRecord};
use crate::authorship::authorship_log_serialization::{generate_session_id, generate_short_hash};
use crate::authorship::internal_db::InternalDatabase;
use crate::authorship::transcript::Message;
use crate::authorship::working_log::{AgentId, Checkpoint};
use crate::config;
use crate::error::AutterError;

/// Schema tag stored in each CAS transcript object's metadata so consumers
/// (PR review, blame, etc.) can evolve the shape over time.
const TRANSCRIPT_SCHEMA: &str = "cas/transcript/1.0.0";

/// Where a bridged transcript goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptDestination {
    /// Durable `cas_sync_queue`, drained to the platform by the daemon
    /// (connected mode with `prompt_storage = "default"`).
    UploadQueue,
    /// Local `cas_cache` only; never queued for upload (local mode, or
    /// `prompt_storage = "local"` for this repository).
    LocalOnly,
}

/// For every AI prompt/session that has a captured transcript, store the
/// transcript as a CAS object and record the `cas:<hash>` on `messages_url`.
///
/// `checkpoints` is the working log for the commit being processed; it is the
/// only place the transcript file path is available (via `agent_metadata`).
/// `repo_url` is the commit's remote: it travels with each transcript so the
/// upload only goes to an org that connected that repo.
pub fn enqueue_prompt_transcripts(
    prompts: &mut BTreeMap<String, PromptRecord>,
    sessions: &mut BTreeMap<String, SessionRecord>,
    checkpoints: &[Checkpoint],
    destination: TranscriptDestination,
    repo_url: Option<&str>,
) {
    if prompts.is_empty() && sessions.is_empty() {
        return;
    }

    let transcript_paths = transcript_paths_from_checkpoints(checkpoints);
    if transcript_paths.is_empty() {
        return;
    }

    for (hash, record) in prompts.iter_mut() {
        if record.messages_url.is_some() {
            continue;
        }
        let Some(path) = transcript_paths.get(hash) else {
            continue;
        };
        if let Ok(Some(cas_hash)) =
            enqueue_transcript_file(path, &record.agent_id, destination, repo_url)
        {
            record.messages_url = Some(format!("cas:{cas_hash}"));
        }
    }

    for (session_key, record) in sessions.iter_mut() {
        if record.messages_url.is_some() {
            continue;
        }
        let Some(path) = transcript_paths.get(session_key) else {
            continue;
        };
        if let Ok(Some(cas_hash)) =
            enqueue_transcript_file(path, &record.agent_id, destination, repo_url)
        {
            record.messages_url = Some(format!("cas:{cas_hash}"));
        }
    }
}

/// Build a map of prompt/session hash -> transcript path from checkpoint metadata.
fn transcript_paths_from_checkpoints(checkpoints: &[Checkpoint]) -> HashMap<String, String> {
    let mut transcript_paths: HashMap<String, String> = HashMap::new();
    for cp in checkpoints {
        let (Some(agent_id), Some(meta)) = (&cp.agent_id, &cp.agent_metadata) else {
            continue;
        };
        if let Some(path) = meta
            .get("transcript_path")
            .or_else(|| meta.get("chat_session_path"))
            .or_else(|| meta.get("session_path"))
        {
            let short_hash = generate_short_hash(&agent_id.id, &agent_id.tool);
            let session_id = generate_session_id(&agent_id.id, &agent_id.tool);
            transcript_paths.insert(short_hash, path.clone());
            transcript_paths.insert(session_id, path.clone());
        }
    }
    transcript_paths
}

/// Read and normalize a single transcript file, then enqueue it as a CAS object.
/// Returns the canonical content hash on success, or `None` when there is
/// nothing worth storing (file gone, empty, or unparseable).
fn enqueue_transcript_file(
    path: &str,
    agent_id: &AgentId,
    destination: TranscriptDestination,
    repo_url: Option<&str>,
) -> Result<Option<String>, AutterError> {
    let Some(messages) = messages_from_transcript_file(path)? else {
        return Ok(None);
    };
    if messages.is_empty() {
        return Ok(None);
    }

    let cas_object = CasMessagesObject {
        messages: messages.clone(),
    };
    let mut payload = serde_json::to_value(&cas_object)
        .map_err(|e| AutterError::Generic(format!("Failed to serialize transcript: {e}")))?;

    // Redact secrets before the content ever leaves the local machine, matching
    // the redaction applied to streamed session events.
    payload = crate::daemon::transcript_redaction::redact_json_secrets(payload);

    let mut metadata: HashMap<String, String> = HashMap::new();
    metadata.insert("schema".to_string(), TRANSCRIPT_SCHEMA.to_string());
    metadata.insert("kind".to_string(), "transcript".to_string());
    metadata.insert("tool".to_string(), agent_id.tool.clone());
    metadata.insert("model".to_string(), agent_id.model.clone());
    metadata.insert("session_id".to_string(), agent_id.id.clone());
    if let Some(repo_url) = repo_url {
        metadata.insert("repo_url".to_string(), repo_url.to_string());
    }

    let db = InternalDatabase::global()?;
    let mut db_lock = db
        .lock()
        .map_err(|_| AutterError::Generic("CAS internal DB lock poisoned".to_string()))?;
    let cas_hash = match destination {
        TranscriptDestination::UploadQueue => {
            db_lock.enqueue_cas_object(&payload, Some(&metadata))?
        }
        TranscriptDestination::LocalOnly => {
            crate::authorship::internal_db::canonical_cas_hash(&payload)?.0
        }
    };

    // Cache locally so show-prompt/blame can resolve it (before the cloud
    // upload completes, or forever in local-only storage).
    if let Ok(messages_json) = serde_json::to_string(&messages) {
        let _ = db_lock.set_cas_cache(&cas_hash, &messages_json);
    }

    Ok(Some(cas_hash))
}

/// Read, normalize, and redact messages from a transcript file.
pub fn messages_from_transcript_file(path: &str) -> Result<Option<Vec<Message>>, AutterError> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        // Transcript file no longer present (e.g. cleaned up by the agent).
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }

    let events = parse_transcript_events(&raw);
    if events.is_empty() {
        return Ok(None);
    }

    let messages: Vec<Message> = events.iter().flat_map(messages_from_event).collect();
    if messages.is_empty() {
        return Ok(None);
    }

    let payload = serde_json::to_value(CasMessagesObject { messages })
        .map_err(|e| AutterError::Generic(format!("Failed to serialize transcript: {e}")))?;
    let redacted = crate::daemon::transcript_redaction::redact_json_secrets(payload);
    extract_messages_from_cas_value(&redacted).map(Some)
}

/// Return the earliest user message from a transcript file, after redaction.
pub fn first_user_prompt_from_transcript_file(path: &str) -> Result<Option<String>, AutterError> {
    let Some(messages) = messages_from_transcript_file(path)? else {
        return Ok(None);
    };
    Ok(messages.into_iter().find_map(|message| match message {
        Message::User { text, .. } => Some(text),
        _ => None,
    }))
}

/// Resolve transcript messages from a `cas:<hash>` URL using only what is
/// on this machine: the local cache, then the not-yet-uploaded sync queue.
/// Never contacts the platform, so it is safe for commands that must keep
/// prompt text local.
pub fn resolve_cas_messages_local(messages_url: &str) -> Result<Option<Vec<Message>>, AutterError> {
    let Some(hash) = messages_url.strip_prefix("cas:") else {
        return Ok(None);
    };
    if hash.is_empty() {
        return Ok(None);
    }

    if let Ok(db) = InternalDatabase::global()
        && let Ok(db_lock) = db.lock()
    {
        if let Some(cached) = db_lock.get_cas_cache(hash)?
            && let Ok(messages) = serde_json::from_str::<Vec<Message>>(&cached)
        {
            return Ok(Some(messages));
        }

        if let Some(queue_data) = db_lock.get_cas_queue_data(hash)?
            && let Ok(messages) = extract_messages_from_cas_payload(&queue_data)
        {
            return Ok(Some(messages));
        }
    }

    Ok(None)
}

/// Resolve transcript messages from a `cas:<hash>` URL.
///
/// Lookup order:
/// 1. Local SQLite cache (`cas_cache`)
/// 2. Local sync queue (`cas_sync_queue`, not yet uploaded)
/// 3. Cloud CAS API (when authenticated)
pub fn resolve_cas_messages(messages_url: &str) -> Result<Option<Vec<Message>>, AutterError> {
    let Some(hash) = messages_url.strip_prefix("cas:") else {
        return Ok(None);
    };
    if hash.is_empty() {
        return Ok(None);
    }

    if let Some(messages) = resolve_cas_messages_local(messages_url)? {
        return Ok(Some(messages));
    }

    match fetch_cas_messages_from_platform(hash)? {
        PlatformFetch::Found(messages) => Ok(Some(messages)),
        PlatformFetch::LocalMode | PlatformFetch::SignedOut | PlatformFetch::Missing => Ok(None),
    }
}

/// Outcome of asking the platform for a transcript.
enum PlatformFetch {
    Found(Vec<Message>),
    /// Local mode: the platform is never contacted.
    LocalMode,
    /// Connected mode, but no login or API key.
    SignedOut,
    /// The platform has no copy this user can read.
    Missing,
}

fn fetch_cas_messages_from_platform(hash: &str) -> Result<PlatformFetch, AutterError> {
    let cfg = config::Config::fresh();
    // Local mode does not contact the platform at all.
    if !cfg.platform_sync_enabled() {
        return Ok(PlatformFetch::LocalMode);
    }
    let dataplane_url = if cfg.notes_backend_kind().uses_http() {
        cfg.notes_backend_url().map(|s| s.to_string())
    } else {
        None
    };
    let client = ApiClient::new(ApiContext::new(dataplane_url));
    if !client.is_logged_in() && !client.has_api_key() {
        return Ok(PlatformFetch::SignedOut);
    }

    let response = client.read_ca_prompt_store(&[hash])?;
    for result in response.results {
        if result.status == "ok"
            && result.hash == hash
            && let Some(content) = result.content
            && let Ok(messages) = extract_messages_from_cas_value(&content)
        {
            if let Ok(db) = InternalDatabase::global()
                && let Ok(mut db_lock) = db.lock()
                && let Ok(messages_json) = serde_json::to_string(&messages)
            {
                let _ = db_lock.set_cas_cache(hash, &messages_json);
            }
            return Ok(PlatformFetch::Found(messages));
        }
    }

    Ok(PlatformFetch::Missing)
}

/// Where a prompt's transcript is, or why it cannot be shown.
#[derive(Debug)]
pub enum TranscriptLookup {
    /// Resolved from this machine or from Autter.
    Found(Vec<Message>),
    /// The note points at a transcript outside Autter.
    External(String),
    /// The note records no transcript for this prompt.
    NotRecorded,
    /// Not on this machine, and local mode never fetches from Autter.
    NotLocalLocalMode,
    /// Not on this machine; connected mode, but not signed in.
    NotLocalSignedOut,
    /// Not on this machine, and Autter returned no copy this user can read.
    NotOnPlatform,
    /// Not on this machine, and fetching from Autter failed.
    FetchFailed(String),
}

impl TranscriptLookup {
    /// Short machine-readable status for JSON output.
    pub fn status(&self) -> &'static str {
        match self {
            TranscriptLookup::Found(_) => "found",
            TranscriptLookup::External(_) => "external",
            TranscriptLookup::NotRecorded => "not_recorded",
            TranscriptLookup::NotLocalLocalMode => "not_on_this_machine",
            TranscriptLookup::NotLocalSignedOut => "not_on_this_machine_signed_out",
            TranscriptLookup::NotOnPlatform => "not_on_platform",
            TranscriptLookup::FetchFailed(_) => "fetch_failed",
        }
    }

    /// Plain explanation when there is no transcript to print.
    pub fn reason(&self) -> Option<String> {
        match self {
            TranscriptLookup::Found(_) => None,
            TranscriptLookup::External(url) => {
                Some(format!("The transcript is stored outside Autter: {url}"))
            }
            TranscriptLookup::NotRecorded => Some(
                "No transcript was saved for this prompt. The agent reported no transcript \
                 file, the file was gone when the commit was made, or prompt storage for \
                 this repository keeps transcripts out."
                    .to_string(),
            ),
            TranscriptLookup::NotLocalLocalMode => Some(
                "The transcript is not on this machine; it stays where the commit was made. \
                 Local mode never fetches transcripts from Autter."
                    .to_string(),
            ),
            TranscriptLookup::NotLocalSignedOut => Some(
                "The transcript is not on this machine. Run `autter login` to fetch it \
                 from Autter."
                    .to_string(),
            ),
            TranscriptLookup::NotOnPlatform => Some(
                "The transcript is not on this machine, and Autter has no copy you can read. \
                 It may still be uploading from the machine that made the commit, or that \
                 machine keeps prompts local."
                    .to_string(),
            ),
            TranscriptLookup::FetchFailed(e) => Some(format!(
                "The transcript is not on this machine, and fetching it from Autter failed: {e}"
            )),
        }
    }
}

/// Look up a prompt's transcript and say why when it cannot be shown.
/// Checks this machine first, then Autter in connected mode.
pub fn lookup_transcript(messages_url: Option<&str>) -> TranscriptLookup {
    let Some(url) = messages_url.filter(|u| !u.is_empty()) else {
        return TranscriptLookup::NotRecorded;
    };
    let Some(hash) = url.strip_prefix("cas:") else {
        return TranscriptLookup::External(url.to_string());
    };
    if hash.is_empty() {
        return TranscriptLookup::NotRecorded;
    }
    if let Ok(Some(messages)) = resolve_cas_messages_local(url) {
        return TranscriptLookup::Found(messages);
    }
    match fetch_cas_messages_from_platform(hash) {
        Ok(PlatformFetch::Found(messages)) => TranscriptLookup::Found(messages),
        Ok(PlatformFetch::LocalMode) => TranscriptLookup::NotLocalLocalMode,
        Ok(PlatformFetch::SignedOut) => TranscriptLookup::NotLocalSignedOut,
        Ok(PlatformFetch::Missing) => TranscriptLookup::NotOnPlatform,
        Err(e) => TranscriptLookup::FetchFailed(e.to_string()),
    }
}

fn extract_messages_from_cas_payload(payload: &str) -> Result<Vec<Message>, AutterError> {
    let value: Value = serde_json::from_str(payload)
        .map_err(|e| AutterError::Generic(format!("Failed to parse CAS payload: {e}")))?;
    extract_messages_from_cas_value(&value)
}

fn extract_messages_from_cas_value(value: &Value) -> Result<Vec<Message>, AutterError> {
    if let Ok(obj) = serde_json::from_value::<CasMessagesObject>(value.clone()) {
        return Ok(obj.messages);
    }
    if let Some(messages) = value.get("messages") {
        return serde_json::from_value(messages.clone())
            .map_err(|e| AutterError::Generic(format!("Failed to parse CAS messages: {e}")));
    }
    Err(AutterError::Generic(
        "CAS payload missing messages".to_string(),
    ))
}

/// Convert one raw transcript event into zero or more typed [`Message`]s.
fn messages_from_event(event: &Value) -> Vec<Message> {
    let (event, outer_timestamp) = normalize_transcript_event(event);
    let role = event_role(&event);
    let timestamp = event
        .get("timestamp")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or(outer_timestamp);

    // Codex tool calls: `function_call` (JSON `arguments`) and
    // `custom_tool_call` (freeform `input`, e.g. `apply_patch`). Both name the
    // call with `call_id`, which is the `tool_use_id` Codex's hooks send.
    // (`id` on these items is the response item's own id, not the call's.)
    let event_type = event.get("type").and_then(Value::as_str);
    if matches!(event_type, Some("function_call" | "custom_tool_call")) {
        let name = event
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let input = if event_type == Some("function_call") {
            event
                .get("arguments")
                .and_then(|v| {
                    if let Some(raw) = v.as_str() {
                        serde_json::from_str(raw).ok()
                    } else {
                        Some(v.clone())
                    }
                })
                .unwrap_or(Value::Null)
        } else {
            event.get("input").cloned().unwrap_or(Value::Null)
        };
        return vec![Message::ToolUse {
            name,
            input,
            id: non_empty_str(&event, "call_id"),
            timestamp,
        }];
    }

    // Content is nested under `message` (Claude) or at the top level (Gemini/Codex).
    let content = event
        .get("message")
        .and_then(|m| m.get("content"))
        .or_else(|| event.get("content"));

    match content {
        Some(Value::String(text)) => text_message(role, text.clone(), timestamp)
            .into_iter()
            .collect(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .flat_map(|block| block_to_messages(role, block, &timestamp))
            .collect(),
        _ => Vec::new(),
    }
}

/// Normalize agent-specific transcript envelopes into a common event shape.
fn normalize_transcript_event(event: &Value) -> (Value, Option<String>) {
    let outer_timestamp = event
        .get("timestamp")
        .and_then(Value::as_str)
        .map(str::to_string);

    if event.get("type").and_then(Value::as_str) == Some("response_item")
        && let Some(payload) = event.get("payload")
    {
        return (payload.clone(), outer_timestamp);
    }

    (event.clone(), None)
}

/// Map a single content block to messages, preserving thinking and tool calls.
fn block_to_messages(role: Role, block: &Value, timestamp: &Option<String>) -> Vec<Message> {
    // Bare string block (some formats use `["text", ...]`).
    if let Value::String(text) = block {
        return text_message(role, text.clone(), timestamp.clone())
            .into_iter()
            .collect();
    }

    match block.get("type").and_then(Value::as_str) {
        Some("tool_use") => {
            let name = block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let input = block.get("input").cloned().unwrap_or(Value::Null);
            // Claude's `toolu_…` id (Droid: `call_…`), the same id the
            // agent's PostToolUse hook sends as `tool_use_id`.
            vec![Message::ToolUse {
                name,
                input,
                id: non_empty_str(block, "id"),
                timestamp: timestamp.clone(),
            }]
        }
        Some("thinking") => {
            let text = block
                .get("thinking")
                .or_else(|| block.get("text"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if text.is_empty() {
                vec![]
            } else {
                vec![Message::Thinking {
                    text,
                    timestamp: timestamp.clone(),
                }]
            }
        }
        // "text" blocks and Gemini/Codex `{text}` / `{input_text}` / `{output_text}` blocks.
        _ => block
            .get("text")
            .or_else(|| block.get("input_text"))
            .or_else(|| block.get("output_text"))
            .and_then(Value::as_str)
            .and_then(|text| text_message(role, text.to_string(), timestamp.clone()))
            .into_iter()
            .collect(),
    }
}

/// Role of a transcript event, normalized to user vs assistant.
#[derive(Clone, Copy)]
enum Role {
    User,
    Assistant,
}

fn event_role(event: &Value) -> Role {
    // Most specific field first: a top-level `role` (Codex, Cursor), then
    // `message.role` (Claude Code, Droid, Pi: Droid and Pi write
    // `type:"message"`, which says nothing about who spoke), then `type`
    // (Claude Code's "user"/"assistant", Gemini). Roles other than
    // user/assistant (system, tool, ...) fall through to the next field.
    let known_role = |role: Option<&str>| match role {
        Some(r) if r.eq_ignore_ascii_case("user") => Some(Role::User),
        Some(r) if r.eq_ignore_ascii_case("assistant") => Some(Role::Assistant),
        _ => None,
    };
    known_role(event.get("role").and_then(Value::as_str))
        .or_else(|| {
            known_role(
                event
                    .get("message")
                    .and_then(|m| m.get("role"))
                    .and_then(Value::as_str),
            )
        })
        .unwrap_or_else(|| {
            let raw = event.get("type").and_then(Value::as_str).unwrap_or("");
            if raw.eq_ignore_ascii_case("user") {
                Role::User
            } else {
                Role::Assistant
            }
        })
}

/// A string field as written (ids must match the hook's byte for byte), or
/// `None` when it is missing, not a string, or blank.
fn non_empty_str(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
}

/// Build a user/assistant text message, dropping empty text.
fn text_message(role: Role, text: String, timestamp: Option<String>) -> Option<Message> {
    if text.trim().is_empty() {
        return None;
    }
    Some(match role {
        Role::User => Message::User { text, timestamp },
        Role::Assistant => Message::Assistant { text, timestamp },
    })
}

/// Transcripts come in two shapes: a single JSON document (array or object),
/// or JSONL with one JSON value per line. Normalize both into a flat list of
/// event values, skipping any unparseable lines.
fn parse_transcript_events(raw: &str) -> Vec<serde_json::Value> {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::Array(arr)) => arr,
        Ok(other) => vec![other],
        Err(_) => raw
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_message_roles_come_from_message_role() {
        let user = serde_json::json!({"type":"message","id":"11111111","parentId":null,
            "timestamp":"2026-03-31T10:00:01.000Z",
            "message":{"role":"user","content":"Please update src/main.rs"}});
        assert_eq!(
            messages_from_event(&user),
            vec![Message::User {
                text: "Please update src/main.rs".to_string(),
                timestamp: Some("2026-03-31T10:00:01.000Z".to_string()),
            }]
        );
        let assistant = serde_json::json!({"type":"message","id":"22222222",
            "timestamp":"2026-03-31T10:00:02.000Z",
            "message":{"role":"assistant","provider":"anthropic","model":"claude-sonnet-4-5",
                "content":[{"type":"text","text":"I will update the file now."}]}});
        let msgs = messages_from_event(&assistant);
        assert!(
            matches!(&msgs[..], [Message::Assistant { text, .. }] if text == "I will update the file now.")
        );
    }

    #[test]
    fn droid_message_roles_come_from_message_role() {
        let user = serde_json::json!({"type":"message","id":"2e651873",
            "timestamp":"2026-01-28T16:57:01.391Z",
            "message":{"role":"user","content":[{"type":"text","text":"Update the comment"}]}});
        let msgs = messages_from_event(&user);
        assert!(matches!(&msgs[..], [Message::User { text, .. }] if text == "Update the comment"));
        let assistant = serde_json::json!({"type":"message","id":"3931b94d",
            "timestamp":"2026-01-28T16:57:15.899Z",
            "message":{"role":"assistant","content":[{"type":"text","text":"Done."}]}});
        let msgs = messages_from_event(&assistant);
        assert!(matches!(&msgs[..], [Message::Assistant { text, .. }] if text == "Done."));
    }

    #[test]
    fn claude_code_roles_come_from_type_and_message_role() {
        let event = serde_json::json!({"type":"user","message":{"role":"user","content":"hi"}});
        assert!(matches!(
            &messages_from_event(&event)[..],
            [Message::User { .. }]
        ));
        let event = serde_json::json!({"type":"assistant","message":{"role":"assistant","content":"hello"}});
        assert!(matches!(
            &messages_from_event(&event)[..],
            [Message::Assistant { .. }]
        ));
    }

    #[test]
    fn codex_roles_come_from_role_field() {
        let event = serde_json::json!({"type":"message","role":"user",
            "content":[{"type":"input_text","text":"fix it"}]});
        assert!(
            matches!(&messages_from_event(&event)[..], [Message::User { text, .. }] if text == "fix it")
        );
        let event = serde_json::json!({"type":"message","role":"assistant",
            "content":[{"type":"output_text","text":"fixed"}]});
        assert!(
            matches!(&messages_from_event(&event)[..], [Message::Assistant { text, .. }] if text == "fixed")
        );
    }

    #[test]
    fn parses_jsonl_transcript() {
        let raw = "{\"role\":\"user\"}\n{\"role\":\"assistant\"}\n";
        let events = parse_transcript_events(raw);
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn parses_single_json_array_transcript() {
        let raw = "[{\"role\":\"user\"},{\"role\":\"assistant\"}]";
        let events = parse_transcript_events(raw);
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn parses_single_json_object_transcript() {
        let raw = "{\"messages\":[]}";
        let events = parse_transcript_events(raw);
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn skips_unparseable_jsonl_lines() {
        let raw = "{\"ok\":1}\nnot json\n{\"ok\":2}";
        let events = parse_transcript_events(raw);
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn claude_user_string_content_maps_to_user_message() {
        let event = serde_json::json!({
            "type": "user",
            "message": { "content": "Write a hello world function" },
            "timestamp": "2025-01-01T12:00:00Z"
        });
        let msgs = messages_from_event(&event);
        assert_eq!(
            msgs,
            vec![Message::User {
                text: "Write a hello world function".to_string(),
                timestamp: Some("2025-01-01T12:00:00Z".to_string()),
            }]
        );
    }

    #[test]
    fn claude_assistant_blocks_map_text_and_tool_use() {
        let event = serde_json::json!({
            "type": "assistant",
            "message": { "content": [
                { "type": "text", "text": "I'll create it." },
                { "type": "tool_use", "id": "toolu_017eJUTKxEGKFWWtVD54v9vx", "name": "Write", "input": { "file_path": "hello.py" } }
            ], "model": "claude-sonnet-4" },
            "timestamp": "2025-01-01T12:00:02Z"
        });
        let msgs = messages_from_event(&event);
        assert_eq!(msgs.len(), 2);
        assert!(matches!(&msgs[0], Message::Assistant { text, .. } if text == "I'll create it."));
        assert_eq!(
            msgs[1],
            Message::ToolUse {
                name: "Write".to_string(),
                input: serde_json::json!({ "file_path": "hello.py" }),
                id: Some("toolu_017eJUTKxEGKFWWtVD54v9vx".to_string()),
                timestamp: Some("2025-01-01T12:00:02Z".to_string()),
            }
        );
    }

    #[test]
    fn droid_tool_use_block_keeps_call_id() {
        let event = serde_json::json!({
            "type": "message",
            "id": "3931b94d-4807-4231-a40c-854b90f1ba03",
            "timestamp": "2026-01-28T16:57:15.899Z",
            "message": { "role": "assistant", "content": [
                { "type": "tool_use", "id": "call_4LkL0djh4nDHl8xGUQeH4Kvh", "name": "Read",
                  "input": { "file_path": "/p/index.ts" } }
            ] }
        });
        let msgs = messages_from_event(&event);
        assert!(matches!(
            &msgs[0],
            Message::ToolUse { name, id, .. }
                if name == "Read" && id.as_deref() == Some("call_4LkL0djh4nDHl8xGUQeH4Kvh")
        ));
    }

    #[test]
    fn cursor_tool_use_block_without_id_has_none() {
        // Cursor's agent transcripts carry no tool-call id.
        let event = serde_json::json!({
            "role": "assistant",
            "message": { "content": [
                { "type": "tool_use", "name": "Read", "input": { "path": "/p/a.txt" } }
            ] }
        });
        let msgs = messages_from_event(&event);
        assert!(matches!(&msgs[0], Message::ToolUse { id: None, .. }));
    }

    #[test]
    fn blank_tool_use_id_is_dropped() {
        let event = serde_json::json!({
            "type": "assistant",
            "message": { "content": [
                { "type": "tool_use", "id": "  ", "name": "Write", "input": {} }
            ] }
        });
        let msgs = messages_from_event(&event);
        assert!(matches!(&msgs[0], Message::ToolUse { id: None, .. }));
    }

    #[test]
    fn gemini_top_level_content_array_maps() {
        let event = serde_json::json!({
            "type": "user",
            "content": [{ "text": "Hello" }]
        });
        let msgs = messages_from_event(&event);
        assert_eq!(
            msgs,
            vec![Message::User {
                text: "Hello".to_string(),
                timestamp: None,
            }]
        );
    }

    #[test]
    fn gemini_assistant_role_maps_to_assistant() {
        let event = serde_json::json!({
            "type": "gemini",
            "content": "Hi there",
            "model": "gemini-3-flash-preview"
        });
        let msgs = messages_from_event(&event);
        assert!(matches!(&msgs[0], Message::Assistant { text, .. } if text == "Hi there"));
    }

    #[test]
    fn thinking_block_maps_to_thinking_message() {
        let event = serde_json::json!({
            "type": "assistant",
            "message": { "content": [{ "type": "thinking", "thinking": "Let me reason." }] }
        });
        let msgs = messages_from_event(&event);
        assert!(matches!(&msgs[0], Message::Thinking { text, .. } if text == "Let me reason."));
    }

    #[test]
    fn codex_response_item_user_message_maps() {
        let event = serde_json::json!({
            "timestamp": "2026-02-11T05:53:33.360Z",
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "Refactor src/main.rs" }]
            }
        });
        let msgs = messages_from_event(&event);
        assert_eq!(
            msgs,
            vec![Message::User {
                text: "Refactor src/main.rs".to_string(),
                timestamp: Some("2026-02-11T05:53:33.360Z".to_string()),
            }]
        );
    }

    #[test]
    fn codex_response_item_function_call_maps_to_tool_use() {
        let event = serde_json::json!({
            "timestamp": "2026-02-11T05:53:33.420Z",
            "type": "response_item",
            "payload": {
                "type": "function_call",
                "name": "apply_patch",
                "arguments": "{\"patch\":\"*** Begin Patch\"}",
                "call_id": "call_abc123"
            }
        });
        let msgs = messages_from_event(&event);
        assert_eq!(
            msgs,
            vec![Message::ToolUse {
                name: "apply_patch".to_string(),
                input: serde_json::json!({ "patch": "*** Begin Patch" }),
                id: Some("call_abc123".to_string()),
                timestamp: Some("2026-02-11T05:53:33.420Z".to_string()),
            }]
        );
    }

    #[test]
    fn codex_function_call_uses_call_id_not_item_id() {
        let event = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "function_call",
                "id": "fc_68a1b2c3",
                "name": "shell",
                "arguments": "{\"command\":[\"ls\"]}",
                "call_id": "call_def456"
            }
        });
        let msgs = messages_from_event(&event);
        assert!(matches!(
            &msgs[0],
            Message::ToolUse { id, .. } if id.as_deref() == Some("call_def456")
        ));
    }

    #[test]
    fn codex_custom_tool_call_maps_to_tool_use_with_call_id() {
        let event = serde_json::json!({
            "timestamp": "2026-02-11T05:53:34.000Z",
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call",
                "status": "completed",
                "call_id": "call_patch789",
                "name": "apply_patch",
                "input": "*** Begin Patch\n*** Update File: src/main.rs\n*** End Patch"
            }
        });
        let msgs = messages_from_event(&event);
        assert_eq!(
            msgs,
            vec![Message::ToolUse {
                name: "apply_patch".to_string(),
                input: Value::String(
                    "*** Begin Patch\n*** Update File: src/main.rs\n*** End Patch".to_string()
                ),
                id: Some("call_patch789".to_string()),
                timestamp: Some("2026-02-11T05:53:34.000Z".to_string()),
            }]
        );
    }

    #[test]
    fn transcript_file_keeps_tool_use_ids_through_redaction() {
        // The path both the upload queue and the local cache take: parse,
        // serialize, redact, parse again. `id` is on the redaction denylist,
        // so even a secret-looking id must come out unchanged.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let secret_looking_id = "toolu_sk_test_4eC39HqLyjWDarjtT1zdp7dc";
        let lines = [
            serde_json::json!({
                "type": "user",
                "message": { "content": "Write hello.py" },
                "timestamp": "2025-01-01T12:00:00Z"
            }),
            serde_json::json!({
                "type": "assistant",
                "message": { "content": [
                    { "type": "tool_use", "id": secret_looking_id, "name": "Write",
                      "input": { "file_path": "hello.py" } }
                ] },
                "timestamp": "2025-01-01T12:00:02Z"
            }),
            serde_json::json!({
                "timestamp": "2026-02-11T05:53:33.420Z",
                "type": "response_item",
                "payload": { "type": "function_call", "name": "shell",
                             "arguments": "{}", "call_id": "call_abc123" }
            }),
        ];
        let raw: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        std::fs::write(&path, raw.join("\n")).unwrap();

        let messages = messages_from_transcript_file(path.to_str().unwrap())
            .unwrap()
            .unwrap();
        let ids: Vec<Option<&str>> = messages
            .iter()
            .filter_map(|m| match m {
                Message::ToolUse { id, .. } => Some(id.as_deref()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec![Some(secret_looking_id), Some("call_abc123")]);

        // The CAS object the daemon uploads as-is carries `id`.
        let payload = serde_json::to_value(CasMessagesObject { messages }).unwrap();
        assert_eq!(payload["messages"][1]["id"], secret_looking_id);
        assert_eq!(payload["messages"][2]["id"], "call_abc123");
    }

    #[test]
    fn codex_response_item_assistant_message_maps() {
        let event = serde_json::json!({
            "timestamp": "2026-02-11T05:53:33.520Z",
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "Done." }]
            }
        });
        let msgs = messages_from_event(&event);
        assert!(matches!(&msgs[0], Message::Assistant { text, .. } if text == "Done."));
    }

    #[test]
    fn event_without_content_yields_nothing() {
        let event = serde_json::json!({ "type": "system", "uuid": "x" });
        assert!(messages_from_event(&event).is_empty());
    }
}
