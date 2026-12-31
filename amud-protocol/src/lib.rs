//! Shared JSON types for AMUD server ↔ agent communication.

pub mod ipc;
pub mod telemetry;

pub use ipc::{
    agent_auth_proof, agent_auth_proof_v2, constant_time_eq, sanitize_capabilities,
    sanitize_platform, server_auth_proof_v2, valid_container_ref, valid_node_tag, AgentAuthMessage,
    AgentHelloMessage, AgentHelloPayload, AuthProofMessage, ChallengeMessage, ConfigRequest,
    ServerAuthMessage, StoreJobLogMessage, StoreJobLogPayload, StoreJobRequest,
    StoreJobResultMessage, StoreJobResultPayload, AUTH_TIMEOUT_SECS, AUTH_VERSION_MUTUAL,
    KNOWN_CAPABILITIES, KNOWN_PLATFORMS, MAX_LINE_BYTES, MAX_PREAUTH_LINE_BYTES,
};
pub use telemetry::{AgentTelemetry, DiskMountTelemetry, LxcContainer, NetworkTelemetry};
