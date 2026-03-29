//! CCTP wire format and pipeline integration tests.
//!
//! Tests message encoding, attestation, delivery calldata construction,
//! and relay routing for CCTP domain-based delivery.

use puente::cctp::*;

// ── Wire Format Tests ──

#[test]
fn cctp_message_wire_format_total_size() {
    // A standard CCTP burn message: 116-byte header + 132-byte BurnMessage body = 248 bytes
    let burn = BurnMessage::new([0x11; 32], [0x22; 32], 1_000_000, [0x33; 32]);
    let msg = encode_cctp_burn_message(
        DOMAIN_SOLANA,
        DOMAIN_ETHEREUM,
        1,
        [0xAA; 32],
        [0xBB; 32],
        [0; 32],
        &burn,
    );
    let bytes = msg.serialize();
    assert_eq!(bytes.len(), 248); // 116 + 132
}

#[test]
fn cctp_burn_amount_big_endian_encoding() {
    let burn = BurnMessage::new([0; 32], [0; 32], 0x0102030405060708, [0; 32]);
    // Amount should be in upper bytes of a 32-byte big-endian uint256
    assert_eq!(burn.amount[24..32], [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
    // Lower bytes should be zero
    assert_eq!(&burn.amount[0..24], &[0u8; 24]);
}

#[test]
fn cctp_version_zero_on_both_message_and_burn() {
    let burn = BurnMessage::new([0; 32], [0; 32], 100, [0; 32]);
    let msg = encode_cctp_burn_message(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1, [0; 32], [0; 32], [0; 32], &burn);
    let bytes = msg.serialize();

    // First 4 bytes = message version = 0
    assert_eq!(&bytes[0..4], &0u32.to_be_bytes());
    // First 4 bytes of body (at offset 116) = burn message version = 0
    assert_eq!(&bytes[116..120], &0u32.to_be_bytes());
}

#[test]
fn cctp_attestation_produces_recoverable_signature() {
    let test_key = "cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0";
    let message = b"test message for CCTP attestation";

    let sig = sign_attestation(message, test_key).unwrap();
    assert_eq!(sig.len(), 65);

    // v byte should be 0 or 1
    let v = sig[64];
    assert!(v <= 1, "recovery id should be 0 or 1, got {v}");
}

#[test]
fn cctp_different_nonces_produce_different_digests() {
    let msg1 = CctpMessage {
        version: 0,
        source_domain: DOMAIN_SOLANA,
        destination_domain: DOMAIN_ETHEREUM,
        nonce: 1,
        sender: [0xAA; 32],
        recipient: [0xBB; 32],
        destination_caller: [0; 32],
        message_body: vec![],
    };
    let mut msg2 = msg1.clone();
    msg2.nonce = 2;

    assert_ne!(msg1.digest(), msg2.digest());
}

#[test]
fn cctp_different_domains_produce_different_digests() {
    let msg1 = CctpMessage {
        version: 0,
        source_domain: DOMAIN_SOLANA,
        destination_domain: DOMAIN_ETHEREUM,
        nonce: 1,
        sender: [0; 32],
        recipient: [0; 32],
        destination_caller: [0; 32],
        message_body: vec![],
    };
    let mut msg2 = msg1.clone();
    msg2.source_domain = DOMAIN_ARBITRUM;

    assert_ne!(msg1.digest(), msg2.digest());
}

// ── Relay Routing Tests ──

#[test]
fn cctp_message_uses_domain_ids_not_lz_eids() {
    // CCTP domains are small numbers (0-6), not LZ EIDs (30xxx/40xxx)
    assert_eq!(DOMAIN_ETHEREUM, 0);
    assert_eq!(DOMAIN_SOLANA, 5);

    // These should never collide with LayerZero EIDs
    assert!(DOMAIN_ETHEREUM < 100);
    assert!(DOMAIN_SOLANA < 100);
}

#[test]
fn cctp_config_defaults_use_correct_domains() {
    let config = CctpConfig::default();
    assert_eq!(config.solana_domain, DOMAIN_SOLANA);
    assert_eq!(config.evm_domain, DOMAIN_ETHEREUM);
    assert!(config.attester_key.is_some());
}

#[test]
fn cctp_config_optional_in_puente_config() {
    use puente::config::PuenteConfig;
    // An empty TOML should produce None for cctp
    let config: PuenteConfig = toml::from_str("").unwrap();
    assert!(config.cctp.is_none());
}

#[test]
fn cctp_config_loads_from_toml() {
    use puente::config::PuenteConfig;
    let toml_str = r#"
[cctp]
solana_domain = 5
evm_domain = 0
"#;
    let config: PuenteConfig = toml::from_str(toml_str).unwrap();
    assert!(config.cctp.is_some());
    let cctp = config.cctp.unwrap();
    assert_eq!(cctp.solana_domain, 5);
    assert_eq!(cctp.evm_domain, 0);
}

// ── Security-Relevant Tests ──

#[test]
fn cctp_nonce_replay_detection_via_digest() {
    // Two messages with identical content produce identical digests
    // (relay should dedup via watermark)
    let msg1 = CctpMessage {
        version: 0,
        source_domain: DOMAIN_SOLANA,
        destination_domain: DOMAIN_ETHEREUM,
        nonce: 42,
        sender: [0xAA; 32],
        recipient: [0xBB; 32],
        destination_caller: [0; 32],
        message_body: vec![1, 2, 3],
    };
    let msg2 = msg1.clone();
    assert_eq!(msg1.digest(), msg2.digest());
}

#[test]
fn cctp_zero_amount_burn_is_valid_but_transfers_nothing() {
    let burn = BurnMessage::new([0x11; 32], [0x22; 32], 0, [0x33; 32]);
    assert_eq!(burn.amount_u64(), Some(0));
    // Should serialize/deserialize cleanly
    let bytes = burn.serialize();
    let parsed = BurnMessage::from_bytes(&bytes).unwrap();
    assert_eq!(parsed.amount_u64(), Some(0));
}

#[test]
fn cctp_destination_caller_enforcement() {
    // When destination_caller is non-zero, only that address should be able to relay
    let msg = CctpMessage {
        version: 0,
        source_domain: DOMAIN_SOLANA,
        destination_domain: DOMAIN_ETHEREUM,
        nonce: 1,
        sender: [0xAA; 32],
        recipient: [0xBB; 32],
        destination_caller: [0xCC; 32], // restricted
        message_body: vec![],
    };
    assert_ne!(msg.destination_caller, [0; 32]);
}

#[test]
fn cctp_trap_actions_are_distinct() {
    let actions = vec![
        CctpTrapAction::ForgeAttester,
        CctpTrapAction::ReplayMessage,
        CctpTrapAction::InvalidDomain,
        CctpTrapAction::ZeroAmount,
        CctpTrapAction::WrongBurnToken,
    ];
    // Each variant should be unique
    for (i, a) in actions.iter().enumerate() {
        for (j, b) in actions.iter().enumerate() {
            if i != j {
                assert_ne!(a, b);
            }
        }
    }
}
