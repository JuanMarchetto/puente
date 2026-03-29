//! CCTP watcher — detects outbound CCTP MessageSent events on local Solana and EVM.
//!
//! Polls for new transactions involving the MessageTransmitter program (Solana)
//! or MessageSent events (EVM), parses CCTP messages, and sends them to the relay.

use solana_client::rpc_client::RpcClient;
use solana_client::rpc_config::RpcTransactionConfig;
use solana_sdk::commitment_config::CommitmentConfig;
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::Signature;
use solana_transaction_status::UiTransactionEncoding;
use tokio::sync::mpsc;
use tracing::{debug, error, info};

use crate::cctp::{self, CctpConfig, CctpMessage};
use crate::types::{CrossChainMessage, MessageId, MessageStatus};

/// Watch for CCTP MessageSent events on local Surfpool.
pub struct CctpSolanaWatcher {
    rpc_url: String,
    message_transmitter_id: Pubkey,
    _config: CctpConfig,
    tx: mpsc::Sender<CrossChainMessage>,
    last_signature: Option<Signature>,
    seen_nonces: std::collections::HashSet<u64>,
}

impl CctpSolanaWatcher {
    pub fn new(
        rpc_url: &str,
        config: &CctpConfig,
        tx: mpsc::Sender<CrossChainMessage>,
    ) -> crate::Result<Self> {
        let transmitter_id: Pubkey = config
            .message_transmitter_id
            .as_deref()
            .unwrap_or(cctp::program_ids::MESSAGE_TRANSMITTER)
            .parse()
            .map_err(|e| crate::PuenteError::Config {
                message: format!("invalid MessageTransmitter ID: {e}"),
            })?;

        Ok(Self {
            rpc_url: rpc_url.to_string(),
            message_transmitter_id: transmitter_id,
            _config: config.clone(),
            tx,
            last_signature: None,
            seen_nonces: std::collections::HashSet::new(),
        })
    }

    /// Start the watcher loop.
    pub async fn run(&mut self) -> crate::Result<()> {
        info!(
            transmitter = %self.message_transmitter_id,
            "CCTP Solana watcher started"
        );

        let poll_interval = tokio::time::Duration::from_millis(500);

        loop {
            tokio::time::sleep(poll_interval).await;

            match self.poll_once().await {
                Ok(count) => {
                    if count > 0 {
                        debug!(count, "detected CCTP MessageSent events");
                    }
                }
                Err(e) => {
                    debug!("CCTP watcher poll error: {e}");
                }
            }
        }
    }

    /// Single poll iteration.
    async fn poll_once(&mut self) -> crate::Result<usize> {
        let rpc = RpcClient::new_with_commitment(&self.rpc_url, CommitmentConfig::confirmed());

        let sigs = rpc
            .get_signatures_for_address(&self.message_transmitter_id)
            .map_err(|e| crate::PuenteError::RpcError {
                message: format!("get_signatures: {e}"),
            })?;

        let mut count = 0;

        for sig_info in sigs.iter().rev() {
            if sig_info.err.is_some() {
                continue;
            }

            let sig: Signature = sig_info.signature.parse().map_err(|e| {
                crate::PuenteError::RpcError {
                    message: format!("parse sig: {e}"),
                }
            })?;

            if let Some(last) = &self.last_signature {
                if sig == *last {
                    break;
                }
            }

            if let Some(msg) = self.try_extract_message(&rpc, &sig) {
                if self.tx.send(msg).await.is_err() {
                    error!("relay channel closed");
                    return Err(crate::PuenteError::RelayShutdown);
                }
                count += 1;
            }
        }

        if let Some(first) = sigs.first() {
            if let Ok(s) = first.signature.parse() {
                self.last_signature = Some(s);
            }
        }

        Ok(count)
    }

    /// Try to extract a CrossChainMessage from a CCTP transaction.
    fn try_extract_message(
        &mut self,
        rpc: &RpcClient,
        sig: &Signature,
    ) -> Option<CrossChainMessage> {
        let tx = rpc
            .get_transaction_with_config(
                sig,
                RpcTransactionConfig {
                    encoding: Some(UiTransactionEncoding::Base64),
                    commitment: Some(CommitmentConfig::confirmed()),
                    max_supported_transaction_version: Some(0),
                },
            )
            .ok()?;

        // Look for "Program data:" log lines containing the MessageSent event
        let meta = tx.transaction.meta.as_ref()?;
        let logs: Option<&Vec<String>> = Option::from(meta.log_messages.as_ref());
        let logs = logs?;

        for log in logs {
            if !log.starts_with("Program data: ") {
                continue;
            }

            let b64_data = log.strip_prefix("Program data: ")?;
            use base64::Engine;
            let raw = base64::engine::general_purpose::STANDARD
                .decode(b64_data)
                .ok()?;

            // Try to parse as CCTP message (skip 8-byte Anchor event discriminator)
            if raw.len() < 8 + cctp::CCTP_HEADER_SIZE {
                continue;
            }

            let cctp_msg = CctpMessage::from_bytes(&raw[8..])?;

            // Dedup by nonce
            if self.seen_nonces.contains(&cctp_msg.nonce) {
                continue;
            }
            self.seen_nonces.insert(cctp_msg.nonce);

            let msg_id = cctp_msg.digest();

            info!(
                nonce = cctp_msg.nonce,
                src_domain = cctp::domain_to_name(cctp_msg.source_domain),
                dst_domain = cctp::domain_to_name(cctp_msg.destination_domain),
                "detected CCTP message"
            );

            return Some(CrossChainMessage {
                id: MessageId(msg_id),
                src_eid: cctp_msg.source_domain,
                dst_eid: cctp_msg.destination_domain,
                sender: cctp_msg.sender,
                receiver: cctp_msg.recipient,
                nonce: cctp_msg.nonce,
                guid: msg_id,
                payload: cctp_msg.serialize(),
                options: vec![],
                native_fee: 0,
                status: MessageStatus::Queued,
                timestamp: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            });
        }

        None
    }
}

/// Watch for CCTP MessageSent events on local Anvil (EVM).
///
/// Polls `eth_getLogs` for the MessageSent(bytes message) event.
pub fn start_evm_cctp_watcher(
    evm_rpc_url: String,
    message_transmitter_address: String,
    _config: CctpConfig,
    message_tx: mpsc::Sender<CrossChainMessage>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        info!(
            address = %message_transmitter_address,
            "CCTP EVM watcher started"
        );

        // MessageSent(bytes message) topic
        let topic = cctp_message_sent_topic();
        let mut last_block: u64 = 0;
        let poll_interval = tokio::time::Duration::from_millis(500);
        let mut seen_nonces = std::collections::HashSet::new();

        loop {
            tokio::time::sleep(poll_interval).await;

            let from_block = format!("0x{:x}", last_block);
            let body = serde_json::json!({
                "jsonrpc": "2.0",
                "method": "eth_getLogs",
                "params": [{
                    "address": message_transmitter_address,
                    "topics": [format!("0x{}", hex::encode(topic))],
                    "fromBlock": from_block,
                    "toBlock": "latest",
                }],
                "id": 1
            });

            let body_str = serde_json::to_string(&body).unwrap_or_default();
            let resp_str = match ureq::post(&evm_rpc_url)
                .header("Content-Type", "application/json")
                .send(body_str.as_bytes())
            {
                Ok(r) => match r.into_body().read_to_string() {
                    Ok(s) => s,
                    Err(_) => continue,
                },
                Err(e) => {
                    debug!("CCTP EVM poll error: {e}");
                    continue;
                }
            };

            let json: serde_json::Value = match serde_json::from_str(&resp_str) {
                Ok(j) => j,
                Err(_) => continue,
            };

            let logs = match json["result"].as_array() {
                Some(l) => l,
                None => continue,
            };

            for log in logs {
                let block_hex = log["blockNumber"].as_str().unwrap_or("0x0");
                let block = u64::from_str_radix(block_hex.trim_start_matches("0x"), 16)
                    .unwrap_or(0);
                if block > last_block {
                    last_block = block + 1;
                }

                // Decode the message bytes from the log data
                let data_hex = match log["data"].as_str() {
                    Some(d) => d.trim_start_matches("0x"),
                    None => continue,
                };
                let data = match hex::decode(data_hex) {
                    Ok(d) => d,
                    Err(_) => continue,
                };

                // ABI decode: dynamic bytes = offset(32) + length(32) + data
                if data.len() < 64 {
                    continue;
                }
                let msg_len = u64::from_be_bytes({
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&data[56..64]);
                    b
                }) as usize;

                if data.len() < 64 + msg_len {
                    continue;
                }
                let msg_bytes = &data[64..64 + msg_len];

                let cctp_msg = match CctpMessage::from_bytes(msg_bytes) {
                    Some(m) => m,
                    None => continue,
                };

                if seen_nonces.contains(&cctp_msg.nonce) {
                    continue;
                }
                seen_nonces.insert(cctp_msg.nonce);

                let msg_id = cctp_msg.digest();

                info!(
                    nonce = cctp_msg.nonce,
                    src_domain = cctp::domain_to_name(cctp_msg.source_domain),
                    dst_domain = cctp::domain_to_name(cctp_msg.destination_domain),
                    "detected EVM CCTP message"
                );

                let cross_msg = CrossChainMessage {
                    id: MessageId(msg_id),
                    src_eid: cctp_msg.source_domain,
                    dst_eid: cctp_msg.destination_domain,
                    sender: cctp_msg.sender,
                    receiver: cctp_msg.recipient,
                    nonce: cctp_msg.nonce,
                    guid: msg_id,
                    payload: cctp_msg.serialize(),
                    options: vec![],
                    native_fee: 0,
                    status: MessageStatus::Queued,
                    timestamp: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs(),
                };

                if message_tx.send(cross_msg).await.is_err() {
                    error!("relay channel closed");
                    return;
                }
            }
        }
    })
}

/// Compute the keccak256 topic for MessageSent(bytes).
fn cctp_message_sent_topic() -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};
    let mut hasher = Keccak::v256();
    hasher.update(b"MessageSent(bytes)");
    let mut out = [0u8; 32];
    hasher.finalize(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_sent_topic_is_deterministic() {
        let topic1 = cctp_message_sent_topic();
        let topic2 = cctp_message_sent_topic();
        assert_eq!(topic1, topic2);
        assert_ne!(topic1, [0u8; 32]);
    }
}
