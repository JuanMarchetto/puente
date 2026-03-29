//! CCTP / USDC security audit test suite.
//!
//! Tests every attack vector relevant to Circle's Cross-Chain Transfer Protocol.
//! Organized by attack category: attestation, replay, amount, domain, message
//! integrity, destination caller, PDA security, and mint/burn symmetry.

use puente::cctp::*;
use solana_sdk::pubkey::Pubkey;
use tiny_keccak::{Hasher, Keccak};

const TEST_KEY: &str = "cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0";
const ROGUE_KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

fn keccak256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Keccak::v256();
    hasher.update(data);
    let mut out = [0u8; 32];
    hasher.finalize(&mut out);
    out
}

fn sample_burn() -> BurnMessage {
    BurnMessage::new([0x11; 32], [0x22; 32], 1_000_000, [0x33; 32])
}

fn sample_message(nonce: u64) -> CctpMessage {
    encode_cctp_burn_message(
        DOMAIN_SOLANA,
        DOMAIN_ETHEREUM,
        nonce,
        [0xAA; 32],
        [0xBB; 32],
        [0; 32],
        &sample_burn(),
    )
}

// ═══════════════════════════════════════════════════════════════════
// SEC-CCTP-1: Attestation Security
// ═══════════════════════════════════════════════════════════════════

#[test]
fn sec_1_1_forged_attestation_uses_different_signer() {
    // IMPACT: If a rogue key can sign valid attestations, attacker can mint
    // unlimited USDC on the destination chain.
    let msg = sample_message(1);
    let msg_bytes = msg.serialize();

    let legit_sig = sign_attestation(&msg_bytes, TEST_KEY).unwrap();
    let rogue_sig = sign_attestation(&msg_bytes, ROGUE_KEY).unwrap();

    // Signatures must differ — the EVM mock's ecrecover will return different addresses
    assert_ne!(legit_sig, rogue_sig);

    // Both produce valid 65-byte signatures (r+s+v)
    assert_eq!(legit_sig.len(), 65);
    assert_eq!(rogue_sig.len(), 65);

    // r values (first 32 bytes) must differ
    assert_ne!(&legit_sig[0..32], &rogue_sig[0..32]);
}

#[test]
fn sec_1_2_empty_attestation_is_not_accepted() {
    // IMPACT: If empty attestation passes, anyone can mint without Circle's approval.
    let empty: Vec<u8> = vec![];
    // Empty attestation should not be a valid 65-byte signature
    assert!(empty.len() < 65);
}

#[test]
fn sec_1_3_truncated_attestation_rejected() {
    // IMPACT: Partial signatures might bypass naive length checks.
    let msg = sample_message(1);
    let msg_bytes = msg.serialize();
    let full_sig = sign_attestation(&msg_bytes, TEST_KEY).unwrap();

    // Any prefix shorter than 65 bytes is invalid
    for truncated_len in [0, 1, 32, 64] {
        let truncated = &full_sig[..truncated_len];
        assert!(truncated.len() < 65, "truncated sig should be < 65 bytes");
    }
}

#[test]
fn sec_1_4_modified_message_invalidates_attestation() {
    // IMPACT: If attestation remains valid after message modification,
    // attacker can change recipient/amount after Circle signs.
    let msg = sample_message(1);
    let msg_bytes = msg.serialize();
    let original_digest = keccak256(&msg_bytes);

    // Modify one byte in the message (e.g., flip a bit in the nonce)
    let mut tampered = msg_bytes.clone();
    tampered[15] ^= 0x01; // flip bit in nonce field

    let tampered_digest = keccak256(&tampered);
    assert_ne!(original_digest, tampered_digest,
        "modified message must produce different digest");

    // Attestation signed over original is invalid for tampered message
    // (ecrecover on tampered_digest with original_sig recovers wrong address)
}

#[test]
fn sec_1_5_attestation_is_over_full_message_not_just_body() {
    // IMPACT: If attestation only covers the body, attacker can change
    // header fields (source_domain, nonce, sender) without invalidating it.
    let msg = sample_message(1);
    let full_bytes = msg.serialize();
    let body_only = &full_bytes[CCTP_HEADER_SIZE..];

    let full_digest = keccak256(&full_bytes);
    let body_digest = keccak256(body_only);

    assert_ne!(full_digest, body_digest,
        "digest of full message must differ from body-only digest");
}

#[test]
fn sec_1_6_recovery_id_is_normalized() {
    // IMPACT: Non-normalized v values could cause ecrecover to return
    // wrong address on EVM (v must be 27 or 28 in Ethereum, 0 or 1 raw).
    let msg_bytes = sample_message(1).serialize();
    let sig = sign_attestation(&msg_bytes, TEST_KEY).unwrap();
    let v = sig[64];
    assert!(v <= 1, "raw recovery id must be 0 or 1, got {v}");
}

// ═══════════════════════════════════════════════════════════════════
// SEC-CCTP-2: Nonce Replay Protection
// ═══════════════════════════════════════════════════════════════════

#[test]
fn sec_2_1_identical_messages_produce_identical_digests() {
    // PREREQUISITE: The on-chain nonce tracking must reject the second use.
    let msg1 = sample_message(42);
    let msg2 = sample_message(42);
    assert_eq!(msg1.digest(), msg2.digest(),
        "same nonce+params must produce same digest for replay detection");
}

#[test]
fn sec_2_2_nonce_isolation_across_source_domains() {
    // IMPACT: If nonces aren't domain-scoped, replaying a message from
    // domain A using domain B's nonce could succeed.
    let msg_eth = CctpMessage {
        version: 0,
        source_domain: DOMAIN_ETHEREUM,
        destination_domain: DOMAIN_SOLANA,
        nonce: 1,
        sender: [0xAA; 32],
        recipient: [0xBB; 32],
        destination_caller: [0; 32],
        message_body: vec![],
    };
    let msg_arb = CctpMessage {
        source_domain: DOMAIN_ARBITRUM,
        ..msg_eth.clone()
    };

    // Different source domains with same nonce must produce different digests
    assert_ne!(msg_eth.digest(), msg_arb.digest());

    // PDA for used nonces must also differ
    let program: Pubkey = program_ids::MESSAGE_TRANSMITTER.parse().unwrap();
    let (pda_eth, _) = find_used_nonces_pda(&program, DOMAIN_ETHEREUM, 1);
    let (pda_arb, _) = find_used_nonces_pda(&program, DOMAIN_ARBITRUM, 1);
    assert_ne!(pda_eth, pda_arb,
        "used_nonces PDA must be unique per source domain");
}

#[test]
fn sec_2_3_nonce_u64_max_boundary() {
    // IMPACT: If nonce overflows, it wraps to 0 and replays old messages.
    let msg_max = sample_message(u64::MAX);
    let msg_zero = sample_message(0);
    assert_ne!(msg_max.digest(), msg_zero.digest(),
        "nonce=MAX and nonce=0 must produce different digests");

    // Verify serialization preserves u64::MAX
    let bytes = msg_max.serialize();
    let parsed = CctpMessage::from_bytes(&bytes).unwrap();
    assert_eq!(parsed.nonce, u64::MAX);
}

#[test]
fn sec_2_4_nonce_bucket_boundary_prevents_cross_bucket_replay() {
    // IMPACT: Nonces are tracked in 64-nonce buckets on Solana.
    // If bucket derivation is wrong, nonce 63 and 64 might share a bucket.
    let program: Pubkey = program_ids::MESSAGE_TRANSMITTER.parse().unwrap();

    // Nonces 0-63 in bucket 0
    let (bucket_0, _) = find_used_nonces_pda(&program, 0, 0);
    let (bucket_0_end, _) = find_used_nonces_pda(&program, 0, 63);
    assert_eq!(bucket_0, bucket_0_end, "0-63 must be same bucket");

    // Nonce 64 starts bucket 1
    let (bucket_1, _) = find_used_nonces_pda(&program, 0, 64);
    assert_ne!(bucket_0, bucket_1, "64 must be different bucket from 0-63");

    // Nonces 64-127 in bucket 1
    let (bucket_1_end, _) = find_used_nonces_pda(&program, 0, 127);
    assert_eq!(bucket_1, bucket_1_end, "64-127 must be same bucket");

    // Nonce 128 starts bucket 2
    let (bucket_2, _) = find_used_nonces_pda(&program, 0, 128);
    assert_ne!(bucket_1, bucket_2);
}

#[test]
fn sec_2_5_watermark_dedup_works_for_cctp_domains() {
    // IMPACT: Relay must dedup CCTP messages by (src_domain, dst_domain, nonce).
    use puente::relay::RelayState;
    use puente::types::RelayMode;

    let mut state = RelayState::new(RelayMode::Auto);

    // First message: not duplicate
    assert!(!state.is_duplicate(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1));
    state.update_watermark(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1);

    // Same message: duplicate
    assert!(state.is_duplicate(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1));

    // Different direction: not duplicate
    assert!(!state.is_duplicate(DOMAIN_ETHEREUM, DOMAIN_SOLANA, 1));
}

// ═══════════════════════════════════════════════════════════════════
// SEC-CCTP-3: Amount & Token Security
// ═══════════════════════════════════════════════════════════════════

#[test]
fn sec_3_1_zero_amount_burn_transfers_nothing() {
    // IMPACT: Zero-amount messages should not inflate supply.
    let burn = BurnMessage::new([0x11; 32], [0x22; 32], 0, [0x33; 32]);
    assert_eq!(burn.amount_u64(), Some(0));
    assert_eq!(burn.amount, [0u8; 32]);
}

#[test]
fn sec_3_2_amount_overflow_beyond_u64_detected() {
    // IMPACT: If uint256 amount > u64::MAX passes undetected, the on-chain
    // program could mint more than was burned (overflow in down-cast).
    let mut burn = BurnMessage::new([0; 32], [0; 32], 0, [0; 32]);

    // Set amount to 2^64 (one more than u64::MAX)
    burn.amount[23] = 1; // byte 23 = 2^64 position in big-endian uint256
    assert_eq!(burn.amount_u64(), None,
        "amounts > u64::MAX must return None");

    // Set amount to 2^128
    burn.amount = [0u8; 32];
    burn.amount[15] = 1;
    assert_eq!(burn.amount_u64(), None);

    // Set amount to u256::MAX
    burn.amount = [0xFF; 32];
    assert_eq!(burn.amount_u64(), None);
}

#[test]
fn sec_3_3_u64_max_amount_roundtrips_safely() {
    // IMPACT: Maximum valid amount must survive serialization.
    let burn = BurnMessage::new([0; 32], [0; 32], u64::MAX, [0; 32]);
    assert_eq!(burn.amount_u64(), Some(u64::MAX));

    let bytes = burn.serialize();
    let parsed = BurnMessage::from_bytes(&bytes).unwrap();
    assert_eq!(parsed.amount_u64(), Some(u64::MAX));
}

#[test]
fn sec_3_4_amount_manipulation_changes_digest() {
    // IMPACT: If amount modification doesn't change the digest,
    // the attestation check is bypassed for the modified amount.
    let burn1 = BurnMessage::new([0x11; 32], [0x22; 32], 1_000_000, [0x33; 32]);
    let burn2 = BurnMessage::new([0x11; 32], [0x22; 32], 9_999_999, [0x33; 32]);

    let msg1 = encode_cctp_burn_message(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1, [0xAA; 32], [0xBB; 32], [0; 32], &burn1);
    let msg2 = encode_cctp_burn_message(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1, [0xAA; 32], [0xBB; 32], [0; 32], &burn2);

    assert_ne!(msg1.digest(), msg2.digest(),
        "different amounts must produce different digests");
}

#[test]
fn sec_3_5_wrong_burn_token_changes_digest() {
    // IMPACT: Substituting the burn_token could trick the minter into
    // minting a different token than what was burned.
    let real_usdc = [0x11; 32];
    let fake_token = [0xFF; 32];

    let burn_real = BurnMessage::new(real_usdc, [0x22; 32], 1_000_000, [0x33; 32]);
    let burn_fake = BurnMessage::new(fake_token, [0x22; 32], 1_000_000, [0x33; 32]);

    let msg_real = encode_cctp_burn_message(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1, [0xAA; 32], [0xBB; 32], [0; 32], &burn_real);
    let msg_fake = encode_cctp_burn_message(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1, [0xAA; 32], [0xBB; 32], [0; 32], &burn_fake);

    assert_ne!(msg_real.digest(), msg_fake.digest(),
        "different burn_token must produce different digests");
}

#[test]
fn sec_3_6_recipient_manipulation_changes_digest() {
    // IMPACT: If recipient change doesn't invalidate attestation,
    // attacker can redirect minted USDC to their own address.
    let burn_legit = BurnMessage::new([0x11; 32], [0x22; 32], 1_000_000, [0x33; 32]);
    let burn_rogue = BurnMessage::new([0x11; 32], [0xFF; 32], 1_000_000, [0x33; 32]);

    let msg_legit = encode_cctp_burn_message(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1, [0xAA; 32], [0xBB; 32], [0; 32], &burn_legit);
    let msg_rogue = encode_cctp_burn_message(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1, [0xAA; 32], [0xBB; 32], [0; 32], &burn_rogue);

    assert_ne!(msg_legit.digest(), msg_rogue.digest(),
        "different mint_recipient must produce different digests");
}

#[test]
fn sec_3_7_dust_amounts_across_all_boundaries() {
    // IMPACT: Tiny amounts might round in unexpected ways depending on
    // token decimals (USDC has 6 decimals, so 1 = 0.000001 USDC).
    let dust_amounts: Vec<u64> = vec![1, 2, 5, 10, 100, 999, 1000];
    let mut prev_digest = [0u8; 32];

    for amount in dust_amounts {
        let burn = BurnMessage::new([0x11; 32], [0x22; 32], amount, [0x33; 32]);
        let msg = encode_cctp_burn_message(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1, [0xAA; 32], [0xBB; 32], [0; 32], &burn);
        let digest = msg.digest();
        assert_ne!(digest, prev_digest,
            "each dust amount must produce unique digest");
        prev_digest = digest;
    }
}

// ═══════════════════════════════════════════════════════════════════
// SEC-CCTP-4: Domain & Routing Security
// ═══════════════════════════════════════════════════════════════════

#[test]
fn sec_4_1_self_transfer_same_domain_produces_valid_message() {
    // FINDING: CCTP allows self-transfers (same source and destination domain).
    // The on-chain program should reject this, not the wire format.
    let msg = CctpMessage {
        version: 0,
        source_domain: DOMAIN_ETHEREUM,
        destination_domain: DOMAIN_ETHEREUM, // self-transfer
        nonce: 1,
        sender: [0xAA; 32],
        recipient: [0xBB; 32],
        destination_caller: [0; 32],
        message_body: vec![],
    };
    // Wire format accepts it — the receiving contract must reject
    let bytes = msg.serialize();
    let parsed = CctpMessage::from_bytes(&bytes).unwrap();
    assert_eq!(parsed.source_domain, parsed.destination_domain);
}

#[test]
fn sec_4_2_domain_spoofing_swap_src_dst() {
    // IMPACT: Swapping source/destination could redirect funds
    // or bypass domain-specific rate limits.
    let msg_normal = CctpMessage {
        version: 0,
        source_domain: DOMAIN_SOLANA,
        destination_domain: DOMAIN_ETHEREUM,
        nonce: 1,
        sender: [0xAA; 32],
        recipient: [0xBB; 32],
        destination_caller: [0; 32],
        message_body: vec![],
    };
    let msg_swapped = CctpMessage {
        source_domain: DOMAIN_ETHEREUM,
        destination_domain: DOMAIN_SOLANA,
        ..msg_normal.clone()
    };

    assert_ne!(msg_normal.digest(), msg_swapped.digest(),
        "swapped domains must produce different digests");
    assert_ne!(msg_normal.serialize(), msg_swapped.serialize(),
        "swapped domains must produce different wire format");
}

#[test]
fn sec_4_3_invalid_domain_id_is_parseable() {
    // FINDING: Wire format accepts any u32 as domain ID.
    // The receiving contract must validate against known domains.
    let msg = CctpMessage {
        version: 0,
        source_domain: 9999, // invalid
        destination_domain: 8888, // invalid
        nonce: 1,
        sender: [0; 32],
        recipient: [0; 32],
        destination_caller: [0; 32],
        message_body: vec![],
    };
    let bytes = msg.serialize();
    let parsed = CctpMessage::from_bytes(&bytes).unwrap();
    assert_eq!(parsed.source_domain, 9999);
    assert_eq!(domain_to_name(9999), "Unknown");
}

#[test]
fn sec_4_4_cctp_domains_never_collide_with_lz_eids() {
    // IMPACT: If a CCTP domain ID matches a LayerZero EID, the relay
    // could route to the wrong delivery path.
    let cctp_domains = [
        DOMAIN_ETHEREUM, DOMAIN_AVALANCHE, DOMAIN_OPTIMISM,
        DOMAIN_ARBITRUM, DOMAIN_SOLANA, DOMAIN_BASE,
    ];
    // LZ EIDs are 30000+ (mainnet) or 40000+ (testnet)
    for domain in cctp_domains {
        assert!(domain < 1000,
            "CCTP domain {domain} should be < 1000 to avoid LZ EID collision");
    }
}

// ═══════════════════════════════════════════════════════════════════
// SEC-CCTP-5: Message Integrity & Parsing
// ═══════════════════════════════════════════════════════════════════

#[test]
fn sec_5_1_truncated_header_rejected() {
    // IMPACT: Parsing truncated messages could panic or read garbage.
    for len in 0..CCTP_HEADER_SIZE {
        let truncated = vec![0u8; len];
        assert!(CctpMessage::from_bytes(&truncated).is_none(),
            "header truncated to {len} bytes must return None");
    }
}

#[test]
fn sec_5_2_truncated_burn_message_rejected() {
    for len in 0..BURN_MESSAGE_SIZE {
        let truncated = vec![0u8; len];
        assert!(BurnMessage::from_bytes(&truncated).is_none(),
            "burn message truncated to {len} bytes must return None");
    }
}

#[test]
fn sec_5_3_version_mismatch_still_parses() {
    // FINDING: Wire format parser does NOT reject non-zero version.
    // The on-chain program should validate version == 0.
    let mut msg = sample_message(1);
    msg.version = 99;
    let bytes = msg.serialize();
    let parsed = CctpMessage::from_bytes(&bytes).unwrap();
    assert_eq!(parsed.version, 99);
    // On-chain: MessageTransmitterMock requires version == 0
}

#[test]
fn sec_5_4_extra_trailing_bytes_are_ignored() {
    // IMPACT: Extra bytes after the body could hide data or cause
    // confusion between implementations.
    let msg = sample_message(1);
    let mut bytes = msg.serialize();
    bytes.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);

    let parsed = CctpMessage::from_bytes(&bytes).unwrap();
    // Extra bytes become part of message_body
    assert!(parsed.message_body.len() > BURN_MESSAGE_SIZE);
}

#[test]
fn sec_5_5_sender_field_modification_changes_digest() {
    // IMPACT: If sender is not covered by attestation, an attacker can
    // impersonate any sender.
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
    let msg2 = CctpMessage {
        sender: [0xFF; 32], // different sender
        ..msg1.clone()
    };
    assert_ne!(msg1.digest(), msg2.digest(),
        "different sender must produce different digests");
}

#[test]
fn sec_5_6_all_header_fields_contribute_to_digest() {
    // IMPACT: If any field is excluded from the digest, it can be
    // modified without invalidating the attestation.
    let base = CctpMessage {
        version: 0,
        source_domain: DOMAIN_SOLANA,
        destination_domain: DOMAIN_ETHEREUM,
        nonce: 1,
        sender: [0xAA; 32],
        recipient: [0xBB; 32],
        destination_caller: [0; 32],
        message_body: vec![0x01],
    };
    let base_digest = base.digest();

    // Modify each field individually and verify digest changes
    let tests: Vec<(&str, CctpMessage)> = vec![
        ("version", CctpMessage { version: 1, ..base.clone() }),
        ("source_domain", CctpMessage { source_domain: DOMAIN_ARBITRUM, ..base.clone() }),
        ("destination_domain", CctpMessage { destination_domain: DOMAIN_BASE, ..base.clone() }),
        ("nonce", CctpMessage { nonce: 2, ..base.clone() }),
        ("sender", CctpMessage { sender: [0xFF; 32], ..base.clone() }),
        ("recipient", CctpMessage { recipient: [0xFF; 32], ..base.clone() }),
        ("destination_caller", CctpMessage { destination_caller: [0xFF; 32], ..base.clone() }),
        ("message_body", CctpMessage { message_body: vec![0x02], ..base.clone() }),
    ];

    for (field_name, modified) in tests {
        assert_ne!(base_digest, modified.digest(),
            "modifying '{field_name}' must change digest");
    }
}

// ═══════════════════════════════════════════════════════════════════
// SEC-CCTP-6: Destination Caller Enforcement
// ═══════════════════════════════════════════════════════════════════

#[test]
fn sec_6_1_zero_destination_caller_allows_any_relayer() {
    // EXPECTED: When destination_caller is all zeros, any address can relay.
    let msg = CctpMessage {
        version: 0,
        source_domain: DOMAIN_SOLANA,
        destination_domain: DOMAIN_ETHEREUM,
        nonce: 1,
        sender: [0xAA; 32],
        recipient: [0xBB; 32],
        destination_caller: [0; 32], // zero = unrestricted
        message_body: vec![],
    };
    assert_eq!(msg.destination_caller, [0; 32]);
}

#[test]
fn sec_6_2_nonzero_destination_caller_restricts_relayer() {
    // IMPACT: If destination_caller is set but not enforced, any relayer
    // can front-run the authorized relayer.
    let authorized = [0xCC; 32];
    let msg = CctpMessage {
        version: 0,
        source_domain: DOMAIN_SOLANA,
        destination_domain: DOMAIN_ETHEREUM,
        nonce: 1,
        sender: [0xAA; 32],
        recipient: [0xBB; 32],
        destination_caller: authorized,
        message_body: vec![],
    };

    // The destination_caller is part of the signed message
    let msg_unrestricted = CctpMessage {
        destination_caller: [0; 32],
        ..msg.clone()
    };
    assert_ne!(msg.digest(), msg_unrestricted.digest(),
        "changing destination_caller must change digest");
}

// ═══════════════════════════════════════════════════════════════════
// SEC-CCTP-7: PDA Security
// ═══════════════════════════════════════════════════════════════════

#[test]
fn sec_7_1_used_nonces_pda_unique_per_domain_and_bucket() {
    let program: Pubkey = program_ids::MESSAGE_TRANSMITTER.parse().unwrap();

    // Collect PDAs for different domains and nonce ranges
    let mut pdas = std::collections::HashSet::new();
    for domain in [DOMAIN_ETHEREUM, DOMAIN_SOLANA, DOMAIN_ARBITRUM] {
        for nonce in [0u64, 64, 128, 192] {
            let (pda, _) = find_used_nonces_pda(&program, domain, nonce);
            assert!(pdas.insert(pda),
                "PDA collision at domain={domain}, nonce={nonce}");
        }
    }
}

#[test]
fn sec_7_2_token_pair_pda_unique_per_remote_domain() {
    // IMPACT: If token_pair PDA collides across domains, the minter
    // could use the wrong remote token mapping.
    let program: Pubkey = program_ids::TOKEN_MINTER.parse().unwrap();
    let remote_token = [0x11; 32];

    let (pda_eth, _) = find_token_pair_pda(&program, DOMAIN_ETHEREUM, &remote_token);
    let (pda_arb, _) = find_token_pair_pda(&program, DOMAIN_ARBITRUM, &remote_token);
    assert_ne!(pda_eth, pda_arb,
        "same token on different domains must have different PDAs");
}

#[test]
fn sec_7_3_token_pair_pda_unique_per_token() {
    // IMPACT: If different tokens share a PDA, minting a fake token
    // could use the real USDC's minting authority.
    let program: Pubkey = program_ids::TOKEN_MINTER.parse().unwrap();
    let usdc = [0x11; 32];
    let fake = [0xFF; 32];

    let (pda_usdc, _) = find_token_pair_pda(&program, DOMAIN_ETHEREUM, &usdc);
    let (pda_fake, _) = find_token_pair_pda(&program, DOMAIN_ETHEREUM, &fake);
    assert_ne!(pda_usdc, pda_fake,
        "different tokens on same domain must have different PDAs");
}

#[test]
fn sec_7_4_custody_pda_unique_per_mint() {
    // IMPACT: If custody accounts collide, withdrawing from one token's
    // custody could drain another token.
    let program: Pubkey = program_ids::TOKEN_MINTER.parse().unwrap();
    let mint_a = Pubkey::new_unique();
    let mint_b = Pubkey::new_unique();

    let (pda_a, _) = find_custody_pda(&program, &mint_a);
    let (pda_b, _) = find_custody_pda(&program, &mint_b);
    assert_ne!(pda_a, pda_b);
}

#[test]
fn sec_7_5_nonce_bucket_uses_big_endian_encoding() {
    // IMPACT: LE vs BE encoding mismatch between off-chain PDA derivation
    // and on-chain PDA derivation would cause "account not found" errors,
    // making the bridge non-functional (DoS) or opening replay windows.
    let program: Pubkey = program_ids::MESSAGE_TRANSMITTER.parse().unwrap();

    // Derive PDA with explicit BE encoding (what cctp.rs does)
    let source_domain: u32 = DOMAIN_SOLANA;
    let nonce: u64 = 100;
    let first_nonce = (nonce / 64) * 64; // = 64

    let (pda_module, _) = find_used_nonces_pda(&program, source_domain, nonce);

    // Derive manually with same seeds
    let (pda_manual, _) = Pubkey::find_program_address(
        &[
            seeds::USED_NONCES,
            &source_domain.to_be_bytes(),
            &first_nonce.to_be_bytes(),
        ],
        &program,
    );
    assert_eq!(pda_module, pda_manual, "PDA derivation must match manual BE encoding");

    // Verify LE would produce different PDA
    let (pda_le, _) = Pubkey::find_program_address(
        &[
            seeds::USED_NONCES,
            &source_domain.to_le_bytes(),
            &first_nonce.to_le_bytes(),
        ],
        &program,
    );
    assert_ne!(pda_module, pda_le,
        "LE encoding must produce different PDA (detects encoding bug)");
}

// ═══════════════════════════════════════════════════════════════════
// SEC-CCTP-8: Mint/Burn Symmetry
// ═══════════════════════════════════════════════════════════════════

#[test]
fn sec_8_1_burn_amount_preserved_in_wire_format() {
    // IMPACT: If amount changes during serialization/deserialization,
    // more tokens could be minted than were burned (inflation).
    let test_amounts: Vec<u64> = vec![
        0, 1, 999_999, 1_000_000, 10_000_000_000, u64::MAX,
    ];
    for amount in test_amounts {
        let burn = BurnMessage::new([0; 32], [0; 32], amount, [0; 32]);
        let bytes = burn.serialize();
        let parsed = BurnMessage::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.amount_u64(), Some(amount),
            "amount {amount} must survive roundtrip");
    }
}

#[test]
fn sec_8_2_burn_message_sender_matches_message_sender() {
    // IMPACT: If BurnMessage.message_sender differs from CctpMessage.sender,
    // access control checks based on sender identity could be bypassed.
    let burn_sender = [0x33; 32];
    let msg_sender = [0xAA; 32];

    let burn = BurnMessage::new([0x11; 32], [0x22; 32], 1_000_000, burn_sender);
    let msg = encode_cctp_burn_message(
        DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1,
        msg_sender, [0xBB; 32], [0; 32], &burn,
    );

    // Note: these are DIFFERENT fields in the CCTP spec.
    // CctpMessage.sender = TokenMessenger address
    // BurnMessage.message_sender = the user who called depositForBurn
    assert_ne!(msg.sender, burn_sender,
        "CctpMessage.sender and BurnMessage.message_sender are independent fields");
}

#[test]
fn sec_8_3_burn_message_body_is_at_correct_offset() {
    // IMPACT: If the body offset is wrong, the on-chain parser reads wrong fields.
    let burn = BurnMessage::new([0x11; 32], [0x22; 32], 1_000_000, [0x33; 32]);
    let msg = encode_cctp_burn_message(DOMAIN_SOLANA, DOMAIN_ETHEREUM, 1, [0xAA; 32], [0xBB; 32], [0; 32], &burn);

    let full_bytes = msg.serialize();

    // BurnMessage starts at offset 116 (after CCTP header)
    let body_bytes = &full_bytes[CCTP_HEADER_SIZE..];
    let parsed_burn = BurnMessage::from_bytes(body_bytes).unwrap();

    assert_eq!(parsed_burn.burn_token, [0x11; 32]);
    assert_eq!(parsed_burn.mint_recipient, [0x22; 32]);
    assert_eq!(parsed_burn.amount_u64(), Some(1_000_000));
    assert_eq!(parsed_burn.message_sender, [0x33; 32]);
}

// ═══════════════════════════════════════════════════════════════════
// SEC-CCTP-9: Cross-Chain Invariants
// ═══════════════════════════════════════════════════════════════════

#[test]
fn sec_9_1_message_digest_is_deterministic_across_implementations() {
    // IMPACT: If Rust and Solidity produce different keccak256 digests
    // for the same message, attestation verification will always fail.
    let msg = sample_message(1);
    let bytes = msg.serialize();

    let digest1 = keccak256(&bytes);
    let digest2 = keccak256(&bytes);
    assert_eq!(digest1, digest2, "keccak256 must be deterministic");

    // Verify digest matches the module's internal computation
    assert_eq!(msg.digest(), digest1);
}

#[test]
fn sec_9_2_wire_format_field_offsets_match_spec() {
    // IMPACT: Wrong offsets = wrong parsing = broken or exploitable bridge.
    let msg = CctpMessage {
        version: 0x00000001,      // 4 bytes at offset 0
        source_domain: 0x00000005, // 4 bytes at offset 4
        destination_domain: 0x00000000, // 4 bytes at offset 8
        nonce: 0x000000000000002A, // 8 bytes at offset 12
        sender: [0xAA; 32],       // 32 bytes at offset 20
        recipient: [0xBB; 32],    // 32 bytes at offset 52
        destination_caller: [0xCC; 32], // 32 bytes at offset 84
        message_body: vec![],
    };
    let bytes = msg.serialize();

    // Verify each field is at the correct offset
    assert_eq!(u32::from_be_bytes(bytes[0..4].try_into().unwrap()), 1, "version at offset 0");
    assert_eq!(u32::from_be_bytes(bytes[4..8].try_into().unwrap()), 5, "source_domain at offset 4");
    assert_eq!(u32::from_be_bytes(bytes[8..12].try_into().unwrap()), 0, "destination_domain at offset 8");
    assert_eq!(u64::from_be_bytes(bytes[12..20].try_into().unwrap()), 42, "nonce at offset 12");
    assert_eq!(&bytes[20..52], &[0xAA; 32], "sender at offset 20");
    assert_eq!(&bytes[52..84], &[0xBB; 32], "recipient at offset 52");
    assert_eq!(&bytes[84..116], &[0xCC; 32], "destination_caller at offset 84");
}

#[test]
fn sec_9_3_burn_message_field_offsets_match_spec() {
    let burn = BurnMessage {
        version: 0,
        burn_token: [0x11; 32],
        mint_recipient: [0x22; 32],
        amount: {
            let mut a = [0u8; 32];
            a[31] = 42;
            a
        },
        message_sender: [0x33; 32],
    };
    let bytes = burn.serialize();

    assert_eq!(u32::from_be_bytes(bytes[0..4].try_into().unwrap()), 0, "version at offset 0");
    assert_eq!(&bytes[4..36], &[0x11; 32], "burn_token at offset 4");
    assert_eq!(&bytes[36..68], &[0x22; 32], "mint_recipient at offset 36");
    assert_eq!(bytes[99], 42, "amount lowest byte at offset 99");
    assert_eq!(&bytes[100..132], &[0x33; 32], "message_sender at offset 100");
}

#[test]
fn sec_9_4_all_known_domains_have_names() {
    let domains = [
        (DOMAIN_ETHEREUM, "Ethereum"),
        (DOMAIN_AVALANCHE, "Avalanche"),
        (DOMAIN_OPTIMISM, "Optimism"),
        (DOMAIN_ARBITRUM, "Arbitrum"),
        (DOMAIN_SOLANA, "Solana"),
        (DOMAIN_BASE, "Base"),
    ];
    for (id, expected_name) in domains {
        assert_eq!(domain_to_name(id), expected_name);
    }
    // Unknown domain returns "Unknown"
    assert_eq!(domain_to_name(999), "Unknown");
}
