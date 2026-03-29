//! Wormhole NTT types, wire format, VAA construction and secp256k1 signing.

use k256::ecdsa::SigningKey;
use serde::{Deserialize, Serialize};
use solana_sdk::pubkey::Pubkey;
use tiny_keccak::{Hasher, Keccak};
use tracing::info;

// ── Wire format prefixes ──────────────────────────────────────────

pub const TRANSCEIVER_MESSAGE_PREFIX: [u8; 4] = [0x99, 0x45, 0xFF, 0x10];
pub const NTT_TRANSFER_PREFIX: [u8; 4] = [0x99, 0x4E, 0x54, 0x54];

// ── Program IDs (devnet/localnet) ─────────────────────────────────

pub mod program_ids {
    pub const CORE_BRIDGE: &str = "worm2ZoG2kUd4vFXhvjh93UUH596ayRfgQ2MgjNMTth";
    pub const POST_MESSAGE_SHIM: &str = "EtZMZM22ViKMo4r5y4Anovs3wKQ2owUmDpjygnMMcdEX";
    pub const VERIFY_VAA_SHIM: &str = "EFaNWErqAtVWufdNb7yofSHHfWFos843DFpu4JBw24at";
    pub const NTT_MANAGER: &str = "nttiK1SepaQt6sZ4WGW5whvc9tEnGXGxuKeptcQPCcS";
    pub const NTT_TRANSCEIVER: &str = "Ee6jpX9oq2EsGuqGb6iZZxvtcpmMGZk8SAUbnQy4jcHR";
}

// ── PDA seeds ─────────────────────────────────────────────────────

pub mod seeds {
    pub const CONFIG: &[u8] = b"config";
    pub const PEER: &[u8] = b"peer";
    pub const INBOX_ITEM: &[u8] = b"inbox_item";
    pub const INBOX_RATE_LIMIT: &[u8] = b"inbox_rate_limit";
    pub const OUTBOX_RATE_LIMIT: &[u8] = b"outbox_rate_limit";
    pub const REGISTERED_TRANSCEIVER: &[u8] = b"registered_transceiver";
    pub const TOKEN_AUTHORITY: &[u8] = b"token_authority";
    pub const TRANSCEIVER_PEER: &[u8] = b"transceiver_peer";
    pub const TRANSCEIVER_MESSAGE: &[u8] = b"transceiver_message";
    pub const EMITTER: &[u8] = b"emitter";
}

// ── Config ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WormholeNttConfig {
    pub solana_chain_id: u16,
    pub evm_chain_id: u16,
    pub core_bridge_so: Option<String>,
    pub post_message_shim_so: Option<String>,
    pub verify_vaa_shim_so: Option<String>,
    /// Hex-encoded secp256k1 private key for signing VAAs.
    pub guardian_key: Option<String>,
    pub ntt_manager_id: Option<String>,
    pub ntt_transceiver_id: Option<String>,
}

impl Default for WormholeNttConfig {
    fn default() -> Self {
        Self {
            solana_chain_id: 1,
            evm_chain_id: 2,
            core_bridge_so: None,
            post_message_shim_so: None,
            verify_vaa_shim_so: None,
            guardian_key: Some(
                "cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0".into(),
            ),
            ntt_manager_id: None,
            ntt_transceiver_id: None,
        }
    }
}

// ── Wormhole trap actions ─────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WormholeTrapAction {
    ForgeGuardian,
    ReplayVAA,
    ModifyPayload,
    InvalidEmitter,
    StaleGuardianSet,
}

// ── OutboxItem (Borsh layout, after 8-byte discriminator) ─────────

#[derive(Debug, Clone)]
pub struct OutboxItem {
    pub amount: u64,
    pub decimals: u8,
    pub sender: Pubkey,
    pub recipient_chain: u16,
    pub recipient_ntt_manager: [u8; 32],
    pub recipient_address: [u8; 32],
    pub release_timestamp: i64,
    pub released: u128,
}

impl OutboxItem {
    /// Parse from raw account data (including 8-byte Anchor discriminator).
    pub fn from_account_data(data: &[u8]) -> Option<Self> {
        if data.len() < 8 + 131 {
            return None;
        }
        let d = &data[8..]; // skip discriminator
        let amount = u64::from_le_bytes(d[0..8].try_into().ok()?);
        let decimals = d[8];
        let sender = Pubkey::try_from(&d[9..41]).ok()?;
        let recipient_chain = u16::from_le_bytes(d[41..43].try_into().ok()?);
        let mut recipient_ntt_manager = [0u8; 32];
        recipient_ntt_manager.copy_from_slice(&d[43..75]);
        let mut recipient_address = [0u8; 32];
        recipient_address.copy_from_slice(&d[75..107]);
        let release_timestamp = i64::from_le_bytes(d[107..115].try_into().ok()?);
        let released = u128::from_le_bytes(d[115..131].try_into().ok()?);

        Some(Self {
            amount,
            decimals,
            sender,
            recipient_chain,
            recipient_ntt_manager,
            recipient_address,
            release_timestamp,
            released,
        })
    }
}

// ── VAA body ──────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct VaaBody {
    pub timestamp: u32,
    pub nonce: u32,
    pub emitter_chain: u16,
    pub emitter_address: [u8; 32],
    pub sequence: u64,
    pub consistency_level: u8,
    pub payload: Vec<u8>,
}

impl VaaBody {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(51 + self.payload.len());
        buf.extend_from_slice(&self.timestamp.to_be_bytes());
        buf.extend_from_slice(&self.nonce.to_be_bytes());
        buf.extend_from_slice(&self.emitter_chain.to_be_bytes());
        buf.extend_from_slice(&self.emitter_address);
        buf.extend_from_slice(&self.sequence.to_be_bytes());
        buf.push(self.consistency_level);
        buf.extend_from_slice(&self.payload);
        buf
    }

    /// Compute double-keccak256 hash used for signing.
    pub fn digest(&self) -> [u8; 32] {
        let body_bytes = self.serialize();
        let hash1 = keccak256(&body_bytes);
        keccak256(&hash1)
    }
}

// ── NTT wire format encoding ──────────────────────────────────────

/// Encode an NTT NativeTokenTransfer payload (Wormhole wire format).
///
/// Wire format: prefix(4) + decimals(1) + amount(8 BE) + source_token(32) + to(32) + to_chain(2 BE)
/// + additional_payload_len(2 BE = 0)
pub fn encode_ntt_transfer(
    amount: u64,
    decimals: u8,
    source_token: [u8; 32],
    to: [u8; 32],
    to_chain: u16,
) -> Vec<u8> {
    let mut p = Vec::with_capacity(81);
    p.extend_from_slice(&NTT_TRANSFER_PREFIX);
    p.push(decimals);
    p.extend_from_slice(&amount.to_be_bytes());
    p.extend_from_slice(&source_token);
    p.extend_from_slice(&to);
    p.extend_from_slice(&to_chain.to_be_bytes());
    p.extend_from_slice(&0u16.to_be_bytes()); // no additional payload
    p
}

/// Encode an NTT NttManagerMessage wrapping a NativeTokenTransfer.
///
/// Wire format: id(32) + sender(32) + payload_length(2 BE) + payload
pub fn encode_ntt_manager_message(
    id: [u8; 32],
    sender: [u8; 32],
    ntt_transfer_payload: &[u8],
) -> Vec<u8> {
    let mut m = Vec::with_capacity(98 + ntt_transfer_payload.len());
    m.extend_from_slice(&id);
    m.extend_from_slice(&sender);
    let len = ntt_transfer_payload.len() as u16;
    m.extend_from_slice(&len.to_be_bytes());
    m.extend_from_slice(ntt_transfer_payload);
    m
}

/// Wrap an NttManagerMessage in a TransceiverMessage envelope.
///
/// Wire format: prefix(4) + source_ntt_manager(32) + recipient_ntt_manager(32)
///            + ntt_manager_payload_len(2 BE) + ntt_manager_payload
///            + transceiver_payload_len(2 BE = 0)
pub fn encode_transceiver_message(
    source_ntt_manager: [u8; 32],
    recipient_ntt_manager: [u8; 32],
    ntt_manager_payload: &[u8],
) -> Vec<u8> {
    let mut msg = Vec::with_capacity(72 + ntt_manager_payload.len());
    msg.extend_from_slice(&TRANSCEIVER_MESSAGE_PREFIX);
    msg.extend_from_slice(&source_ntt_manager);
    msg.extend_from_slice(&recipient_ntt_manager);
    let len = ntt_manager_payload.len() as u16;
    msg.extend_from_slice(&len.to_be_bytes());
    msg.extend_from_slice(ntt_manager_payload);
    msg.extend_from_slice(&0u16.to_be_bytes()); // no transceiver payload
    msg
}

// ── Guardian signing ──────────────────────────────────────────────

/// Sign a VAA body with a secp256k1 guardian private key.
/// Returns (signature_bytes, body_digest).
///
/// Signature format: guardian_index(1) + r(32) + s(32) + v(1) = 66 bytes.
pub fn sign_vaa(
    body: &VaaBody,
    guardian_key_hex: &str,
    guardian_index: u8,
) -> crate::Result<(Vec<u8>, [u8; 32])> {
    let key_bytes = hex::decode(guardian_key_hex).map_err(|e| crate::PuenteError::Config {
        message: format!("invalid guardian key hex: {e}"),
    })?;
    let signing_key = SigningKey::from_bytes(key_bytes.as_slice().into())
        .map_err(|e| crate::PuenteError::Config {
            message: format!("invalid guardian key: {e}"),
        })?;

    let digest = body.digest();

    // Sign the digest with recoverable signature
    let (sig, recid) = signing_key
        .sign_prehash_recoverable(&digest)
        .map_err(|e| crate::PuenteError::Config {
            message: format!("signing failed: {e}"),
        })?;

    let sig_bytes: [u8; 64] = sig.to_bytes().into();
    let v = recid.to_byte();

    let mut out = Vec::with_capacity(66);
    out.push(guardian_index);
    out.extend_from_slice(&sig_bytes);
    out.push(v);

    info!(guardian_index, "signed VAA (digest: {})", hex::encode(digest));
    Ok((out, digest))
}

/// Encode a complete VAA (header + signatures + body).
///
/// Wire: version(1) + guardian_set_index(4 BE) + num_sigs(1) + sigs + body
pub fn encode_full_vaa(
    body: &VaaBody,
    guardian_set_index: u32,
    signatures: &[u8],
    num_signatures: u8,
) -> Vec<u8> {
    let body_bytes = body.serialize();
    let mut vaa = Vec::with_capacity(6 + signatures.len() + body_bytes.len());
    vaa.push(1u8); // version
    vaa.extend_from_slice(&guardian_set_index.to_be_bytes());
    vaa.push(num_signatures);
    vaa.extend_from_slice(signatures);
    vaa.extend_from_slice(&body_bytes);
    vaa
}

// ── PDA helpers ───────────────────────────────────────────────────

pub fn find_config_pda(ntt_manager: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::CONFIG], ntt_manager)
}

pub fn find_peer_pda(ntt_manager: &Pubkey, chain_id: u16) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::PEER, &chain_id.to_be_bytes()], ntt_manager)
}

pub fn find_inbox_rate_limit_pda(ntt_manager: &Pubkey, chain_id: u16) -> (Pubkey, u8) {
    Pubkey::find_program_address(
        &[seeds::INBOX_RATE_LIMIT, &chain_id.to_be_bytes()],
        ntt_manager,
    )
}

pub fn find_outbox_rate_limit_pda(ntt_manager: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::OUTBOX_RATE_LIMIT], ntt_manager)
}

pub fn find_token_authority_pda(ntt_manager: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::TOKEN_AUTHORITY], ntt_manager)
}

pub fn find_registered_transceiver_pda(
    ntt_manager: &Pubkey,
    transceiver: &Pubkey,
) -> (Pubkey, u8) {
    Pubkey::find_program_address(
        &[seeds::REGISTERED_TRANSCEIVER, transceiver.as_ref()],
        ntt_manager,
    )
}

pub fn find_transceiver_peer_pda(transceiver: &Pubkey, chain_id: u16) -> (Pubkey, u8) {
    Pubkey::find_program_address(
        &[seeds::TRANSCEIVER_PEER, &chain_id.to_be_bytes()],
        transceiver,
    )
}

pub fn find_transceiver_message_pda(
    transceiver: &Pubkey,
    chain_id: u16,
    ntt_msg_id: &[u8; 32],
) -> (Pubkey, u8) {
    Pubkey::find_program_address(
        &[
            seeds::TRANSCEIVER_MESSAGE,
            &chain_id.to_be_bytes(),
            ntt_msg_id,
        ],
        transceiver,
    )
}

pub fn find_inbox_item_pda(ntt_manager: &Pubkey, digest: &[u8; 32]) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::INBOX_ITEM, digest], ntt_manager)
}

pub fn find_emitter_pda(transceiver: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::EMITTER], transceiver)
}

/// Compute the InboxItem digest: keccak256(chain_id_be || ntt_manager_payload_wire)
pub fn compute_inbox_item_digest(from_chain: u16, ntt_manager_payload_wire: &[u8]) -> [u8; 32] {
    let mut data = Vec::with_capacity(2 + ntt_manager_payload_wire.len());
    data.extend_from_slice(&from_chain.to_be_bytes());
    data.extend_from_slice(ntt_manager_payload_wire);
    keccak256(&data)
}

// ── Utils ─────────────────────────────────────────────────────────

pub fn keccak256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Keccak::v256();
    hasher.update(data);
    let mut out = [0u8; 32];
    hasher.finalize(&mut out);
    out
}

/// Generate a random 32-byte message ID.
pub fn random_message_id() -> [u8; 32] {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut id = [0u8; 32];
    let hash = keccak256(&nanos.to_le_bytes());
    id.copy_from_slice(&hash);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KEY: &str = "cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0";

    #[test]
    fn vaa_body_serialization() {
        let body = VaaBody {
            timestamp: 1000,
            nonce: 1,
            emitter_chain: 1,
            emitter_address: [0xAA; 32],
            sequence: 42,
            consistency_level: 1,
            payload: vec![1, 2, 3],
        };
        let bytes = body.serialize();
        assert_eq!(bytes.len(), 54);
        assert_eq!(&bytes[0..4], &1000u32.to_be_bytes());
    }

    #[test]
    fn sign_vaa_produces_valid_signature() {
        let body = VaaBody {
            timestamp: 1000,
            nonce: 0,
            emitter_chain: 1,
            emitter_address: [0xBB; 32],
            sequence: 1,
            consistency_level: 1,
            payload: vec![0xDE, 0xAD],
        };
        let (sig, digest) = sign_vaa(&body, TEST_KEY, 0).unwrap();
        assert_eq!(sig.len(), 66); // index(1) + r(32) + s(32) + v(1)
        assert_eq!(sig[0], 0); // guardian index
        assert_ne!(digest, [0u8; 32]);
    }

    #[test]
    fn full_vaa_encoding() {
        let body = VaaBody {
            timestamp: 500,
            nonce: 0,
            emitter_chain: 2,
            emitter_address: [0x11; 32],
            sequence: 10,
            consistency_level: 1,
            payload: vec![],
        };
        let (sig, _) = sign_vaa(&body, TEST_KEY, 0).unwrap();
        let vaa = encode_full_vaa(&body, 0, &sig, 1);
        assert_eq!(vaa[0], 1); // version
        assert_eq!(&vaa[1..5], &0u32.to_be_bytes()); // guardian set index
        assert_eq!(vaa[5], 1); // num signatures
    }

    #[test]
    fn ntt_transfer_wire_format() {
        let transfer = encode_ntt_transfer(1_000_000, 8, [0x11; 32], [0x22; 32], 2);
        assert_eq!(&transfer[0..4], &NTT_TRANSFER_PREFIX);
        assert_eq!(transfer[4], 8); // decimals
        assert_eq!(&transfer[5..13], &1_000_000u64.to_be_bytes());
    }

    #[test]
    fn transceiver_message_round_trip() {
        let ntt_payload = encode_ntt_transfer(500, 6, [0x33; 32], [0x44; 32], 1);
        let mgr_msg = encode_ntt_manager_message([0xAA; 32], [0xBB; 32], &ntt_payload);
        let full = encode_transceiver_message([0xCC; 32], [0xDD; 32], &mgr_msg);
        assert_eq!(&full[0..4], &TRANSCEIVER_MESSAGE_PREFIX);
        assert_eq!(&full[4..36], &[0xCC; 32]); // source_ntt_manager
        assert_eq!(&full[36..68], &[0xDD; 32]); // recipient_ntt_manager
    }

    #[test]
    fn outbox_item_parse() {
        let mut data = vec![0u8; 8 + 131]; // discriminator + fields
        // amount = 1000 LE
        data[8..16].copy_from_slice(&1000u64.to_le_bytes());
        // decimals = 8
        data[16] = 8;
        // sender = all 0xAA
        data[17..49].copy_from_slice(&[0xAA; 32]);
        // recipient_chain = 2 LE
        data[49..51].copy_from_slice(&2u16.to_le_bytes());

        let item = OutboxItem::from_account_data(&data).unwrap();
        assert_eq!(item.amount, 1000);
        assert_eq!(item.decimals, 8);
        assert_eq!(item.recipient_chain, 2);
    }

    #[test]
    fn pda_derivation_consistency() {
        let manager: Pubkey = program_ids::NTT_MANAGER.parse().unwrap();
        let (config, _) = find_config_pda(&manager);
        assert_ne!(config, Pubkey::default());

        let (peer, _) = find_peer_pda(&manager, 2);
        let (peer2, _) = find_peer_pda(&manager, 3);
        assert_ne!(peer, peer2); // different chains = different PDAs
    }
}
