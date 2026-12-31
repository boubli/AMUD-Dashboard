use super::imports::*;
use crate::models::PendingAuth;
use crate::totp::{
    decrypt_secret, disable_totp, enable_totp, generate_recovery_codes, generate_secret_base32,
    load_totp_user, login_gate, new_pending, otpauth_url, pending_expired, qr_svg,
    replace_recovery_codes, reset_password_with_second_factor, second_factor_ok,
    store_pending_secret, unused_recovery_code_count, LoginGate, ResetOutcome, SecondFactor,
};

fn render_auth_html(
    state: &AppState,
    csp: &str,
    template: &str,
    extra: &[(&str, String)],
) -> String {
    let settings = state.settings_cache.read().unwrap().clone();
    let branding = branding_from_settings(&settings);
    let custom_css = settings.get("custom_css").map(|s| s.as_str()).unwrap_or("");
    let active_theme_id = sanitize_active_theme_id(
        settings
            .get("active_theme_id")
            .map(|s| s.as_str())
            .unwrap_or("default"),
    );
    let mut result = apply_shared_branding(
        template.to_string(),
        &BrandingRenderOptions {
            branding: &branding,
            custom_css,
            default_tagline: "Access administrative operations cockpit",
            active_theme_id: &active_theme_id,
        },
    );
    let theme_config = build_theme_scheduler_json(&settings, &branding.theme_mode);
    result = result.replace("{{theme_scheduler_config}}", &theme_config);
    for (key, value) in extra {
        result = result.replace(key, value);
    }
    apply_csp_nonce(result, csp)
}

fn redirect_with_cookies(location: &str, cookies: &[String]) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, location);
    for cookie in cookies {
        builder = builder.header(header::SET_COOKIE, cookie);
    }
    builder.body(axum::body::Body::empty()).unwrap()
}

pub(crate) fn issue_full_session(
    state: &AppState,
    username: &str,
    role: &str,
    must_change_password: bool,
) -> Response {
    let token = generate_session_token();
    let csrf_token = generate_session_token();
    {
        let mut sessions = state.sessions.write().unwrap();
        let now = now_epoch_secs();
        sessions.retain(|_, session| session.expires_at_epoch > now);
        let mut owned: Vec<(String, u64)> = sessions
            .iter()
            .filter(|(_, session)| session.username == username)
            .map(|(token, session)| (token.clone(), session.expires_at_epoch))
            .collect();
        owned.sort_by_key(|(_, exp)| *exp);
        while owned.len() >= 8 {
            if let Some((old, _)) = owned.first().cloned() {
                sessions.remove(&old);
                owned.remove(0);
            } else {
                break;
            }
        }
        if sessions.len() >= 4096 {
            if let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, session)| session.expires_at_epoch)
                .map(|(token, _)| token.clone())
            {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(
            token.clone(),
            Session {
                username: username.to_string(),
                role: role.to_string(),
                expires_at_epoch: now_epoch_secs() + 86_400,
                csrf_token,
            },
        );
    }
    let redirect_to = if must_change_password && role == "Admin" {
        "/admin/settings"
    } else {
        "/"
    };
    redirect_with_cookies(
        redirect_to,
        &[
            session_cookie(&token),
            crate::auth::expired_pending_2fa_cookie(),
        ],
    )
}

pub(crate) fn begin_pending_auth(
    state: &AppState,
    username: String,
    role: String,
    must_change_password: bool,
    setup: bool,
) -> Response {
    let token = generate_session_token();
    state.pending_2fa.write().unwrap().insert(
        token.clone(),
        new_pending(username, role, must_change_password, setup),
    );
    let location = if setup {
        "/login/2fa/setup"
    } else {
        "/login/2fa"
    };
    redirect_with_cookies(location, &[crate::auth::pending_2fa_cookie(&token)])
}

fn load_pending(state: &AppState, headers: &HeaderMap) -> Option<(String, PendingAuth)> {
    let token = crate::auth::pending_2fa_token(headers)?;
    let mut guard = state.pending_2fa.write().unwrap();
    let pending = guard.get(&token).cloned()?;
    if pending_expired(&pending) {
        guard.remove(&token);
        None
    } else {
        Some((token, pending))
    }
}

fn html_response(html: String) -> Response {
    Html(html).into_response()
}

pub async fn login_2fa_page(
    Extension(csp): Extension<CspNonce>,
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let Some((_, pending)) = load_pending(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    if pending.setup {
        return Redirect::to("/login/2fa/setup").into_response();
    }
    let error = if query.get("error").map(|s| s.as_str()) == Some("1") {
        "block"
    } else {
        "none"
    };
    html_response(render_auth_html(
        &state,
        &csp.0,
        include_str!("../../../ui/templates/login-2fa.html"),
        &[("{{error_display}}", error.to_string())],
    ))
}

pub async fn login_2fa_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    if let Some(resp) = check_api_rate_limit(&state, &headers, "login_2fa_ip", 30, 300) {
        return resp;
    }
    let Some((token, pending)) = load_pending(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    let client = client_ip(&headers);
    if login_rate_limited(
        &state.login_attempts,
        LoginStage::SecondFactor,
        &pending.username,
        &client,
    ) {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .body(axum::body::Body::from(
                "Too many failed login attempts. Try again later.",
            ))
            .unwrap();
    }
    let code = form.get("code").cloned().unwrap_or_default();
    let username = pending.username.clone();
    let outcome = with_db(state.db.clone(), move |db| {
        let Some(user) = load_totp_user(db, &username) else {
            return SecondFactor::Invalid;
        };
        second_factor_ok(db, &user, &code)
    })
    .await;

    if outcome == SecondFactor::Invalid {
        record_failed_login(
            &state.login_attempts,
            LoginStage::SecondFactor,
            &pending.username,
            &client,
        );
        return Redirect::to("/login/2fa?error=1").into_response();
    }

    clear_failed_logins(
        &state.login_attempts,
        LoginStage::SecondFactor,
        &pending.username,
        &client,
    );
    state.pending_2fa.write().unwrap().remove(&token);
    let used_recovery = outcome == SecondFactor::Recovery;
    let headers_c = headers.clone();
    let user_c = pending.username.clone();
    with_db(state.db.clone(), move |db| {
        if used_recovery {
            record_audit_blocking(db, &headers_c, &user_c, "recovery_code_used", &user_c, "");
        }
        record_audit_blocking(db, &headers_c, &user_c, "login_2fa", &user_c, "");
    })
    .await;
    issue_full_session(
        &state,
        &pending.username,
        &pending.role,
        pending.must_change_password,
    )
}

fn setup_enroll_body(secret: &str, username: &str, error: bool, language: &str) -> String {
    let url = otpauth_url(secret, username);
    let qr = qr_svg(&url);
    let err = if error {
        format!(
            r#"<div style="background:#991b1b;color:#fff;padding:0.75rem;border-radius:8px;font-size:0.85rem;text-align:center;">{}</div>"#,
            escape_html(crate::i18n::translate(language, "Invalid code"))
        )
    } else {
        String::new()
    };
    format!(
        r#"{err}
            <div class="totp-qr">{qr}</div>
            <p class="totp-secret">{secret}</p>
            <form action="/login/2fa/setup" method="POST" style="display:flex;flex-direction:column;gap:1rem;">
                <div class="form-group">
                    <label for="code">{code_label}</label>
                    <input type="text" id="code" name="code" class="form-control" required>
                </div>
                <button type="submit" class="btn btn-primary">{confirm}</button>
            </form>"#,
        secret = escape_html(secret),
        code_label = escape_html(crate::i18n::translate(language, "Authentication code")),
        confirm = escape_html(crate::i18n::translate(language, "Confirm and enable")),
    )
}

fn setup_recovery_body(codes: &[String], language: &str) -> String {
    let items = codes
        .iter()
        .map(|c| format!("<li>{}</li>", escape_html(c)))
        .collect::<String>();
    format!(
        r#"<p style="font-size:0.85rem;">{}</p>
            <ul class="recovery-list">{items}</ul>
            <form action="/login/2fa/setup/complete" method="POST">
                <button type="submit" class="btn btn-primary" style="width:100%;">{}</button>
            </form>"#,
        escape_html(crate::i18n::translate(
            language,
            "Save these recovery codes now. They are shown only once."
        )),
        escape_html(crate::i18n::translate(language, "Continue")),
    )
}

pub async fn login_2fa_setup_page(
    Extension(csp): Extension<CspNonce>,
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let Some((token, pending)) = load_pending(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    if !pending.setup && pending.recovery_codes.is_empty() {
        return Redirect::to("/login/2fa").into_response();
    }
    let settings = state.settings_cache.read().unwrap().clone();
    let language = branding_from_settings(&settings).ui_language;
    if !pending.recovery_codes.is_empty() {
        let html = render_auth_html(
            &state,
            &csp.0,
            include_str!("../../../ui/templates/login-2fa-setup.html"),
            &[
                (
                    "{{page_title}}",
                    escape_html(crate::i18n::translate(&language, "Recovery codes")),
                ),
                (
                    "{{page_help}}",
                    escape_html(crate::i18n::translate(
                        &language,
                        "Store these codes somewhere safe. Each code works once.",
                    )),
                ),
                (
                    "{{setup_body}}",
                    setup_recovery_body(&pending.recovery_codes, &language),
                ),
            ],
        );
        return html_response(html);
    }

    let username = pending.username.clone();
    let secret = with_db(state.db.clone(), move |db| {
        if let Some(user) = load_totp_user(db, &username) {
            if let Some(existing) = decrypt_secret(&user.totp_secret_enc) {
                if !user.totp_enabled {
                    return Some(existing);
                }
            }
        }
        let secret = generate_secret_base32();
        if !store_pending_secret(db, &username, &secret) {
            return None;
        }
        Some(secret)
    })
    .await;
    let Some(secret) = secret else {
        return Redirect::to("/login").into_response();
    };
    let _ = token;
    let error = query.get("error").map(|s| s.as_str()) == Some("1");
    html_response(render_auth_html(
        &state,
        &csp.0,
        include_str!("../../../ui/templates/login-2fa-setup.html"),
        &[
            (
                "{{page_title}}",
                escape_html(crate::i18n::translate(
                    &language,
                    "Set up two-factor authentication",
                )),
            ),
            (
                "{{page_help}}",
                escape_html(crate::i18n::translate(
                    &language,
                    "Scan the QR code with your authenticator app, then enter the 6-digit code.",
                )),
            ),
            (
                "{{setup_body}}",
                setup_enroll_body(&secret, &pending.username, error, &language),
            ),
        ],
    ))
}

pub async fn login_2fa_setup_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    if let Some(resp) = check_api_rate_limit(&state, &headers, "login_2fa_ip", 30, 300) {
        return resp;
    }
    let Some((token, pending)) = load_pending(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    let client = client_ip(&headers);
    if login_rate_limited(
        &state.login_attempts,
        LoginStage::SecondFactor,
        &pending.username,
        &client,
    ) {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .body(axum::body::Body::from(
                "Too many failed login attempts. Try again later.",
            ))
            .unwrap();
    }
    let code = form.get("code").cloned().unwrap_or_default();
    let username = pending.username.clone();
    let confirmed = with_db(state.db.clone(), move |db| {
        let user = load_totp_user(db, &username)?;
        let secret = decrypt_secret(&user.totp_secret_enc)?;
        if !crate::totp::verify_totp_code(&secret, &user.username, &code) {
            return None;
        }
        if !enable_totp(db, &user.username, &secret) {
            return None;
        }
        let codes = generate_recovery_codes();
        replace_recovery_codes(db, user.id, &codes);
        Some(codes)
    })
    .await;
    let Some(codes) = confirmed else {
        record_failed_login(
            &state.login_attempts,
            LoginStage::SecondFactor,
            &pending.username,
            &client,
        );
        return Redirect::to("/login/2fa/setup?error=1").into_response();
    };
    clear_failed_logins(
        &state.login_attempts,
        LoginStage::SecondFactor,
        &pending.username,
        &client,
    );
    if let Some(entry) = state.pending_2fa.write().unwrap().get_mut(&token) {
        entry.recovery_codes = codes;
        entry.setup = false;
    }
    let headers_c = headers.clone();
    let user_c = pending.username.clone();
    with_db(state.db.clone(), move |db| {
        record_audit_blocking(db, &headers_c, &user_c, "totp_enabled", &user_c, "");
    })
    .await;
    Redirect::to("/login/2fa/setup").into_response()
}

pub async fn login_2fa_setup_complete(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let Some((token, pending)) = load_pending(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    if pending.recovery_codes.is_empty() {
        return Redirect::to("/login/2fa/setup").into_response();
    }
    state.pending_2fa.write().unwrap().remove(&token);
    issue_full_session(
        &state,
        &pending.username,
        &pending.role,
        pending.must_change_password,
    )
}

pub async fn reset_password_page(
    Extension(csp): Extension<CspNonce>,
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let settings = state.settings_cache.read().unwrap().clone();
    let language = branding_from_settings(&settings).ui_language;
    let error = query.get("error").map(|s| s.as_str()).unwrap_or("");
    let (error_display, error_text, success_display) = if error == "1" || error == "disabled" {
        (
            "block",
            crate::i18n::translate(&language, "Invalid username or code"),
            "none",
        )
    } else {
        (
            "none",
            crate::i18n::translate(&language, "Invalid username or code"),
            "none",
        )
    };
    let success_display = if query.get("ok").map(|s| s.as_str()) == Some("1") {
        "block"
    } else {
        success_display
    };
    html_response(render_auth_html(
        &state,
        &csp.0,
        include_str!("../../../ui/templates/reset-password.html"),
        &[
            ("{{error_display}}", error_display.to_string()),
            ("{{error_text}}", escape_html(error_text)),
            ("{{success_display}}", success_display.to_string()),
        ],
    ))
}

pub async fn reset_password_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    if let Some(resp) = check_api_rate_limit(&state, &headers, "reset_ip", 10, 300) {
        return resp;
    }
    let username = form
        .get("username")
        .cloned()
        .unwrap_or_default()
        .trim()
        .to_string();
    let code = form.get("code").cloned().unwrap_or_default();
    let new_password = form.get("new_password").cloned().unwrap_or_default();
    let client = client_ip(&headers);
    if login_rate_limited(&state.login_attempts, LoginStage::Reset, &username, &client) {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .body(axum::body::Body::from(
                "Too many failed login attempts. Try again later.",
            ))
            .unwrap();
    }

    let username_db = username.clone();
    let outcome = with_db(state.db.clone(), move |db| {
        reset_password_with_second_factor(db, &username_db, &code, &new_password)
    })
    .await;
    let ResetOutcome::Ok(factor) = outcome else {
        record_failed_login(&state.login_attempts, LoginStage::Reset, &username, &client);
        return Redirect::to("/reset-password?error=1").into_response();
    };
    clear_failed_logins(&state.login_attempts, LoginStage::Reset, &username, &client);
    revoke_sessions_for_user(&state.sessions, &username);
    let headers_c = headers.clone();
    let user_c = username.clone();
    with_db(state.db.clone(), move |db| {
        if factor == SecondFactor::Recovery {
            record_audit_blocking(db, &headers_c, &user_c, "recovery_code_used", &user_c, "");
        }
        record_audit_blocking(db, &headers_c, &user_c, "password_reset", &user_c, "");
    })
    .await;
    Redirect::to("/reset-password?ok=1").into_response()
}

pub async fn account_security_page(
    Extension(csp): Extension<CspNonce>,
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let Some(session) = get_session(&headers, &state.sessions) else {
        return Redirect::to("/login").into_response();
    };
    if session.role == "Admin" {
        return Redirect::to("/admin/settings?tab=security").into_response();
    }
    let csrf = csrf_token_for_session(&headers, &state.sessions);
    html_response(render_auth_html(
        &state,
        &csp.0,
        include_str!("../../../ui/templates/account-security.html"),
        &[(
            "{{csrf_json}}",
            serde_json::to_string(&csrf).unwrap_or_else(|_| "\"\"".to_string()),
        )],
    ))
}

fn require_session_csrf(
    headers: &HeaderMap,
    state: &AppState,
    form: &HashMap<String, String>,
) -> Result<Session, Box<Response>> {
    let Some(session) = get_session(headers, &state.sessions) else {
        return Err(Box::new(api_json(
            StatusCode::UNAUTHORIZED,
            serde_json::json!({"error": "Unauthorized"}),
        )));
    };
    if !validate_csrf(headers, &state.sessions, Some(form)) {
        return Err(Box::new(csrf_forbidden_response()));
    }
    Ok(session)
}

pub async fn totp_status_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let Some(session) = get_session(&headers, &state.sessions) else {
        return api_json(
            StatusCode::UNAUTHORIZED,
            serde_json::json!({"error": "Unauthorized"}),
        );
    };
    let username = session.username.clone();
    let status = with_db(state.db.clone(), move |db| {
        load_totp_user(db, &username).map(|user| {
            serde_json::json!({
                "enabled": user.totp_enabled,
                "role": user.role,
                "recovery_remaining": unused_recovery_code_count(db, user.id),
            })
        })
    })
    .await;
    match status {
        Some(value) => api_json(StatusCode::OK, value),
        None => api_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "Local account required"}),
        ),
    }
}

pub async fn totp_setup_start_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let session = match require_session_csrf(&headers, &state, &form) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let username = session.username.clone();
    let started = with_db(state.db.clone(), move |db| {
        let user = load_totp_user(db, &username)?;
        if user.totp_enabled {
            return None;
        }
        let secret = decrypt_secret(&user.totp_secret_enc).unwrap_or_else(generate_secret_base32);
        if !store_pending_secret(db, &user.username, &secret) {
            return None;
        }
        let url = otpauth_url(&secret, &user.username);
        Some(serde_json::json!({
            "secret": secret,
            "qr_svg": qr_svg(&url),
        }))
    })
    .await;
    match started {
        Some(value) => api_json(StatusCode::OK, value),
        None => api_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "Two-factor authentication is already enabled"}),
        ),
    }
}

pub async fn totp_setup_confirm_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let session = match require_session_csrf(&headers, &state, &form) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let code = form.get("code").cloned().unwrap_or_default();
    let username = session.username.clone();
    let confirmed = with_db(state.db.clone(), move |db| {
        let user = load_totp_user(db, &username)?;
        if user.totp_enabled {
            return None;
        }
        let secret = decrypt_secret(&user.totp_secret_enc)?;
        if !crate::totp::verify_totp_code(&secret, &user.username, &code) {
            return None;
        }
        if !enable_totp(db, &user.username, &secret) {
            return None;
        }
        let codes = generate_recovery_codes();
        replace_recovery_codes(db, user.id, &codes);
        Some(codes)
    })
    .await;
    match confirmed {
        Some(codes) => {
            let headers_c = headers.clone();
            let user_c = session.username.clone();
            with_db(state.db.clone(), move |db| {
                record_audit_blocking(db, &headers_c, &user_c, "totp_enabled", &user_c, "");
            })
            .await;
            api_json(
                StatusCode::OK,
                serde_json::json!({ "recovery_codes": codes }),
            )
        }
        None => api_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "Invalid code"}),
        ),
    }
}

fn password_and_code_ok(
    db: &rusqlite::Connection,
    username: &str,
    password: &str,
    code: &str,
) -> bool {
    let Ok(hash) = db.query_row(
        "SELECT password_hash FROM users WHERE username = ?",
        params![username],
        |row| row.get::<_, String>(0),
    ) else {
        return false;
    };
    if !verify_password(&hash, password).0 {
        return false;
    }
    let Some(user) = load_totp_user(db, username) else {
        return false;
    };
    second_factor_ok(db, &user, code) != SecondFactor::Invalid
}

pub async fn totp_disable_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let session = match require_session_csrf(&headers, &state, &form) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    if session.role == "Admin" {
        return api_json(
            StatusCode::FORBIDDEN,
            serde_json::json!({"error": "Admin accounts cannot disable two-factor authentication"}),
        );
    }
    let password = form.get("password").cloned().unwrap_or_default();
    let code = form.get("code").cloned().unwrap_or_default();
    let username = session.username.clone();
    let ok = with_db(state.db.clone(), move |db| {
        if !password_and_code_ok(db, &username, &password, &code) {
            return false;
        }
        disable_totp(db, &username);
        true
    })
    .await;
    if !ok {
        return api_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "Invalid code"}),
        );
    }
    let headers_c = headers.clone();
    let user_c = session.username.clone();
    with_db(state.db.clone(), move |db| {
        record_audit_blocking(db, &headers_c, &user_c, "totp_disabled", &user_c, "");
    })
    .await;
    api_json(StatusCode::OK, serde_json::json!({"success": true}))
}

pub async fn totp_rotate_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let session = match require_session_csrf(&headers, &state, &form) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    if session.role != "Admin" {
        return api_json(
            StatusCode::FORBIDDEN,
            serde_json::json!({"error": "Forbidden"}),
        );
    }
    let password = form.get("password").cloned().unwrap_or_default();
    let code = form.get("code").cloned().unwrap_or_default();
    let username = session.username.clone();
    let rotated = with_db(state.db.clone(), move |db| {
        if !password_and_code_ok(db, &username, &password, &code) {
            return None;
        }
        let _ = db.execute(
            "UPDATE users SET totp_enabled = 0 WHERE username = ?",
            params![&username],
        );
        let secret = generate_secret_base32();
        if !store_pending_secret(db, &username, &secret) {
            return None;
        }
        let url = otpauth_url(&secret, &username);
        Some(serde_json::json!({
            "secret": secret,
            "qr_svg": qr_svg(&url),
        }))
    })
    .await;
    match rotated {
        Some(value) => {
            let headers_c = headers.clone();
            let user_c = session.username.clone();
            with_db(state.db.clone(), move |db| {
                record_audit_blocking(db, &headers_c, &user_c, "totp_rotated", &user_c, "");
            })
            .await;
            api_json(StatusCode::OK, value)
        }
        None => api_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "Invalid code"}),
        ),
    }
}

pub async fn totp_recovery_regen_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let session = match require_session_csrf(&headers, &state, &form) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let password = form.get("password").cloned().unwrap_or_default();
    let code = form.get("code").cloned().unwrap_or_default();
    let username = session.username.clone();
    let codes = with_db(state.db.clone(), move |db| {
        if !password_and_code_ok(db, &username, &password, &code) {
            return None;
        }
        let user = load_totp_user(db, &username)?;
        let codes = generate_recovery_codes();
        replace_recovery_codes(db, user.id, &codes);
        Some(codes)
    })
    .await;
    match codes {
        Some(codes) => api_json(
            StatusCode::OK,
            serde_json::json!({ "recovery_codes": codes }),
        ),
        None => api_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "Invalid code"}),
        ),
    }
}

pub(crate) fn gate_local_login(
    state: &AppState,
    username: &str,
    role: &str,
    must_change_password: bool,
    totp_enabled: bool,
) -> Response {
    match login_gate(role, totp_enabled) {
        LoginGate::Session => issue_full_session(state, username, role, must_change_password),
        LoginGate::Challenge => begin_pending_auth(
            state,
            username.to_string(),
            role.to_string(),
            must_change_password,
            false,
        ),
        LoginGate::Enroll => begin_pending_auth(
            state,
            username.to_string(),
            role.to_string(),
            must_change_password,
            true,
        ),
    }
}
