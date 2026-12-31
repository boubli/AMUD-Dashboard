//! OpenID Connect sign-in (authorization code flow with PKCE).
//!
//! A sign-in only succeeds when every check passes: the callback belongs to
//! the browser that started the flow, the provider returns an ID token issued
//! for this client and this login attempt, and the userinfo endpoint (when the
//! provider has one) describes the same subject. Anything else fails closed.

use super::imports::*;
use axum::extract::Query;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use sha2::{Digest, Sha256};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const STATE_COOKIE: &str = "amud_oidc";
const STATE_TTL_SECS: u64 = 600;
const MAX_PENDING_LOGINS: usize = 1024;
const MAX_PROVIDER_RESPONSE_BYTES: usize = 256 * 1024;
/// Tolerance for clock skew when checking token timestamps.
const CLOCK_SKEW_SECS: i64 = 120;

// ---------------------------------------------------------------------------
// Pending logins
// ---------------------------------------------------------------------------

struct PendingLogin {
    /// SHA-256 of the value held by the browser in its state cookie.
    binder_hash: String,
    nonce: String,
    pkce_verifier: String,
    expires_at: u64,
}

fn pending_logins() -> &'static Mutex<HashMap<String, PendingLogin>> {
    static PENDING: OnceLock<Mutex<HashMap<String, PendingLogin>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Stores a login attempt. Returns `false` when too many are already pending.
fn remember_login(state: String, pending: PendingLogin, now: u64) -> bool {
    let mut map = pending_logins().lock().unwrap();
    map.retain(|_, p| p.expires_at > now);
    if map.len() >= MAX_PENDING_LOGINS {
        return false;
    }
    map.insert(state, pending);
    true
}

/// Removes and returns a login attempt. Each state is good for one callback.
fn take_login(state: &str, now: u64) -> Option<PendingLogin> {
    let mut map = pending_logins().lock().unwrap();
    map.retain(|_, p| p.expires_at > now);
    map.remove(state)
}

fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

fn state_cookie(value: &str) -> String {
    let secure = if crate::auth::secure_transport_enabled() {
        "; Secure"
    } else {
        ""
    };
    // `Lax` rather than `Strict`: the provider sends the browser back with a
    // cross-site redirect, on which a Strict cookie would not be included.
    format!(
        "{STATE_COOKIE}={value}; Path=/auth/oidc; Max-Age={STATE_TTL_SECS}; HttpOnly; SameSite=Lax{secure}"
    )
}

fn expired_state_cookie() -> String {
    let secure = if crate::auth::secure_transport_enabled() {
        "; Secure"
    } else {
        ""
    };
    format!("{STATE_COOKIE}=; Path=/auth/oidc; Max-Age=0; HttpOnly; SameSite=Lax{secure}")
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(header::COOKIE)
        .and_then(|c| c.to_str().ok())
        .and_then(|cookies| {
            cookies.split(';').map(str::trim).find_map(|pair| {
                pair.strip_prefix(name)
                    .and_then(|rest| rest.strip_prefix('='))
                    .map(str::to_string)
                    .filter(|v| !v.is_empty())
            })
        })
}

// ---------------------------------------------------------------------------
// Provider metadata
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct OidcConfig {
    issuer: String,
    client_id: String,
    client_secret: String,
    redirect_uri: String,
}

#[derive(Clone)]
struct Provider {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: Option<String>,
    auth_methods: Vec<String>,
}

fn oidc_config(settings: &HashMap<String, String>) -> Option<OidcConfig> {
    let get = |key: &str| {
        settings
            .get(key)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let config = OidcConfig {
        issuer: get("oidc_issuer"),
        client_id: get("oidc_client_id"),
        client_secret: get("oidc_client_secret"),
        redirect_uri: get("oidc_redirect_uri"),
    };
    let issuer_ok = reqwest::Url::parse(&config.issuer)
        .map(|u| {
            matches!(u.scheme(), "https" | "http") && u.query().is_none() && u.fragment().is_none()
        })
        .unwrap_or(false);
    let redirect_ok = reqwest::Url::parse(&config.redirect_uri)
        .map(|u| matches!(u.scheme(), "https" | "http"))
        .unwrap_or(false);
    if !issuer_ok || !redirect_ok || config.client_id.is_empty() {
        return None;
    }
    Some(config)
}

/// Only absolute http(s) endpoints are accepted from a discovery document.
fn endpoint_url(doc: &serde_json::Value, key: &str) -> Option<String> {
    let raw = doc.get(key)?.as_str()?.trim();
    let parsed = reqwest::Url::parse(raw).ok()?;
    matches!(parsed.scheme(), "https" | "http").then(|| raw.to_string())
}

fn parse_discovery(issuer: &str, doc: &serde_json::Value) -> Result<Provider, String> {
    // The document must describe the issuer that was configured; otherwise a
    // misdirected or tampered fetch could point the flow at another provider.
    if doc.get("issuer").and_then(|v| v.as_str()) != Some(issuer) {
        return Err("discovery document names a different issuer".into());
    }
    let authorization_endpoint =
        endpoint_url(doc, "authorization_endpoint").ok_or("no authorization_endpoint")?;
    let token_endpoint = endpoint_url(doc, "token_endpoint").ok_or("no token_endpoint")?;
    if let Some(methods) = doc
        .get("code_challenge_methods_supported")
        .and_then(|v| v.as_array())
    {
        if !methods.iter().any(|m| m.as_str() == Some("S256")) {
            return Err("provider does not support PKCE S256".into());
        }
    }
    let auth_methods = doc
        .get("token_endpoint_auth_methods_supported")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(Provider {
        issuer: issuer.to_string(),
        authorization_endpoint,
        token_endpoint,
        userinfo_endpoint: endpoint_url(doc, "userinfo_endpoint"),
        auth_methods,
    })
}

fn http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            // A redirect could carry the client secret or an access token to
            // a host the operator never configured.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// Reads a JSON body, refusing oversized responses.
async fn read_json(mut response: reqwest::Response) -> Result<serde_json::Value, String> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if body.len() + chunk.len() > MAX_PROVIDER_RESPONSE_BYTES {
            return Err("provider response too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|e| e.to_string())
}

async fn discover(config: &OidcConfig) -> Result<Provider, String> {
    let url = format!(
        "{}/.well-known/openid-configuration",
        config.issuer.trim_end_matches('/')
    );
    let response = http_client()
        .get(&url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("discovery failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("discovery returned {}", response.status()));
    }
    let doc = read_json(response).await?;
    parse_discovery(&config.issuer, &doc)
}

// ---------------------------------------------------------------------------
// ID token
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct IdClaims {
    subject: String,
}

fn decode_jwt_payload(token: &str) -> Result<serde_json::Value, String> {
    let mut parts = token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("ID token is not a JWT".into());
    };
    if header.is_empty() || payload.is_empty() || signature.is_empty() {
        return Err("ID token is not a JWT".into());
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| "ID token payload is not base64url".to_string())?;
    serde_json::from_slice(&bytes).map_err(|_| "ID token payload is not JSON".to_string())
}

/// A claim that may be a single string or an array of strings.
fn string_or_list(value: Option<&serde_json::Value>) -> Vec<String> {
    match value {
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// Checks the claims of an ID token received directly from the token endpoint.
///
/// The signature is not verified. The token arrives over a TLS connection to
/// the issuer's own token endpoint in answer to this server's request, which
/// OpenID Connect Core §3.1.3.7 accepts in place of signature validation. The
/// claims still have to be checked, and they are.
fn validate_id_token(
    token: &str,
    issuer: &str,
    client_id: &str,
    nonce: &str,
    now: i64,
) -> Result<IdClaims, String> {
    let claims = decode_jwt_payload(token)?;
    let text = |key: &str| claims.get(key).and_then(|v| v.as_str());

    if text("iss") != Some(issuer) {
        return Err("ID token has the wrong issuer".into());
    }
    let audiences = string_or_list(claims.get("aud"));
    if !audiences.iter().any(|a| a == client_id) {
        return Err("ID token was not issued for this client".into());
    }
    if audiences.len() > 1 && text("azp") != Some(client_id) {
        return Err("ID token names another authorized party".into());
    }
    let exp = claims
        .get("exp")
        .and_then(|v| v.as_i64())
        .ok_or("ID token has no expiry")?;
    if exp + CLOCK_SKEW_SECS < now {
        return Err("ID token has expired".into());
    }
    if let Some(iat) = claims.get("iat").and_then(|v| v.as_i64()) {
        if iat - CLOCK_SKEW_SECS > now {
            return Err("ID token was issued in the future".into());
        }
    }
    let token_nonce = text("nonce").ok_or("ID token has no nonce")?;
    if !amud_protocol::constant_time_eq(token_nonce, nonce) {
        return Err("ID token nonce does not match this login".into());
    }
    let subject = text("sub").map(str::trim).unwrap_or_default();
    if subject.is_empty() || subject.len() > 255 {
        return Err("ID token has no usable subject".into());
    }
    Ok(IdClaims {
        subject: subject.to_string(),
    })
}

// ---------------------------------------------------------------------------
// Token exchange
// ---------------------------------------------------------------------------

/// How the client authenticates at the token endpoint.
fn use_basic_auth(methods: &[String], has_secret: bool) -> bool {
    if !has_secret {
        return false;
    }
    // `client_secret_basic` is the OpenID Connect default.
    methods.is_empty()
        || methods.iter().any(|m| m == "client_secret_basic")
        || !methods.iter().any(|m| m == "client_secret_post")
}

/// `application/x-www-form-urlencoded` encoding of one component.
fn form_encode(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

async fn exchange_code(
    config: &OidcConfig,
    provider: &Provider,
    code: &str,
    verifier: &str,
) -> Result<serde_json::Value, String> {
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", config.redirect_uri.clone()),
        ("code_verifier", verifier.to_string()),
    ];
    let basic = use_basic_auth(&provider.auth_methods, !config.client_secret.is_empty());
    if !basic {
        form.push(("client_id", config.client_id.clone()));
        if !config.client_secret.is_empty() {
            form.push(("client_secret", config.client_secret.clone()));
        }
    }
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let mut request = http_client()
        .post(&provider.token_endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(body);
    if basic {
        // RFC 6749 §2.3.1: both parts are form-encoded before base64.
        let credentials = base64::engine::general_purpose::STANDARD.encode(format!(
            "{}:{}",
            form_encode(&config.client_id),
            form_encode(&config.client_secret)
        ));
        request = request.header("Authorization", format!("Basic {credentials}"));
    }
    let response = request
        .send()
        .await
        .map_err(|e| format!("token request failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("token endpoint returned {}", response.status()));
    }
    read_json(response).await
}

async fn fetch_userinfo(endpoint: &str, access_token: &str) -> Result<serde_json::Value, String> {
    let response = http_client()
        .get(endpoint)
        .bearer_auth(access_token)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("userinfo request failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("userinfo endpoint returned {}", response.status()));
    }
    read_json(response).await
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

pub(crate) fn ensure_oidc_schema(db: &rusqlite::Connection) {
    let _ = db.execute(
        "ALTER TABLE users ADD COLUMN oidc_issuer TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = db.execute(
        "ALTER TABLE users ADD COLUMN oidc_sub TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = db.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_users_oidc ON users(oidc_issuer, oidc_sub) WHERE oidc_issuer <> ''",
        [],
    );
}

/// Display-safe fragment of a provider-supplied name.
fn username_fragment(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | '+'))
        .take(48)
        .collect();
    cleaned
}

/// Finds the local row for an OIDC identity, creating it on first sign-in, and
/// returns the name the session runs under.
///
/// Identities are keyed by issuer and subject, which the provider guarantees
/// to be stable and unique. Names such as `preferred_username` or `email` are
/// only used for display: they can be chosen or changed by the user at many
/// providers, so matching on them would let one user take over another's
/// account, including a local one.
fn resolve_oidc_user(
    db: &rusqlite::Connection,
    issuer: &str,
    subject: &str,
    display_hint: &str,
    role: &str,
) -> Option<String> {
    let existing: Option<String> = db
        .query_row(
            "SELECT username FROM users WHERE oidc_issuer = ? AND oidc_sub = ?",
            params![issuer, subject],
            |row| row.get(0),
        )
        .ok();
    if let Some(username) = existing {
        // Group membership at the provider decides the role on every sign-in.
        let _ = db.execute(
            "UPDATE users SET role = ? WHERE oidc_issuer = ? AND oidc_sub = ?",
            params![role, issuer, subject],
        );
        return Some(username);
    }
    let fragment = username_fragment(display_hint);
    let fragment = if fragment.is_empty() {
        "user"
    } else {
        &fragment
    };
    let short = &sha256_hex(&format!("{issuer}\0{subject}"))[..8];
    let username = format!("{}{fragment}-{short}", crate::auth::OIDC_USER_PREFIX);
    // Nobody can sign in to this row with a password.
    let hash = hash_password(&generate_session_token());
    db.execute(
        "INSERT INTO users (username, password_hash, role, oidc_issuer, oidc_sub) VALUES (?, ?, ?, ?, ?)",
        params![username, hash, role, issuer, subject],
    )
    .ok()?;
    Some(username)
}

/// Whether the provider's answer places the user in the admin group.
fn in_admin_group(group: &str, sources: &[&serde_json::Value]) -> bool {
    sources.iter().any(|claims| {
        ["groups", "roles"]
            .iter()
            .any(|key| string_or_list(claims.get(*key)).iter().any(|g| g == group))
    })
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

fn login_failed() -> Response {
    let mut response = Redirect::to("/login?error=1").into_response();
    if let Ok(value) = expired_state_cookie().parse() {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

fn oidc_enabled(settings: &HashMap<String, String>) -> bool {
    settings.get("oidc_enabled").map(|s| s.as_str()) == Some("1")
}

pub async fn oidc_login_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let settings = state.settings_cache.read().unwrap().clone();
    if !oidc_enabled(&settings) {
        return Redirect::to("/login").into_response();
    }
    let Some(config) = oidc_config(&settings) else {
        eprintln!(
            "OIDC: issuer, client ID or redirect URI is missing or not an absolute http(s) URL"
        );
        return login_failed();
    };
    if config.issuer.starts_with("http://") {
        eprintln!(
            "OIDC: the issuer uses plain http, so sign-in tokens travel unencrypted. Use https."
        );
    }
    let provider = match discover(&config).await {
        Ok(p) => p,
        Err(err) => {
            eprintln!("OIDC: {err}");
            return login_failed();
        }
    };

    let login_state = generate_session_token();
    let binder = generate_session_token();
    let nonce = generate_session_token();
    let pkce_verifier = generate_session_token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(pkce_verifier.as_bytes()));
    if !remember_login(
        login_state.clone(),
        PendingLogin {
            binder_hash: sha256_hex(&binder),
            nonce: nonce.clone(),
            pkce_verifier,
            expires_at: now_epoch_secs() + STATE_TTL_SECS,
        },
        now_epoch_secs(),
    ) {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .body(Body::from(
                "Too many sign-ins in progress. Try again later.",
            ))
            .unwrap();
    }

    let mut url = match reqwest::Url::parse(&provider.authorization_endpoint) {
        Ok(u) => u,
        Err(_) => return login_failed(),
    };
    // Keep any query the provider's endpoint already carries.
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &config.client_id)
        .append_pair("redirect_uri", &config.redirect_uri)
        .append_pair("scope", "openid profile email")
        .append_pair("state", &login_state)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");

    let mut response = Redirect::to(url.as_str()).into_response();
    if let Ok(value) = state_cookie(&binder).parse() {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

pub async fn oidc_callback_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let settings = state.settings_cache.read().unwrap().clone();
    if !oidc_enabled(&settings) {
        return Redirect::to("/login").into_response();
    }
    match complete_login(&state, &settings, &headers, &params).await {
        Ok(response) => response,
        Err(reason) => {
            eprintln!("OIDC sign-in refused: {reason}");
            login_failed()
        }
    }
}

async fn complete_login(
    state: &Arc<AppState>,
    settings: &HashMap<String, String>,
    headers: &HeaderMap,
    params: &HashMap<String, String>,
) -> Result<Response, String> {
    if let Some(error) = params.get("error") {
        return Err(format!("provider returned error `{error}`"));
    }
    let config = oidc_config(settings).ok_or("OIDC is not configured")?;

    // The state must be one this server issued, still unused, and presented
    // by the browser that started the flow.
    let login_state = params.get("state").map(String::as_str).unwrap_or_default();
    let pending = take_login(login_state, now_epoch_secs()).ok_or("unknown or expired state")?;
    let binder = cookie_value(headers, STATE_COOKIE).ok_or("state cookie missing")?;
    if !amud_protocol::constant_time_eq(&sha256_hex(&binder), &pending.binder_hash) {
        return Err("state cookie does not match".into());
    }
    let code = params
        .get("code")
        .map(|c| c.trim())
        .filter(|c| !c.is_empty() && c.len() <= 2048)
        .ok_or("no authorization code")?;

    let provider = discover(&config).await?;
    let tokens = exchange_code(&config, &provider, code, &pending.pkce_verifier).await?;
    let id_token = tokens
        .get("id_token")
        .and_then(|v| v.as_str())
        .ok_or("token response has no ID token")?;
    let now = now_epoch_secs() as i64;
    let claims = validate_id_token(
        id_token,
        &provider.issuer,
        &config.client_id,
        &pending.nonce,
        now,
    )?;
    let id_claims = decode_jwt_payload(id_token)?;

    // Userinfo is optional, but when it is consulted it must describe the
    // same subject as the ID token.
    let userinfo = match (&provider.userinfo_endpoint, tokens.get("access_token")) {
        (Some(endpoint), Some(access)) if access.as_str().is_some_and(|a| !a.is_empty()) => {
            let info = fetch_userinfo(endpoint, access.as_str().unwrap_or_default()).await?;
            if info.get("sub").and_then(|v| v.as_str()) != Some(claims.subject.as_str()) {
                return Err("userinfo describes a different subject".into());
            }
            Some(info)
        }
        _ => None,
    };
    let profile = userinfo.as_ref().unwrap_or(&id_claims);
    let display_hint = ["preferred_username", "email", "name"]
        .iter()
        .find_map(|key| profile.get(*key).and_then(|v| v.as_str()))
        .or_else(|| {
            ["preferred_username", "email", "name"]
                .iter()
                .find_map(|key| id_claims.get(*key).and_then(|v| v.as_str()))
        })
        .unwrap_or_default()
        .to_string();

    let admin_group = settings
        .get("oidc_admin_group")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let is_admin = admin_group
        .map(|group| in_admin_group(group, &[profile, &id_claims]))
        .unwrap_or(false);
    let default_role = settings
        .get("oidc_default_role")
        .map(|s| s.as_str())
        .unwrap_or("Guest");
    // The default role applies to everyone who can sign in at the provider, so
    // granting Admin that way is kept possible but is the operator's choice.
    let role = if is_admin || default_role == "Admin" {
        "Admin"
    } else {
        "Guest"
    };

    let issuer = provider.issuer.clone();
    let subject = claims.subject.clone();
    let role_db = role.to_string();
    let username = with_db(state.db.clone(), move |db| {
        resolve_oidc_user(db, &issuer, &subject, &display_hint, &role_db)
    })
    .await
    .ok_or("could not store the OIDC user")?;

    let headers_c = headers.clone();
    let user_c = username.clone();
    let role_c = role.to_string();
    with_db(state.db.clone(), move |db| {
        record_audit_blocking(db, &headers_c, &user_c, "login_oidc", &user_c, &role_c);
    })
    .await;

    let session = super::totp::issue_full_session(state, &username, role, false);
    // `issue_full_session` answers with a redirect to `/`. The session cookie
    // is `SameSite=Strict`, and browsers do not send Strict cookies on a
    // redirect that follows a cross-site navigation, so the first dashboard
    // load would arrive signed out. A small page that navigates on its own
    // starts a fresh same-site request instead.
    let mut cookies: Vec<_> = session
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .cloned()
        .collect();
    let location = session
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("/")
        .to_string();
    let target = escape_html(&location);
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"0;url={target}\"><title>Signed in</title></head><body><a href=\"{target}\">Continue</a></body></html>"
    );
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(html))
        .unwrap();
    for cookie in cookies.drain(..) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    if let Ok(value) = expired_state_cookie().parse() {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jwt(claims: serde_json::Value) -> String {
        format!(
            "{}.{}.{}",
            URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256"}"#),
            URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes()),
            URL_SAFE_NO_PAD.encode(b"signature")
        )
    }

    fn good_claims() -> serde_json::Value {
        serde_json::json!({
            "iss": "https://id.example",
            "aud": "amud",
            "exp": 2_000,
            "iat": 1_000,
            "nonce": "n-123",
            "sub": "subject-1"
        })
    }

    #[test]
    fn accepts_a_well_formed_token() {
        let claims = validate_id_token(
            &jwt(good_claims()),
            "https://id.example",
            "amud",
            "n-123",
            1_100,
        )
        .unwrap();
        assert_eq!(claims.subject, "subject-1");
    }

    #[test]
    fn rejects_wrong_issuer_audience_nonce_and_expiry() {
        let check = |claims: serde_json::Value| {
            validate_id_token(&jwt(claims), "https://id.example", "amud", "n-123", 1_100).is_err()
        };
        let mut c = good_claims();
        c["iss"] = "https://evil.example".into();
        assert!(check(c));
        let mut c = good_claims();
        c["aud"] = "other-client".into();
        assert!(check(c));
        let mut c = good_claims();
        c["nonce"] = "replayed".into();
        assert!(check(c));
        let mut c = good_claims();
        c.as_object_mut().unwrap().remove("nonce");
        assert!(check(c));
        let mut c = good_claims();
        c["exp"] = 500.into();
        assert!(check(c));
        let mut c = good_claims();
        c["sub"] = "".into();
        assert!(check(c));
        let mut c = good_claims();
        c["aud"] = serde_json::json!(["amud", "other"]);
        assert!(check(c), "multiple audiences need a matching azp");
    }

    #[test]
    fn rejects_tokens_that_are_not_jwts() {
        for token in ["", "abc", "a.b", "a.b.c.d", "a.!!!.c"] {
            assert!(validate_id_token(token, "https://id.example", "amud", "n", 0).is_err());
        }
    }

    #[test]
    fn discovery_must_name_the_configured_issuer() {
        let doc = serde_json::json!({
            "issuer": "https://other.example",
            "authorization_endpoint": "https://id.example/auth",
            "token_endpoint": "https://id.example/token"
        });
        assert!(parse_discovery("https://id.example", &doc).is_err());
        let mut doc = doc;
        doc["issuer"] = "https://id.example".into();
        let provider = parse_discovery("https://id.example", &doc).unwrap();
        assert!(provider.userinfo_endpoint.is_none());
        doc["token_endpoint"] = "javascript:alert(1)".into();
        assert!(parse_discovery("https://id.example", &doc).is_err());
    }

    #[test]
    fn login_state_is_single_use_and_bounded() {
        let now = 10_000;
        let pending = || PendingLogin {
            binder_hash: "h".into(),
            nonce: "n".into(),
            pkce_verifier: "v".into(),
            expires_at: now + 60,
        };
        assert!(remember_login("state-once".into(), pending(), now));
        assert!(take_login("state-once", now).is_some());
        assert!(take_login("state-once", now).is_none());
        assert!(remember_login("state-late".into(), pending(), now));
        assert!(
            take_login("state-late", now + 61).is_none(),
            "expired state"
        );
    }

    #[test]
    fn identities_are_keyed_by_subject_not_by_name() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT UNIQUE NOT NULL, password_hash TEXT NOT NULL, role TEXT NOT NULL DEFAULT 'Guest');
             INSERT INTO users (username, password_hash, role) VALUES ('admin', 'x', 'Admin');",
        )
        .unwrap();
        ensure_oidc_schema(&db);
        // A provider user calling itself "admin" gets its own account.
        let first = resolve_oidc_user(&db, "https://id.example", "s1", "admin", "Guest").unwrap();
        assert!(first.starts_with("oidc:admin-"));
        let again = resolve_oidc_user(&db, "https://id.example", "s1", "renamed", "Admin").unwrap();
        assert_eq!(first, again, "same subject keeps the same account");
        let role: String = db
            .query_row(
                "SELECT role FROM users WHERE username = ?",
                params![first],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(role, "Admin");
        // Another subject with the same display name is a different account.
        let other = resolve_oidc_user(&db, "https://id.example", "s2", "admin", "Guest").unwrap();
        assert_ne!(first, other);
        let local_role: String = db
            .query_row("SELECT role FROM users WHERE username = 'admin'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(local_role, "Admin");
    }

    #[test]
    fn client_auth_method_follows_provider_metadata() {
        assert!(use_basic_auth(&[], true));
        assert!(use_basic_auth(
            &["client_secret_post".into(), "client_secret_basic".into()],
            true
        ));
        assert!(!use_basic_auth(&["client_secret_post".into()], true));
        assert!(!use_basic_auth(&[], false));
    }
}
