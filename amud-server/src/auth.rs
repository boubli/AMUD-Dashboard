use crate::models::Session;
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode},
    middleware::Next,
    response::Response,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use getrandom;
use hex;
use rand_core::OsRng;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

pub(crate) fn revoke_sessions_for_user(
    sessions: &RwLock<HashMap<String, Session>>,
    username: &str,
) {
    let target = username.trim().to_lowercase();
    if target.is_empty() {
        return;
    }
    sessions
        .write()
        .unwrap()
        .retain(|_, session| session.username.to_lowercase() != target);
}

pub(crate) fn generate_agent_secret() -> String {
    generate_session_token()
}

#[derive(Clone)]
pub struct CspNonce(pub String);

pub(crate) fn generate_csp_nonce() -> String {
    generate_session_token()
}

pub(crate) fn csp_header_value(nonce: &str, iframe_embeds: bool) -> String {
    let frame_src = if iframe_embeds {
        " frame-src 'self' http: https:;"
    } else {
        ""
    };
    format!(
        "default-src 'self'; script-src 'self' 'nonce-{nonce}' 'unsafe-eval'; style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; font-src 'self' https://fonts.gstatic.com; img-src 'self' data: blob: http: https:; connect-src 'self' ws: wss: http: https:; frame-ancestors 'none'; base-uri 'self'; form-action 'self';{frame_src}",
        nonce = nonce,
        frame_src = frame_src
    )
}

pub(crate) fn secure_transport_enabled() -> bool {
    std::env::var("AMUD_SECURE_COOKIES").ok().as_deref() == Some("1")
}

pub(crate) fn rate_limit_response() -> Response {
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header("Content-Type", "application/json")
        .body(Body::from(
            r#"{"error":"Too many requests. Try again later."}"#,
        ))
        .unwrap()
}

pub async fn security_headers(
    axum::extract::State(state): axum::extract::State<std::sync::Arc<crate::models::AppState>>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let iframe_embeds = {
        let settings = state.settings_cache.read().unwrap();
        settings
            .get("iframe_embeds_enabled")
            .map(|s| s.as_str())
            .unwrap_or("0")
            == "1"
    };
    // Decide who the client is once, from the socket, before any handler runs.
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0.ip());
    crate::security::stamp_client_ip(req.headers_mut(), peer);
    let nonce = generate_csp_nonce();
    req.extensions_mut().insert(CspNonce(nonce.clone()));
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    let frame_opt = if iframe_embeds { "SAMEORIGIN" } else { "DENY" };
    if let Ok(val) = HeaderValue::from_str(frame_opt) {
        headers.insert(HeaderName::from_static("x-frame-options"), val);
    }
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("same-origin"),
    );
    if let Ok(csp) = HeaderValue::from_str(&csp_header_value(&nonce, iframe_embeds)) {
        headers.insert(HeaderName::from_static("content-security-policy"), csp);
    }
    if secure_transport_enabled() {
        headers.insert(
            HeaderName::from_static("strict-transport-security"),
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    response
}

pub(crate) fn resolve_agent_secret(conn: &Connection) -> String {
    if let Ok(from_env) = std::env::var("AMUD_AGENT_SECRET") {
        if !from_env.is_empty() {
            if crate::db::upsert_setting(conn, "agent_shared_secret", &from_env).is_err() {
                eprintln!("AMUD SECURITY: could not persist the agent secret from the environment");
            }
            return from_env;
        }
    }

    let existing: String = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'agent_shared_secret'",
            [],
            |row| row.get(0),
        )
        .unwrap_or_default();

    let existing = crate::secrets::decrypt_setting_from_db("agent_shared_secret", &existing);
    if !existing.is_empty() {
        return existing;
    }

    let secret = generate_agent_secret();
    if crate::db::upsert_setting(conn, "agent_shared_secret", &secret).is_err() {
        eprintln!("AMUD SECURITY: generated an agent secret but could not encrypt it for storage");
    }
    eprintln!(
        "AMUD SECURITY: Generated agent IPC secret. Set AMUD_AGENT_SECRET in the server and host agent systemd units."
    );
    secret
}

pub(crate) fn agent_challenge_nonce() -> String {
    generate_session_token()
}

pub(crate) fn verify_agent_auth(secret: &str, nonce: &str, proof: &str) -> bool {
    if secret.is_empty() || nonce.is_empty() || proof.is_empty() {
        return false;
    }
    let expected = amud_protocol::agent_auth_proof(secret, nonce);
    expected.as_bytes().ct_eq(proof.as_bytes()).into()
}

/// Result of checking the agent's first line against the challenge.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AgentAuth {
    /// The agent proved itself with the mutual handshake. `server_proof` must
    /// be sent back so the agent can check the server in turn.
    Mutual {
        server_proof: String,
    },
    /// The agent proved itself with the original one-way handshake.
    Legacy,
    Rejected,
}

pub(crate) fn check_agent_auth(secret: &str, server_nonce: &str, line: &str) -> AgentAuth {
    let Ok(msg) = serde_json::from_str::<amud_protocol::AgentAuthMessage>(line) else {
        return AgentAuth::Rejected;
    };
    let Some(proof) = msg.auth.filter(|p| !p.is_empty()) else {
        return AgentAuth::Rejected;
    };
    if secret.is_empty() || server_nonce.is_empty() {
        return AgentAuth::Rejected;
    }
    if msg.v.unwrap_or(1) >= amud_protocol::AUTH_VERSION_MUTUAL {
        // A version-2 message is never checked against the old formula, so it
        // cannot be used to slip a one-way proof past a server that forbids them.
        let Some(agent_nonce) = msg.nonce.filter(|n| n.len() >= 16 && n.len() <= 128) else {
            return AgentAuth::Rejected;
        };
        let expected = amud_protocol::agent_auth_proof_v2(secret, server_nonce, &agent_nonce);
        if bool::from(expected.as_bytes().ct_eq(proof.as_bytes())) {
            return AgentAuth::Mutual {
                server_proof: amud_protocol::server_auth_proof_v2(
                    secret,
                    server_nonce,
                    &agent_nonce,
                ),
            };
        }
        return AgentAuth::Rejected;
    }
    if verify_agent_auth(secret, server_nonce, &proof) {
        AgentAuth::Legacy
    } else {
        AgentAuth::Rejected
    }
}

pub(crate) async fn hash_password_off_runtime(password: String) -> String {
    static SLOTS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    let slots = SLOTS.get_or_init(|| tokio::sync::Semaphore::new(2));
    let _permit = slots.acquire().await.ok();
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .unwrap_or_default()
}

pub(crate) fn hash_password(password: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .unwrap_or_else(|_| legacy_sha256_password(password))
}

fn legacy_sha256_password(password: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(password.as_bytes());
    hex::encode(hasher.finalize())
}

pub(crate) fn verify_password(stored_hash: &str, password: &str) -> (bool, bool) {
    if stored_hash.starts_with("$argon2") {
        let verified = PasswordHash::new(stored_hash)
            .ok()
            .and_then(|parsed| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &parsed)
                    .ok()
            })
            .is_some();
        return (verified, false);
    }

    let legacy_hash = legacy_sha256_password(password);
    let verified = stored_hash.len() == legacy_hash.len()
        && stored_hash.as_bytes().ct_eq(legacy_hash.as_bytes()).into();
    (verified, verified)
}

pub fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    if getrandom::getrandom(&mut bytes).is_ok() {
        URL_SAFE_NO_PAD.encode(bytes)
    } else {
        let seed = format!("{}:{:?}", now_epoch_secs(), Instant::now());
        hex::encode(Sha256::digest(seed.as_bytes()))
    }
}

pub(crate) fn generate_bootstrap_password() -> String {
    generate_session_token().chars().take(18).collect()
}

pub(crate) fn session_cookie(token: &str) -> String {
    let secure = if std::env::var("AMUD_SECURE_COOKIES").ok().as_deref() == Some("1") {
        "; Secure"
    } else {
        ""
    };
    format!(
        "amud_session={}; Path=/; Max-Age=86400; HttpOnly; SameSite=Strict{}",
        token, secure
    )
}

pub(crate) fn pending_2fa_cookie(token: &str) -> String {
    let secure = if std::env::var("AMUD_SECURE_COOKIES").ok().as_deref() == Some("1") {
        "; Secure"
    } else {
        ""
    };
    format!(
        "amud_2fa={}; Path=/; Max-Age=300; HttpOnly; SameSite=Strict{}",
        token, secure
    )
}

pub(crate) fn expired_pending_2fa_cookie() -> String {
    let secure = if std::env::var("AMUD_SECURE_COOKIES").ok().as_deref() == Some("1") {
        "; Secure"
    } else {
        ""
    };
    format!(
        "amud_2fa=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{}",
        secure
    )
}

pub(crate) fn pending_2fa_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get("cookie")
        .and_then(|c| c.to_str().ok())
        .and_then(|cookie_str| {
            cookie_str.split(';').map(|s| s.trim()).find_map(|s| {
                s.strip_prefix("amud_2fa=")
                    .map(|v| v.to_string())
                    .filter(|v| !v.is_empty())
            })
        })
}

pub(crate) fn expired_session_cookie() -> String {
    let secure = if std::env::var("AMUD_SECURE_COOKIES").ok().as_deref() == Some("1") {
        "; Secure"
    } else {
        ""
    };
    format!(
        "amud_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{}",
        secure
    )
}

/// Which check a failed attempt belongs to. Each stage is counted separately,
/// so hammering one of them cannot lock a user out of the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoginStage {
    /// Username and password.
    Password,
    /// The code asked for after a correct password.
    SecondFactor,
    /// Password reset, which is authorised by a code alone.
    Reset,
}

impl LoginStage {
    fn tag(self) -> &'static str {
        match self {
            LoginStage::Password => "pw",
            LoginStage::SecondFactor => "2fa",
            LoginStage::Reset => "reset",
        }
    }

    /// Failures allowed for one account from all clients together.
    ///
    /// Passwords get a generous budget: the per-client limit already stops a
    /// single source, and a low shared limit would let anyone lock an account
    /// by failing on purpose. Six-digit codes have only a million values, so
    /// there the shared limit stays as tight as the per-client one.
    fn account_limit(self) -> usize {
        match self {
            LoginStage::Password => 50,
            LoginStage::SecondFactor | LoginStage::Reset => LOGIN_MAX_PER_CLIENT,
        }
    }
}

/// Failures allowed for one account from one client.
const LOGIN_MAX_PER_CLIENT: usize = 5;
const LOGIN_WINDOW: Duration = Duration::from_secs(5 * 60);
const LOGIN_MAX_KEYS: usize = 4096;

fn login_account_key(stage: LoginStage, username: &str) -> String {
    format!("u:{}:{}", stage.tag(), username.trim().to_lowercase())
}

fn login_client_key(stage: LoginStage, username: &str, client: &str) -> String {
    format!(
        "c:{}:{}|{}",
        stage.tag(),
        crate::security::rate_limit_client_key(client),
        username.trim().to_lowercase()
    )
}

/// Whether an attempt for `username` from `client` (a client address as
/// returned by [`crate::security::client_ip`]) is currently refused.
pub(crate) fn login_rate_limited(
    login_attempts: &Mutex<HashMap<String, Vec<Instant>>>,
    stage: LoginStage,
    username: &str,
    client: &str,
) -> bool {
    let account_key = login_account_key(stage, username);
    let client_key = login_client_key(stage, username, client);
    let now = Instant::now();
    let mut attempts = login_attempts.lock().unwrap();
    attempts.retain(|_, values| {
        values.retain(|t| now.duration_since(*t) <= LOGIN_WINDOW);
        !values.is_empty()
    });
    if !attempts.contains_key(&client_key) && attempts.len() >= LOGIN_MAX_KEYS {
        return true;
    }
    let count = |key: &str| attempts.get(key).map(Vec::len).unwrap_or(0);
    count(&client_key) >= LOGIN_MAX_PER_CLIENT || count(&account_key) >= stage.account_limit()
}

pub(crate) fn record_failed_login(
    login_attempts: &Mutex<HashMap<String, Vec<Instant>>>,
    stage: LoginStage,
    username: &str,
    client: &str,
) {
    let now = Instant::now();
    let mut attempts = login_attempts.lock().unwrap();
    for key in [
        login_account_key(stage, username),
        login_client_key(stage, username, client),
    ] {
        attempts.entry(key).or_default().push(now);
    }
}

/// Forgets this client's failures for `username` after it got through.
/// The account-wide count is left to expire on its own: otherwise one success
/// would hand a fresh budget to everyone else still guessing.
pub(crate) fn clear_failed_logins(
    login_attempts: &Mutex<HashMap<String, Vec<Instant>>>,
    stage: LoginStage,
    username: &str,
    client: &str,
) {
    login_attempts
        .lock()
        .unwrap()
        .remove(&login_client_key(stage, username, client));
}
pub(crate) fn start_session_cleanup(
    sessions: Arc<RwLock<HashMap<String, Session>>>,
    share_sessions: Arc<RwLock<HashMap<String, crate::models::ShareSession>>>,
    db: Arc<std::sync::Mutex<rusqlite::Connection>>,
) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60 * 60)).await;
            let now = now_epoch_secs();
            sessions
                .write()
                .unwrap()
                .retain(|_, session| session.expires_at_epoch > now);
            share_sessions
                .write()
                .unwrap()
                .retain(|_, session| session.expires_at_epoch > now);
            let db = db.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(conn) = db.lock() {
                    crate::audit::prune_audit(&conn);
                    crate::store::prune_finished_jobs(&conn);
                }
            })
            .await;
        }
    });
}

pub(crate) fn start_pending_2fa_cleanup(
    pending: Arc<RwLock<HashMap<String, crate::models::PendingAuth>>>,
) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let now = now_epoch_secs();
            pending
                .write()
                .unwrap()
                .retain(|_, auth| auth.expires_at_epoch > now);
        }
    });
}

pub(crate) fn get_session(
    headers: &HeaderMap,
    sessions: &RwLock<HashMap<String, Session>>,
) -> Option<Session> {
    let token = headers
        .get("cookie")
        .and_then(|c| c.to_str().ok())
        .and_then(|cookie_str| {
            cookie_str
                .split(';')
                .map(|s| s.trim())
                .find(|s| s.starts_with("amud_session="))
                .map(|s| s["amud_session=".len()..].to_string())
        })?;

    let mut guard = sessions.write().unwrap();
    let session = guard.get(&token).cloned()?;
    if session.expires_at_epoch <= now_epoch_secs() {
        guard.remove(&token);
        None
    } else {
        Some(session)
    }
}

pub(crate) fn session_cookie_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get("cookie")
        .and_then(|c| c.to_str().ok())
        .and_then(|cookie_str| {
            cookie_str
                .split(';')
                .map(|s| s.trim())
                .find(|s| s.starts_with("amud_session="))
                .map(|s| s["amud_session=".len()..].to_string())
        })
}

pub(crate) fn csrf_token_for_session(
    headers: &HeaderMap,
    sessions: &RwLock<HashMap<String, Session>>,
) -> String {
    let Some(cookie_token) = session_cookie_token(headers) else {
        return String::new();
    };
    sessions
        .read()
        .unwrap()
        .get(&cookie_token)
        .map(|s| s.csrf_token.clone())
        .unwrap_or_default()
}

pub(crate) fn validate_csrf(
    headers: &HeaderMap,
    sessions: &RwLock<HashMap<String, Session>>,
    form: Option<&HashMap<String, String>>,
) -> bool {
    let provided = form
        .and_then(|f| f.get("csrf_token").map(|s| s.as_str()))
        .or_else(|| headers.get("x-csrf-token").and_then(|v| v.to_str().ok()))
        .filter(|t| !t.is_empty());
    let Some(provided) = provided else {
        return false;
    };
    let Some(cookie_token) = session_cookie_token(headers) else {
        return false;
    };
    sessions
        .read()
        .unwrap()
        .get(&cookie_token)
        .map(|s| s.csrf_token == provided)
        .unwrap_or(false)
}

pub(crate) fn csrf_forbidden_response() -> Response {
    Response::builder()
        .status(StatusCode::FORBIDDEN)
        .header("Content-Type", "application/json")
        .body(Body::from(r#"{"error":"Invalid CSRF token"}"#))
        .unwrap()
}

pub(crate) fn forbidden_admin_json() -> Response {
    Response::builder()
        .status(StatusCode::FORBIDDEN)
        .header("Content-Type", "application/json")
        .body(Body::from(r#"{"error":"Forbidden"}"#))
        .unwrap()
}

pub(crate) fn require_admin_session(
    headers: &HeaderMap,
    sessions: &RwLock<HashMap<String, Session>>,
) -> Result<Session, Box<Response>> {
    match get_session(headers, sessions) {
        Some(session) if session.role == "Admin" => Ok(session),
        _ => Err(Box::new(forbidden_admin_json())),
    }
}

pub(crate) fn valid_user_role(role: &str) -> bool {
    role == "Admin" || role == "Guest"
}

/// Prefix of session names for users signed in through LDAP.
pub(crate) const LDAP_USER_PREFIX: &str = "ldap:";
/// Prefix of session names for users signed in through OpenID Connect.
pub(crate) const OIDC_USER_PREFIX: &str = "oidc:";

/// Whether `username` belongs to an identity that came from outside AMUD.
///
/// Such names never match a row in `users`, which is what keeps an external
/// user from acting on a local account of the same name (two-factor enrolment,
/// password change, per-user boards).
pub(crate) fn is_external_username(username: &str) -> bool {
    let lower = username.trim().to_lowercase();
    lower.starts_with(LDAP_USER_PREFIX) || lower.starts_with(OIDC_USER_PREFIX)
}

/// Whether `username` may be given to a local account.
pub(crate) fn valid_local_username(username: &str) -> bool {
    let name = username.trim();
    !name.is_empty()
        && name.chars().count() <= 64
        && !name.chars().any(char::is_control)
        && !is_external_username(name)
}

#[cfg(test)]
mod agent_auth_tests {
    use super::*;

    #[test]
    fn challenge_response_roundtrip() {
        let proof = amud_protocol::agent_auth_proof("shared-secret", "nonce-abc");
        assert!(verify_agent_auth("shared-secret", "nonce-abc", &proof));
        assert!(!verify_agent_auth("shared-secret", "wrong-nonce", &proof));
        assert!(!verify_agent_auth("wrong-secret", "nonce-abc", &proof));
    }

    const AGENT_NONCE: &str = "agent-nonce-0123456789";

    fn mutual_line(secret: &str, server_nonce: &str) -> String {
        let proof = amud_protocol::agent_auth_proof_v2(secret, server_nonce, AGENT_NONCE);
        format!(r#"{{"auth":"{proof}","v":2,"nonce":"{AGENT_NONCE}"}}"#)
    }

    #[test]
    fn mutual_handshake_returns_a_server_proof_the_agent_can_check() {
        let outcome = check_agent_auth("s3cret", "srv-nonce", &mutual_line("s3cret", "srv-nonce"));
        let expected = amud_protocol::server_auth_proof_v2("s3cret", "srv-nonce", AGENT_NONCE);
        assert_eq!(
            outcome,
            AgentAuth::Mutual {
                server_proof: expected
            }
        );
    }

    #[test]
    fn mutual_handshake_rejects_wrong_secret_or_nonce() {
        let line = mutual_line("s3cret", "srv-nonce");
        assert_eq!(
            check_agent_auth("other", "srv-nonce", &line),
            AgentAuth::Rejected
        );
        assert_eq!(
            check_agent_auth("s3cret", "replayed", &line),
            AgentAuth::Rejected
        );
    }

    #[test]
    fn legacy_proof_is_reported_as_legacy_and_not_accepted_as_v2() {
        let legacy = amud_protocol::agent_auth_proof("s3cret", "srv-nonce");
        assert_eq!(
            check_agent_auth("s3cret", "srv-nonce", &format!(r#"{{"auth":"{legacy}"}}"#)),
            AgentAuth::Legacy
        );
        // The same proof labelled as version 2 must fail rather than fall back.
        assert_eq!(
            check_agent_auth(
                "s3cret",
                "srv-nonce",
                &format!(r#"{{"auth":"{legacy}","v":2,"nonce":"{AGENT_NONCE}"}}"#)
            ),
            AgentAuth::Rejected
        );
    }

    #[test]
    fn server_proof_cannot_be_replayed_as_an_agent_proof() {
        let server_proof = amud_protocol::server_auth_proof_v2("s3cret", "srv-nonce", AGENT_NONCE);
        let line = format!(r#"{{"auth":"{server_proof}","v":2,"nonce":"{AGENT_NONCE}"}}"#);
        assert_eq!(
            check_agent_auth("s3cret", "srv-nonce", &line),
            AgentAuth::Rejected
        );
    }

    #[test]
    fn one_client_cannot_lock_an_account_for_everyone() {
        let store = Mutex::new(HashMap::new());
        for _ in 0..LOGIN_MAX_PER_CLIENT {
            record_failed_login(&store, LoginStage::Password, "admin", "198.51.100.7");
        }
        assert!(login_rate_limited(
            &store,
            LoginStage::Password,
            "admin",
            "198.51.100.7"
        ));
        assert!(
            !login_rate_limited(&store, LoginStage::Password, "admin", "203.0.113.9"),
            "another client still gets its own attempts"
        );
        assert!(!login_rate_limited(
            &store,
            LoginStage::Password,
            "other",
            "198.51.100.7"
        ));
        // A success clears only that client's failures.
        clear_failed_logins(&store, LoginStage::Password, "admin", "198.51.100.7");
        assert!(!login_rate_limited(
            &store,
            LoginStage::Password,
            "admin",
            "198.51.100.7"
        ));
    }

    #[test]
    fn guesses_from_many_clients_hit_the_account_limit() {
        let store = Mutex::new(HashMap::new());
        for i in 0..50 {
            record_failed_login(
                &store,
                LoginStage::Password,
                "admin",
                &format!("198.51.100.{i}"),
            );
        }
        assert!(login_rate_limited(
            &store,
            LoginStage::Password,
            "admin",
            "203.0.113.9"
        ));
    }

    #[test]
    fn codes_are_limited_across_clients_and_stages_are_separate() {
        let store = Mutex::new(HashMap::new());
        for i in 0..LOGIN_MAX_PER_CLIENT {
            record_failed_login(
                &store,
                LoginStage::SecondFactor,
                "admin",
                &format!("198.51.100.{i}"),
            );
        }
        assert!(login_rate_limited(
            &store,
            LoginStage::SecondFactor,
            "admin",
            "203.0.113.9"
        ));
        assert!(!login_rate_limited(
            &store,
            LoginStage::Password,
            "admin",
            "203.0.113.9"
        ));
        assert!(!login_rate_limited(
            &store,
            LoginStage::Reset,
            "admin",
            "203.0.113.9"
        ));
    }

    #[test]
    fn reserved_prefixes_are_not_local_usernames() {
        assert!(valid_local_username("alice"));
        assert!(!valid_local_username("ldap:alice"));
        assert!(!valid_local_username(" OIDC:alice"));
        assert!(!valid_local_username(""));
        assert!(is_external_username("ldap:admin"));
        assert!(!is_external_username("admin"));
    }

    #[test]
    fn malformed_auth_lines_are_rejected() {
        for line in [
            "",
            "{}",
            "not json",
            r#"{"auth":""}"#,
            r#"{"auth":"x","v":2}"#,
        ] {
            assert_eq!(
                check_agent_auth("s3cret", "n", line),
                AgentAuth::Rejected,
                "{line}"
            );
        }
    }
}
