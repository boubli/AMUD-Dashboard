use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Deserialize)]
pub struct ChallengeMessage {
    pub challenge: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AgentAuthMessage {
    pub auth: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AuthProofMessage {
    pub auth: String,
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

/// SHA-256(secret ‖ nonce) — the raw secret never crosses the socket.
pub fn agent_auth_proof(secret: &str, nonce: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hasher.update(nonce.as_bytes());
    hex::encode(hasher.finalize())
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
}
