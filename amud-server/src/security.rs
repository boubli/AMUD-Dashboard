use reqwest::Client;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Mask webhook URLs in API responses (SEC-022).
pub(crate) fn mask_webhook_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(parsed) = reqwest::Url::parse(trimmed) {
        let scheme = parsed.scheme();
        let host = parsed.host_str().unwrap_or("unknown");
        let suffix = trimmed
            .chars()
            .rev()
            .take(6)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>();
        return format!("{scheme}://{host}/…{suffix}");
    }
    if trimmed.len() <= 8 {
        return "••••••••".to_string();
    }
    format!("{}…{}", &trimmed[..4], &trimmed[trimmed.len() - 4..])
}

/// Block outbound webhook targets to localhost/metadata/link-local (SSRF mitigation).
/// When `allow_private` is true, RFC1918 LAN targets are permitted (homelab ntfy/Gotify).
pub(crate) fn url_allowed_for_webhook(raw: &str, allow_private: bool) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_lower = host.to_lowercase();
    if host_lower == "localhost" || host_lower.ends_with(".localhost") {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if allow_private {
            return !is_blocked_webhook_target_strict(ip);
        }
        return !is_blocked_webhook_target_strict(ip) && !is_private_ip(ip);
    }
    !host_lower.contains("metadata.google")
}

fn is_private_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_private(),
        std::net::IpAddr::V6(v6) => v6.is_unique_local(),
    }
}

fn is_blocked_webhook_target_strict(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.octets() == [169, 254, 169, 254]
                || v4.octets()[0] == 0
        }
        std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
    }
}

/// Block health-check requests to localhost/metadata; allow RFC1918 homelab targets (SEC-007).
pub(crate) fn url_allowed_for_health_check(raw: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_lower = host.to_lowercase();
    if host_lower == "localhost" || host_lower.ends_with(".localhost") {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return !is_blocked_health_target(ip);
    }
    // Resolve-free: also block literal metadata hostname
    !host_lower.contains("metadata.google")
}

fn is_blocked_health_target(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.octets() == [169, 254, 169, 254]
                || v4.octets()[0] == 0
        }
        std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
    }
}

/// RSS feed fetch targets: homelab-friendly (RFC1918 allowed), block loopback/metadata.
pub(crate) fn url_allowed_for_rss_feed(raw: &str) -> bool {
    url_allowed_for_health_check(raw)
}

/// Returns a trimmed feed URL when it passes RSS SSRF policy.
pub(crate) fn sanitize_rss_feed_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !url_allowed_for_rss_feed(trimmed) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Hostname for favicon proxy query params (blocks path injection / odd characters).
pub(crate) fn sanitize_favicon_host(raw: &str) -> Option<String> {
    let host = raw.trim().trim_start_matches("www.").to_lowercase();
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return None;
    }
    Some(host)
}

/// `https://{host}/favicon.ico` when host and URL pass RSS SSRF policy.
pub(crate) fn favicon_fetch_url_for_host(host: &str) -> Option<String> {
    let host = sanitize_favicon_host(host)?;
    let target = format!("https://{host}/favicon.ico");
    if url_allowed_for_rss_feed(&target) {
        Some(target)
    } else {
        None
    }
}

/// Outbound client for admin RSS features: short timeout, no redirects (SSRF mitigation).
pub(crate) fn build_rss_outbound_client(user_agent: &str, timeout_secs: u64) -> Option<Client> {
    Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(user_agent)
        .build()
        .ok()
}

/// Outbound GET only when `url` passes [`url_allowed_for_rss_feed`].
pub(crate) async fn get_rss_url_allowed(client: &Client, url: &str) -> Option<reqwest::Response> {
    if !url_allowed_for_rss_feed(url) {
        return None;
    }
    client.get(url).send().await.ok()
}

/// Only absolute http(s) links are safe for dashboard href binding.
#[cfg(feature = "rss")]
pub(crate) fn sanitize_feed_link(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(parsed) = reqwest::Url::parse(trimmed) else {
        return String::new();
    };
    match parsed.scheme() {
        "http" | "https" => trimmed.to_string(),
        _ => String::new(),
    }
}

/// Request header that carries the client address the server itself worked
/// out. The first middleware overwrites it on every request, so a value sent by
/// a client never reaches a handler.
pub(crate) const CLIENT_IP_HEADER: &str = "x-amud-client-ip";

/// An address range in CIDR form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IpRange {
    network: std::net::IpAddr,
    prefix: u8,
}

impl IpRange {
    /// Parses `10.0.0.0/8`, `fd00::/8`, or a bare address (a single host).
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let (addr, prefix) = match raw.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix.parse::<u8>().ok()?)),
            None => (raw, None),
        };
        let network = addr.parse::<std::net::IpAddr>().ok()?.to_canonical();
        let max = if network.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        (prefix <= max).then_some(Self { network, prefix })
    }

    pub(crate) fn contains(&self, ip: std::net::IpAddr) -> bool {
        use std::net::IpAddr;
        let masked_eq = |a: u128, b: u128, bits: u32, width: u32| {
            if bits == 0 {
                return true;
            }
            let shift = width - bits;
            (a >> shift) == (b >> shift)
        };
        match (self.network, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => masked_eq(
                u32::from(net) as u128,
                u32::from(ip) as u128,
                self.prefix as u32,
                32,
            ),
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                masked_eq(u128::from(net), u128::from(ip), self.prefix as u32, 128)
            }
            _ => false,
        }
    }
}

/// Proxies whose `X-Forwarded-For` header is believed.
///
/// * `AMUD_TRUSTED_PROXIES` — comma-separated addresses or CIDR ranges.
/// * `AMUD_TRUST_PROXY=1` without that list — loopback and private ranges, the
///   usual place for a reverse proxy on the same host or Docker network.
/// * Neither — no proxy is trusted and the header is ignored.
pub(crate) fn trusted_proxies_from_env(list: Option<&str>, trust_flag: bool) -> Vec<IpRange> {
    if let Some(list) = list.map(str::trim).filter(|l| !l.is_empty()) {
        return list.split(',').filter_map(IpRange::parse).collect();
    }
    if trust_flag {
        return [
            "127.0.0.0/8",
            "::1/128",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "fc00::/7",
        ]
        .iter()
        .filter_map(|r| IpRange::parse(r))
        .collect();
    }
    Vec::new()
}

fn trusted_proxies() -> &'static [IpRange] {
    static PROXIES: std::sync::OnceLock<Vec<IpRange>> = std::sync::OnceLock::new();
    PROXIES.get_or_init(|| {
        trusted_proxies_from_env(
            std::env::var("AMUD_TRUSTED_PROXIES").ok().as_deref(),
            std::env::var("AMUD_TRUST_PROXY").unwrap_or_default() == "1",
        )
    })
}

/// Works out who sent a request. The TCP peer address is the only thing a
/// client cannot forge, so it is the answer unless the peer is a trusted
/// proxy. In that case `X-Forwarded-For` is read from the right: each proxy
/// appends the address it saw, so the last entry that is not itself a trusted
/// proxy is the nearest address a trusted party vouches for. Entries further
/// left were supplied by the client and are ignored.
pub(crate) fn resolve_client_ip(
    peer: Option<std::net::IpAddr>,
    headers: &axum::http::HeaderMap,
    trusted: &[IpRange],
) -> String {
    let Some(peer) = peer.map(|ip| ip.to_canonical()) else {
        return "unknown".to_string();
    };
    let is_trusted = |ip: std::net::IpAddr| trusted.iter().any(|range| range.contains(ip));
    if !is_trusted(peer) {
        return peer.to_string();
    }
    let forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|entry| entry.trim().parse::<std::net::IpAddr>().ok())
        .map(|ip| ip.to_canonical())
        .collect::<Vec<_>>();
    if let Some(client) = forwarded.iter().rev().find(|ip| !is_trusted(**ip)) {
        return client.to_string();
    }
    headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<std::net::IpAddr>().ok())
        .map(|ip| ip.to_canonical().to_string())
        .unwrap_or_else(|| peer.to_string())
}

/// Records the client address on the request for later handlers. Called once
/// per request by the outermost middleware.
pub(crate) fn stamp_client_ip(headers: &mut axum::http::HeaderMap, peer: Option<std::net::IpAddr>) {
    let resolved = resolve_client_ip(peer, headers, trusted_proxies());
    headers.remove(CLIENT_IP_HEADER);
    if let Ok(value) = axum::http::HeaderValue::from_str(&resolved) {
        headers.insert(CLIENT_IP_HEADER, value);
    }
}

/// Client address of the request, as stamped by [`stamp_client_ip`].
pub(crate) fn client_ip(headers: &axum::http::HeaderMap) -> String {
    headers
        .get(CLIENT_IP_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string()
}

/// Key to count a client under. One IPv6 subscriber controls a whole /64, so
/// counting single IPv6 addresses would be no limit at all.
pub(crate) fn rate_limit_client_key(client: &str) -> String {
    match client.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) => {
            let prefix = u128::from(v6) >> 64;
            format!("{prefix:016x}::/64")
        }
        _ => client.to_string(),
    }
}

pub(crate) struct RateLimitConfig {
    pub max: usize,
    pub window: Duration,
}

const MAX_RATE_KEYS: usize = 4096;

pub(crate) fn rate_limit_exceeded(
    store: &Mutex<HashMap<String, Vec<Instant>>>,
    key: &str,
    max: usize,
    window: Duration,
) -> bool {
    let now = Instant::now();
    let mut attempts = store.lock().unwrap();
    attempts.retain(|_, values| {
        values.retain(|t| now.duration_since(*t) <= window);
        !values.is_empty()
    });
    if !attempts.contains_key(key) && attempts.len() >= MAX_RATE_KEYS {
        return true;
    }
    attempts.get(key).map(|v| v.len() >= max).unwrap_or(false)
}

pub(crate) fn record_rate_attempt(store: &Mutex<HashMap<String, Vec<Instant>>>, key: &str) {
    store
        .lock()
        .unwrap()
        .entry(key.to_string())
        .or_default()
        .push(Instant::now());
}

/// Returns `true` when the request is allowed.
pub(crate) fn enforce_rate_limit(
    store: &Mutex<HashMap<String, Vec<Instant>>>,
    key: &str,
    config: RateLimitConfig,
) -> bool {
    if rate_limit_exceeded(store, key, config.max, config.window) {
        return false;
    }
    record_rate_attempt(store, key);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_localhost_health_checks() {
        assert!(!url_allowed_for_health_check("http://127.0.0.1:8080"));
        assert!(!url_allowed_for_health_check("http://localhost/admin"));
        assert!(!url_allowed_for_health_check(
            "http://169.254.169.254/latest/meta-data"
        ));
    }

    #[test]
    fn allows_private_homelab_targets() {
        assert!(url_allowed_for_health_check("http://192.168.1.50:8096"));
        assert!(url_allowed_for_health_check("https://10.0.0.12:32400"));
    }

    #[test]
    fn webhook_blocks_private_ip_by_default() {
        assert!(!url_allowed_for_webhook("http://192.168.1.50:8080", false));
        assert!(!url_allowed_for_webhook("http://127.0.0.1:8080", false));
    }

    #[test]
    fn webhook_allows_private_ip_when_enabled() {
        assert!(url_allowed_for_webhook("http://192.168.1.50:8080", true));
        assert!(!url_allowed_for_webhook("http://127.0.0.1:8080", true));
    }

    #[test]
    fn masks_webhook_urls() {
        let masked =
            mask_webhook_url("https://discord.com/api/webhooks/123456789/abcdefghijklmnop");
        assert!(!masked.contains("abcdefghijklmnop"));
        assert!(masked.contains("discord.com"));
    }

    #[test]
    fn rss_feed_blocks_loopback_and_metadata() {
        assert!(!url_allowed_for_rss_feed("http://127.0.0.1/feed"));
        assert!(!url_allowed_for_rss_feed("http://localhost/feed"));
        assert!(!url_allowed_for_rss_feed(
            "http://169.254.169.254/latest/meta-data"
        ));
    }

    #[test]
    fn rss_feed_allows_homelab_and_public() {
        assert!(url_allowed_for_rss_feed("http://192.168.1.50/feed.xml"));
        assert!(url_allowed_for_rss_feed(
            "https://feeds.bbci.co.uk/news/rss.xml"
        ));
    }

    #[test]
    fn sanitize_rss_feed_url_rejects_invalid() {
        assert!(sanitize_rss_feed_url("http://127.0.0.1/feed").is_none());
        assert_eq!(
            sanitize_rss_feed_url("  https://example.com/feed.xml  ").as_deref(),
            Some("https://example.com/feed.xml")
        );
    }

    #[test]
    fn sanitize_favicon_host_rejects_invalid() {
        assert!(sanitize_favicon_host("").is_none());
        assert!(sanitize_favicon_host("evil/host").is_none());
        assert_eq!(
            sanitize_favicon_host("www.Example.COM").as_deref(),
            Some("example.com")
        );
    }

    #[test]
    fn favicon_fetch_url_blocks_loopback() {
        assert!(favicon_fetch_url_for_host("127.0.0.1").is_none());
        assert_eq!(
            favicon_fetch_url_for_host("example.com").as_deref(),
            Some("https://example.com/favicon.ico")
        );
    }

    #[cfg(feature = "rss")]
    #[test]
    fn sanitize_feed_link_strips_dangerous_schemes() {
        assert_eq!(sanitize_feed_link("javascript:alert(1)"), "");
        assert_eq!(sanitize_feed_link("data:text/html,hi"), "");
        assert_eq!(sanitize_feed_link("/relative/path"), "");
        assert_eq!(
            sanitize_feed_link("https://example.com/article"),
            "https://example.com/article"
        );
    }

    fn headers_with(pairs: &[(&str, &str)]) -> axum::http::HeaderMap {
        let mut headers = axum::http::HeaderMap::new();
        for (name, value) in pairs {
            headers.append(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        headers
    }

    fn ip(raw: &str) -> Option<std::net::IpAddr> {
        Some(raw.parse().unwrap())
    }

    #[test]
    fn forwarded_headers_are_ignored_without_a_trusted_proxy() {
        let headers = headers_with(&[("x-forwarded-for", "1.2.3.4"), ("x-real-ip", "1.2.3.4")]);
        assert_eq!(
            resolve_client_ip(ip("203.0.113.9"), &headers, &[]),
            "203.0.113.9"
        );
        // No socket address at all: nothing to go on, and the header alone is
        // not trusted.
        assert_eq!(resolve_client_ip(None, &headers, &[]), "unknown");
    }

    #[test]
    fn trusted_proxy_forwarding_reads_from_the_right() {
        let trusted = trusted_proxies_from_env(Some("10.0.0.0/8"), false);
        // The client prepended a fake address; the proxy appended the real one.
        let headers = headers_with(&[("x-forwarded-for", "1.2.3.4, 198.51.100.7")]);
        assert_eq!(
            resolve_client_ip(ip("10.0.0.2"), &headers, &trusted),
            "198.51.100.7"
        );
        // A chain of trusted proxies is skipped.
        let headers = headers_with(&[("x-forwarded-for", "198.51.100.7, 10.0.0.3")]);
        assert_eq!(
            resolve_client_ip(ip("10.0.0.2"), &headers, &trusted),
            "198.51.100.7"
        );
        // An untrusted peer cannot borrow the header.
        assert_eq!(
            resolve_client_ip(ip("192.0.2.5"), &headers, &trusted),
            "192.0.2.5"
        );
    }

    #[test]
    fn trust_flag_alone_trusts_only_local_proxies() {
        let trusted = trusted_proxies_from_env(None, true);
        let headers = headers_with(&[("x-forwarded-for", "198.51.100.7")]);
        assert_eq!(
            resolve_client_ip(ip("127.0.0.1"), &headers, &trusted),
            "198.51.100.7"
        );
        assert_eq!(
            resolve_client_ip(ip("203.0.113.9"), &headers, &trusted),
            "203.0.113.9"
        );
        assert!(trusted_proxies_from_env(None, false).is_empty());
    }

    #[test]
    fn ipv4_mapped_addresses_match_ipv4_ranges() {
        let range = IpRange::parse("127.0.0.0/8").unwrap();
        assert!(range.contains("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!range.contains("::ffff:10.0.0.1".parse().unwrap()));
        assert!(IpRange::parse("10.0.0.0/33").is_none());
        assert!(IpRange::parse("nope").is_none());
    }

    #[test]
    fn ipv6_clients_are_counted_per_64() {
        assert_eq!(
            rate_limit_client_key("2001:db8:1:2:aaaa::1"),
            rate_limit_client_key("2001:db8:1:2:bbbb::2")
        );
        assert_ne!(
            rate_limit_client_key("2001:db8:1:2::1"),
            rate_limit_client_key("2001:db8:1:3::1")
        );
        assert_eq!(rate_limit_client_key("198.51.100.7"), "198.51.100.7");
    }

    #[test]
    fn rate_limit_blocks_burst() {
        let store = Mutex::new(HashMap::new());
        assert!(enforce_rate_limit(
            &store,
            "test:127.0.0.1",
            RateLimitConfig {
                max: 2,
                window: Duration::from_secs(60),
            },
        ));
        assert!(enforce_rate_limit(
            &store,
            "test:127.0.0.1",
            RateLimitConfig {
                max: 2,
                window: Duration::from_secs(60),
            },
        ));
        assert!(!enforce_rate_limit(
            &store,
            "test:127.0.0.1",
            RateLimitConfig {
                max: 2,
                window: Duration::from_secs(60),
            },
        ));
    }
}
