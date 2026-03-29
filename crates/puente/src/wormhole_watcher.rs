//! Wormhole NTT watcher — detects outbound NTT transfers on local Solana.
//!
//! Polls for new transactions involving the NTT Manager, parses OutboxItem
//! accounts, and sends detected transfers to the relay.

use solana_client::rpc_client::RpcClient;
use solana_client::rpc_config::RpcTransactionConfig;
use solana_sdk::commitment_config::CommitmentConfig;
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::Signature;
use solana_transaction_status::UiTransactionEncoding;
use tokio::sync::mpsc;
use tracing::{debug, error, info};

use crate::types::{CrossChainMessage, MessageId, MessageStatus};
use crate::wormhole::{self, OutboxItem, WormholeNttConfig};

/// Watch for NTT outbound transfers on local Surfpool.
pub struct WormholeWatcher {
    rpc_url: String,
    ntt_manager_id: Pubkey,
    config: WormholeNttConfig,
    tx: mpsc::Sender<CrossChainMessage>,
    last_signature: Option<Signature>,
    seen_outbox: std::collections::HashSet<Pubkey>,
}

impl WormholeWatcher {
    pub fn new(
        rpc_url: &str,
        config: &WormholeNttConfig,
        tx: mpsc::Sender<CrossChainMessage>,
    ) -> crate::Result<Self> {
        let manager_id: Pubkey = config
            .ntt_manager_id
            .as_deref()
            .unwrap_or(wormhole::program_ids::NTT_MANAGER)
            .parse()
            .map_err(|e| crate::PuenteError::Config {
                message: format!("invalid NTT manager ID: {e}"),
            })?;

        Ok(Self {
            rpc_url: rpc_url.to_string(),
            ntt_manager_id: manager_id,
            config: config.clone(),
            tx,
            last_signature: None,
            seen_outbox: std::collections::HashSet::new(),
        })
    }

    /// Start the watcher loop.
    pub async fn run(&mut self) -> crate::Result<()> {
        info!(
            manager = %self.ntt_manager_id,
            "wormhole NTT watcher started"
        );

        let poll_interval = tokio::time::Duration::from_millis(500);

        loop {
            tokio::time::sleep(poll_interval).await;

            match self.poll_once().await {
                Ok(count) => {
                    if count > 0 {
                        debug!(count, "detected NTT outbound transfers");
                    }
                }
                Err(e) => {
                    debug!("wormhole watcher poll error: {e}");
                }
            }
        }
    }

    /// Single poll iteration: fetch new signatures, parse transactions, extract transfers.
    async fn poll_once(&mut self) -> crate::Result<usize> {
        let rpc = RpcClient::new_with_commitment(&self.rpc_url, CommitmentConfig::confirmed());

        // Get recent signatures for the NTT Manager
        let sigs = rpc
            .get_signatures_for_address(&self.ntt_manager_id)
            .map_err(|e| crate::PuenteError::RpcError {
                message: format!("get_signatures: {e}"),
            })?;

        let mut count = 0;

        for sig_info in sigs.iter().rev() {
            if sig_info.err.is_some() {
                continue; // skip failed txs
            }

            let sig: Signature = sig_info.signature.parse().map_err(|e| {
                crate::PuenteError::RpcError {
                    message: format!("parse sig: {e}"),
                }
            })?;

            // Skip already-seen
            if let Some(last) = &self.last_signature {
                if sig == *last {
                    break;
                }
            }

            // Fetch full transaction to find OutboxItem accounts
            let tx_result = rpc.get_transaction_with_config(
                &sig,
                RpcTransactionConfig {
                    encoding: Some(UiTransactionEncoding::Base64),
                    commitment: Some(CommitmentConfig::confirmed()),
                    max_supported_transaction_version: Some(0),
                },
            );

            let tx = match tx_result {
                Ok(t) => t,
                Err(e) => {
                    debug!("failed to fetch tx {sig}: {e}");
                    continue;
                }
            };

            // Look for OutboxItem accounts in the transaction's writeable accounts
            // OutboxItem accounts are newly created (init) in transfer_burn/transfer_lock
            if let Some(meta) = &tx.transaction.meta {
                // Parse logs for NTT Manager program invocations.
                // meta.log_messages is OptionSerializer, convert via as_ref() + Option::from()
                let logs: Option<&Vec<String>> = Option::from(meta.log_messages.as_ref());
                if let Some(logs) = logs {
                    let mgr_str = self.ntt_manager_id.to_string();
                    let has_transfer = logs.iter().any(|log: &String| {
                        log.contains(&mgr_str)
                            && (log.contains("transfer_burn") || log.contains("transfer_lock"))
                    });

                    if !has_transfer {
                        let has_ntt_invoke = logs
                            .iter()
                            .any(|log: &String| log.contains(&mgr_str));
                        if !has_ntt_invoke {
                            continue;
                        }
                    }
                }

                // Try to find and parse OutboxItem from accounts
                // The OutboxItem is an arbitrary keypair (not PDA), so we check all
                // post-transaction accounts owned by the NTT Manager
                if let Some(msg) = self.try_extract_transfer(&rpc, &sig).await {
                    if self.tx.send(msg).await.is_err() {
                        error!("relay channel closed");
                        return Err(crate::PuenteError::RelayShutdown);
                    }
                    count += 1;
                }
            }
        }

        if let Some(first) = sigs.first() {
            if let Ok(s) = first.signature.parse() {
                self.last_signature = Some(s);
            }
        }

        Ok(count)
    }

    /// Try to extract a CrossChainMessage from a transaction.
    async fn try_extract_transfer(
        &mut self,
        rpc: &RpcClient,
        sig: &Signature,
    ) -> Option<CrossChainMessage> {
        // Get all accounts from the transaction and find ones owned by NTT Manager
        // that have OutboxItem discriminator
        let tx = rpc
            .get_transaction_with_config(
                sig,
                RpcTransactionConfig {
                    encoding: Some(UiTransactionEncoding::JsonParsed),
                    commitment: Some(CommitmentConfig::confirmed()),
                    max_supported_transaction_version: Some(0),
                },
            )
            .ok()?;

        // Extract account keys from the transaction
        let account_keys = match &tx.transaction.transaction {
            solana_transaction_status::EncodedTransaction::Json(ui_tx) => {
                match &ui_tx.message {
                    solana_transaction_status::UiMessage::Parsed(msg) => {
                        msg.account_keys.iter().map(|k| k.pubkey.clone()).collect::<Vec<_>>()
                    }
                    solana_transaction_status::UiMessage::Raw(msg) => {
                        msg.account_keys.clone()
                    }
                }
            }
            _ => return None,
        };

        // Check each writable account for OutboxItem data
        for key_str in &account_keys {
            let key: Pubkey = key_str.parse().ok()?;
            if self.seen_outbox.contains(&key) {
                continue;
            }

            let account = rpc.get_account(&key).ok()?;
            if account.owner != self.ntt_manager_id {
                continue;
            }

            if let Some(outbox) = OutboxItem::from_account_data(&account.data) {
                self.seen_outbox.insert(key);

                let msg_id = wormhole::keccak256(
                    &[
                        outbox.sender.as_ref(),
                        &outbox.recipient_chain.to_be_bytes(),
                        &outbox.recipient_address,
                        &outbox.amount.to_be_bytes(),
                    ]
                    .concat(),
                );

                info!(
                    amount = outbox.amount,
                    decimals = outbox.decimals,
                    to_chain = outbox.recipient_chain,
                    "detected NTT outbound transfer"
                );

                return Some(CrossChainMessage {
                    id: MessageId(msg_id),
                    src_eid: self.config.solana_chain_id as u32,
                    dst_eid: self.config.evm_chain_id as u32,
                    sender: outbox.sender.to_bytes(),
                    receiver: outbox.recipient_address,
                    nonce: outbox.release_timestamp as u64,
                    guid: msg_id,
                    payload: outbox.amount.to_be_bytes().to_vec(),
                    options: vec![],
                    native_fee: 0,
                    status: MessageStatus::Queued,
                    timestamp: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs(),
                });
            }
        }

        None
    }
}
