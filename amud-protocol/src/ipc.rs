use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Handshake version that authenticates both ends (see [`agent_auth_proof_v2`]).
pub const AUTH_VERSION_MUTUAL: u32 = 2;

/// Longest line accepted before the peer has authenticated. The handshake
/// lines are well under 1 KiB; the cap only has to stop memory abuse.
pub const MAX_PREAUTH_LINE_BYTES: usize = 64 * 1024;

/// Longest line accepted from an authenticated peer. A telemetry frame for a
/// host with several hundred containers stays far below this.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// How long either side waits for the other to finish the handshake.
pub const AUTH_TIMEOUT_SECS: u64 = 10;

/// Capabilities an agent may advertise. Anything else is dropped by the server.
pub const KNOWN_CAPABILITIES: [&str; 4] = ["host", "docker", "store", "proxmox"];

/// Platform labels an agent may report.
pub const KNOWN_PLATFORMS: [&str; 5] = ["proxmox", "unraid", "casaos", "docker", "other"];

#[derive(Debug, Serialize, Deserialize)]
pub struct ChallengeMessage {
    pub challenge: Option<String>,
    /// Highest handshake version the server speaks. Absent on servers that only
    /// know the original one-way handshake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct AgentAuthMessage {
    pub auth: Option<String>,
    #[serde(default)]
    pub v: Option<u32>,
    /// Agent-chosen nonce; present for the mutual handshake.
    #[serde(default)]
    pub nonce: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AuthProofMessage {
    pub auth: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
}

/// Server's answer in the mutual handshake. The agent must verify it before it
/// sends anything else or accepts a command.
#[derive(Debug, Serialize, Deserialize)]
pub struct ServerAuthMessage {
    pub server_auth: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ConfigRequest {
    pub request: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pve_token_configured: Option<bool>,
}

/// First authenticated line from the agent — registers the session under `node_tag`.
#[derive(Debug, Serialize, Deserialize)]
pub struct AgentHelloPayload {
    pub node_tag: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub platform: String,
    /// Hostname or address browsers can use to reach apps on this node.
    #[serde(default)]
    pub address: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AgentHelloMessage {
    pub hello: AgentHelloPayload,
}

/// Server → agent Store job. The agent executes the named driver and streams logs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreJobRequest {
    pub action: String,
    pub id: String,
    pub job_action: String,
    pub app_id: String,
    pub driver: String,
    #[serde(default)]
    pub inputs: std::collections::BTreeMap<String, String>,
    /// Catalog version the server validated. The agent refuses the job when
    /// its own copy differs.
    #[serde(default)]
    pub manifest_version: String,
    /// Fingerprint of the manifest and compose template the server validated.
    #[serde(default)]
    pub manifest_hash: String,
    /// Remove only: delete named volumes. Default keeps application data.
    #[serde(default)]
    pub delete_volumes: bool,
    /// Reviewed community recipe JSON. Empty for a local pinned package.
    #[serde(default)]
    pub recipe_json: String,
    /// Hash of the reviewed community recipe.
    #[serde(default)]
    pub recipe_hash: String,
    /// Admin accepted bind mounts and host paths on a community recipe.
    #[serde(default)]
    pub accept_binds: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreJobLogPayload {
    pub id: String,
    pub line: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreJobLogMessage {
    pub store_job_log: StoreJobLogPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreJobResultPayload {
    pub id: String,
    pub success: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreJobResultMessage {
    pub store_job_result: StoreJobResultPayload,
}

/// Original one-way proof: SHA-256(secret ‖ nonce). Kept so a new server can
/// still accept an agent that has not been upgraded yet. It does not
/// authenticate the server and is not bound to a role.
pub fn agent_auth_proof(secret: &str, nonce: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hasher.update(nonce.as_bytes());
    hex::encode(hasher.finalize())
}

const SHA256_BLOCK: usize = 64;

/// HMAC-SHA256 (RFC 2104), hex encoded.
fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    let mut block = [0u8; SHA256_BLOCK];
    if key.len() > SHA256_BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; SHA256_BLOCK];
    let mut outer_pad = [0x5cu8; SHA256_BLOCK];
    for i in 0..SHA256_BLOCK {
        inner_pad[i] ^= block[i];
        outer_pad[i] ^= block[i];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_digest);
    hex::encode(outer.finalize())
}

/// Both nonces are length-prefixed so no pair of values can collide with
/// another pair after concatenation.
fn handshake_transcript(role: &str, server_nonce: &str, agent_nonce: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(48 + server_nonce.len() + agent_nonce.len());
    out.extend_from_slice(b"amud-ipc-v2\0");
    out.extend_from_slice(role.as_bytes());
    out.push(0);
    out.extend_from_slice(&(server_nonce.len() as u64).to_be_bytes());
    out.extend_from_slice(server_nonce.as_bytes());
    out.extend_from_slice(&(agent_nonce.len() as u64).to_be_bytes());
    out.extend_from_slice(agent_nonce.as_bytes());
    out
}

/// Agent's proof in the mutual handshake: HMAC-SHA256 keyed with the shared
/// secret over both nonces and the role name `agent`.
pub fn agent_auth_proof_v2(secret: &str, server_nonce: &str, agent_nonce: &str) -> String {
    hmac_sha256_hex(
        secret.as_bytes(),
        &handshake_transcript("agent", server_nonce, agent_nonce),
    )
}

/// Server's proof in the mutual handshake. The role name differs from the
/// agent's, so a proof captured from one side can never be replayed as the other.
pub fn server_auth_proof_v2(secret: &str, server_nonce: &str, agent_nonce: &str) -> String {
    hmac_sha256_hex(
        secret.as_bytes(),
        &handshake_transcript("server", server_nonce, agent_nonce),
    )
}

/// Compares two strings without leaking where they first differ.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A node tag names a node in URLs, DOM attributes and database keys, so it is
/// restricted to letters, digits, `.`, `_`, `-` and single inner spaces, up to
/// 64 bytes.
pub fn valid_node_tag(tag: &str) -> bool {
    if tag.is_empty() || tag.len() > 64 || tag.starts_with(' ') || tag.ends_with(' ') {
        return false;
    }
    !tag.contains("  ")
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b' '))
}

/// Keeps only capabilities this protocol knows, in a stable order, once each.
pub fn sanitize_capabilities(capabilities: &[String]) -> Vec<String> {
    KNOWN_CAPABILITIES
        .iter()
        .filter(|known| capabilities.iter().any(|c| c == *known))
        .map(|known| (*known).to_string())
        .collect()
}

/// Returns the platform label if it is one the protocol knows, else empty.
pub fn sanitize_platform(platform: &str) -> String {
    let lowered = platform.trim().to_ascii_lowercase();
    if KNOWN_PLATFORMS.contains(&lowered.as_str()) {
        lowered
    } else {
        String::new()
    }
}

/// A Docker container name or ID as the Engine API defines it:
/// `[a-zA-Z0-9][a-zA-Z0-9_.-]*`, up to 128 bytes. The value is placed in a
/// request path, so nothing that could change the path (`/`, `?`, `#`, `%`,
/// `..` on its own) may pass.
pub fn valid_container_ref(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 || !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_is_deterministic() {
        let a = agent_auth_proof("secret", "nonce");
        let b = agent_auth_proof("secret", "nonce");
        assert_eq!(a, b);
        assert_ne!(a, agent_auth_proof("secret", "other"));
    }

    /// RFC 4231 test case 2.
    #[test]
    fn hmac_matches_rfc_4231_vector() {
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    /// RFC 4231 test case 6: a key longer than the block size is hashed first.
    #[test]
    fn hmac_hashes_long_keys() {
        let key = [0xaau8; 131];
        assert_eq!(
            hmac_sha256_hex(
                &key,
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            ),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn mutual_proofs_are_bound_to_role_and_nonces() {
        let agent = agent_auth_proof_v2("secret", "server-nonce", "agent-nonce");
        let server = server_auth_proof_v2("secret", "server-nonce", "agent-nonce");
        assert_ne!(
            agent, server,
            "a proof must not be replayable as the other role"
        );
        assert_ne!(agent, agent_auth_proof_v2("secret", "other", "agent-nonce"));
        assert_ne!(
            agent,
            agent_auth_proof_v2("secret", "server-nonce", "other")
        );
        assert_ne!(
            agent,
            agent_auth_proof_v2("other", "server-nonce", "agent-nonce")
        );
        // Moving bytes between the two nonces must change the proof.
        assert_ne!(
            agent_auth_proof_v2("secret", "ab", "c"),
            agent_auth_proof_v2("secret", "a", "bc")
        );
    }

    #[test]
    fn constant_time_eq_compares_content() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "abcd"));
    }

    #[test]
    fn node_tags_are_restricted() {
        for ok in ["Local", "pve-01", "nas.lan", "Living Room", "a_b", "x"] {
            assert!(valid_node_tag(ok), "{ok}");
        }
        let too_long = "a".repeat(65);
        for bad in [
            "",
            " lead",
            "trail ",
            "two  spaces",
            "<img src=x onerror=alert(1)>",
            "a\"b",
            "a/b",
            "a\nb",
            "é",
            too_long.as_str(),
        ] {
            assert!(!valid_node_tag(bad), "{bad}");
        }
    }

    #[test]
    fn capabilities_and_platform_are_allowlisted() {
        let caps = vec![
            "store".to_string(),
            "<b>x</b>".to_string(),
            "host".to_string(),
            "host".to_string(),
        ];
        assert_eq!(sanitize_capabilities(&caps), vec!["host", "store"]);
        assert_eq!(sanitize_platform(" Proxmox "), "proxmox");
        assert_eq!(sanitize_platform("<script>"), "");
    }

    #[test]
    fn container_refs_cannot_alter_a_request_path() {
        for ok in ["amud-pihole", "a", "3f2c9a1b0d4e", "my_app.1"] {
            assert!(valid_container_ref(ok), "{ok}");
        }
        let too_long = "a".repeat(129);
        for bad in [
            "",
            "../../images/x",
            "x/../../y",
            "a?force=1",
            "a#b",
            "a%2f",
            "-lead",
            ".hidden",
            "a b",
            too_long.as_str(),
        ] {
            assert!(!valid_container_ref(bad), "{bad}");
        }
    }
}
