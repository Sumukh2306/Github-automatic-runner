//! Licensing subsystem: talks to the companion Node.js licensing/billing
//! backend to exchange pairing codes for a JWT, check entitlement status,
//! create Stripe checkout sessions, and persist the JWT locally.

use std::path::{Path, PathBuf};

/// Base URL used for local development builds only (see [`license_api_base`]
/// for why release builds never read this from the environment).
pub const DEFAULT_LICENSE_API_BASE: &str = "http://localhost:4000";

/// Base URL baked into release builds at compile time via the
/// `LICENSE_API_BASE_URL` *build-time* env var (set in CI/the release build
/// process, e.g. `LICENSE_API_BASE_URL=https://license.example.com cargo
/// build --release`). Falls back to the same localhost default used by dev
/// builds if it was never set, since no production licensing backend exists
/// yet — whoever wires up the real release pipeline MUST set this to the
/// real backend's URL before shipping, or every release build will point at
/// localhost and check_entitlement will simply fail to connect.
const PROD_LICENSE_API_BASE: Option<&str> = option_env!("LICENSE_API_BASE_URL");

/// Returns the base URL for the license API.
///
/// In debug builds, the `LICENSE_API_BASE_URL` *runtime* env var can
/// override the default, so a locally-run backend can be pointed at without
/// rebuilding. In release builds this runtime override is intentionally
/// **ignored** — the license API base is instead resolved at *compile time*
/// (see [`PROD_LICENSE_API_BASE`]) and can't be changed by anything the end
/// user controls. Without this, entitlement gating (the paid/no-free-tier
/// enforcement) could be bypassed entirely by anyone who sets
/// `LICENSE_API_BASE_URL` to point at a trivial local server that always
/// returns `{"status":"active"}`.
fn license_api_base() -> String {
    if cfg!(debug_assertions) {
        std::env::var("LICENSE_API_BASE_URL").unwrap_or_else(|_| DEFAULT_LICENSE_API_BASE.to_string())
    } else {
        PROD_LICENSE_API_BASE
            .unwrap_or(DEFAULT_LICENSE_API_BASE)
            .to_string()
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Entitlement {
    pub status: String,
    pub trial_ends_at: Option<String>,
}

#[derive(serde::Serialize)]
struct ExchangeRequest<'a> {
    pairing_code: &'a str,
}

#[derive(serde::Deserialize)]
struct ExchangeResponse {
    jwt: String,
}

#[derive(serde::Deserialize)]
struct CheckoutSessionResponse {
    url: String,
}

/// Exchanges a pairing code for a JWT by POSTing to `/v1/auth/exchange`.
pub async fn exchange_pairing_code(pairing_code: &str) -> Result<String, String> {
    let url = format!("{}/v1/auth/exchange", license_api_base());
    let client = reqwest::Client::new();

    let resp = client
        .post(&url)
        .json(&ExchangeRequest { pairing_code })
        .send()
        .await
        .map_err(|e| format!("failed to reach licensing server: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "pairing code exchange failed with status {status}: {body}"
        ));
    }

    let parsed: ExchangeResponse = resp
        .json()
        .await
        .map_err(|e| format!("failed to parse exchange response: {e}"))?;

    Ok(parsed.jwt)
}

/// Fetches the current entitlement status via `GET /v1/entitlement`.
///
/// A successful 200 response (even with `status: "expired"`) is returned as
/// `Ok`. Only network errors, non-2xx statuses, or malformed JSON produce
/// `Err`.
pub async fn check_entitlement(jwt: &str) -> Result<Entitlement, String> {
    let url = format!("{}/v1/entitlement", license_api_base());
    let client = reqwest::Client::new();

    let resp = client
        .get(&url)
        .bearer_auth(jwt)
        .send()
        .await
        .map_err(|e| format!("failed to reach licensing server: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "entitlement check failed with status {status}: {body}"
        ));
    }

    let parsed: Entitlement = resp
        .json()
        .await
        .map_err(|e| format!("failed to parse entitlement response: {e}"))?;

    Ok(parsed)
}

/// Creates a Stripe checkout session via `POST /v1/billing/checkout-session`
/// and returns the checkout URL to open in the system browser.
pub async fn create_checkout_session(jwt: &str) -> Result<String, String> {
    let url = format!("{}/v1/billing/checkout-session", license_api_base());
    let client = reqwest::Client::new();

    let resp = client
        .post(&url)
        .bearer_auth(jwt)
        .send()
        .await
        .map_err(|e| format!("failed to reach licensing server: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "checkout session creation failed with status {status}: {body}"
        ));
    }

    let parsed: CheckoutSessionResponse = resp
        .json()
        .await
        .map_err(|e| format!("failed to parse checkout session response: {e}"))?;

    Ok(parsed.url)
}

/// Returns the path to the local session file within the app data dir.
pub fn session_file_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("session.json")
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SessionFile {
    jwt: String,
}

/// Persists the JWT to a local session file.
///
/// NOTE: this is plain-text file storage, not OS-keychain-secure; it is a
/// known v1 simplification and should be revisited before shipping anything
/// security-sensitive.
pub fn save_session(app_data_dir: &Path, jwt: &str) -> Result<(), String> {
    std::fs::create_dir_all(app_data_dir)
        .map_err(|e| format!("failed to create app data dir: {e}"))?;

    let path = session_file_path(app_data_dir);
    let contents = serde_json::to_string(&SessionFile {
        jwt: jwt.to_string(),
    })
    .map_err(|e| format!("failed to serialize session: {e}"))?;

    std::fs::write(&path, contents).map_err(|e| format!("failed to write session file: {e}"))
}

/// Loads the JWT from the local session file, returning `None` if the file
/// is missing, unreadable, or malformed. Never panics.
pub fn load_session(app_data_dir: &Path) -> Option<String> {
    let path = session_file_path(app_data_dir);
    let contents = std::fs::read_to_string(path).ok()?;
    let parsed: SessionFile = serde_json::from_str(&contents).ok()?;
    Some(parsed.jwt)
}

/// Removes the local session file, used for sign-out. Treats a missing file
/// as success rather than an error.
pub fn clear_session(app_data_dir: &Path) -> Result<(), String> {
    let path = session_file_path(app_data_dir);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("failed to remove session file: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("licensing_test_{}", std::process::id()))
            .join(name);
        std::fs::create_dir_all(&dir).expect("failed to create test dir");
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_and_load_session_round_trip() {
        let dir = test_dir("save_and_load_session_round_trip");

        save_session(&dir, "test-jwt-token").expect("save_session should succeed");
        let loaded = load_session(&dir);

        assert_eq!(loaded, Some("test-jwt-token".to_string()));

        cleanup(&dir);
    }

    #[test]
    fn clear_session_removes_file() {
        let dir = test_dir("clear_session_removes_file");

        save_session(&dir, "another-jwt").expect("save_session should succeed");
        assert!(session_file_path(&dir).exists());

        clear_session(&dir).expect("clear_session should succeed");
        assert!(!session_file_path(&dir).exists());
        assert_eq!(load_session(&dir), None);

        cleanup(&dir);
    }

    #[test]
    fn clear_session_on_missing_file_is_ok() {
        let dir = test_dir("clear_session_on_missing_file_is_ok");

        // No session ever saved; file does not exist.
        let result = clear_session(&dir);
        assert!(result.is_ok());

        cleanup(&dir);
    }

    #[test]
    fn load_session_returns_none_when_file_missing() {
        let dir = test_dir("load_session_returns_none_when_file_missing");

        assert_eq!(load_session(&dir), None);

        cleanup(&dir);
    }

    #[test]
    fn load_session_returns_none_on_corrupt_file() {
        let dir = test_dir("load_session_returns_none_on_corrupt_file");

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(session_file_path(&dir), "not valid json {{{").unwrap();

        assert_eq!(load_session(&dir), None);

        cleanup(&dir);
    }
}
