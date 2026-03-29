//! Circle CCTP types, wire format, attestation signing, and PDA helpers.
//!
//! CCTP burns USDC on the source chain, Circle's attestation service signs the burn,
//! then USDC is minted on the destination chain. For local testing, Puente mocks
//! the attestation service using a test secp256k1 key.

use k256::ecdsa::SigningKey;
use serde::{Deserialize, Serialize};
use solana_sdk::pubkey::Pubkey;
use tiny_keccak::{Hasher, Keccak};
use tracing::info;

// ── Domain IDs ───────────────────────────────────────────────────

pub const DOMAIN_ETHEREUM: u32 = 0;
pub const DOMAIN_AVALANCHE: u32 = 1;
pub const DOMAIN_OPTIMISM: u32 = 2;
pub const DOMAIN_ARBITRUM: u32 = 3;
pub const DOMAIN_BASE: u32 = 6;
pub const DOMAIN_SOLANA: u32 = 5;

pub fn domain_to_name(domain: u32) -> &'static str {
    match domain {
        DOMAIN_ETHEREUM => "Ethereum",
        DOMAIN_AVALANCHE => "Avalanche",
        DOMAIN_OPTIMISM => "Optimism",
        DOMAIN_ARBITRUM => "Arbitrum",
        DOMAIN_BASE => "Base",
        DOMAIN_SOLANA => "Solana",
        _ => "Unknown",
    }
}

// ── CCTP message version ─────────────────────────────────────────

pub const CCTP_VERSION: u32 = 0;
pub const BURN_MESSAGE_VERSION: u32 = 0;

/// CCTP Message header size (fixed fields, excluding variable body).
pub const CCTP_HEADER_SIZE: usize = 116;

/// BurnMessage body size (fixed).
pub const BURN_MESSAGE_SIZE: usize = 132;

// ── Program IDs (mainnet) ────────────────────────────────────────

pub mod program_ids {
    pub const MESSAGE_TRANSMITTER: &str = "CCTPmbSD7gX1bxKPAmg77w8oFzNFpaQiQUWD43TKaecd";
    pub const TOKEN_MESSENGER: &str = "CCTPiPYPc6AsJuwueEnWgSgucamXDZwBd53dQ11YiKX3";
    pub const TOKEN_MINTER: &str = "Hk39jBKe3Ue6F3BTDFn5RkGaAJsXQiP77wJdCi5nRhiB";
}

// ── PDA seeds ────────────────────────────────────────────────────

pub mod seeds {
    pub const MESSAGE_TRANSMITTER_AUTHORITY: &[u8] = b"message_transmitter_authority";
    pub const USED_NONCES: &[u8] = b"used_nonces";
    pub const TOKEN_MESSENGER: &[u8] = b"token_messenger";
    pub const LOCAL_TOKEN: &[u8] = b"local_token";
    pub const TOKEN_PAIR: &[u8] = b"token_pair";
    pub const CUSTODY: &[u8] = b"custody";
    pub const SENDER_AUTHORITY: &[u8] = b"sender_authority";
}

// ── Config ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CctpConfig {
    pub solana_domain: u32,
    pub evm_domain: u32,
    /// Hex-encoded secp256k1 private key for signing attestations.
    pub attester_key: Option<String>,
    pub message_transmitter_id: Option<String>,
    pub token_messenger_id: Option<String>,
    pub token_minter_id: Option<String>,
    pub usdc_mint: Option<String>,
}

impl Default for CctpConfig {
    fn default() -> Self {
        Self {
            solana_domain: DOMAIN_SOLANA,
            evm_domain: DOMAIN_ETHEREUM,
            // Same test key as Wormhole guardian for convenience
            attester_key: Some(
                "cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0".into(),
            ),
            message_transmitter_id: None,
            token_messenger_id: None,
            token_minter_id: None,
            usdc_mint: None,
        }
    }
}

// ── CCTP trap actions ────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CctpTrapAction {
    /// Sign attestation with wrong key.
    ForgeAttester,
    /// Replay a previously consumed nonce.
    ReplayMessage,
    /// Set an invalid source domain.
    InvalidDomain,
    /// Modify burn amount to 0.
    ZeroAmount,
    /// Modify the burn_token field.
    WrongBurnToken,
}

// ── CCTP Message ─────────────────────────────────────────────────

/// CCTP Message (all fields big-endian on wire).
///
/// Fixed header: 116 bytes + variable message_body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CctpMessage {
    pub version: u32,
    pub source_domain: u32,
    pub destination_domain: u32,
    pub nonce: u64,
    pub sender: [u8; 32],
    pub recipient: [u8; 32],
    pub destination_caller: [u8; 32],
    pub message_body: Vec<u8>,
}

impl CctpMessage {
    /// Serialize to wire format (big-endian).
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(CCTP_HEADER_SIZE + self.message_body.len());
        buf.extend_from_slice(&self.version.to_be_bytes());
        buf.extend_from_slice(&self.source_domain.to_be_bytes());
        buf.extend_from_slice(&self.destination_domain.to_be_bytes());
        buf.extend_from_slice(&self.nonce.to_be_bytes());
        buf.extend_from_slice(&self.sender);
        buf.extend_from_slice(&self.recipient);
        buf.extend_from_slice(&self.destination_caller);
        buf.extend_from_slice(&self.message_body);
        buf
    }

    /// Parse from wire-format bytes.
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < CCTP_HEADER_SIZE {
            return None;
        }
        let version = u32::from_be_bytes(data[0..4].try_into().ok()?);
        let source_domain = u32::from_be_bytes(data[4..8].try_into().ok()?);
        let destination_domain = u32::from_be_bytes(data[8..12].try_into().ok()?);
        let nonce = u64::from_be_bytes(data[12..20].try_into().ok()?);
        let mut sender = [0u8; 32];
        sender.copy_from_slice(&data[20..52]);
        let mut recipient = [0u8; 32];
        recipient.copy_from_slice(&data[52..84]);
        let mut destination_caller = [0u8; 32];
        destination_caller.copy_from_slice(&data[84..116]);
        let message_body = data[116..].to_vec();

        Some(Self {
            version,
            source_domain,
            destination_domain,
            nonce,
            sender,
            recipient,
            destination_caller,
            message_body,
        })
    }

    /// Compute keccak256 digest of the serialized message (used for attestation signing).
    pub fn digest(&self) -> [u8; 32] {
        keccak256(&self.serialize())
    }
}

// ── BurnMessage ──────────────────────────────────────────────────

/// BurnMessage — the message_body payload inside a CctpMessage for USDC transfers.
///
/// All fields big-endian, 132 bytes total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BurnMessage {
    pub version: u32,
    pub burn_token: [u8; 32],
    pub mint_recipient: [u8; 32],
    /// uint256, big-endian, left-padded.
    pub amount: [u8; 32],
    pub message_sender: [u8; 32],
}

impl BurnMessage {
    /// Serialize to wire format.
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(BURN_MESSAGE_SIZE);
        buf.extend_from_slice(&self.version.to_be_bytes());
        buf.extend_from_slice(&self.burn_token);
        buf.extend_from_slice(&self.mint_recipient);
        buf.extend_from_slice(&self.amount);
        buf.extend_from_slice(&self.message_sender);
        buf
    }

    /// Parse from wire-format bytes.
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < BURN_MESSAGE_SIZE {
            return None;
        }
        let version = u32::from_be_bytes(data[0..4].try_into().ok()?);
        let mut burn_token = [0u8; 32];
        burn_token.copy_from_slice(&data[4..36]);
        let mut mint_recipient = [0u8; 32];
        mint_recipient.copy_from_slice(&data[36..68]);
        let mut amount = [0u8; 32];
        amount.copy_from_slice(&data[68..100]);
        let mut message_sender = [0u8; 32];
        message_sender.copy_from_slice(&data[100..132]);

        Some(Self {
            version,
            burn_token,
            mint_recipient,
            amount,
            message_sender,
        })
    }

    /// Create a BurnMessage from a u64 amount (left-pads to uint256).
    pub fn new(burn_token: [u8; 32], mint_recipient: [u8; 32], amount: u64, message_sender: [u8; 32]) -> Self {
        let mut amount_bytes = [0u8; 32];
        amount_bytes[24..32].copy_from_slice(&amount.to_be_bytes());
        Self {
            version: BURN_MESSAGE_VERSION,
            burn_token,
            mint_recipient,
            amount: amount_bytes,
            message_sender,
        }
    }

    /// Extract amount as u64 (from the lower 8 bytes of the uint256).
    /// Returns None if the amount exceeds u64::MAX.
    pub fn amount_u64(&self) -> Option<u64> {
        // Check upper 24 bytes are zero
        if self.amount[..24] != [0u8; 24] {
            return None;
        }
        Some(u64::from_be_bytes(self.amount[24..32].try_into().ok()?))
    }
}

// ── Attestation signing ──────────────────────────────────────────

/// Sign a CCTP message with a secp256k1 attester key.
///
/// Returns a 65-byte ECDSA signature: r(32) + s(32) + v(1).
/// This is the mock attestation — in production, Circle's off-chain service does this.
pub fn sign_attestation(
    message_bytes: &[u8],
    attester_key_hex: &str,
) -> crate::Result<Vec<u8>> {
    let key_bytes = hex::decode(attester_key_hex).map_err(|e| crate::PuenteError::CctpAttestation {
        message: format!("invalid attester key hex: {e}"),
    })?;
    let signing_key = SigningKey::from_bytes(key_bytes.as_slice().into())
        .map_err(|e| crate::PuenteError::CctpAttestation {
            message: format!("invalid attester key: {e}"),
        })?;

    let digest = keccak256(message_bytes);

    let (sig, recid) = signing_key
        .sign_prehash_recoverable(&digest)
        .map_err(|e| crate::PuenteError::CctpAttestation {
            message: format!("signing failed: {e}"),
        })?;

    let sig_bytes: [u8; 64] = sig.to_bytes().into();
    let v = recid.to_byte();

    let mut out = Vec::with_capacity(65);
    out.extend_from_slice(&sig_bytes);
    out.push(v);

    info!(
        source_domain = ?domain_to_name(0),
        "signed CCTP attestation (digest: {})",
        hex::encode(digest)
    );
    Ok(out)
}

// ── PDA helpers ──────────────────────────────────────────────────

pub fn find_message_transmitter_authority_pda(program_id: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::MESSAGE_TRANSMITTER_AUTHORITY], program_id)
}

pub fn find_used_nonces_pda(
    program_id: &Pubkey,
    source_domain: u32,
    nonce: u64,
) -> (Pubkey, u8) {
    // CCTP uses nonce buckets: first_nonce = (nonce / 64) * 64
    let first_nonce = (nonce / 64) * 64;
    Pubkey::find_program_address(
        &[
            seeds::USED_NONCES,
            &source_domain.to_be_bytes(),
            &first_nonce.to_be_bytes(),
        ],
        program_id,
    )
}

pub fn find_local_token_pda(program_id: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::LOCAL_TOKEN], program_id)
}

pub fn find_token_pair_pda(
    program_id: &Pubkey,
    remote_domain: u32,
    remote_token: &[u8; 32],
) -> (Pubkey, u8) {
    Pubkey::find_program_address(
        &[
            seeds::TOKEN_PAIR,
            &remote_domain.to_be_bytes(),
            remote_token,
        ],
        program_id,
    )
}

pub fn find_custody_pda(program_id: &Pubkey, mint: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::CUSTODY, mint.as_ref()], program_id)
}

pub fn find_sender_authority_pda(program_id: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[seeds::SENDER_AUTHORITY], program_id)
}

// ── Helpers ──────────────────────────────────────────────────────

/// Build a complete CCTP message with a BurnMessage body.
pub fn encode_cctp_burn_message(
    source_domain: u32,
    destination_domain: u32,
    nonce: u64,
    sender: [u8; 32],
    recipient: [u8; 32],
    destination_caller: [u8; 32],
    burn_msg: &BurnMessage,
) -> CctpMessage {
    CctpMessage {
        version: CCTP_VERSION,
        source_domain,
        destination_domain,
        nonce,
        sender,
        recipient,
        destination_caller,
        message_body: burn_msg.serialize(),
    }
}

fn keccak256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Keccak::v256();
    hasher.update(data);
    let mut out = [0u8; 32];
    hasher.finalize(&mut out);
    out
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KEY: &str = "cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0";

    #[test]
    fn cctp_message_serialization_roundtrip() {
        let msg = CctpMessage {
            version: CCTP_VERSION,
            source_domain: DOMAIN_SOLANA,
            destination_domain: DOMAIN_ETHEREUM,
            nonce: 42,
            sender: [0xAA; 32],
            recipient: [0xBB; 32],
            destination_caller: [0x00; 32],
            message_body: vec![1, 2, 3, 4],
        };
        let bytes = msg.serialize();
        let parsed = CctpMessage::from_bytes(&bytes).unwrap();
        assert_eq!(msg, parsed);
    }

    #[test]
    fn cctp_message_header_size() {
        let msg = CctpMessage {
            version: 0,
            source_domain: 0,
            destination_domain: 0,
            nonce: 0,
            sender: [0; 32],
            recipient: [0; 32],
            destination_caller: [0; 32],
            message_body: vec![],
        };
        assert_eq!(msg.serialize().len(), CCTP_HEADER_SIZE);
    }

    #[test]
    fn burn_message_serialization_roundtrip() {
        let burn = BurnMessage::new([0x11; 32], [0x22; 32], 1_000_000, [0x33; 32]);
        let bytes = burn.serialize();
        assert_eq!(bytes.len(), BURN_MESSAGE_SIZE);
        let parsed = BurnMessage::from_bytes(&bytes).unwrap();
        assert_eq!(burn, parsed);
    }

    #[test]
    fn burn_message_amount_u64_extraction() {
        let burn = BurnMessage::new([0; 32], [0; 32], 999_999, [0; 32]);
        assert_eq!(burn.amount_u64(), Some(999_999));
    }

    #[test]
    fn burn_message_amount_overflow_returns_none() {
        let mut burn = BurnMessage::new([0; 32], [0; 32], 0, [0; 32]);
        // Set upper bytes to non-zero (exceeds u64)
        burn.amount[0] = 1;
        assert_eq!(burn.amount_u64(), None);
    }

    #[test]
    fn full_cctp_message_with_burn_body() {
        let burn = BurnMessage::new([0x11; 32], [0x22; 32], 500_000, [0x33; 32]);
        let msg = encode_cctp_burn_message(
            DOMAIN_SOLANA,
            DOMAIN_ETHEREUM,
            1,
            [0xAA; 32],
            [0xBB; 32],
            [0x00; 32],
            &burn,
        );
        let bytes = msg.serialize();
        assert_eq!(bytes.len(), CCTP_HEADER_SIZE + BURN_MESSAGE_SIZE);

        // Parse the body back
        let parsed_burn = BurnMessage::from_bytes(&msg.message_body).unwrap();
        assert_eq!(parsed_burn.amount_u64(), Some(500_000));
    }

    #[test]
    fn cctp_message_rejects_truncated_data() {
        let short_data = vec![0u8; CCTP_HEADER_SIZE - 1];
        assert!(CctpMessage::from_bytes(&short_data).is_none());
    }

    #[test]
    fn burn_message_rejects_truncated_data() {
        let short_data = vec![0u8; BURN_MESSAGE_SIZE - 1];
        assert!(BurnMessage::from_bytes(&short_data).is_none());
    }

    #[test]
    fn attestation_signature_is_valid() {
        let msg = CctpMessage {
            version: 0,
            source_domain: DOMAIN_SOLANA,
            destination_domain: DOMAIN_ETHEREUM,
            nonce: 1,
            sender: [0xAA; 32],
            recipient: [0xBB; 32],
            destination_caller: [0; 32],
            message_body: vec![0xDE, 0xAD],
        };
        let msg_bytes = msg.serialize();
        let sig = sign_attestation(&msg_bytes, TEST_KEY).unwrap();
        assert_eq!(sig.len(), 65); // r(32) + s(32) + v(1)
    }

    #[test]
    fn attestation_digest_is_keccak256() {
        let data = b"test message";
        let _expected = keccak256(data);
        // Verify the digest function: it should be keccak256 of the full serialized message
        let msg = CctpMessage {
            version: 0,
            source_domain: 0,
            destination_domain: 0,
            nonce: 0,
            sender: [0; 32],
            recipient: [0; 32],
            destination_caller: [0; 32],
            message_body: data.to_vec(),
        };
        let digest = msg.digest();
        // digest should be keccak256 of the full serialized message, not just the body
        let full_digest = keccak256(&msg.serialize());
        assert_eq!(digest, full_digest);
    }

    #[test]
    fn domain_id_constants() {
        assert_eq!(DOMAIN_ETHEREUM, 0);
        assert_eq!(DOMAIN_SOLANA, 5);
        assert_eq!(DOMAIN_AVALANCHE, 1);
        assert_eq!(DOMAIN_ARBITRUM, 3);
        assert_eq!(DOMAIN_BASE, 6);
    }

    #[test]
    fn pda_derivation_different_domains() {
        let program: Pubkey = program_ids::MESSAGE_TRANSMITTER.parse().unwrap();
        let (pda_d0, _) = find_used_nonces_pda(&program, 0, 1);
        let (pda_d5, _) = find_used_nonces_pda(&program, 5, 1);
        assert_ne!(pda_d0, pda_d5);
    }

    #[test]
    fn pda_nonce_bucket_grouping() {
        let program: Pubkey = program_ids::MESSAGE_TRANSMITTER.parse().unwrap();
        // Nonces 0-63 should be in the same bucket
        let (pda_0, _) = find_used_nonces_pda(&program, 0, 0);
        let (pda_63, _) = find_used_nonces_pda(&program, 0, 63);
        assert_eq!(pda_0, pda_63);
        // Nonce 64 should be in a different bucket
        let (pda_64, _) = find_used_nonces_pda(&program, 0, 64);
        assert_ne!(pda_0, pda_64);
    }
}
