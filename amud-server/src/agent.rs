use crate::auth::{agent_challenge_nonce, check_agent_auth, AgentAuth};
use crate::db::{load_active_webhooks_for_event, with_db};
use crate::models::{
    ActionResult, ActionResultMsg, AgentCommandHandle, AgentTelemetry, AppState, NodeMeta,
    PveTestResult,
};
use crate::webhooks::{check_container_alerts, send_webhook_notification};
use amud_protocol::{AUTH_TIMEOUT_SECS, MAX_LINE_BYTES, MAX_PREAUTH_LINE_BYTES};
use serde::Deserialize;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::Path as FilePath;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener as TokioTcpListener;
#[cfg(unix)]
use tokio::net::UnixListener as TokioUnixListener;

const NODE_STALE_SECS: u64 = 300;
const MAX_AGENT_TCP_CONNECTIONS: usize = 64;
/// Local agents connect once each; this only has to stop a local process from
/// opening sockets without limit.
#[cfg(unix)]
const MAX_AGENT_UDS_CONNECTIONS: usize = 32;
/// Lines waiting to be written to one agent. Commands are small and rare, so a
/// full queue means the agent has stopped reading.
const AGENT_COMMAND_QUEUE: usize = 256;
/// A write that makes no progress for this long means the peer is gone.
const AGENT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// How an agent reached the server.
#[derive(Clone, Copy)]
struct Transport {
    label: &'static str,
    /// See [`AgentCommandHandle::confidential`].
    confidential: bool,
}

fn env_flag(name: &str) -> Option<bool> {
    match std::env::var(name)
        .ok()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "1" | "true" | "yes" => Some(true),
        "0" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// Agents from before the mutual handshake prove themselves one way only. They
/// are still accepted, with a warning, so a dashboard can be upgraded before
/// its remote agents. Set `AMUD_AGENT_LEGACY_AUTH=0` once every agent is current.
fn legacy_agent_auth_allowed() -> bool {
    env_flag("AMUD_AGENT_LEGACY_AUTH").unwrap_or(true)
}

/// Reads one `\n`-terminated line into `buf`, without the newline. Returns
/// `Ok(false)` at end of stream and an error as soon as the line would exceed
/// `max` bytes, so a peer cannot make the server buffer an unbounded line.
async fn read_capped_line<R>(reader: &mut R, buf: &mut Vec<u8>, max: usize) -> std::io::Result<bool>
where
    R: AsyncBufRead + Unpin,
{
    buf.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(false);
        }
        let newline = available.iter().position(|b| *b == b'\n');
        let chunk = &available[..newline.unwrap_or(available.len())];
        if buf.len() + chunk.len() > max {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("line longer than {max} bytes"),
            ));
        }
        buf.extend_from_slice(chunk);
        let consumed = newline.map(|pos| pos + 1).unwrap_or(available.len());
        reader.consume(consumed);
        if newline.is_some() {
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(true);
        }
    }
}

fn evict_stale_nodes(state: &AppState, now: u64) {
    let stale: Vec<String> = state
        .node_last_seen
        .read()
        .unwrap()
        .iter()
        .filter(|(_, &seen)| now.saturating_sub(seen) > NODE_STALE_SECS)
        .map(|(tag, _)| tag.clone())
        .collect();
    if stale.is_empty() {
        return;
    }
    let mut nodes = state.telemetry_by_node.write().unwrap();
    let mut seen = state.node_last_seen.write().unwrap();
    let mut meta = state.nodes_meta.write().unwrap();
    let sessions = state.agent_sessions.lock().unwrap();
    for tag in stale {
        if sessions.contains_key(&tag) {
            continue;
        }
        nodes.remove(&tag);
        seen.remove(&tag);
        meta.remove(&tag);
    }
}

fn sync_agent_connected_flag_with_webhook(state: &Arc<AppState>) {
    let any = !state.agent_sessions.lock().unwrap().is_empty();
    let was = {
        let mut lock = state.agent_connected.write().unwrap();
        let old = *lock;
        *lock = any;
        old
    };
    if was != any {
        fire_agent_connection_webhook(state.clone(), any);
    }
}

pub(crate) fn agent_session_for(state: &AppState, node_tag: &str) -> Option<AgentCommandHandle> {
    let tag = if node_tag.trim().is_empty() {
        "Local"
    } else {
        node_tag.trim()
    };
    state.agent_sessions.lock().unwrap().get(tag).cloned()
}

/// Prefer `Local`, else the first connected session (for discover / PVE test).
pub(crate) fn any_agent_session(state: &AppState) -> Option<AgentCommandHandle> {
    let sessions = state.agent_sessions.lock().unwrap();
    if let Some(h) = sessions.get("Local") {
        return Some(h.clone());
    }
    sessions.values().next().cloned()
}

/// Session to use for a Proxmox request: the named node, else a connected node
/// that reports the `proxmox` capability, else the usual default.
pub(crate) fn agent_session_for_pve(
    state: &AppState,
    node_tag: Option<&str>,
) -> Option<(String, AgentCommandHandle)> {
    if let Some(tag) = node_tag.map(str::trim).filter(|t| !t.is_empty()) {
        return agent_session_for(state, tag).map(|h| (tag.to_string(), h));
    }
    let sessions = state.agent_sessions.lock().unwrap();
    let meta = state.nodes_meta.read().unwrap();
    let is_pve = |tag: &str| {
        meta.get(tag)
            .map(|node| node.capabilities.iter().any(|c| c == "proxmox"))
            .unwrap_or(false)
    };
    let mut tags: Vec<&String> = sessions.keys().collect();
    // Stable choice: a Proxmox node first, `Local` before other tags.
    tags.sort_by_key(|tag| (!is_pve(tag), tag.as_str() != "Local", (*tag).clone()));
    tags.first()
        .map(|tag| ((*tag).clone(), sessions[*tag].clone()))
}

pub(crate) fn agent_session_for_or_any(
    state: &AppState,
    node_tag: Option<&str>,
) -> Option<AgentCommandHandle> {
    if let Some(tag) = node_tag.map(str::trim).filter(|t| !t.is_empty()) {
        return agent_session_for(state, tag);
    }
    any_agent_session(state)
}

pub(crate) fn register_agent_session_arc(
    state: &Arc<AppState>,
    node_tag: &str,
    handle: AgentCommandHandle,
    capabilities: Vec<String>,
    platform: String,
    address: String,
) -> Result<(), String> {
    let tag = node_tag.trim();
    if tag.is_empty() {
        return Err("node_tag is required".into());
    }
    // The tag ends up in URLs, DOM attributes and database keys, and the other
    // two fields are shown to admins, so none of them is taken as sent.
    if !amud_protocol::valid_node_tag(tag) {
        return Err(
            "node_tag must be 1-64 characters: letters, digits, '.', '_', '-' or single spaces"
                .into(),
        );
    }
    let capabilities = amud_protocol::sanitize_capabilities(&capabilities);
    let platform = amud_protocol::sanitize_platform(&platform);
    let address = sanitize_node_address(&address);
    {
        let mut sessions = state.agent_sessions.lock().unwrap();
        if let Some(existing) = sessions.get(tag) {
            if existing.id != handle.id {
                return Err(format!("node_tag '{tag}' is already connected"));
            }
        }
        sessions.retain(|_, h| h.id != handle.id);
        sessions.insert(tag.to_string(), handle);
    }
    let now = crate::auth::now_epoch_secs();
    state
        .node_last_seen
        .write()
        .unwrap()
        .insert(tag.to_string(), now);
    state.nodes_meta.write().unwrap().insert(
        tag.to_string(),
        NodeMeta {
            connected: true,
            last_seen: now,
            capabilities,
            platform,
            address,
        },
    );
    sync_agent_connected_flag_with_webhook(state);
    Ok(())
}

pub(crate) fn unregister_agent_session_arc(state: &Arc<AppState>, conn_id: u64) {
    let mut removed_tag: Option<String> = None;
    {
        let mut sessions = state.agent_sessions.lock().unwrap();
        let tag = sessions
            .iter()
            .find(|(_, h)| h.id == conn_id)
            .map(|(t, _)| t.clone());
        if let Some(tag) = tag {
            sessions.remove(&tag);
            removed_tag = Some(tag);
        }
    }
    if let Some(tag) = removed_tag {
        if let Some(meta) = state.nodes_meta.write().unwrap().get_mut(&tag) {
            meta.connected = false;
        }
        println!("AMUD-Agent session released for node_tag={tag}");
        let db = state.db.lock().unwrap();
        crate::store::fail_jobs_for_node(&db, &tag, "Agent disconnected");
    }
    sync_agent_connected_flag_with_webhook(state);
}

/// Stores one telemetry frame for `node`, the tag the sending session
/// registered under. The tag inside the frame is ignored: a session may only
/// ever report for itself, never for another node.
pub(crate) fn handle_new_telemetry(state: &Arc<AppState>, node: &str, mut metrics: AgentTelemetry) {
    let node = node.to_string();
    metrics.node_tag = node.clone();
    metrics.capabilities = amud_protocol::sanitize_capabilities(&metrics.capabilities);
    metrics.platform = amud_protocol::sanitize_platform(&metrics.platform);
    let now = crate::auth::now_epoch_secs();
    state
        .node_last_seen
        .write()
        .unwrap()
        .insert(node.clone(), now);
    {
        let mut meta = state.nodes_meta.write().unwrap();
        let entry = meta.entry(node.clone()).or_default();
        entry.last_seen = now;
        entry.connected = state.agent_sessions.lock().unwrap().contains_key(&node);
        // Capabilities can change while connected (Docker installed later), so
        // every frame that carries them replaces the stored set.
        if !metrics.capabilities.is_empty() {
            entry.capabilities = metrics.capabilities.clone();
        }
        if !metrics.platform.is_empty() {
            entry.platform = metrics.platform.clone();
        }
    }
    evict_stale_nodes(state, now);
    let old_metrics = {
        let lock = state.latest_telemetry.read().unwrap();
        lock.clone()
    };
    check_container_alerts(&old_metrics, &metrics, state);

    if crate::activity::is_deep_idle(state) {
        metrics.lxc_containers.clear();
        metrics.visible_mounts.clear();
        metrics.visible_ifaces.clear();
        metrics.disk_volumes.clear();
    }

    state
        .telemetry_by_node
        .write()
        .unwrap()
        .insert(node.clone(), metrics.clone());
    if node == "Local" || state.telemetry_by_node.read().unwrap().len() <= 1 {
        *state.latest_telemetry.write().unwrap() = metrics;
    }
}

fn fire_agent_connection_webhook(state: Arc<AppState>, connected: bool) {
    let event_type = if connected {
        "agent_connected"
    } else {
        "agent_disconnected"
    };
    let status_text = if connected { "online" } else { "offline" };
    let event = event_type.to_string();
    let status_str = status_text.to_string();
    tokio::spawn(async move {
        let accept_invalid = {
            let cache = state.settings_cache.read().unwrap();
            cache
                .get("accept_invalid_certs")
                .map(|s| s == "1")
                .unwrap_or(false)
        };
        let allow_private = {
            let cache = state.settings_cache.read().unwrap();
            cache
                .get("webhooks_allow_private_ips")
                .map(|s| s == "1")
                .unwrap_or(false)
        };
        let event_filter = event.clone();
        let webhooks = with_db(state.db.clone(), move |db| {
            load_active_webhooks_for_event(db, &event_filter)
        })
        .await;
        let http_client =
            crate::http_client::select_http_client(&state.http_clients, accept_invalid).clone();
        for wh in webhooks {
            let url = wh.url;
            let name = wh.name;
            let event = event.clone();
            let status_str = status_str.clone();
            let client = http_client.clone();
            tokio::spawn(async move {
                send_webhook_notification(
                    &client,
                    url,
                    name,
                    &event,
                    "AMUD-Agent Daemon",
                    0,
                    &status_str,
                    "System",
                    allow_private,
                )
                .await;
            });
        }
    });
}

pub(crate) fn start_agent_listener(state: Arc<AppState>) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let socket_path = std::env::var("AMUD_SOCKET_PATH")
                .unwrap_or_else(|_| "/opt/amud/run/amud.sock".to_string());
            let uds_state = state.clone();
            tokio::spawn(async move {
                run_uds_listener(&socket_path, uds_state).await;
            });
        }

        if let Some(addr) = agent_tcp_listen_addr() {
            let tcp_state = state.clone();
            tokio::spawn(async move {
                run_tcp_listener(&addr, tcp_state).await;
            });
        }
    });
}

fn agent_tcp_listen_addr() -> Option<String> {
    if let Ok(addr) = std::env::var("AMUD_AGENT_TCP_LISTEN") {
        let t = addr.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    #[cfg(windows)]
    {
        Some(std::env::var("AMUD_TCP_ADDR").unwrap_or_else(|_| "127.0.0.1:8050".to_string()))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn agent_tls_enabled() -> bool {
    matches!(
        std::env::var("AMUD_AGENT_TLS")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("1") | Some("true") | Some("yes")
    )
}

#[cfg(unix)]
fn resolve_uds_path(path: &str) -> Option<String> {
    let parent_ok = FilePath::new(path)
        .parent()
        .map(|p| p.exists())
        .unwrap_or(false);
    if parent_ok {
        Some(path.to_string())
    } else {
        eprintln!(
            "AMUD socket directory missing for {} — create the bind mount path (SEC-029).",
            path
        );
        None
    }
}

/// Serves one agent connection until it closes. Returns only then, so callers
/// can count live connections around it.
async fn handle_agent_stream<R, W>(
    reader: R,
    mut writer: W,
    state: Arc<AppState>,
    transport: Transport,
) where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let conn_id = state.next_agent_conn_id.fetch_add(1, Ordering::SeqCst);
    let label = transport.label;

    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(AGENT_COMMAND_QUEUE);
    let nonce = agent_challenge_nonce();
    let challenge = amud_protocol::ChallengeMessage {
        challenge: Some(nonce.clone()),
        v: Some(amud_protocol::AUTH_VERSION_MUTUAL),
    };
    let Ok(mut challenge_line) = serde_json::to_string(&challenge) else {
        return;
    };
    challenge_line.push('\n');

    // One task owns the write half. It ends when the channel closes (the read
    // loop below dropped every sender) or when a write stalls.
    let writer_task = tokio::spawn(async move {
        let mut next = Some(challenge_line);
        while let Some(line) = next.take() {
            let write = async {
                writer.write_all(line.as_bytes()).await?;
                writer.flush().await
            };
            match tokio::time::timeout(AGENT_WRITE_TIMEOUT, write).await {
                Ok(Ok(())) => {}
                _ => break,
            }
            next = rx.recv().await;
        }
        let _ = writer.shutdown().await;
    });

    let handle = AgentCommandHandle {
        id: conn_id,
        tx,
        confidential: transport.confidential,
    };
    let mut reader = tokio::io::BufReader::with_capacity(8 * 1024, reader);
    let mut raw: Vec<u8> = Vec::with_capacity(1024);

    // The first line must be a valid proof, must be small, and must arrive
    // promptly. Nothing else is read from a peer that has not authenticated.
    let first = tokio::time::timeout(
        Duration::from_secs(AUTH_TIMEOUT_SECS),
        read_capped_line(&mut reader, &mut raw, MAX_PREAUTH_LINE_BYTES),
    )
    .await;
    let authenticated = match first {
        Ok(Ok(true)) => {
            let line = String::from_utf8_lossy(&raw);
            match check_agent_auth(&state.agent_secret, &nonce, &line) {
                AgentAuth::Mutual { server_proof } => {
                    handle.send_json(&amud_protocol::ServerAuthMessage {
                        server_auth: server_proof,
                    })
                }
                AgentAuth::Legacy if legacy_agent_auth_allowed() => {
                    println!(
                        "AMUD-Agent on {label} uses the old one-way handshake. Upgrade that agent; set AMUD_AGENT_LEGACY_AUTH=0 to refuse such agents."
                    );
                    true
                }
                AgentAuth::Legacy => {
                    println!(
                        "AMUD-Agent rejected ({label}): one-way handshake is disabled (AMUD_AGENT_LEGACY_AUTH=0). Upgrade the agent."
                    );
                    false
                }
                AgentAuth::Rejected => {
                    println!("AMUD-Agent rejected: invalid IPC authentication ({label}).");
                    false
                }
            }
        }
        Ok(Ok(false)) => false,
        Ok(Err(e)) => {
            println!("AMUD-Agent rejected ({label}): {e} before authentication.");
            false
        }
        Err(_) => {
            println!(
                "AMUD-Agent rejected ({label}): no authentication within {AUTH_TIMEOUT_SECS}s."
            );
            false
        }
    };

    if authenticated {
        let mut registered_tag: Option<String> = None;
        loop {
            match read_capped_line(&mut reader, &mut raw, MAX_LINE_BYTES).await {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) => {
                    println!("AMUD-Agent connection dropped ({label}): {e}.");
                    break;
                }
            }
            let Ok(line) = std::str::from_utf8(&raw) else {
                continue;
            };

            if registered_tag.is_none() {
                // Current agents introduce themselves first. Agents from before
                // the hello message are registered by their first telemetry frame.
                let intro = if let Ok(hello) =
                    serde_json::from_str::<amud_protocol::AgentHelloMessage>(line)
                {
                    Some((
                        hello.hello.node_tag,
                        hello.hello.capabilities,
                        hello.hello.platform,
                        hello.hello.address,
                        false,
                    ))
                } else if let Ok(metrics) = serde_json::from_str::<AgentTelemetry>(line) {
                    let tag = if metrics.node_tag.trim().is_empty() {
                        "Local".to_string()
                    } else {
                        metrics.node_tag
                    };
                    Some((
                        tag,
                        metrics.capabilities,
                        metrics.platform,
                        String::new(),
                        true,
                    ))
                } else {
                    None
                };
                if let Some((tag, capabilities, platform, address, is_telemetry)) = intro {
                    let tag = tag.trim().to_string();
                    match register_agent_session_arc(
                        &state,
                        &tag,
                        handle.clone(),
                        capabilities,
                        platform,
                        address,
                    ) {
                        Ok(()) => {
                            println!("AMUD-Agent registered node_tag={tag} ({label}).");
                            registered_tag = Some(tag);
                        }
                        Err(e) => {
                            handle.send_json(&serde_json::json!({ "error": e }));
                            println!("AMUD-Agent rejected ({label}): {e}");
                            break;
                        }
                    }
                    if !is_telemetry {
                        continue;
                    }
                }
            }

            process_agent_line(&state, &handle, line, registered_tag.as_deref());
        }
        unregister_agent_session_arc(&state, conn_id);
    }

    println!("AMUD-Agent telemetry client disconnected ({label}).");
    // Dropping the last sender lets the writer drain what is queued (for
    // example the reason for a rejection) and then close the connection.
    drop(handle);
    let _ = tokio::time::timeout(Duration::from_secs(5), writer_task).await;
}

#[cfg(unix)]
fn uds_socket_mode() -> u32 {
    std::env::var("AMUD_SOCKET_MODE")
        .ok()
        .and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            u32::from_str_radix(trimmed, 8).ok()
        })
        .unwrap_or(0o660)
}

#[cfg(unix)]
fn apply_uds_socket_permissions(path: &FilePath) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(uds_socket_mode())).ok();
}

#[cfg(unix)]
async fn run_uds_listener(path: &str, state: Arc<AppState>) {
    let Some(uds_path) = resolve_uds_path(path) else {
        return;
    };

    println!(
        "Starting agent listener via UNIX Domain Socket at {}",
        uds_path
    );
    std::fs::remove_file(&uds_path).ok();

    let listener = match TokioUnixListener::bind(&uds_path) {
        Ok(l) => {
            apply_uds_socket_permissions(FilePath::new(&uds_path));
            l
        }
        Err(e) => {
            eprintln!("UDS bind failed: {}. Telemetry offline listener active.", e);
            return;
        }
    };

    let active = Arc::new(AtomicUsize::new(0));
    let transport = Transport {
        label: "UDS",
        confidential: true,
    };

    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // Accept fails when the process is out of descriptors. Back off
            // instead of spinning on the error.
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        if active.load(Ordering::Relaxed) >= MAX_AGENT_UDS_CONNECTIONS {
            eprintln!("Rejecting agent UDS connection: connection cap reached.");
            continue;
        }
        active.fetch_add(1, Ordering::Relaxed);
        println!("AMUD-Agent telemetry client UDS stream accepted.");
        let state = state.clone();
        let active = active.clone();
        tokio::spawn(async move {
            let (reader, writer) = stream.into_split();
            handle_agent_stream(reader, writer, state, transport).await;
            active.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

/// Builds the TLS acceptor from `AMUD_AGENT_TLS_CERT` / `AMUD_AGENT_TLS_KEY`.
fn load_tls_acceptor() -> Result<tokio_rustls::TlsAcceptor, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cert_path = std::env::var("AMUD_AGENT_TLS_CERT")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .ok_or("AMUD_AGENT_TLS=1 requires AMUD_AGENT_TLS_CERT")?;
    let key_path = std::env::var("AMUD_AGENT_TLS_KEY")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .ok_or("AMUD_AGENT_TLS=1 requires AMUD_AGENT_TLS_KEY")?;
    let cert_bytes = std::fs::read(cert_path.trim())
        .map_err(|e| format!("Failed to read AMUD_AGENT_TLS_CERT: {e}"))?;
    let key_bytes = std::fs::read(key_path.trim())
        .map_err(|e| format!("Failed to read AMUD_AGENT_TLS_KEY: {e}"))?;

    let mut cert_reader = std::io::Cursor::new(cert_bytes);
    let certs: Vec<rustls::pki_types::CertificateDer<'static>> =
        rustls_pemfile::certs(&mut cert_reader)
            .filter_map(|r| r.ok())
            .collect();
    if certs.is_empty() {
        return Err("AMUD_AGENT_TLS_CERT contained no certificates.".into());
    }

    let mut key_reader = std::io::Cursor::new(key_bytes);
    let key = rustls_pemfile::private_key(&mut key_reader)
        .map_err(|e| format!("Failed to parse AMUD_AGENT_TLS_KEY: {e}"))?
        .ok_or("AMUD_AGENT_TLS_KEY contained no private key.")?;

    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("TLS server config failed: {e}"))?;
    Ok(tokio_rustls::TlsAcceptor::from(Arc::new(config)))
}

/// A node address is a hostname or IP, optionally with a note that it is only
/// used to rewrite loopback card URLs. Anything else is dropped.
fn sanitize_node_address(raw: &str) -> String {
    let value = raw.trim();
    if value.is_empty() || value.len() > 253 {
        return String::new();
    }
    if value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
    {
        value.to_string()
    } else {
        String::new()
    }
}

/// Whether `addr` (`host:port`) can only be reached from this machine.
fn listen_addr_is_loopback(addr: &str) -> bool {
    if let Ok(sock) = addr.parse::<std::net::SocketAddr>() {
        return sock.ip().is_loopback();
    }
    addr.rsplit_once(':')
        .map(|(host, _)| host.eq_ignore_ascii_case("localhost"))
        .unwrap_or(false)
}

/// What the TCP listener may do, decided before it binds.
#[derive(Debug, PartialEq, Eq)]
enum TcpListenPolicy {
    Tls,
    /// Plaintext on a loopback address: nothing leaves the machine.
    PlainLoopback,
    /// Plaintext on a reachable address, explicitly accepted by the operator.
    PlainAccepted,
    Refuse(&'static str),
}

fn tcp_listen_policy(addr: &str, tls_requested: bool, plaintext_allowed: bool) -> TcpListenPolicy {
    if tls_requested {
        TcpListenPolicy::Tls
    } else if listen_addr_is_loopback(addr) {
        TcpListenPolicy::PlainLoopback
    } else if plaintext_allowed {
        TcpListenPolicy::PlainAccepted
    } else {
        TcpListenPolicy::Refuse(
            "it would carry agent commands, telemetry and Store secrets unencrypted. Set AMUD_AGENT_TLS=1 with AMUD_AGENT_TLS_CERT and AMUD_AGENT_TLS_KEY, or set AMUD_AGENT_ALLOW_PLAINTEXT=1 if the network path is already encrypted (VPN, WireGuard, Tailscale)",
        )
    }
}

async fn run_tcp_listener(addr: &str, state: Arc<AppState>) {
    let policy = tcp_listen_policy(
        addr,
        agent_tls_enabled(),
        env_flag("AMUD_AGENT_ALLOW_PLAINTEXT").unwrap_or(false),
    );
    let tls = match policy {
        TcpListenPolicy::Tls => match load_tls_acceptor() {
            Ok(acceptor) => Some(acceptor),
            Err(e) => {
                // Never fall back to plaintext when TLS was asked for.
                eprintln!("Agent TCP listener on {addr} not started: {e}");
                return;
            }
        },
        TcpListenPolicy::PlainLoopback => None,
        TcpListenPolicy::PlainAccepted => {
            eprintln!(
                "WARNING: agent TCP listener on {addr} is unencrypted (AMUD_AGENT_ALLOW_PLAINTEXT=1). The Proxmox API token is never sent over it."
            );
            None
        }
        TcpListenPolicy::Refuse(reason) => {
            eprintln!("Agent TCP listener on {addr} not started: {reason}.");
            return;
        }
    };
    let mode: &'static str = if tls.is_some() { "TCP+TLS" } else { "TCP" };
    println!("Starting agent listener via {mode} on {addr}");
    let listener = match TokioTcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Agent TCP bind failed on {addr}: {e}.");
            return;
        }
    };

    let active = Arc::new(AtomicUsize::new(0));

    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let current = active.load(Ordering::Relaxed);
        if current >= MAX_AGENT_TCP_CONNECTIONS {
            eprintln!("Rejecting agent TCP from {peer}: connection cap reached.");
            continue;
        }
        active.fetch_add(1, Ordering::Relaxed);
        println!("AMUD-Agent telemetry client {mode} stream accepted from {peer}.");
        let state = state.clone();
        let tls = tls.clone();
        let active = active.clone();
        let transport = Transport {
            label: mode,
            confidential: tls.is_some() || peer.ip().is_loopback(),
        };
        tokio::spawn(async move {
            if let Some(acceptor) = tls {
                // A client that connects and never speaks TLS must not hold a
                // slot, so the handshake shares the authentication deadline.
                let handshake = tokio::time::timeout(
                    Duration::from_secs(AUTH_TIMEOUT_SECS),
                    acceptor.accept(stream),
                )
                .await;
                match handshake {
                    Ok(Ok(tls_stream)) => {
                        let (reader, writer) = tokio::io::split(tls_stream);
                        handle_agent_stream(reader, writer, state, transport).await;
                    }
                    Ok(Err(e)) => eprintln!("Agent TLS handshake failed: {e}"),
                    Err(_) => eprintln!("Agent TLS handshake from {peer} timed out."),
                }
            } else {
                let (reader, writer) = stream.into_split();
                handle_agent_stream(reader, writer, state, transport).await;
            }
            active.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

/// Builds the config frame for one agent. The Proxmox API token is included
/// only when `send_token` is set; see [`may_receive_pve_token`].
pub(crate) fn agent_config_payload(
    settings: &std::collections::HashMap<String, String>,
    pve_token_override: Option<&str>,
    activity_mode: &str,
    linked_container_names: &[String],
    node_tag: &str,
    send_token: bool,
) -> serde_json::Value {
    let token = pve_token_override
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .or_else(|| settings.get("pve_api_token").map(String::as_str))
        .unwrap_or("");
    let configured = !token.is_empty();
    let token = if send_token { token } else { "" };
    let enable_proxmox = settings
        .get("enable_proxmox")
        .map(|s| s.as_str())
        .unwrap_or("1");

    let (tel_interval, lxc_interval, docker_interval) = if activity_mode == "active" {
        (
            settings
                .get("agent_telemetry_interval_secs")
                .cloned()
                .unwrap_or_else(|| "5".into()),
            settings
                .get("agent_lxc_poll_interval_secs")
                .cloned()
                .unwrap_or_else(|| "10".into()),
            settings
                .get("agent_docker_poll_interval_secs")
                .cloned()
                .unwrap_or_else(|| "10".into()),
        )
    } else {
        ("60".into(), "300".into(), "300".into())
    };

    let tag = if node_tag.trim().is_empty() {
        settings
            .get("agent_node_tag")
            .cloned()
            .unwrap_or_else(|| "Local".into())
    } else {
        node_tag.to_string()
    };

    serde_json::json!({
        "config": {
            "pve_api_token_configured": configured,
            "pve_api_token": token,
            "enable_proxmox": enable_proxmox,
            "activity_mode": activity_mode,
            "linked_container_names": linked_container_names,
            "telemetry_external_ifaces": settings.get("telemetry_external_ifaces").cloned().unwrap_or_default(),
            "telemetry_internal_ifaces": settings.get("telemetry_internal_ifaces").cloned().unwrap_or_default(),
            "telemetry_disk_mounts": settings.get("telemetry_disk_mounts").cloned().unwrap_or_default(),
            "agent_node_tag": tag,
            "agent_telemetry_interval_secs": tel_interval,
            "agent_lxc_poll_interval_secs": lxc_interval,
            "agent_docker_poll_interval_secs": docker_interval,
        }
    })
}

/// The Proxmox API token is a credential for one hypervisor. It is sent only to
/// an agent that (a) reports the `proxmox` capability, meaning it runs where a
/// Proxmox API is reachable, and (b) is connected over a link nobody else can
/// read. Every other agent gets an empty token.
pub(crate) fn may_receive_pve_token(
    state: &AppState,
    node_tag: &str,
    handle: &AgentCommandHandle,
) -> bool {
    handle.confidential
        && state
            .nodes_meta
            .read()
            .unwrap()
            .get(node_tag)
            .map(|node| node.capabilities.iter().any(|c| c == "proxmox"))
            .unwrap_or(false)
}

pub(crate) fn agent_config_for_node(
    state: &AppState,
    node_tag: &str,
    pve_token_override: Option<&str>,
    send_token: bool,
) -> serde_json::Value {
    let cache = state.settings_cache.read().unwrap();
    let mode = crate::activity::activity_mode_name(
        state
            .activity_mode
            .load(std::sync::atomic::Ordering::Relaxed),
    );
    let tag = if node_tag.trim().is_empty() {
        cache
            .get("agent_node_tag")
            .map(|s| s.as_str())
            .unwrap_or("Local")
    } else {
        node_tag.trim()
    };
    let linked = {
        let db = state.db.lock().unwrap();
        crate::db::load_linked_container_names(&db, tag)
    };
    agent_config_payload(&cache, pve_token_override, mode, &linked, tag, send_token)
}

pub(crate) fn push_agent_config(state: &Arc<AppState>, pve_token_override: Option<&str>) {
    let sessions: Vec<(String, AgentCommandHandle)> = state
        .agent_sessions
        .lock()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (tag, handle) in sessions {
        let send_token = may_receive_pve_token(state, &tag, &handle);
        let payload = agent_config_for_node(state, &tag, pve_token_override, send_token);
        handle.send_json(&payload);
    }
}

/// Handles one line from an authenticated agent. `node_tag` is the tag the
/// session registered under; until it has one, only a config request is served.
pub(crate) fn process_agent_line(
    state: &Arc<AppState>,
    handle: &AgentCommandHandle,
    line: &str,
    node_tag: Option<&str>,
) {
    #[derive(Deserialize)]
    struct PveTestMsg {
        test_pve_result: PveTestResult,
    }

    if let Ok(req) = serde_json::from_str::<amud_protocol::ConfigRequest>(line) {
        if req.request == "get_config" {
            // An agent with its own PVE_API_TOKEN never needs the stored one.
            let env_configured = req.pve_token_configured.unwrap_or(false);
            let tag = node_tag.unwrap_or("Local");
            let send_token =
                !env_configured && node_tag.is_some() && may_receive_pve_token(state, tag, handle);
            let mut config_payload = agent_config_for_node(state, tag, None, send_token);
            if env_configured {
                if let Some(config) = config_payload.get_mut("config") {
                    config["pve_api_token_configured"] = serde_json::json!(true);
                }
            }
            handle.send_json(&config_payload);
        }
        return;
    }
    let Some(node_tag) = node_tag else {
        return;
    };

    if let Ok(msg) = serde_json::from_str::<ActionResultMsg>(line) {
        state.action_results.write().unwrap().insert(
            msg.action_result.request_id,
            ActionResult {
                success: msg.action_result.success,
                error: msg.action_result.error,
                at: Instant::now(),
            },
        );
    } else if let Ok(msg) = serde_json::from_str::<PveTestMsg>(line) {
        *state.pve_test_response.write().unwrap() = Some(msg.test_pve_result);
    } else if line.contains("discover_docker_result") {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
            *state.docker_discover_response.write().unwrap() = Some(val);
        }
    } else if line.contains("telemetry_discover_result") {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
            *state.telemetry_discover_response.write().unwrap() = Some(val);
        }
    } else if let Ok(msg) = serde_json::from_str::<amud_protocol::StoreJobLogMessage>(line) {
        crate::store::append_job_log_for_node(
            state,
            node_tag,
            &msg.store_job_log.id,
            &msg.store_job_log.line,
        );
    } else if let Ok(msg) = serde_json::from_str::<amud_protocol::StoreJobResultMessage>(line) {
        crate::store::finish_job_for_node_detail(
            state,
            node_tag,
            &msg.store_job_result.id,
            msg.store_job_result.success,
            msg.store_job_result.error.as_deref(),
            msg.store_job_result.state.as_deref(),
            msg.store_job_result.detail.as_deref(),
        );
    } else if let Ok(metrics) = serde_json::from_str::<AgentTelemetry>(line) {
        handle_new_telemetry(state, node_tag, metrics);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capped_line_reader_returns_lines_and_stops_at_the_limit() {
        let data = b"short\nsecond line\r\n".to_vec();
        let mut reader = tokio::io::BufReader::with_capacity(4, &data[..]);
        let mut buf = Vec::new();
        assert!(read_capped_line(&mut reader, &mut buf, 64).await.unwrap());
        assert_eq!(buf, b"short");
        assert!(read_capped_line(&mut reader, &mut buf, 64).await.unwrap());
        assert_eq!(buf, b"second line");
        assert!(!read_capped_line(&mut reader, &mut buf, 64).await.unwrap());

        // A line one byte over the cap is refused, even without a newline, and
        // no more than the cap is ever buffered.
        let big = vec![b'a'; 4096];
        let mut reader = tokio::io::BufReader::with_capacity(16, &big[..]);
        let err = read_capped_line(&mut reader, &mut buf, 100)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(buf.len() <= 100);

        let exact = b"abcde\n".to_vec();
        let mut reader = tokio::io::BufReader::new(&exact[..]);
        assert!(read_capped_line(&mut reader, &mut buf, 5).await.unwrap());
        assert_eq!(buf, b"abcde");
    }

    #[test]
    fn tcp_listener_refuses_reachable_plaintext_unless_accepted() {
        assert_eq!(
            tcp_listen_policy("127.0.0.1:8050", false, false),
            TcpListenPolicy::PlainLoopback
        );
        assert_eq!(
            tcp_listen_policy("[::1]:8050", false, false),
            TcpListenPolicy::PlainLoopback
        );
        assert_eq!(
            tcp_listen_policy("localhost:8050", false, false),
            TcpListenPolicy::PlainLoopback
        );
        assert!(matches!(
            tcp_listen_policy("0.0.0.0:8050", false, false),
            TcpListenPolicy::Refuse(_)
        ));
        assert!(matches!(
            tcp_listen_policy("192.168.1.10:8050", false, false),
            TcpListenPolicy::Refuse(_)
        ));
        assert_eq!(
            tcp_listen_policy("0.0.0.0:8050", false, true),
            TcpListenPolicy::PlainAccepted
        );
        assert_eq!(
            tcp_listen_policy("0.0.0.0:8050", true, false),
            TcpListenPolicy::Tls
        );
    }

    #[test]
    fn config_payload_withholds_the_pve_token_unless_allowed() {
        let mut settings = std::collections::HashMap::new();
        settings.insert("pve_api_token".to_string(), "root@pam!t=secret".to_string());
        let withheld = agent_config_payload(&settings, None, "active", &[], "node-2", false);
        assert_eq!(withheld["config"]["pve_api_token"], "");
        assert_eq!(withheld["config"]["pve_api_token_configured"], true);
        let sent = agent_config_payload(&settings, None, "active", &[], "pve", true);
        assert_eq!(sent["config"]["pve_api_token"], "root@pam!t=secret");
        // An override (a token being tested) follows the same rule.
        let override_withheld =
            agent_config_payload(&settings, Some("other"), "active", &[], "node-2", false);
        assert_eq!(override_withheld["config"]["pve_api_token"], "");
    }
}
