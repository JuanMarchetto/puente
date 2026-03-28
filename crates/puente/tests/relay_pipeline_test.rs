//! End-to-end relay pipeline tests.
//!
//! Tests the full message flow using real relay code paths (not mocks).

use std::sync::Arc;
use tokio::sync::{RwLock, broadcast, mpsc};

use puente::relay::{RelayEvent, RelayState};
use puente::types::*;

fn sample_message(nonce: u64, src_eid: u32, dst_eid: u32) -> CrossChainMessage {
    let sender = [0xaa; 32];
    let receiver = [0xbb; 32];

    // Compute GUID exactly like the real endpoint
    use tiny_keccak::{Hasher, Keccak};
    let mut hasher = Keccak::v256();
    hasher.update(&nonce.to_be_bytes());
    hasher.update(&src_eid.to_be_bytes());
    hasher.update(&sender);
    hasher.update(&dst_eid.to_be_bytes());
    hasher.update(&receiver);
    let mut guid = [0u8; 32];
    hasher.finalize(&mut guid);

    CrossChainMessage {
        id: MessageId(guid),
        src_eid,
        dst_eid,
        sender,
        receiver,
        nonce,
        guid,
        payload: vec![0x01, 0x02, 0x03, 0x04],
        options: vec![],
        native_fee: 1_000_000,
        status: MessageStatus::Queued,
        timestamp: 0,
    }
}

// ─── Relay State Machine ───

#[tokio::test]
async fn relay_auto_mode_with_drop_trap_consumes_message() {
    // Verifies the full trap lifecycle: set trap → match message → trap consumed
    let mut state = RelayState::new(RelayMode::Auto);

    state.traps.push(FailureTrap {
        target: TrapTarget::Chain("solana".to_string()),
        action: TrapAction::Drop,
        one_shot: true,
    });

    // Message to solana (eid 30168) — should match the trap
    let msg = sample_message(1, 40231, 30168);
    let action = state.match_trap(&msg);
    assert!(matches!(action, Some(TrapAction::Drop)));
    assert!(
        state.traps.is_empty(),
        "one_shot trap should be removed after matching"
    );

    // Same message again — no trap left
    let action2 = state.match_trap(&msg);
    assert!(action2.is_none(), "trap already consumed, should not match");
}

#[tokio::test]
async fn relay_fail_with_trap_preserves_specific_reason() {
    let mut state = RelayState::new(RelayMode::Auto);

    state.traps.push(FailureTrap {
        target: TrapTarget::All,
        action: TrapAction::FailWith(FailureReason::PeerMismatch),
        one_shot: false,
    });

    let msg = sample_message(1, 40231, 40168);
    let action = state.match_trap(&msg);

    // Verify the exact failure reason is preserved (not just "some failure")
    match action {
        Some(TrapAction::FailWith(FailureReason::PeerMismatch)) => {} // correct
        other => panic!("expected FailWith(PeerMismatch), got {other:?}"),
    }

    // Non-one-shot trap survives
    assert_eq!(state.traps.len(), 1);

    // Second message also matches
    let msg2 = sample_message(2, 40231, 40168);
    assert!(matches!(
        state.match_trap(&msg2),
        Some(TrapAction::FailWith(FailureReason::PeerMismatch))
    ));
}

#[tokio::test]
async fn relay_watermark_dedup_is_per_chain_pair() {
    let mut state = RelayState::new(RelayMode::Auto);

    // Process nonce 5 for EVM→Solana
    state.update_watermark(40231, 40168, 5);

    // Nonces 1-5 are duplicate for this pair
    assert!(state.is_duplicate(40231, 40168, 1));
    assert!(state.is_duplicate(40231, 40168, 5));
    assert!(!state.is_duplicate(40231, 40168, 6));

    // Reverse direction is independent
    assert!(!state.is_duplicate(40168, 40231, 5));
    assert!(!state.is_duplicate(40168, 40231, 1));

    // Different src_eid is independent
    assert!(!state.is_duplicate(30101, 40168, 5));
}

#[tokio::test]
async fn relay_reset_clears_all_state_atomically() {
    let mut state = RelayState::new(RelayMode::Auto);

    // Populate all fields
    state.watermarks.insert((40231, 40168), 10);
    state.paused = true;
    state.traps.push(FailureTrap {
        target: TrapTarget::All,
        action: TrapAction::Drop,
        one_shot: false,
    });
    state.pending.push(sample_message(1, 40231, 40168));
    state.history.push(DeliveryResult {
        message_id: MessageId([1; 32]),
        status: MessageStatus::Delivered,
        tx_hash: None,
        compute_units: None,
        error: None,
    });

    state.reset();

    // Everything must be cleared
    assert!(!state.paused);
    assert!(state.traps.is_empty());
    assert!(state.pending.is_empty());
    assert!(state.history.is_empty());
    assert!(state.watermarks.is_empty());
    // Nonce 10 should no longer be duplicate after reset
    assert!(!state.is_duplicate(40231, 40168, 10));
}

#[tokio::test]
async fn relay_chain_name_trap_matches_by_dst_eid() {
    let mut state = RelayState::new(RelayMode::Auto);

    // Trap targeting "ethereum" should match dst_eid=30101
    state.traps.push(FailureTrap {
        target: TrapTarget::Chain("ethereum".to_string()),
        action: TrapAction::Pause,
        one_shot: false,
    });

    let msg_to_eth = sample_message(1, 40168, 30101);
    assert!(matches!(
        state.match_trap(&msg_to_eth),
        Some(TrapAction::Pause)
    ));

    // Message to solana should NOT match
    let msg_to_sol = sample_message(1, 40231, 30168);
    assert!(state.match_trap(&msg_to_sol).is_none());
}

// ─── GUID Computation ───

#[test]
fn guid_differs_for_different_nonces() {
    let msg1 = sample_message(1, 40231, 40168);
    let msg2 = sample_message(2, 40231, 40168);
    assert_ne!(
        msg1.guid, msg2.guid,
        "different nonces must produce different GUIDs"
    );
    assert_ne!(msg1.id, msg2.id);
}

#[test]
fn guid_differs_for_different_chains() {
    let msg1 = sample_message(1, 40231, 40168);
    let msg2 = sample_message(1, 30101, 40168);
    assert_ne!(
        msg1.guid, msg2.guid,
        "different src_eid must produce different GUIDs"
    );
}

// ─── Message Channel Pipeline ───

#[tokio::test]
async fn message_channel_delivers_in_order() {
    let (tx, mut rx) = mpsc::channel::<CrossChainMessage>(16);

    // Send 3 messages
    for nonce in 1..=3 {
        tx.send(sample_message(nonce, 40231, 40168)).await.unwrap();
    }

    // Receive in order
    let m1 = rx.recv().await.unwrap();
    let m2 = rx.recv().await.unwrap();
    let m3 = rx.recv().await.unwrap();

    assert_eq!(m1.nonce, 1);
    assert_eq!(m2.nonce, 2);
    assert_eq!(m3.nonce, 3);
}

// ─── Serde: Failure Reason Roundtrip ───

#[test]
fn all_failure_reasons_survive_json_roundtrip() {
    // Each variant must serialize and deserialize to the EXACT same value.
    // If any variant fails, SDK assertions comparing failure reasons will break.
    let reasons = vec![
        FailureReason::VerificationRejected,
        FailureReason::InsufficientGas,
        FailureReason::PeerMismatch,
        FailureReason::ReplayRejected,
        FailureReason::BridgePaused,
        FailureReason::RateLimited,
        FailureReason::RevertOnReceive("custom: out of gas".into()),
    ];

    for reason in &reasons {
        let status = MessageStatus::Failed(reason.clone());
        let json = serde_json::to_string(&status).unwrap();
        let back: MessageStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(
            status, back,
            "roundtrip failed for {reason:?}, json was: {json}"
        );
    }
}

#[test]
fn delivery_result_preserves_tx_hash_through_serde() {
    let hash = vec![0xde, 0xad, 0xbe, 0xef, 0x00, 0x11, 0x22, 0x33];
    let result = DeliveryResult {
        message_id: MessageId([0x42; 32]),
        status: MessageStatus::Delivered,
        tx_hash: Some(hash.clone()),
        compute_units: Some(25_000),
        error: None,
    };

    let json = serde_json::to_string(&result).unwrap();
    let back: DeliveryResult = serde_json::from_str(&json).unwrap();
    assert_eq!(back.tx_hash.unwrap(), hash);
    assert_eq!(back.compute_units, Some(25_000));
}
