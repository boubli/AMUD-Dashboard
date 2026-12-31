//! Shared reqwest clients for background pollers (avoids per-tick TLS allocator churn).

use std::time::Duration;

pub struct SharedHttpClients {
    pub strict: reqwest::Client,
    pub permissive: reqwest::Client,
    pub homelab: reqwest::Client,
}

pub fn build_shared_http_clients() -> SharedHttpClients {
    let strict = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let permissive = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let homelab = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .danger_accept_invalid_certs(true)
        .cookie_store(true)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    SharedHttpClients {
        strict,
        permissive,
        homelab,
    }
}

/// Read a response body, stopping once `max` bytes have arrived.
pub async fn read_body_capped(resp: reqwest::Response, max: usize) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len as usize > max {
            return Err(format!("response is larger than {max} bytes"));
        }
    }
    let mut out = Vec::new();
    let mut resp = resp;
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if out.len().saturating_add(chunk.len()) > max {
            return Err(format!("response is larger than {max} bytes"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub fn select_http_client(clients: &SharedHttpClients, accept_invalid: bool) -> &reqwest::Client {
    if accept_invalid {
        &clients.permissive
    } else {
        &clients.strict
    }
}
