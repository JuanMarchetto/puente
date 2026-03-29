//! Relay engine — watches both chains, delivers messages, supports failure injection.
//!
//! Architecture:
//! - Watcher tasks → bounded mpsc channel → Delivery task
//! - Config state in tokio::sync::RwLock
//! - Watchers use send().await (blocking back-pressure, never drop messages)

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{RwLock, broadcast, mpsc};
use tracing::{debug, info};

use crate::config::RelayConfig;
use crate::types::*;

/// Relay event emitted to subscribers.
#[derive(Debug, Clone, serde::Serialize)]
pub enum RelayEvent {
    MessageDetected {
        message_id: MessageId,
        src_eid: u32,
        dst_eid: u32,
        nonce: u64,
    },
    MessageDelivered {
        message_id: MessageId,
        tx_hash: Option<Vec<u8>>,
    },
    DeliveryFailed {
        message_id: MessageId,
        reason: String,
    },
    EventsLost {
        count: u64,
    },
}

/// Relay state shared between tasks.
pub struct RelayState {
    pub mode: RelayMode,
    pub paused: bool,
    pub traps: Vec<FailureTrap>,
    pub pending: Vec<CrossChainMessage>,
    pub history: Vec<DeliveryResult>,
    /// Nonce watermark per (src_eid, dst_eid) for dedup.
    pub watermarks: HashMap<(u32, u32), u64>,
}

impl RelayState {
    pub fn new(mode: RelayMode) -> Self {
        Self {
            mode,
            paused: false,
            traps: Vec::new(),
            pending: Vec::new(),
            history: Vec::new(),
            watermarks: HashMap::new(),
        }
    }

    /// Check if a message has already been processed (dedup via nonce watermark).
    pub fn is_duplicate(&self, src_eid: u32, dst_eid: u32, nonce: u64) -> bool {
        self.watermarks
            .get(&(src_eid, dst_eid))
            .map(|&wm| nonce <= wm)
            .unwrap_or(false)
    }

    /// Update watermark after processing a message.
    pub fn update_watermark(&mut self, src_eid: u32, dst_eid: u32, nonce: u64) {
        let wm = self.watermarks.entry((src_eid, dst_eid)).or_insert(0);
        if nonce > *wm {
            *wm = nonce;
        }
    }

    /// Find and apply a matching trap.
    pub fn match_trap(&mut self, msg: &CrossChainMessage) -> Option<TrapAction> {
        let mut matched_idx = None;

        for (i, trap) in self.traps.iter().enumerate() {
            let matches = match &trap.target {
                TrapTarget::All => true,
                TrapTarget::Message(id) => msg.id == *id,
                TrapTarget::Chain(name) => {
                    name == "*"
                        || name == &format!("eid:{}", msg.dst_eid)
                        || resolve_chain_name(name) == Some(msg.dst_eid)
                }
            };
            if matches {
                matched_idx = Some(i);
                break;
            }
        }

        if let Some(idx) = matched_idx {
            let trap = &self.traps[idx];
            let action = trap.action.clone();
            if trap.one_shot {
                self.traps.remove(idx);
            }
            Some(action)
        } else {
            None
        }
    }

    /// Reset relay state (called on env.reset()).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.history.clear();
        self.watermarks.clear();
        self.traps.clear();
        self.paused = false;
    }
}

/// Delivery context for the relay — holds what's needed to submit on-chain txs.
#[derive(Clone)]
pub struct DeliveryContext {
    pub solana_rpc_url: String,
    pub evm_rpc_url: String,
    pub payer_keypair_path: String,
    pub evm_private_key: String,
    pub mock_endpoint_id: String,
    pub evm_endpoint_address: String,
    pub solana_eid: u32,
    pub evm_eid: u32,
    // ── CCTP fields (optional) ──
    pub cctp_config: Option<crate::cctp::CctpConfig>,
    pub cctp_evm_transmitter_address: Option<String>,
}

pub struct Relay {
    pub state: Arc<RwLock<RelayState>>,
    pub event_tx: broadcast::Sender<RelayEvent>,
    pub message_tx: mpsc::Sender<CrossChainMessage>,
    message_rx: Option<mpsc::Receiver<CrossChainMessage>>,
    pub delivery_ctx: Option<DeliveryContext>,
}

impl Relay {
    pub fn new(config: &RelayConfig) -> Self {
        let state = Arc::new(RwLock::new(RelayState::new(config.mode)));
        let (event_tx, _) = broadcast::channel(config.broadcast_capacity);
        let (message_tx, message_rx) = mpsc::channel(config.channel_capacity);

        Self {
            state,
            event_tx,
            message_tx,
            message_rx: Some(message_rx),
            delivery_ctx: None,
        }
    }

    pub fn set_delivery_context(&mut self, ctx: DeliveryContext) {
        self.delivery_ctx = Some(ctx);
    }

    /// Start the delivery loop. Consumes messages from the channel and delivers them.
    pub async fn run_delivery_loop(&mut self) {
        let mut rx = self.message_rx.take().expect("delivery loop started twice");
        let state = self.state.clone();
        let event_tx = self.event_tx.clone();
        let delivery_ctx = self.delivery_ctx.clone();

        tokio::spawn(async move {
            info!("relay delivery loop started");
            while let Some(msg) = rx.recv().await {
                let msg_id = msg.id;
                let nonce = msg.nonce;

                {
                    let s = state.read().await;
                    if s.is_duplicate(msg.src_eid, msg.dst_eid, msg.nonce) {
                        debug!(nonce, "duplicate message, skipping");
                        continue;
                    }
                }

                let mode = state.read().await.mode;
                match mode {
                    RelayMode::Manual => {
                        info!(nonce, "manual mode — queuing message");
                        state.write().await.pending.push(msg);
                        continue;
                    }
                    RelayMode::Auto => {
                        // Check traps
                        let trap_action = state.write().await.match_trap(&msg);
                        if let Some(action) = trap_action {
                            match action {
                                TrapAction::Drop => {
                                    info!(nonce, "trap: dropping message");
                                    let mut s = state.write().await;
                                    s.update_watermark(msg.src_eid, msg.dst_eid, msg.nonce);
                                    continue;
                                }
                                TrapAction::Pause => {
                                    info!("trap: pausing relay");
                                    let mut s = state.write().await;
                                    s.paused = true;
                                    s.pending.push(msg);
                                    continue;
                                }
                                TrapAction::FailWith(reason) => {
                                    info!(nonce, ?reason, "trap: failing delivery");
                                    let result = DeliveryResult {
                                        message_id: msg_id,
                                        status: MessageStatus::Failed(reason),
                                        tx_hash: None,
                                        compute_units: None,
                                        error: Some("trap-injected failure".into()),
                                    };
                                    let _ = event_tx.send(RelayEvent::DeliveryFailed {
                                        message_id: msg_id,
                                        reason: "trap-injected failure".into(),
                                    });
                                    let mut s = state.write().await;
                                    s.history.push(result);
                                    s.update_watermark(msg.src_eid, msg.dst_eid, msg.nonce);
                                    continue;
                                }
                                TrapAction::Resume => {
                                    info!("trap: resuming relay");
                                    let mut s = state.write().await;
                                    s.paused = false;
                                    s.pending.push(msg);
                                    continue;
                                }
                                TrapAction::DeliverViaRogue => {
                                    info!(nonce, "trap: delivering via rogue endpoint");
                                    // Use a random keypair as a "rogue" endpoint program ID.
                                    // mock_verify will be called against the rogue ID, creating
                                    // PayloadHash under different PDA seeds. The OApp's clear()
                                    // CPI targets the real endpoint → no PayloadHash there → revert.
                                    if let Some(ref ctx) = delivery_ctx {
                                        let rogue_msg = msg.clone();
                                        let ctx_clone = ctx.clone();
                                        let result = tokio::task::spawn_blocking(move || {
                                            use crate::delivery;
                                            let rpc = solana_client::rpc_client::RpcClient::new(
                                                &ctx_clone.solana_rpc_url,
                                            );
                                            let payer_data =
                                                std::fs::read(&ctx_clone.payer_keypair_path)
                                                    .ok()?;
                                            let payer_bytes: Vec<u8> =
                                                serde_json::from_slice(&payer_data).ok()?;
                                            let payer = solana_sdk::signature::Keypair::try_from(
                                                payer_bytes.as_slice(),
                                            )
                                            .ok()?;
                                            let rogue_id = solana_sdk::pubkey::Pubkey::new_unique();
                                            let mock_id: solana_sdk::pubkey::Pubkey =
                                                ctx_clone.mock_endpoint_id.parse().ok()?;
                                            let receiver_pubkey =
                                                solana_sdk::pubkey::Pubkey::new_from_array(
                                                    rogue_msg.receiver,
                                                );
                                            let oapp_id = rpc
                                                .get_account(&receiver_pubkey)
                                                .map(|a| a.owner)
                                                .unwrap_or(mock_id);
                                            Some(delivery::deliver_evm_to_solana(
                                                &rpc, &payer, &rogue_id, &oapp_id, &rogue_msg,
                                            ))
                                        })
                                        .await;

                                        let dr = match result {
                                            Ok(Some(Ok(dr))) => dr,
                                            Ok(Some(Err(e))) => DeliveryResult {
                                                message_id: msg_id,
                                                status: MessageStatus::Failed(
                                                    FailureReason::VerificationRejected,
                                                ),
                                                tx_hash: None,
                                                compute_units: None,
                                                error: Some(format!(
                                                    "rogue delivery failed as expected: {e}"
                                                )),
                                            },
                                            _ => DeliveryResult {
                                                message_id: msg_id,
                                                status: MessageStatus::Failed(
                                                    FailureReason::VerificationRejected,
                                                ),
                                                tx_hash: None,
                                                compute_units: None,
                                                error: Some("rogue delivery: task failed".into()),
                                            },
                                        };
                                        let _ = event_tx.send(RelayEvent::DeliveryFailed {
                                            message_id: msg_id,
                                            reason: "rogue endpoint delivery".into(),
                                        });
                                        let mut s = state.write().await;
                                        s.history.push(dr);
                                        s.update_watermark(msg.src_eid, msg.dst_eid, msg.nonce);
                                    }
                                    continue;
                                }
                                TrapAction::ForgeOrigin { fake_sender } => {
                                    info!(nonce, "trap: forging origin with fake sender");
                                    // Actually deliver with the modified sender — mock_verify will
                                    // create PayloadHash under wrong sender seeds. OApp's peer
                                    // check should reject the forged origin.
                                    if let Some(ref ctx) = delivery_ctx {
                                        let mut forged_msg = msg.clone();
                                        forged_msg.sender = fake_sender;
                                        let mut guid_input = Vec::new();
                                        guid_input
                                            .extend_from_slice(&forged_msg.nonce.to_be_bytes());
                                        guid_input
                                            .extend_from_slice(&forged_msg.src_eid.to_be_bytes());
                                        guid_input.extend_from_slice(&forged_msg.sender);
                                        guid_input
                                            .extend_from_slice(&forged_msg.dst_eid.to_be_bytes());
                                        guid_input.extend_from_slice(&forged_msg.receiver);
                                        use tiny_keccak::{Hasher, Keccak};
                                        let mut keccak = Keccak::v256();
                                        keccak.update(&guid_input);
                                        keccak.finalize(&mut forged_msg.guid);
                                        forged_msg.id = MessageId(forged_msg.guid);

                                        let result =
                                            deliver_message_onchain(ctx, &forged_msg).await;
                                        let _ = event_tx.send(RelayEvent::DeliveryFailed {
                                            message_id: msg_id,
                                            reason: "forged origin delivery".into(),
                                        });
                                        let mut s = state.write().await;
                                        s.history.push(result);
                                        s.update_watermark(msg.src_eid, msg.dst_eid, msg.nonce);
                                    }
                                    continue;
                                }
                                TrapAction::FailCompose => {
                                    info!(
                                        nonce,
                                        "trap: delivering lz_receive but skipping compose"
                                    );
                                    // Deliver lz_receive normally — the compose step is skipped.
                                    // This tests partial delivery failure handling in the OApp.
                                    if let Some(ref ctx) = delivery_ctx {
                                        let mut result = deliver_message_onchain(ctx, &msg).await;
                                        if result.status == MessageStatus::Delivered {
                                            result.error =
                                                Some("compose delivery skipped by trap".into());
                                        }
                                        let _ = event_tx.send(RelayEvent::MessageDelivered {
                                            message_id: msg_id,
                                            tx_hash: result.tx_hash.clone(),
                                        });
                                        let mut s = state.write().await;
                                        s.history.push(result);
                                        s.update_watermark(msg.src_eid, msg.dst_eid, msg.nonce);
                                    }
                                    continue;
                                }
                            }
                        }

                        if state.read().await.paused {
                            debug!(nonce, "relay paused — queuing");
                            state.write().await.pending.push(msg);
                            continue;
                        }

                        info!(
                            nonce,
                            src_eid = msg.src_eid,
                            dst_eid = msg.dst_eid,
                            "delivering message"
                        );

                        let result = if let Some(ref ctx) = delivery_ctx {
                            deliver_message_onchain(ctx, &msg).await
                        } else {
                            // No delivery context — mark delivered (test/manual mode)
                            DeliveryResult {
                                message_id: msg_id,
                                status: MessageStatus::Delivered,
                                tx_hash: None,
                                compute_units: None,
                                error: None,
                            }
                        };

                        let event = match &result.status {
                            MessageStatus::Delivered => RelayEvent::MessageDelivered {
                                message_id: msg_id,
                                tx_hash: result.tx_hash.clone(),
                            },
                            MessageStatus::Failed(reason) => RelayEvent::DeliveryFailed {
                                message_id: msg_id,
                                reason: reason.to_string(),
                            },
                            _ => RelayEvent::MessageDelivered {
                                message_id: msg_id,
                                tx_hash: None,
                            },
                        };
                        let _ = event_tx.send(event);

                        let mut s = state.write().await;
                        s.history.push(result);
                        s.update_watermark(msg.src_eid, msg.dst_eid, msg.nonce);
                    }
                }
            }
            info!("relay delivery loop ended");
        });
    }

    pub async fn pending_count(&self) -> usize {
        self.state.read().await.pending.len()
    }

    pub async fn history(&self) -> Vec<DeliveryResult> {
        self.state.read().await.history.clone()
    }
}

/// Public entry point for manual-mode delivery from the WS API.
pub async fn deliver_message_onchain_pub(
    ctx: &DeliveryContext,
    msg: &CrossChainMessage,
) -> DeliveryResult {
    deliver_message_onchain(ctx, msg).await
}

/// Deliver a message on-chain via the appropriate path.
async fn deliver_message_onchain(ctx: &DeliveryContext, msg: &CrossChainMessage) -> DeliveryResult {
    let msg_id = msg.id;
    let solana_eid = ctx.solana_eid;
    let evm_eid = ctx.evm_eid;

    if msg.dst_eid == solana_eid {
        // EVM → Solana delivery
        let rpc_url = ctx.solana_rpc_url.clone();
        let keypair_path = ctx.payer_keypair_path.clone();
        let mock_ep = ctx.mock_endpoint_id.clone();
        let msg_clone = msg.clone();

        let delivery_result = tokio::task::spawn_blocking(move || {
            use crate::delivery;
            let rpc = solana_client::rpc_client::RpcClient::new(&rpc_url);
            let payer_data = std::fs::read(&keypair_path).ok()?;
            let payer_bytes: Vec<u8> = serde_json::from_slice(&payer_data).ok()?;
            let payer = solana_sdk::signature::Keypair::try_from(payer_bytes.as_slice()).ok()?;
            let mock_id: solana_sdk::pubkey::Pubkey = mock_ep.parse().ok()?;

            // Resolve OApp program ID from the receiver account's owner.
            // The receiver bytes are the OApp's OFT store PDA. The owning program
            // is the OApp program ID we need.
            let receiver_pubkey = solana_sdk::pubkey::Pubkey::new_from_array(msg_clone.receiver);
            let oapp_program_id = match rpc.get_account(&receiver_pubkey) {
                Ok(account) => account.owner,
                Err(_) => {
                    // Fallback: use mock endpoint as OApp (for testing pure mock flows)
                    mock_id
                }
            };

            Some(delivery::deliver_evm_to_solana(
                &rpc,
                &payer,
                &mock_id,
                &oapp_program_id,
                &msg_clone,
            ))
        })
        .await;

        match delivery_result {
            Ok(Some(Ok(dr))) => dr,
            Ok(Some(Err(e))) => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(e.to_string())),
                tx_hash: None,
                compute_units: None,
                error: Some(e.to_string()),
            },
            _ => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(
                    "delivery task failed".into(),
                )),
                tx_hash: None,
                compute_units: None,
                error: Some("delivery task failed".into()),
            },
        }
    } else if msg.dst_eid == evm_eid {
        // Solana → EVM delivery
        let evm_rpc = ctx.evm_rpc_url.clone();
        let evm_endpoint = ctx.evm_endpoint_address.clone();
        let evm_private_key = ctx.evm_private_key.clone();
        let msg_clone = msg.clone();

        let delivery_result = tokio::task::spawn_blocking(move || {
            crate::delivery::deliver_solana_to_evm(
                &evm_rpc,
                &evm_endpoint,
                &evm_private_key,
                &msg_clone,
            )
        })
        .await;

        match delivery_result {
            Ok(Ok(dr)) => dr,
            Ok(Err(e)) => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(e.to_string())),
                tx_hash: None,
                compute_units: None,
                error: Some(e.to_string()),
            },
            Err(e) => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(e.to_string())),
                tx_hash: None,
                compute_units: None,
                error: Some(e.to_string()),
            },
        }
    } else if is_cctp_domain(ctx, msg.dst_eid) {
        // CCTP delivery (domain-based routing)
        deliver_cctp_message(ctx, msg).await
    } else {
        DeliveryResult {
            message_id: msg_id,
            status: MessageStatus::Failed(FailureReason::RevertOnReceive(format!(
                "unknown destination eid: {}",
                msg.dst_eid
            ))),
            tx_hash: None,
            compute_units: None,
            error: Some(format!("no delivery path for dst_eid={}", msg.dst_eid)),
        }
    }
}

/// Check if a destination ID matches a configured CCTP domain.
fn is_cctp_domain(ctx: &DeliveryContext, dst_eid: u32) -> bool {
    if let Some(ref cctp) = ctx.cctp_config {
        dst_eid == cctp.solana_domain || dst_eid == cctp.evm_domain
    } else {
        false
    }
}

/// Deliver a CCTP message to the appropriate chain.
async fn deliver_cctp_message(ctx: &DeliveryContext, msg: &CrossChainMessage) -> DeliveryResult {
    let msg_id = msg.id;
    let cctp_config = match &ctx.cctp_config {
        Some(c) => c.clone(),
        None => {
            return DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(
                    "CCTP not configured".into(),
                )),
                tx_hash: None,
                compute_units: None,
                error: Some("CCTP not configured".into()),
            };
        }
    };

    if msg.dst_eid == cctp_config.solana_domain {
        // EVM → Solana CCTP delivery
        let rpc_url = ctx.solana_rpc_url.clone();
        let keypair_path = ctx.payer_keypair_path.clone();
        let payload = msg.payload.clone();
        let config = cctp_config;

        let result = tokio::task::spawn_blocking(move || {
            crate::cctp_delivery::deliver_evm_to_solana(
                &rpc_url,
                &keypair_path,
                &payload,
                &config,
            )
        })
        .await;

        match result {
            Ok(Ok(tx_hash)) => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Delivered,
                tx_hash: Some(tx_hash.into_bytes()),
                compute_units: None,
                error: None,
            },
            Ok(Err(e)) => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(e.to_string())),
                tx_hash: None,
                compute_units: None,
                error: Some(e.to_string()),
            },
            Err(e) => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(e.to_string())),
                tx_hash: None,
                compute_units: None,
                error: Some(e.to_string()),
            },
        }
    } else if msg.dst_eid == cctp_config.evm_domain {
        // Solana → EVM CCTP delivery
        let evm_rpc = ctx.evm_rpc_url.clone();
        let transmitter_addr = ctx
            .cctp_evm_transmitter_address
            .clone()
            .unwrap_or_default();
        let evm_key = ctx.evm_private_key.clone();
        let payload = msg.payload.clone();
        let config = cctp_config;

        let result = tokio::task::spawn_blocking(move || {
            crate::cctp_delivery::deliver_solana_to_evm(
                &evm_rpc,
                &transmitter_addr,
                &evm_key,
                &payload,
                &config,
            )
        })
        .await;

        match result {
            Ok(Ok(tx_hash)) => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Delivered,
                tx_hash: Some(tx_hash.into_bytes()),
                compute_units: None,
                error: None,
            },
            Ok(Err(e)) => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(e.to_string())),
                tx_hash: None,
                compute_units: None,
                error: Some(e.to_string()),
            },
            Err(e) => DeliveryResult {
                message_id: msg_id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(e.to_string())),
                tx_hash: None,
                compute_units: None,
                error: Some(e.to_string()),
            },
        }
    } else {
        DeliveryResult {
            message_id: msg_id,
            status: MessageStatus::Failed(FailureReason::RevertOnReceive(format!(
                "unknown CCTP domain: {}",
                msg.dst_eid
            ))),
            tx_hash: None,
            compute_units: None,
            error: Some(format!("unknown CCTP domain: {}", msg.dst_eid)),
        }
    }
}

/// Resolve human-readable chain names to LayerZero endpoint IDs.
fn resolve_chain_name(name: &str) -> Option<u32> {
    match name.to_lowercase().as_str() {
        "ethereum" | "eth" | "mainnet" => Some(30101),
        "arbitrum" | "arb" => Some(30110),
        "optimism" | "op" => Some(30111),
        "polygon" | "matic" => Some(30109),
        "avalanche" | "avax" => Some(30106),
        "bsc" | "bnb" => Some(30102),
        "base" => Some(30184),
        "solana" | "sol" => Some(30168),
        // Testnets
        "sepolia" | "eth-sepolia" => Some(40161),
        "arbsep" | "arbitrum-sepolia" => Some(40231),
        "solana-testnet" | "sol-testnet" => Some(40168),
        _ => {
            // Try parsing as "eid:<number>"
            name.strip_prefix("eid:").and_then(|n| n.parse().ok())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dedup_by_watermark() {
        let mut state = RelayState::new(RelayMode::Auto);
        assert!(!state.is_duplicate(1, 2, 1));
        state.update_watermark(1, 2, 1);
        assert!(state.is_duplicate(1, 2, 1));
        assert!(!state.is_duplicate(1, 2, 2));
    }

    #[test]
    fn trap_matching() {
        let mut state = RelayState::new(RelayMode::Auto);
        state.traps.push(FailureTrap {
            target: TrapTarget::All,
            action: TrapAction::Drop,
            one_shot: true,
        });

        let msg = CrossChainMessage {
            id: MessageId([1; 32]),
            src_eid: 1,
            dst_eid: 2,
            sender: [0; 32],
            receiver: [0; 32],
            nonce: 1,
            guid: [0; 32],
            payload: vec![],
            options: vec![],
            native_fee: 0,
            status: MessageStatus::Queued,
            timestamp: 0,
        };

        // First match consumes one-shot trap
        assert!(matches!(state.match_trap(&msg), Some(TrapAction::Drop)));
        // Second match: no more traps
        assert!(state.match_trap(&msg).is_none());
    }

    #[test]
    fn reset_clears_state() {
        let mut state = RelayState::new(RelayMode::Auto);
        state.watermarks.insert((1, 2), 5);
        state.paused = true;
        state.reset();
        assert!(!state.paused);
        assert!(state.watermarks.is_empty());
    }

    #[test]
    fn chain_name_resolution() {
        assert_eq!(resolve_chain_name("ethereum"), Some(30101));
        assert_eq!(resolve_chain_name("Ethereum"), Some(30101));
        assert_eq!(resolve_chain_name("solana"), Some(30168));
        assert_eq!(resolve_chain_name("arbitrum-sepolia"), Some(40231));
        assert_eq!(resolve_chain_name("eid:40231"), Some(40231));
        assert_eq!(resolve_chain_name("unknown"), None);
    }

    #[test]
    fn trap_matches_chain_name() {
        let mut state = RelayState::new(RelayMode::Auto);
        state.traps.push(FailureTrap {
            target: TrapTarget::Chain("ethereum".to_string()),
            action: TrapAction::Drop,
            one_shot: false,
        });

        let msg = CrossChainMessage {
            id: MessageId([1; 32]),
            src_eid: 40168, // solana testnet
            dst_eid: 30101, // ethereum mainnet
            sender: [0; 32],
            receiver: [0; 32],
            nonce: 1,
            guid: [0; 32],
            payload: vec![],
            options: vec![],
            native_fee: 0,
            status: MessageStatus::Queued,
            timestamp: 0,
        };

        assert!(matches!(state.match_trap(&msg), Some(TrapAction::Drop)));
    }
}
