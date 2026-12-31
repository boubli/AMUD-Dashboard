//! LDAP bind authentication (Homarr parity).

use ldap3::{LdapConnAsync, Scope, SearchEntry};

pub struct LdapSettings {
    pub enabled: bool,
    pub url: String,
    pub bind_dn: String,
    pub bind_password: String,
    pub base_dn: String,
    pub user_filter: String,
}

pub fn ldap_settings_from_map(
    settings: &std::collections::HashMap<String, String>,
) -> LdapSettings {
    LdapSettings {
        enabled: settings
            .get("ldap_enabled")
            .map(|s| s == "1")
            .unwrap_or(false),
        url: settings.get("ldap_url").cloned().unwrap_or_default(),
        bind_dn: settings.get("ldap_bind_dn").cloned().unwrap_or_default(),
        bind_password: settings
            .get("ldap_bind_password")
            .cloned()
            .unwrap_or_default(),
        base_dn: settings.get("ldap_base_dn").cloned().unwrap_or_default(),
        user_filter: settings
            .get("ldap_user_filter")
            .cloned()
            .unwrap_or_else(|| "(uid={username})".to_string()),
    }
}

/// Escapes a value for use inside an LDAP search filter (RFC 4515 §3).
///
/// Without this a login name such as `*` or `a)(uid=*` rewrites the filter and
/// can select a different directory entry than the one the user named.
pub(crate) fn escape_filter_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '*' => out.push_str("\\2a"),
            '(' => out.push_str("\\28"),
            ')' => out.push_str("\\29"),
            '\\' => out.push_str("\\5c"),
            '\0' => out.push_str("\\00"),
            other => out.push(other),
        }
    }
    out
}

/// Name an LDAP-authenticated session runs under. The prefix keeps directory
/// users apart from local accounts: a directory user who happens to be called
/// `admin` must not be treated as the local `admin`.
pub(crate) fn session_username(login: &str) -> String {
    format!(
        "{}{}",
        crate::auth::LDAP_USER_PREFIX,
        login.trim().to_lowercase()
    )
}
pub async fn ldap_authenticate(
    cfg: &LdapSettings,
    username: &str,
    password: &str,
) -> Result<(), String> {
    if !cfg.enabled || cfg.url.is_empty() || cfg.base_dn.is_empty() {
        return Err("LDAP not configured".into());
    }
    let (conn, mut ldap) = LdapConnAsync::new(cfg.url.as_str())
        .await
        .map_err(|e| format!("LDAP connect: {e}"))?;
    ldap3::drive!(conn);
    if !cfg.bind_dn.is_empty() {
        ldap.simple_bind(&cfg.bind_dn, &cfg.bind_password)
            .await
            .map_err(|e| format!("LDAP service bind: {e}"))?
            .success()
            .map_err(|e| format!("LDAP service bind failed: {e}"))?;
    }
    // An empty password would turn the user bind below into an anonymous
    // bind, which most directories accept for any DN.
    if username.trim().is_empty() || password.is_empty() {
        return Err("LDAP credentials missing".into());
    }
    let filter = cfg
        .user_filter
        .replace("{username}", &escape_filter_value(username));
    let (rs, _) = ldap
        .search(&cfg.base_dn, Scope::Subtree, &filter, vec!["dn"])
        .await
        .map_err(|e| format!("LDAP search: {e}"))?
        .success()
        .map_err(|e| format!("LDAP search failed: {e}"))?;
    let entry = rs
        .into_iter()
        .next()
        .map(SearchEntry::construct)
        .map(|e| e.dn)
        .filter(|dn| !dn.is_empty())
        .ok_or_else(|| "LDAP user not found".to_string())?;
    ldap.simple_bind(&entry, password)
        .await
        .map_err(|e| format!("LDAP user bind: {e}"))?
        .success()
        .map_err(|e| format!("LDAP auth failed: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_metacharacters_are_escaped() {
        assert_eq!(escape_filter_value("alice"), "alice");
        assert_eq!(escape_filter_value("*"), "\\2a");
        assert_eq!(escape_filter_value("a)(uid=*"), "a\\29\\28uid=\\2a");
        assert_eq!(escape_filter_value("dom\\user"), "dom\\5cuser");
        assert_eq!(escape_filter_value("nul\0byte"), "nul\\00byte");
    }

    #[test]
    fn non_ascii_names_are_kept_intact() {
        assert_eq!(escape_filter_value("zoë"), "zoë");
        assert_eq!(escape_filter_value("名前(1)"), "名前\\281\\29");
    }

    #[test]
    fn injected_filter_cannot_widen_the_search() {
        let filter = "(uid={username})".replace("{username}", &escape_filter_value("x)(|(uid=*"));
        assert_eq!(filter, "(uid=x\\29\\28|\\28uid=\\2a)");
        // One opening and one closing parenthesis remain: a single assertion.
        assert_eq!(filter.matches('(').count(), 1);
        assert_eq!(filter.matches(')').count(), 1);
    }

    #[test]
    fn ldap_sessions_are_named_apart_from_local_accounts() {
        assert_eq!(session_username(" Admin "), "ldap:admin");
    }
}
