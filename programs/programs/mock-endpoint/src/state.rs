use anchor_lang::prelude::*;

// === PDA Seeds (matching real LZ Endpoint exactly) ===

pub const ENDPOINT_SEED: &[u8] = b"Endpoint";
pub const OAPP_SEED: &[u8] = b"OApp";
pub const NONCE_SEED: &[u8] = b"Nonce";
pub const PAYLOAD_HASH_SEED: &[u8] = b"PayloadHash";
pub const COMPOSED_MESSAGE_HASH_SEED: &[u8] = b"ComposedMessageHash";
pub const SEND_LIBRARY_CONFIG_SEED: &[u8] = b"SendLibraryConfig";
pub const MESSAGE_LIB_SEED: &[u8] = b"MessageLib";
pub const PENDING_NONCE_SEED: &[u8] = b"PendingNonce";
pub const TREASURY_SEED: &[u8] = b"Treasury";
pub const EVENT_SEED: &[u8] = b"__event_authority";

pub const EMPTY_PAYLOAD_HASH: [u8; 32] = [0u8; 32];

// === Account State Structs ===

/// Mock endpoint settings. Matches real EndpointSettings layout for eid/admin/bump
/// but adds mock-specific fields (paused, quote_fee).
#[account]
#[derive(InitSpace)]
pub struct EndpointSettings {
    pub eid: u32,
    pub bump: u8,
    pub admin: Pubkey,
    pub paused: bool,
    /// Fee returned by quote() in lamports.
    pub quote_fee: u64,
}

/// OApp registration. Matches real OAppRegistry layout exactly.
#[account]
#[derive(InitSpace)]
pub struct OAppRegistry {
    pub delegate: Pubkey,
    pub bump: u8,
}

/// Nonce tracking. Matches real Nonce layout exactly.
#[account]
#[derive(InitSpace)]
pub struct Nonce {
    pub bump: u8,
    pub outbound_nonce: u64,
    pub inbound_nonce: u64,
}

/// Pending inbound nonce for out-of-order delivery support.
/// The mock doesn't use this (sequential only), but the PDA must exist
/// because get_accounts_for_clear() derives and passes it.
#[account]
#[derive(InitSpace)]
pub struct PendingInboundNonce {
    pub bump: u8,
}

/// Payload hash for receive verification. Matches real PayloadHash layout exactly.
#[account]
#[derive(InitSpace)]
pub struct PayloadHash {
    pub hash: [u8; 32],
    pub bump: u8,
}

/// Compose message state. Matches real ComposeMessageState layout exactly.
#[account]
#[derive(InitSpace)]
pub struct ComposeMessageState {
    pub received: bool,
    pub bump: u8,
}

/// Send library config. Matches real SendLibraryConfig layout exactly.
/// In the mock, message_lib always points to the mock endpoint itself.
#[account]
#[derive(InitSpace)]
pub struct SendLibraryConfig {
    pub message_lib: Pubkey,
    pub bump: u8,
}

/// Message lib info. Matches real MessageLibInfo layout exactly.
#[account]
#[derive(InitSpace)]
pub struct MessageLibInfo {
    pub message_lib_type: u8, // 0=Send, 1=Receive, 2=SendAndReceive
    pub bump: u8,
    pub message_lib_bump: u8,
}

// OutboxMessage struct removed — send() emits a PacketSent event instead,
// matching the real endpoint's behavior (emit_cpi! rather than on-chain state).
// The relay watches transaction logs for PacketSent events.
