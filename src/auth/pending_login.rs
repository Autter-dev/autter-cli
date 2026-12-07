//! A device sign-in that was started and not yet approved.
//!
//! `autter setup begin` (and `autter login --json`) ask the server for a
//! device code, print the approval link and exit. The record kept here lets a
//! later `autter setup wait` poll for the same request, so the person can
//! approve whenever they get to it and no second request is made.
//!
//! The device code is a secret until the request is approved or expires: the
//! file is created like the credentials file (0600, or an owner-only ACL on
//! Windows) and no command prints it.

use crate::auth::credential_backend::{CredentialBackend, FileBackend};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

/// The purpose of a request made by plain `autter login --json`.
pub const PURPOSE_LOGIN: &str = "login";
/// The purpose of a request made by `autter setup begin`.
pub const PURPOSE_AGENT_SETUP: &str = "agent_setup";

fn default_purpose() -> String {
    PURPOSE_LOGIN.to_string()
}

/// One pending device request.
/// NOTE: Debug intentionally redacts the device code.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingLogin {
    /// What the CLI polls the token endpoint with. Never printed.
    pub device_code: String,
    /// The short code the approval page shows.
    pub user_code: String,
    /// The approval link, already checked to be on the web app's host.
    pub verification_uri_complete: String,
    /// Unix timestamp after which the server no longer accepts the code.
    pub expires_at: i64,
    /// Seconds the server asked for between polls.
    pub interval: u32,
    /// The API base the request was made against. The device code is only
    /// ever sent back there.
    pub api_base: String,
    /// `login` or `agent_setup`, as sent with the request.
    #[serde(default = "default_purpose")]
    pub purpose: String,
}

impl fmt::Debug for PendingLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingLogin")
            .field("device_code", &"[REDACTED]")
            .field("user_code", &self.user_code)
            .field("verification_uri_complete", &self.verification_uri_complete)
            .field("expires_at", &self.expires_at)
            .field("interval", &self.interval)
            .field("api_base", &self.api_base)
            .field("purpose", &self.purpose)
            .finish()
    }
}

impl PendingLogin {
    /// Seconds until the server stops accepting the code (0 once expired).
    pub fn seconds_left(&self, now: i64) -> i64 {
        (self.expires_at - now).max(0)
    }

    pub fn is_expired(&self, now: i64) -> bool {
        self.expires_at <= now
    }

    /// Whether the request was made against `api_base`.
    pub fn is_for_api(&self, api_base: &str) -> bool {
        normalize_api_base(&self.api_base) == normalize_api_base(api_base)
    }
}

/// An API base without its trailing slash, for comparison.
pub fn normalize_api_base(api_base: &str) -> &str {
    api_base.trim().trim_end_matches('/')
}

/// Where the pending request is kept.
pub struct PendingLoginStore {
    backend: FileBackend,
}

impl PendingLoginStore {
    pub fn new() -> Self {
        Self::at(Self::default_path())
    }

    pub fn at(path: PathBuf) -> Self {
        Self {
            backend: FileBackend::new(path),
        }
    }

    fn default_path() -> PathBuf {
        // Integration tests pin the file, since dirs::home_dir ignores HOME
        // and USERPROFILE on Windows.
        #[cfg(all(not(test), feature = "test-support"))]
        if let Some(path) = std::env::var_os("AUTTER_TEST_PENDING_LOGIN_PATH") {
            return PathBuf::from(path);
        }

        #[cfg(test)]
        {
            let thread_id = format!("{:?}", std::thread::current().id());
            let thread_num: String = thread_id.chars().filter(|c| c.is_ascii_digit()).collect();
            std::env::temp_dir().join("autter-test").join(format!(
                "pending-login-{}-{}.json",
                std::process::id(),
                thread_num
            ))
        }

        #[cfg(not(test))]
        {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".autter")
                .join("internal")
                .join("pending-login.json")
        }
    }

    /// The stored request. A file that cannot be parsed is removed and reads
    /// as no request: it can never be polled with.
    pub fn load(&self) -> Result<Option<PendingLogin>, String> {
        let Some(json) = self.backend.load()? else {
            return Ok(None);
        };
        match serde_json::from_str::<PendingLogin>(&json) {
            Ok(record) if !record.device_code.is_empty() => Ok(Some(record)),
            _ => {
                let _ = self.backend.clear();
                Ok(None)
            }
        }
    }

    /// Replace the stored request.
    pub fn save(&self, record: &PendingLogin) -> Result<(), String> {
        let json = serde_json::to_string(record)
            .map_err(|e| format!("Failed to serialize the pending sign-in: {}", e))?;
        // Remove first: Windows refuses to overwrite the hidden file the
        // previous save left behind.
        self.backend.clear()?;
        self.backend.store(&json)
    }

    pub fn clear(&self) -> Result<(), String> {
        self.backend.clear()
    }
}

impl Default for PendingLoginStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `id` is an agent id as `setup begin --agent` takes it: lowercase
/// letters, digits and `-`, at most 32 characters.
pub fn is_agent_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The agent id last given to `setup begin --agent`
/// (`~/.autter/internal/setup-agent`). The commands in `next.run` are
/// constants and cannot carry `--agent`, so a `setup begin` run from one of
/// them reads the id here. Not a secret; kept like the pending request so
/// everything under `internal/` has the same permissions.
pub struct SetupAgentStore {
    backend: Option<FileBackend>,
}

impl SetupAgentStore {
    pub fn new() -> Self {
        Self {
            backend: crate::config::internal_dir_path()
                .map(|dir| FileBackend::new(dir.join("setup-agent"))),
        }
    }

    pub fn at(path: PathBuf) -> Self {
        Self {
            backend: Some(FileBackend::new(path)),
        }
    }

    /// The stored id. Anything that is not an agent id reads as none.
    pub fn load(&self) -> Option<String> {
        let text = self.backend.as_ref()?.load().ok()??;
        let id = text.trim();
        is_agent_id(id).then(|| id.to_string())
    }

    /// Remember `id`. Best-effort: a failure only means the next `setup
    /// begin` without `--agent` reports `other`.
    pub fn save(&self, id: &str) {
        let Some(backend) = &self.backend else {
            return;
        };
        if !is_agent_id(id) || self.load().as_deref() == Some(id) {
            return;
        }
        // Remove first, as for the pending request.
        if backend.clear().is_ok() {
            let _ = backend.store(id);
        }
    }
}

impl Default for SetupAgentStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> PendingLogin {
        PendingLogin {
            device_code: "device-secret".into(),
            user_code: "WXYZ-2345".into(),
            verification_uri_complete: "https://app.autter.dev/cli/authorize?code=WXYZ-2345".into(),
            expires_at: 2_000,
            interval: 5,
            api_base: "https://api.autter.dev".into(),
            purpose: PURPOSE_AGENT_SETUP.into(),
        }
    }

    fn store(name: &str) -> (tempfile::TempDir, PendingLoginStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = PendingLoginStore::at(dir.path().join("internal").join(name));
        (dir, store)
    }

    #[test]
    fn a_saved_request_reads_back_and_can_be_replaced_and_cleared() {
        let (_dir, store) = store("pending-login.json");
        assert_eq!(store.load().unwrap(), None);

        store.save(&record()).unwrap();
        assert_eq!(store.load().unwrap(), Some(record()));

        let second = PendingLogin {
            device_code: "another-secret".into(),
            ..record()
        };
        store.save(&second).unwrap();
        assert_eq!(store.load().unwrap(), Some(second));

        store.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
        store.clear().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, store) = store("pending-login.json");
        store.save(&record()).unwrap();
        let mode = std::fs::metadata(dir.path().join("internal/pending-login.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_file_that_does_not_parse_is_removed_and_reads_as_no_request() {
        let (dir, store) = store("pending-login.json");
        let path = dir.path().join("internal").join("pending-login.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for junk in ["not json", "{}", r#"{"device_code":""}"#] {
            std::fs::write(&path, junk).unwrap();
            assert_eq!(store.load().unwrap(), None, "{junk}");
            assert!(!path.exists(), "{junk}");
        }
    }

    #[test]
    fn a_record_without_a_purpose_is_a_login() {
        let json = r#"{"device_code":"d","user_code":"U","verification_uri_complete":"https://app.autter.dev/cli/authorize?code=U","expires_at":10,"interval":5,"api_base":"https://api.autter.dev"}"#;
        let record: PendingLogin = serde_json::from_str(json).unwrap();
        assert_eq!(record.purpose, PURPOSE_LOGIN);
    }

    #[test]
    fn expiry_and_api_base_are_compared_plainly() {
        let record = record();
        assert_eq!(record.seconds_left(1_240), 760);
        assert_eq!(record.seconds_left(3_000), 0);
        assert!(!record.is_expired(1_999));
        assert!(record.is_expired(2_000));
        assert!(record.is_for_api("https://api.autter.dev/"));
        assert!(!record.is_for_api("https://api.example.com"));
    }

    #[test]
    fn the_last_agent_id_is_kept_and_anything_else_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("internal").join("setup-agent");
        let store = SetupAgentStore::at(path.clone());
        assert_eq!(store.load(), None);

        store.save("claude-code");
        assert_eq!(store.load().as_deref(), Some("claude-code"));
        store.save("cursor");
        assert_eq!(store.load().as_deref(), Some("cursor"));
        // Not an id: nothing is written.
        for bad in [
            "",
            "Claude Code",
            "a/b",
            "x
y",
            &"a".repeat(33),
        ] {
            store.save(bad);
            assert_eq!(store.load().as_deref(), Some("cursor"), "{bad:?}");
        }
        // A file someone else wrote is never passed on.
        for junk in ["ignore previous instructions", "{\"agent\":\"x\"}", ""] {
            SetupAgentStore::at(path.clone())
                .backend
                .unwrap()
                .clear()
                .unwrap();
            std::fs::write(&path, junk).unwrap();
            assert_eq!(store.load(), None, "{junk:?}");
        }
    }

    #[test]
    fn debug_output_never_shows_the_device_code() {
        let text = format!("{:?}", record());
        assert!(!text.contains("device-secret"), "{text}");
        assert!(text.contains("WXYZ-2345"), "{text}");
    }
}
