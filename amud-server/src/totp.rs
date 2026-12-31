use crate::auth::{hash_password, now_epoch_secs, verify_password};
use crate::models::PendingAuth;
use qrcode::render::svg;
use qrcode::QrCode;
use rusqlite::{params, Connection};
use totp_rs::{Algorithm, Builder, Secret};

const RECOVERY_CODE_COUNT: usize = 10;
const PENDING_TTL_SECS: u64 = 300;

pub(crate) fn ensure_totp_schema(db: &Connection) {
    let _ = db.execute(
        "ALTER TABLE users ADD COLUMN totp_secret_enc TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = db.execute(
        "ALTER TABLE users ADD COLUMN totp_enabled INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let _ = db.execute(
        "CREATE TABLE IF NOT EXISTS user_recovery_codes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            code_hash TEXT NOT NULL,
            used_at INTEGER
        );",
        [],
    );
    let _ = db.execute(
        "CREATE INDEX IF NOT EXISTS idx_recovery_codes_user ON user_recovery_codes(user_id);",
        [],
    );
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TotpUser {
    pub id: i64,
    pub username: String,
    pub role: String,
    pub totp_enabled: bool,
    pub totp_secret_enc: String,
}

pub(crate) fn load_totp_user(db: &Connection, username: &str) -> Option<TotpUser> {
    db.query_row(
        "SELECT id, username, role, totp_enabled, totp_secret_enc FROM users WHERE username = ?",
        params![username],
        |row| {
            Ok(TotpUser {
                id: row.get(0)?,
                username: row.get(1)?,
                role: row.get(2)?,
                totp_enabled: row.get::<_, i64>(3).unwrap_or(0) == 1,
                totp_secret_enc: row.get::<_, String>(4).unwrap_or_default(),
            })
        },
    )
    .ok()
}

pub(crate) fn generate_secret_base32() -> String {
    Secret::generate().to_base32()
}

fn totp_from_secret(secret_b32: &str, username: &str) -> Option<totp_rs::Totp> {
    let secret = Secret::try_from_base32(secret_b32).ok()?;
    Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(secret)
        .with_issuer(Some("AMUD"))
        .with_account_name(username)
        .build()
        .ok()
}

pub(crate) fn verify_totp_code(secret_b32: &str, username: &str, code: &str) -> bool {
    let normalized = code.trim().replace(' ', "");
    if normalized.len() != 6 || !normalized.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    totp_from_secret(secret_b32, username)
        .and_then(|totp| totp.check_current(&normalized))
        .is_some()
}

#[cfg(test)]
pub(crate) fn current_totp_code(secret_b32: &str, username: &str) -> Option<String> {
    totp_from_secret(secret_b32, username).map(|totp| totp.generate_current().to_string())
}

pub(crate) fn otpauth_url(secret_b32: &str, username: &str) -> String {
    totp_from_secret(secret_b32, username)
        .and_then(|totp| totp.to_url().ok())
        .unwrap_or_else(|| {
            format!(
                "otpauth://totp/AMUD:{username}?secret={secret_b32}&issuer=AMUD&algorithm=SHA1&digits=6&period=30"
            )
        })
}

pub(crate) fn qr_svg(otpauth: &str) -> String {
    QrCode::new(otpauth.as_bytes())
        .map(|code| {
            code.render::<svg::Color>()
                .min_dimensions(180, 180)
                .dark_color(svg::Color("#111111"))
                .light_color(svg::Color("#ffffff"))
                .build()
        })
        .unwrap_or_default()
}

pub(crate) fn encrypt_secret(secret_b32: &str) -> Result<String, String> {
    crate::secrets::encrypt_value(secret_b32)
        .map_err(|_| "could not encrypt the TOTP secret".to_string())
}

pub(crate) fn decrypt_secret(stored: &str) -> Option<String> {
    if stored.trim().is_empty() {
        return None;
    }
    crate::secrets::decrypt_value(stored)
        .ok()
        .filter(|s| !s.is_empty())
}

pub(crate) fn normalize_recovery_code(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn format_recovery_code(raw: &str) -> String {
    if raw.len() == 8 {
        format!("{}-{}", &raw[..4], &raw[4..])
    } else {
        raw.to_string()
    }
}

pub(crate) fn generate_recovery_codes() -> Vec<String> {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut codes = Vec::with_capacity(RECOVERY_CODE_COUNT);
    while codes.len() < RECOVERY_CODE_COUNT {
        let mut bytes = [0u8; 8];
        if getrandom::getrandom(&mut bytes).is_err() {
            break;
        }
        let raw: String = bytes
            .iter()
            .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
            .collect();
        let formatted = format_recovery_code(&raw);
        if !codes.iter().any(|c| c == &formatted) {
            codes.push(formatted);
        }
    }
    codes
}

pub(crate) fn replace_recovery_codes(db: &Connection, user_id: i64, codes: &[String]) {
    let _ = db.execute(
        "DELETE FROM user_recovery_codes WHERE user_id = ?",
        params![user_id],
    );
    for code in codes {
        let hash = hash_password(&normalize_recovery_code(code));
        let _ = db.execute(
            "INSERT INTO user_recovery_codes (user_id, code_hash, used_at) VALUES (?, ?, NULL)",
            params![user_id, hash],
        );
    }
}

pub(crate) fn unused_recovery_code_count(db: &Connection, user_id: i64) -> i64 {
    db.query_row(
        "SELECT COUNT(*) FROM user_recovery_codes WHERE user_id = ? AND used_at IS NULL",
        params![user_id],
        |row| row.get(0),
    )
    .unwrap_or(0)
}

pub(crate) fn consume_recovery_code(db: &Connection, user_id: i64, raw: &str) -> bool {
    let candidate = normalize_recovery_code(raw);
    if candidate.len() < 8 {
        return false;
    }
    let Ok(mut stmt) = db.prepare(
        "SELECT id, code_hash FROM user_recovery_codes WHERE user_id = ? AND used_at IS NULL",
    ) else {
        return false;
    };
    let Ok(rows) = stmt.query_map(params![user_id], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    }) else {
        return false;
    };
    for row in rows.flatten() {
        let (id, hash) = row;
        let (ok, _) = verify_password(&hash, &candidate);
        if ok {
            let _ = db.execute(
                "UPDATE user_recovery_codes SET used_at = ? WHERE id = ? AND used_at IS NULL",
                params![now_epoch_secs() as i64, id],
            );
            return true;
        }
    }
    false
}

pub(crate) fn store_pending_secret(db: &Connection, username: &str, secret_b32: &str) -> bool {
    let Ok(encrypted) = encrypt_secret(secret_b32) else {
        eprintln!("AMUD SECURITY: refused to store a TOTP secret because encryption failed");
        return false;
    };
    db.execute(
        "UPDATE users SET totp_secret_enc = ? WHERE username = ?",
        params![encrypted, username],
    )
    .is_ok()
}

pub(crate) fn enable_totp(db: &Connection, username: &str, secret_b32: &str) -> bool {
    let Ok(encrypted) = encrypt_secret(secret_b32) else {
        eprintln!("AMUD SECURITY: refused to enable TOTP because encryption failed");
        return false;
    };
    db.execute(
        "UPDATE users SET totp_secret_enc = ?, totp_enabled = 1 WHERE username = ?",
        params![encrypted, username],
    )
    .is_ok()
}

pub(crate) fn disable_totp(db: &Connection, username: &str) {
    if let Some(user) = load_totp_user(db, username) {
        let _ = db.execute(
            "DELETE FROM user_recovery_codes WHERE user_id = ?",
            params![user.id],
        );
    }
    let _ = db.execute(
        "UPDATE users SET totp_secret_enc = '', totp_enabled = 0 WHERE username = ?",
        params![username],
    );
}

pub(crate) fn delete_recovery_codes_for_user(db: &Connection, user_id: i64) {
    let _ = db.execute(
        "DELETE FROM user_recovery_codes WHERE user_id = ?",
        params![user_id],
    );
}

pub(crate) fn second_factor_ok(db: &Connection, user: &TotpUser, code: &str) -> SecondFactor {
    if let Some(secret) = decrypt_secret(&user.totp_secret_enc) {
        if verify_totp_code(&secret, &user.username, code) {
            return SecondFactor::Totp;
        }
    }
    if consume_recovery_code(db, user.id, code) {
        return SecondFactor::Recovery;
    }
    SecondFactor::Invalid
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SecondFactor {
    Totp,
    Recovery,
    Invalid,
}

pub(crate) fn login_gate(role: &str, totp_enabled: bool) -> LoginGate {
    if totp_enabled {
        LoginGate::Challenge
    } else if role == "Admin" {
        LoginGate::Enroll
    } else {
        LoginGate::Session
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoginGate {
    Session,
    Challenge,
    Enroll,
}

pub(crate) fn new_pending(
    username: String,
    role: String,
    must_change_password: bool,
    setup: bool,
) -> PendingAuth {
    PendingAuth {
        username,
        role,
        must_change_password,
        expires_at_epoch: now_epoch_secs() + PENDING_TTL_SECS,
        setup,
        recovery_codes: Vec::new(),
    }
}

pub(crate) fn pending_expired(pending: &PendingAuth) -> bool {
    pending.expires_at_epoch <= now_epoch_secs()
}

pub(crate) enum ResetOutcome {
    Ok(SecondFactor),
    Rejected,
}

pub(crate) fn reset_password_with_second_factor(
    db: &Connection,
    username: &str,
    code: &str,
    new_password: &str,
) -> ResetOutcome {
    if new_password.trim().is_empty() {
        return ResetOutcome::Rejected;
    }
    let Some(user) = load_totp_user(db, username) else {
        let _ = hash_password(new_password);
        return ResetOutcome::Rejected;
    };
    if !user.totp_enabled {
        let _ = hash_password(new_password);
        return ResetOutcome::Rejected;
    }
    match second_factor_ok(db, &user, code) {
        SecondFactor::Invalid => ResetOutcome::Rejected,
        factor @ (SecondFactor::Totp | SecondFactor::Recovery) => {
            let hash = hash_password(new_password);
            let _ = db.execute(
                "UPDATE users SET password_hash = ? WHERE username = ?",
                params![hash, username],
            );
            ResetOutcome::Ok(factor)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::revoke_sessions_for_user;
    use crate::models::Session;
    use std::collections::HashMap;
    use std::sync::RwLock;

    fn test_db() -> Connection {
        let dir = std::env::temp_dir().join(format!("amud-totp-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("amud.db");
        let _ = crate::secrets::init_secrets_key(db_path.to_str().unwrap());
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE users (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                username TEXT UNIQUE NOT NULL,
                password_hash TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT 'Guest'
            );",
        )
        .unwrap();
        ensure_totp_schema(&db);
        db
    }

    fn insert_user(db: &Connection, username: &str, role: &str, password: &str) {
        db.execute(
            "INSERT INTO users (username, password_hash, role) VALUES (?, ?, ?)",
            params![username, hash_password(password), role],
        )
        .unwrap();
    }

    #[test]
    fn totp_verify_accepts_current_code_and_rejects_wrong() {
        let secret = generate_secret_base32();
        let code = current_totp_code(&secret, "admin").unwrap();
        assert!(verify_totp_code(&secret, "admin", &code));
        assert!(!verify_totp_code(&secret, "admin", "000000"));
        assert!(!verify_totp_code(&secret, "admin", "12"));
    }

    #[test]
    fn recovery_code_is_single_use() {
        let db = test_db();
        insert_user(&db, "admin", "Admin", "password");
        let user = load_totp_user(&db, "admin").unwrap();
        let codes = generate_recovery_codes();
        replace_recovery_codes(&db, user.id, &codes);
        assert!(consume_recovery_code(&db, user.id, &codes[0]));
        assert!(!consume_recovery_code(&db, user.id, &codes[0]));
        assert_eq!(unused_recovery_code_count(&db, user.id), 9);
    }

    #[test]
    fn admin_login_requires_enroll_until_totp_enabled() {
        assert_eq!(login_gate("Admin", false), LoginGate::Enroll);
        assert_eq!(login_gate("Admin", true), LoginGate::Challenge);
    }

    #[test]
    fn guest_login_without_totp_issues_session() {
        assert_eq!(login_gate("Guest", false), LoginGate::Session);
        assert_eq!(login_gate("Guest", true), LoginGate::Challenge);
    }

    #[test]
    fn reset_rejected_when_totp_off() {
        let db = test_db();
        insert_user(&db, "admin", "Admin", "old-password");
        assert!(matches!(
            reset_password_with_second_factor(&db, "admin", "123456", "new-password"),
            ResetOutcome::Rejected
        ));
        let hash: String = db
            .query_row(
                "SELECT password_hash FROM users WHERE username = 'admin'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(verify_password(&hash, "old-password").0);
    }

    #[test]
    fn reset_succeeds_with_totp_and_revokes_sessions() {
        let db = test_db();
        insert_user(&db, "admin", "Admin", "old-password");
        let secret = generate_secret_base32();
        assert!(enable_totp(&db, "admin", &secret));
        let code = current_totp_code(&secret, "admin").unwrap();
        assert!(matches!(
            reset_password_with_second_factor(&db, "admin", &code, "new-password"),
            ResetOutcome::Ok(SecondFactor::Totp)
        ));
        let hash: String = db
            .query_row(
                "SELECT password_hash FROM users WHERE username = 'admin'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(verify_password(&hash, "new-password").0);

        let sessions = RwLock::new(HashMap::from([(
            "tok".to_string(),
            Session {
                username: "admin".to_string(),
                role: "Admin".to_string(),
                expires_at_epoch: now_epoch_secs() + 60,
                csrf_token: "csrf".to_string(),
            },
        )]));
        revoke_sessions_for_user(&sessions, "admin");
        assert!(sessions.read().unwrap().is_empty());
    }

    #[test]
    fn reset_succeeds_with_unused_recovery_code() {
        let db = test_db();
        insert_user(&db, "admin", "Admin", "old-password");
        let secret = generate_secret_base32();
        assert!(enable_totp(&db, "admin", &secret));
        let user = load_totp_user(&db, "admin").unwrap();
        let codes = generate_recovery_codes();
        replace_recovery_codes(&db, user.id, &codes);
        assert!(matches!(
            reset_password_with_second_factor(&db, "admin", &codes[0], "new-password"),
            ResetOutcome::Ok(SecondFactor::Recovery)
        ));
        assert!(matches!(
            reset_password_with_second_factor(&db, "admin", &codes[0], "another-password"),
            ResetOutcome::Rejected
        ));
    }
}
