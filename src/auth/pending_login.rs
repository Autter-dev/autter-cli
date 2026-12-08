//! A device sign-in that was started and not yet approved.
//!
//! `autter setup begin` (and `autter login --json`) ask the server for a
//! device code, print the approval link and exit. The record kept here lets a
//! later `autter setup wait` poll for the same request, so the person can
//! approve whenever they get to it and no second request is made.
//!
//! The device code is a secret until the request is approved or expires: the
//! file is owner-only before the code is written to it (created 0600, or
//! created empty and given an owner-only ACL on Windows), it is removed again
//! when writing it fails, and no command prints it.
//!
//! Two `setup begin` started at the same moment would each ask the server for
//! a request and the second would overwrite the first's record, so the link
//! the first one printed could never be waited for. A lock file next to the
//! record ([`PendingLoginStore::lock`]) makes the second wait and then show
//! the first one's link.

use crate::auth::credential_backend::{CredentialBackend, FileBackend};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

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
    /// Made by `setup begin --switch-workspace`: the one request that may be
    /// open while this machine is signed in.
    #[serde(default)]
    pub switch_workspace: bool,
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
            .field("switch_workspace", &self.switch_workspace)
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

/// A lock file older than this was left by a command that died: the request
/// it guarded takes at most the HTTP timeout, half of this.
const LOCK_STALE_AFTER: Duration = Duration::from_secs(60);
const LOCK_POLL: Duration = Duration::from_millis(50);

/// Held by the one command that is asking the server for a sign-in request.
/// Dropping it removes the lock file.
#[derive(Debug)]
pub struct PendingLoginLock {
    path: PathBuf,
}

impl Drop for PendingLoginLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Where the pending request is kept.
pub struct PendingLoginStore {
    backend: FileBackend,
    path: PathBuf,
}

impl PendingLoginStore {
    pub fn new() -> Self {
        Self::at(Self::default_path())
    }

    pub fn at(path: PathBuf) -> Self {
        Self {
            backend: FileBackend::restricted_before_write(path.clone()),
            path,
        }
    }

    /// Take the lock that lets one command at a time ask for a request and
    /// save it, waiting up to `patience` for another command to finish.
    /// `None` when it could not be taken (the other command is still at it,
    /// or the directory cannot be written): the caller goes on without it,
    /// which is no worse than having no lock.
    pub fn lock(&self, patience: Duration) -> Option<PendingLoginLock> {
        let path = self.path.with_extension("lock");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let deadline = Instant::now() + patience;
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Some(PendingLoginLock { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|metadata| metadata.modified())
                        .ok()
                        .and_then(|modified| modified.elapsed().ok())
                        .is_some_and(|age| age > LOCK_STALE_AFTER);
                    if stale {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                }
                // Windows, while another command removes its lock.
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {}
                Err(_) => return None,
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(LOCK_POLL);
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
        // Remove first, so the file is created anew: owner-only before the
        // device code is in it, whatever an earlier save left there.
        self.backend.clear()?;
        self.backend.store(&json).inspect_err(|_| {
            // Never a half-written or unprotected device code left behind.
            let _ = self.backend.clear();
        })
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
            switch_workspace: false,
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
        // And, written before the field existed, not a workspace switch.
        assert!(!record.switch_workspace);
    }

    #[test]
    fn saving_over_an_earlier_request_works_and_a_failed_save_leaves_no_file() {
        let (dir, store) = store("pending-login.json");
        let path = dir.path().join("internal").join("pending-login.json");
        // The earlier save's file, hidden on Windows, is replaced.
        store.save(&record()).unwrap();
        store.save(&record()).unwrap();
        assert_eq!(store.load().unwrap(), Some(record()));

        // Where the file should be there is a directory: the save fails and
        // nothing of the request is left on disk.
        store.clear().unwrap();
        std::fs::create_dir_all(&path).unwrap();
        assert!(store.save(&record()).is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    /// The device code must never be readable under the ACL the file
    /// inherits: only the owner is on it once it holds the code.
    #[cfg(windows)]
    #[test]
    fn on_windows_the_file_is_restricted_to_its_owner() {
        let (dir, store) = store("pending-login.json");
        store.save(&record()).unwrap();
        let path = dir.path().join("internal").join("pending-login.json");
        let listing = std::process::Command::new("icacls")
            .arg(&path)
            .output()
            .unwrap();
        let listing = String::from_utf8_lossy(&listing.stdout).to_string();
        // Inherited entries are marked (I); none may be left.
        assert!(!listing.contains("(I)"), "{listing}");
        // One entry, `<account>:(F)`, on the line that names the file.
        let entries = listing.matches(":(").count();
        assert_eq!(entries, 1, "{listing}");
        assert_eq!(store.load().unwrap(), Some(record()));
    }

    #[test]
    fn one_command_at_a_time_holds_the_lock() {
        let (dir, store) = store("pending-login.json");
        let lock_path = dir.path().join("internal").join("pending-login.lock");
        let held = store.lock(Duration::from_millis(10)).expect("free lock");
        assert!(lock_path.exists());
        // A second taker waits its patience out and goes without.
        let started = Instant::now();
        assert!(store.lock(Duration::from_millis(200)).is_none());
        assert!(started.elapsed() >= Duration::from_millis(200));
        // Released, it is free again, and the file is gone.
        drop(held);
        assert!(!lock_path.exists());
        let again = store
            .lock(Duration::from_millis(10))
            .expect("released lock");
        drop(again);

        // A waiter gets it as soon as the holder is done.
        let held = store.lock(Duration::from_millis(10)).unwrap();
        let waiter = {
            let path = dir.path().join("internal").join("pending-login.json");
            std::thread::spawn(move || {
                PendingLoginStore::at(path)
                    .lock(Duration::from_secs(20))
                    .is_some()
            })
        };
        std::thread::sleep(Duration::from_millis(150));
        drop(held);
        assert!(waiter.join().unwrap());
        assert!(!lock_path.exists());
    }

    #[test]
    fn a_lock_left_by_a_command_that_died_is_taken_over() {
        let (dir, store) = store("pending-login.json");
        let lock_path = dir.path().join("internal").join("pending-login.lock");
        std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let file = std::fs::File::create(&lock_path).unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(600))
            .unwrap();
        drop(file);
        let lock = store.lock(Duration::from_millis(10));
        assert!(lock.is_some());
        drop(lock);
        assert!(!lock_path.exists());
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
