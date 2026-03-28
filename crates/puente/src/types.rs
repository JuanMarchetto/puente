use serde::{Deserialize, Serialize};
use std::fmt;

/// 32-byte GUID — the message identifier.
/// Computed as keccak256(nonce_BE || src_eid_BE || sender || dst_eid_BE || receiver).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MessageId(pub [u8; 32]);

impl fmt::Debug for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MessageId({})", hex::encode(&self.0))
    }
}

impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", hex::encode(&self.0))
    }
}

/// Cross-chain message detected by the relay.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossChainMessage {
    pub id: MessageId,
    pub src_eid: u32,
    pub dst_eid: u32,
    pub sender: [u8; 32],
    pub receiver: [u8; 32],
    pub nonce: u64,
    pub guid: [u8; 32],
    pub payload: Vec<u8>,
    pub options: Vec<u8>,
    pub native_fee: u64,
    pub status: MessageStatus,
    pub timestamp: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageStatus {
    Queued,
    Sent,
    Delivered,
    Failed(FailureReason),
    Dropped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FailureReason {
    VerificationRejected,
    InsufficientGas,
    PeerMismatch,
    ReplayRejected,
    BridgePaused,
    RateLimited,
    RevertOnReceive(String),
}

impl fmt::Display for FailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VerificationRejected => write!(f, "verification rejected"),
            Self::InsufficientGas => write!(f, "insufficient gas"),
            Self::PeerMismatch => write!(f, "peer mismatch"),
            Self::ReplayRejected => write!(f, "replay rejected"),
            Self::BridgePaused => write!(f, "bridge paused"),
            Self::RateLimited => write!(f, "rate limited"),
            Self::RevertOnReceive(msg) => write!(f, "revert on receive: {msg}"),
        }
    }
}

/// Result of delivering a message to the destination chain.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryResult {
    pub message_id: MessageId,
    pub status: MessageStatus,
    /// Transaction hash. Vec<u8> because Solana sigs are 64 bytes, EVM tx hashes are 32.
    pub tx_hash: Option<Vec<u8>>,
    /// CU consumed by the mock path (NOT predictive of mainnet).
    pub compute_units: Option<u64>,
    pub error: Option<String>,
}

/// Relay operating mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RelayMode {
    /// Automatically deliver messages as they are detected.
    #[default]
    Auto,
    /// Hold messages until explicitly delivered via RPC.
    Manual,
}

/// Failure injection — pre-declared traps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailureTrap {
    pub target: TrapTarget,
    pub action: TrapAction,
    pub one_shot: bool,
}

/// What the trap targets — destination chain or specific message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrapTarget {
    Chain(String),
    Message(MessageId),
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrapAction {
    Drop,
    Pause,
    Resume,
    FailWith(FailureReason),
    DeliverViaRogue,
    ForgeOrigin { fake_sender: [u8; 32] },
    FailCompose,
}

/// Chain identifiers used in the relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChainEid(pub u32);

impl fmt::Display for ChainEid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "eid:{}", self.0)
    }
}

/// Connection details emitted in .puente.json.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionInfo {
    pub surfpool_rpc: String,
    pub surfpool_ws: String,
    pub anvil_rpc: String,
    pub anvil_ws: String,
    pub ws_api: String,
    pub mock_endpoint: String,
    pub rogue_endpoint: Option<String>,
    pub solana_eid: u32,
    pub evm_eid: u32,
    pub puente_version: String,
    pub started_at: String,
}

/// Hex encoding helpers for display.
mod hex {
    pub fn encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_id_display() {
        let id = MessageId([0xab; 32]);
        let s = format!("{id}");
        assert_eq!(s.len(), 64);
        assert!(s.chars().all(|c| c == 'a' || c == 'b'));
    }

    #[test]
    fn message_status_serde_roundtrip() {
        let statuses = vec![
            MessageStatus::Queued,
            MessageStatus::Delivered,
            MessageStatus::Failed(FailureReason::RevertOnReceive("out of gas".into())),
        ];
        for status in &statuses {
            let json = serde_json::to_string(status).unwrap();
            let back: MessageStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(status, &back);
        }
    }

    #[test]
    fn delivery_result_serde() {
        let result = DeliveryResult {
            message_id: MessageId([1; 32]),
            status: MessageStatus::Delivered,
            tx_hash: Some(vec![0xff; 64]),
            compute_units: Some(15_000),
            error: None,
        };
        let json = serde_json::to_string(&result).unwrap();
        let back: DeliveryResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back.compute_units, Some(15_000));
    }

    #[test]
    fn connection_info_serde() {
        let info = ConnectionInfo {
            surfpool_rpc: "http://127.0.0.1:8899".into(),
            surfpool_ws: "ws://127.0.0.1:8900".into(),
            anvil_rpc: "http://127.0.0.1:8545".into(),
            anvil_ws: "ws://127.0.0.1:8546".into(),
            ws_api: "ws://127.0.0.1:9876".into(),
            mock_endpoint: "HfhDvo...".into(),
            rogue_endpoint: Some("33mtmZ...".into()),
            solana_eid: 40168,
            evm_eid: 40231,
            puente_version: "0.1.0".into(),
            started_at: "2026-03-26T12:00:00Z".into(),
        };
        let json = serde_json::to_string_pretty(&info).unwrap();
        assert!(json.contains("surfpool_rpc"));
    }
}
