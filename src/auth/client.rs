use crate::api::client::ApiContext;
use crate::auth::types::{
    DeviceAuthResponse, OAuthError, StoredCredentials, TokenRequestError, TokenResponse,
};
use crate::config;
use crate::http;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// OAuth client for device authorization flow
pub struct OAuthClient {
    base_url: String,
}

/// Validate that a URL uses HTTPS (security requirement for OAuth)
/// In release builds, only HTTPS is accepted — the HTTP path is not compiled in.
/// In debug builds, HTTP is also allowed for local development.
#[cfg(not(debug_assertions))]
fn validate_https_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err(format!(
            "Security error: OAuth requires HTTPS. URL '{}' is not secure.",
            url
        ));
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn validate_https_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err(format!("Invalid URL scheme: {}", url));
    }
    Ok(())
}

/// What a device request tells the server beyond the device itself.
#[derive(Debug, Clone, Default)]
pub struct DeviceRequest {
    /// `agent_setup` when a coding agent drives the sign-in; absent for `autter login`.
    pub purpose: Option<&'static str>,
    /// The agent's self-reported id (`claude-code`, `cursor`, ...).
    pub agent: Option<String>,
}

/// Why a device code could not be issued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceCodeError {
    /// The server was not reached.
    Transport(String),
    /// The server answered with a status other than 200.
    Http { status: u16, detail: String },
    /// A 200 whose body is not a device authorization.
    Invalid(String),
}

/// One answer of the token endpoint to a device-code poll.
pub enum DevicePoll {
    Approved(StoredCredentials),
    Pending,
    SlowDown,
    Denied,
    Expired,
    /// The server does not know the code, or it was already used.
    Gone(String),
    /// No answer about the code: the network failed or a proxy answered.
    Transport(String),
    /// The server refused for another reason; the message is ready to show.
    Failed(String),
}

/// One answer to a device-code poll, with what the HTTP layer said about it.
pub struct DevicePollReply {
    pub poll: DevicePoll,
    /// The HTTP status, when a response arrived.
    pub status: Option<u16>,
    /// The response's `Retry-After`, in seconds.
    pub retry_after_secs: Option<u64>,
}

impl DevicePollReply {
    /// The server, or something in front of it, could not answer just now: a
    /// 5xx or a 429. Whatever its body says, that is no answer about the
    /// request, which is still open.
    pub fn is_transient(&self) -> bool {
        self.status
            .is_some_and(|status| status >= 500 || status == 429)
    }
}

/// The name this machine reports with a device request (its hostname).
pub fn device_name() -> String {
    crate::api::client::resolve_hostname().unwrap_or_else(|| "autter CLI".to_string())
}

impl OAuthClient {
    /// Create a new OAuth client using the current config
    /// Uses Config::fresh() to support runtime config updates (daemon mode)
    pub fn new() -> Self {
        let config = config::Config::fresh();
        let base_url = config.api_base_url().to_string();

        // Validate HTTPS in release mode (panics on invalid URL - fail-safe)
        if let Err(e) = validate_https_url(&base_url) {
            panic!("{}", e);
        }

        Self { base_url }
    }

    /// Create an OAuthClient with a custom base URL (for install script flow)
    pub fn with_base_url(base_url: &str) -> Result<Self, String> {
        validate_https_url(base_url)?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    /// Common token exchange logic - POST to /worker/oauth/token with given body.
    /// A refusal comes back parsed so callers can tell a dead grant from an outage.
    fn exchange_token(
        &self,
        body: serde_json::Value,
    ) -> Result<StoredCredentials, TokenRequestError> {
        let url = format!("{}/worker/oauth/token", self.base_url);

        let (_agent, request) = ApiContext::http_post(&url, Some(30));
        let request = request.set("Content-Type", "application/json");
        let response = http::send_with_body(request, &body.to_string()).map_err(|e| {
            TokenRequestError::Transport(format!("Failed to connect to server: {}", e))
        })?;

        let response_body = response.as_str().map_err(|e| {
            TokenRequestError::Transport(format!("Invalid response encoding: {}", e))
        })?;

        if response.status_code != 200 {
            return Err(parse_token_error(response.status_code, response_body));
        }

        let token_response: TokenResponse = serde_json::from_str(response_body)
            .map_err(|e| TokenRequestError::Transport(format!("Invalid token response: {}", e)))?;

        let now = chrono::Utc::now().timestamp();
        Ok(StoredCredentials {
            access_token: token_response.access_token,
            refresh_token: token_response.refresh_token,
            access_token_expires_at: now + token_response.expires_in as i64,
            refresh_token_expires_at: now + token_response.refresh_expires_in as i64,
            refresh_failed: None,
        })
    }

    /// Start the device authorization flow
    /// Returns (device_code, user_code, verification_url, expires_in, interval)
    pub fn start_device_flow(&self) -> Result<DeviceAuthResponse, String> {
        self.request_device_code(&DeviceRequest::default())
            .map_err(|error| match error {
                DeviceCodeError::Transport(detail) => {
                    format!("Failed to connect to server: {}", detail)
                }
                DeviceCodeError::Http { status, detail } => format!(
                    "Login could not start (HTTP {}). {}. Paste an access token instead: autter login --token <token>",
                    status, detail
                ),
                DeviceCodeError::Invalid(detail) => detail,
            })
    }

    /// Ask the server for a device code. `request` adds what an agent-driven
    /// setup reports about itself; the default is what `autter login` sends.
    pub fn request_device_code(
        &self,
        request: &DeviceRequest,
    ) -> Result<DeviceAuthResponse, DeviceCodeError> {
        let url = format!("{}/worker/oauth/device/code", self.base_url);

        // Self-report device metadata so the approval screen and the persisted
        // device record can show a meaningful "which device" (best-effort).
        let mut body = serde_json::json!({
            "client_id": "autter-cli",
            "device_name": device_name(),
            "os": std::env::consts::OS,
            "cli_version": env!("CARGO_PKG_VERSION"),
        });
        if let Some(purpose) = request.purpose {
            body["purpose"] = serde_json::Value::String(purpose.to_string());
        }
        if let Some(agent) = request.agent.as_deref() {
            body["agent"] = serde_json::Value::String(agent.to_string());
        }

        let (_agent, http_request) = ApiContext::http_post(&url, Some(30));
        let http_request = http_request.set("Content-Type", "application/json");
        let response = http::send_with_body(http_request, &body.to_string())
            .map_err(DeviceCodeError::Transport)?;

        if response.status_code != 200 {
            let body = response.as_str().unwrap_or("").trim();
            let detail = if body.is_empty() {
                "Unknown error".to_string()
            } else {
                body.chars().take(300).collect()
            };
            return Err(DeviceCodeError::Http {
                status: response.status_code,
                detail,
            });
        }

        let body = response
            .as_str()
            .map_err(|e| DeviceCodeError::Invalid(format!("Invalid response encoding: {}", e)))?;

        serde_json::from_str::<DeviceAuthResponse>(body)
            .map_err(|e| DeviceCodeError::Invalid(format!("Invalid response from server: {}", e)))
    }

    /// Poll for token with the given device code
    /// Implements RFC 8628 polling with proper error handling
    pub fn poll_for_token(
        &self,
        device_code: &str,
        interval: u32,
        expires_in: u32,
    ) -> Result<StoredCredentials, String> {
        self.poll_for_token_until(device_code, interval, expires_in, &AtomicBool::new(false))
    }

    /// [`Self::poll_for_token`] that stops early, without another request,
    /// once `cancel` is set (checked every quarter second while waiting).
    pub fn poll_for_token_until(
        &self,
        device_code: &str,
        interval: u32,
        expires_in: u32,
        cancel: &AtomicBool,
    ) -> Result<StoredCredentials, String> {
        let mut elapsed = 0u32;
        let mut current_interval = interval;

        while elapsed < expires_in {
            // Wait before polling
            let wake = Instant::now() + Duration::from_secs(current_interval as u64);
            while Instant::now() < wake {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Sign-in was cancelled".to_string());
                }
                thread::sleep(
                    Duration::from_millis(250).min(wake.saturating_duration_since(Instant::now())),
                );
            }
            elapsed += current_interval;

            match self.poll_device_token_once(device_code, 30) {
                DevicePoll::Approved(creds) => return Ok(creds),
                // Keep polling - user hasn't approved yet
                DevicePoll::Pending => continue,
                DevicePoll::SlowDown => {
                    // Increase interval by 5 seconds per RFC 8628
                    current_interval += 5;
                    continue;
                }
                DevicePoll::Denied => return Err("Authorization was denied".to_string()),
                DevicePoll::Expired => {
                    return Err("Device code expired. Please try again.".to_string());
                }
                DevicePoll::Gone(message)
                | DevicePoll::Transport(message)
                | DevicePoll::Failed(message) => {
                    return Err(message);
                }
            }
        }

        Err("Device code expired. Please try again.".to_string())
    }

    /// Ask the token endpoint once whether `device_code` was approved. Never
    /// sleeps; the caller keeps the server's interval.
    pub fn poll_device_token_once(&self, device_code: &str, timeout_secs: u64) -> DevicePoll {
        self.poll_device_token(device_code, timeout_secs).poll
    }

    /// [`Self::poll_device_token_once`], with the HTTP status and
    /// `Retry-After` of the answer, for a caller that keeps polling through
    /// an outage (`autter setup wait`).
    pub fn poll_device_token(&self, device_code: &str, timeout_secs: u64) -> DevicePollReply {
        let url = format!("{}/worker/oauth/token", self.base_url);
        let body = serde_json::json!({
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
            "device_code": device_code,
            "client_id": "autter-cli"
        });

        let (_agent, request) = ApiContext::http_post(&url, Some(timeout_secs));
        let request = request.set("Content-Type", "application/json");
        let response = match http::send_with_body(request, &body.to_string()) {
            Ok(response) => response,
            Err(e) => {
                return DevicePollReply {
                    poll: DevicePoll::Transport(format!("Failed to connect to server: {}", e)),
                    status: None,
                    retry_after_secs: None,
                };
            }
        };
        DevicePollReply {
            poll: classify_device_poll(response.status_code, response.as_bytes()),
            status: Some(response.status_code),
            retry_after_secs: response.retry_after_secs(),
        }
    }

    /// Refresh the access token using a refresh token
    pub fn refresh_access_token(
        &self,
        refresh_token: &str,
    ) -> Result<StoredCredentials, TokenRequestError> {
        let body = serde_json::json!({
            "grant_type": "refresh_token",
            "refresh_token": refresh_token,
            "client_id": "autter-cli"
        });

        self.exchange_token(body)
    }

    /// Exchange a Personal Access Token (PAT) for credentials.
    ///
    /// The PAT rides the refresh grant — the backend routes it by prefix and
    /// returns it unchanged (PATs are stable, not rotated). Used by
    /// `autter login --token <PAT>` to validate the token and seed credentials.
    pub fn exchange_pat(&self, pat: &str) -> Result<StoredCredentials, String> {
        self.exchange_pat_for_org(pat, None)
    }

    /// Exchange a PAT for credentials scoped to a specific org.
    ///
    /// `org_id = None` mints for the token's home org. A specific `org_id` mints
    /// for that org (the backend verifies the PAT owner is a member) — this is how
    /// the CLI routes a push to the org that owns the current repository.
    pub fn exchange_pat_for_org(
        &self,
        pat: &str,
        org_id: Option<&str>,
    ) -> Result<StoredCredentials, String> {
        let mut body = serde_json::json!({
            "grant_type": "refresh_token",
            "refresh_token": pat,
            "client_id": "autter-cli"
        });
        if let Some(org) = org_id {
            body["org_id"] = serde_json::Value::String(org.to_string());
        }

        self.exchange_token(body)
            .map_err(|e| format!("Token sign-in failed: {}", e))
    }

    /// Resolve which of the PAT owner's orgs has connected a repository (by
    /// `owner/repo` or remote URL), so a push can be routed to the right org.
    /// `Ok(None)` means no org has connected it: its data stays on the machine.
    pub fn resolve_org_for_repo(&self, pat: &str, repo: &str) -> Result<Option<String>, String> {
        self.post_resolve_org(serde_json::json!({ "pat": pat, "repo": repo }), None)
    }

    /// Same as [`Self::resolve_org_for_repo`] for a device-code login, which has
    /// no PAT: the caller is identified by its access token instead.
    pub fn resolve_org_for_repo_with_token(
        &self,
        access_token: &str,
        repo: &str,
    ) -> Result<Option<String>, String> {
        self.post_resolve_org(serde_json::json!({ "repo": repo }), Some(access_token))
    }

    fn post_resolve_org(
        &self,
        body: serde_json::Value,
        bearer: Option<&str>,
    ) -> Result<Option<String>, String> {
        let url = format!("{}/worker/oauth/resolve-org", self.base_url);
        let (_agent, request) = ApiContext::http_post(&url, Some(30));
        let mut request = request.set("Content-Type", "application/json");
        if let Some(token) = bearer {
            request = request.set("Authorization", &format!("Bearer {}", token));
        }
        let response = http::send_with_body(request, &body.to_string())
            .map_err(|e| format!("Failed to connect to server: {}", e))?;

        if response.status_code != 200 {
            let body = response.as_str().unwrap_or_default();
            return Err(crate::api::client::describe_http_failure(
                "Looking up which org connected this repository",
                response.status_code,
                body,
            ));
        }

        let body = response
            .as_str()
            .map_err(|e| format!("Invalid response encoding: {}", e))?;

        #[derive(serde::Deserialize)]
        struct ResolveOrgResponse {
            org_id: Option<String>,
        }
        let parsed: ResolveOrgResponse = serde_json::from_str(body)
            .map_err(|e| format!("Invalid resolve-org response: {}", e))?;
        Ok(parsed.org_id)
    }

    /// Exchange an install nonce for credentials (auto-login from web install page)
    pub fn exchange_install_nonce(&self, nonce: &str) -> Result<StoredCredentials, String> {
        let body = serde_json::json!({
            "grant_type": "install_nonce",
            "install_nonce": nonce,
            "client_id": "autter-cli"
        });

        self.exchange_token(body)
            .map_err(|e| format!("Nonce exchange failed: {}", e))
    }
}

/// Turn a non-200 token-endpoint reply into a typed error. Anything that is
/// not an OAuth error body (a proxy page, an empty 5xx) counts as transport.
/// What an answer of the token endpoint to a device-code poll means.
fn classify_device_poll(status_code: u16, body: &[u8]) -> DevicePoll {
    let response_body = match std::str::from_utf8(body) {
        Ok(body) => body,
        Err(e) => return DevicePoll::Failed(format!("Invalid response encoding: {}", e)),
    };

    if status_code == 200 {
        let token_response: TokenResponse = match serde_json::from_str(response_body) {
            Ok(token_response) => token_response,
            Err(e) => return DevicePoll::Failed(format!("Invalid token response: {}", e)),
        };

        let now = chrono::Utc::now().timestamp();
        return DevicePoll::Approved(StoredCredentials {
            access_token: token_response.access_token,
            refresh_token: token_response.refresh_token,
            access_token_expires_at: now + token_response.expires_in as i64,
            refresh_token_expires_at: now + token_response.refresh_expires_in as i64,
            refresh_failed: None,
        });
    }

    // Parse error response
    let error: OAuthError = match serde_json::from_str(response_body) {
        Ok(e) => e,
        Err(_) => {
            let detail = response_body.trim();
            let snippet = if detail.is_empty() {
                "no details".to_string()
            } else {
                detail.chars().take(200).collect()
            };
            let message = format!(
                "Login failed (HTTP {}): {}. Paste an access token instead: autter login --token <token>",
                status_code, snippet
            );
            // A proxy or an overloaded server, not an answer about the code.
            return if status_code >= 500 {
                DevicePoll::Transport(message)
            } else {
                DevicePoll::Failed(message)
            };
        }
    };

    match error.error.as_str() {
        "authorization_pending" => DevicePoll::Pending,
        "slow_down" => DevicePoll::SlowDown,
        "access_denied" => DevicePoll::Denied,
        "expired_token" => DevicePoll::Expired,
        code => {
            let gone = code == "invalid_grant";
            let msg = error
                .error_description
                .unwrap_or_else(|| error.error.clone());
            let message = format!("Authorization failed: {}", msg);
            if gone {
                DevicePoll::Gone(message)
            } else {
                DevicePoll::Failed(message)
            }
        }
    }
}

fn parse_token_error(status: u16, body: &str) -> TokenRequestError {
    match serde_json::from_str::<OAuthError>(body) {
        Ok(error) => TokenRequestError::Refused { status, error },
        Err(_) => {
            let detail = body.trim();
            let detail = if detail.is_empty() {
                "no details".to_string()
            } else {
                detail.chars().take(200).collect()
            };
            TokenRequestError::Transport(format!("HTTP {status}: {detail}"))
        }
    }
}

impl Default for OAuthClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ============= URL Validation Tests =============

    #[test]
    fn test_validate_https_url_valid() {
        let result = validate_https_url("https://example.com");
        assert!(result.is_ok());
    }

    #[test]
    fn test_validate_https_url_with_path() {
        let result = validate_https_url("https://example.com/api/v1");
        assert!(result.is_ok());
    }

    #[test]
    fn test_validate_https_url_with_port() {
        let result = validate_https_url("https://example.com:8443/api");
        assert!(result.is_ok());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn test_validate_https_url_http_allowed_in_debug() {
        // In debug mode, HTTP should be allowed for local development
        let result = validate_https_url("http://localhost:8080");
        assert!(result.is_ok());
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn test_validate_https_url_http_rejected_in_release() {
        // In release mode, HTTP should be rejected
        let result = validate_https_url("http://example.com");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("HTTPS"));
    }

    #[test]
    fn test_validate_https_url_invalid_scheme() {
        let result = validate_https_url("ftp://example.com");
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_https_url_no_scheme() {
        let result = validate_https_url("example.com");
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_https_url_empty() {
        let result = validate_https_url("");
        assert!(result.is_err());
    }

    // ============= Token Response Parsing Tests =============

    #[test]
    fn test_parse_token_response_valid() {
        let json = r#"{
            "access_token": "test_access",
            "token_type": "Bearer",
            "expires_in": 3600,
            "refresh_token": "test_refresh",
            "refresh_expires_in": 7776000
        }"#;

        let result: Result<TokenResponse, _> = serde_json::from_str(json);
        assert!(result.is_ok());

        let response = result.unwrap();
        assert_eq!(response.access_token, "test_access");
        assert_eq!(response.refresh_token, "test_refresh");
        assert_eq!(response.expires_in, 3600);
        assert_eq!(response.refresh_expires_in, 7776000);
    }

    #[test]
    fn test_parse_token_response_missing_field() {
        // Missing refresh_expires_in
        let json = r#"{
            "access_token": "test_access",
            "token_type": "Bearer",
            "expires_in": 3600,
            "refresh_token": "test_refresh"
        }"#;

        let result: Result<TokenResponse, _> = serde_json::from_str(json);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_token_response_wrong_types() {
        // expires_in as string instead of number
        let json = r#"{
            "access_token": "test_access",
            "token_type": "Bearer",
            "expires_in": "3600",
            "refresh_token": "test_refresh",
            "refresh_expires_in": 7776000
        }"#;

        let result: Result<TokenResponse, _> = serde_json::from_str(json);
        assert!(result.is_err());
    }

    // ============= OAuth Error Parsing Tests =============

    #[test]
    fn test_parse_oauth_error_with_description() {
        let json = r#"{
            "error": "invalid_grant",
            "error_description": "The refresh token is expired"
        }"#;

        let result: Result<OAuthError, _> = serde_json::from_str(json);
        assert!(result.is_ok());

        let error = result.unwrap();
        assert_eq!(error.error, "invalid_grant");
        assert_eq!(
            error.error_description,
            Some("The refresh token is expired".to_string())
        );
    }

    #[test]
    fn test_parse_oauth_error_without_description() {
        let json = r#"{"error": "access_denied"}"#;

        let result: Result<OAuthError, _> = serde_json::from_str(json);
        assert!(result.is_ok());

        let error = result.unwrap();
        assert_eq!(error.error, "access_denied");
        assert!(error.error_description.is_none());
    }

    #[test]
    fn test_parse_token_error_keeps_the_oauth_fields() {
        let error = parse_token_error(
            400,
            r#"{"error":"invalid_grant","error_description":"Refresh token is not valid. Run `autter login` to sign in again.","error_code":"refresh_token_invalid","login_required":true}"#,
        );
        let TokenRequestError::Refused { status, error } = &error else {
            panic!("expected a refusal, got {error:?}");
        };
        assert_eq!(*status, 400);
        assert_eq!(error.error, "invalid_grant");
        assert_eq!(error.error_code.as_deref(), Some("refresh_token_invalid"));
        assert_eq!(error.login_required, Some(true));
    }

    #[test]
    fn test_parse_token_error_treats_non_oauth_pages_as_transport() {
        let error = parse_token_error(502, "<html>Bad Gateway</html>");
        assert_eq!(
            error,
            TokenRequestError::Transport("HTTP 502: <html>Bad Gateway</html>".to_string())
        );
        assert!(!error.requires_login());

        let error = parse_token_error(503, "  ");
        assert_eq!(
            error,
            TokenRequestError::Transport("HTTP 503: no details".to_string())
        );
    }

    // ============= Device Auth Response Parsing Tests =============

    #[test]
    fn test_parse_device_auth_response_valid() {
        let json = r#"{
            "device_code": "abc123",
            "user_code": "WXYZ-1234",
            "verification_uri": "https://example.com/verify",
            "verification_uri_complete": "https://example.com/verify?code=WXYZ-1234",
            "expires_in": 900,
            "interval": 5
        }"#;

        let result: Result<DeviceAuthResponse, _> = serde_json::from_str(json);
        assert!(result.is_ok());

        let response = result.unwrap();
        assert_eq!(response.device_code, "abc123");
        assert_eq!(response.user_code, "WXYZ-1234");
        assert_eq!(response.interval, 5);
        assert_eq!(response.expires_in, 900);
    }

    #[test]
    fn test_parse_device_auth_response_without_optional_uri() {
        let json = r#"{
            "device_code": "abc123",
            "user_code": "WXYZ-1234",
            "verification_uri": "https://example.com/verify",
            "expires_in": 900,
            "interval": 5
        }"#;

        let result: Result<DeviceAuthResponse, _> = serde_json::from_str(json);
        assert!(result.is_ok());

        let response = result.unwrap();
        assert!(response.verification_uri_complete.is_none());
    }

    // ============= Credentials Calculation Tests =============

    #[test]
    fn test_credentials_expiry_calculation() {
        // Test that credentials are calculated correctly from token response
        let now = chrono::Utc::now().timestamp();
        let expires_in: u64 = 3600;
        let refresh_expires_in: u64 = 7776000;

        let creds = StoredCredentials {
            access_token: "test".to_string(),
            refresh_token: "test".to_string(),
            access_token_expires_at: now + expires_in as i64,
            refresh_token_expires_at: now + refresh_expires_in as i64,
            refresh_failed: None,
        };

        // Access token should expire in about 1 hour
        assert!(creds.access_token_expires_at > now);
        assert!(creds.access_token_expires_at <= now + 3601);

        // Refresh token should expire in about 90 days
        assert!(creds.refresh_token_expires_at > now + 86400 * 89);
        assert!(creds.refresh_token_expires_at <= now + 86400 * 91);
    }

    // ============= Device-code poll answers =============

    fn kind(poll: &DevicePoll) -> &'static str {
        match poll {
            DevicePoll::Approved(_) => "approved",
            DevicePoll::Pending => "pending",
            DevicePoll::SlowDown => "slow_down",
            DevicePoll::Denied => "denied",
            DevicePoll::Expired => "expired",
            DevicePoll::Gone(_) => "gone",
            DevicePoll::Transport(_) => "transport",
            DevicePoll::Failed(_) => "failed",
        }
    }

    /// What `autter login` (which stops at the first answer that is not
    /// "pending" or "slow down") is told: as it always was.
    #[test]
    fn a_poll_answer_means_what_it_always_meant_to_autter_login() {
        for (status, body, expected) in [
            (400, r#"{"error":"authorization_pending"}"#, "pending"),
            (400, r#"{"error":"slow_down"}"#, "slow_down"),
            (400, r#"{"error":"access_denied"}"#, "denied"),
            (400, r#"{"error":"expired_token"}"#, "expired"),
            (400, r#"{"error":"invalid_grant"}"#, "gone"),
            (400, r#"{"error":"invalid_client"}"#, "failed"),
            (500, r#"{"error":"server_error"}"#, "failed"),
            (429, r#"{"error":"rate_limited"}"#, "failed"),
            (429, "Too Many Requests", "failed"),
            (502, "<html>Bad Gateway</html>", "transport"),
            (404, "<html>Not Found</html>", "failed"),
            (200, "not json", "failed"),
        ] {
            assert_eq!(
                kind(&classify_device_poll(status, body.as_bytes())),
                expected,
                "{status} {body}"
            );
        }
        assert_eq!(kind(&classify_device_poll(400, &[0xff, 0xfe])), "failed");
        let approved = r#"{"access_token":"a","refresh_token":"r","expires_in":3600,"refresh_expires_in":7776000,"token_type":"Bearer"}"#;
        assert_eq!(
            kind(&classify_device_poll(200, approved.as_bytes())),
            "approved"
        );
    }

    #[test]
    fn a_5xx_or_a_429_is_no_answer_about_the_request_whatever_its_body() {
        let reply = |status: u16, body: &str| DevicePollReply {
            poll: classify_device_poll(status, body.as_bytes()),
            status: Some(status),
            retry_after_secs: None,
        };
        for (status, body) in [
            (500, r#"{"error":"server_error"}"#),
            (500, r#"{"error":"invalid_grant"}"#),
            (502, "<html>Bad Gateway</html>"),
            (503, ""),
            (429, r#"{"error":"slow_down"}"#),
            (429, r#"{"error":"rate_limited"}"#),
            (429, "Too Many Requests"),
        ] {
            assert!(reply(status, body).is_transient(), "{status} {body}");
        }
        for (status, body) in [
            (400, r#"{"error":"authorization_pending"}"#),
            (400, r#"{"error":"invalid_grant"}"#),
            (401, r#"{"error":"invalid_client"}"#),
            (404, "<html>Not Found</html>"),
            (200, "not json"),
        ] {
            assert!(!reply(status, body).is_transient(), "{status} {body}");
        }
        // No response at all is a transport failure of its own kind.
        let unreachable = DevicePollReply {
            poll: DevicePoll::Transport("Failed to connect to server".into()),
            status: None,
            retry_after_secs: None,
        };
        assert!(!unreachable.is_transient());
    }

    #[test]
    fn a_poll_reply_carries_the_status_and_retry_after_of_the_answer() {
        let mut server = mockito::Server::new();
        let limited = server
            .mock("POST", "/worker/oauth/token")
            .with_status(429)
            .with_header("Retry-After", " 7 ")
            .with_body(r#"{"error":"slow_down"}"#)
            .create();
        let client = OAuthClient::with_base_url(&server.url()).unwrap();
        let reply = client.poll_device_token("device-code", 5);
        limited.assert();
        assert_eq!(reply.status, Some(429));
        assert_eq!(reply.retry_after_secs, Some(7));
        assert_eq!(kind(&reply.poll), "slow_down");
        assert!(reply.is_transient());
        limited.remove();

        // A date instead of seconds reads as no hint; the old entry point
        // still gives the answer alone.
        let _down = server
            .mock("POST", "/worker/oauth/token")
            .with_status(503)
            .with_header("Retry-After", "Wed, 21 Oct 2026 07:28:00 GMT")
            .with_body("<html>Service Unavailable</html>")
            .create();
        let reply = client.poll_device_token("device-code", 5);
        assert_eq!(reply.status, Some(503));
        assert_eq!(reply.retry_after_secs, None);
        assert_eq!(
            kind(&client.poll_device_token_once("device-code", 5)),
            "transport"
        );
    }
}
