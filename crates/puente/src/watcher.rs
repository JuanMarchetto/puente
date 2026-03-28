//! Chain watchers — monitor transaction logs for cross-chain messages.
//!
//! Solana watcher: polls getSignaturesForAddress + getTransaction, parses
//! PacketSent events from program logs (emitted by send() via emit_cpi!).
//!
//! EVM watcher: polls eth_getLogs for PacketSent events.

use std::sync::Arc;
use std::time::Duration;

use solana_client::rpc_client::RpcClient;
use solana_client::rpc_config::RpcTransactionConfig;
use solana_sdk::commitment_config::CommitmentConfig;
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::Signature;
use tokio::sync::{RwLock, mpsc};
use tracing::{debug, error, info};

use crate::relay::RelayState;
use crate::types::*;

/// Start the Solana watcher task.
/// Polls recent transactions on the mock endpoint for PacketSent events.
pub fn start_solana_watcher(
    rpc_url: String,
    mock_endpoint_id: String,
    message_tx: mpsc::Sender<CrossChainMessage>,
    relay_state: Arc<RwLock<RelayState>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        info!(endpoint = %mock_endpoint_id, "solana watcher started (log parsing mode)");

        let program_id: Pubkey = match mock_endpoint_id.parse() {
            Ok(id) => id,
            Err(e) => {
                error!(
                    "invalid mock endpoint program ID '{}': {}",
                    mock_endpoint_id, e
                );
                return;
            }
        };

        let mut last_signature: Option<Signature> = None;
        let mut poll_interval = tokio::time::interval(Duration::from_millis(500));

        loop {
            poll_interval.tick().await;

            let url = rpc_url.clone();
            let pid = program_id;
            let last_sig = last_signature;

            // Poll for new transaction signatures (spawn_blocking for sync RPC)
            let sigs_result = tokio::task::spawn_blocking(move || {
                let rpc = RpcClient::new(&url);
                let config = solana_client::rpc_client::GetConfirmedSignaturesForAddress2Config {
                    before: None,
                    until: last_sig,
                    limit: Some(20),
                    commitment: Some(CommitmentConfig::confirmed()),
                };
                rpc.get_signatures_for_address_with_config(&pid, config)
                    .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send>)
            })
            .await;

            let sigs = match sigs_result {
                Ok(Ok(sigs)) => sigs,
                Ok(Err(e)) => {
                    debug!("getSignatures error: {}", e);
                    continue;
                }
                Err(e) => {
                    error!("spawn_blocking panicked: {}", e);
                    continue;
                }
            };

            if sigs.is_empty() {
                continue;
            }

            if let Some(newest) = sigs.first()
                && let Ok(sig) = newest.signature.parse::<Signature>()
            {
                last_signature = Some(sig);
            }

            // Process signatures in reverse (oldest first)
            for sig_info in sigs.iter().rev() {
                if sig_info.err.is_some() {
                    continue; // skip failed txs
                }

                let sig_str = sig_info.signature.clone();
                let url = rpc_url.clone();

                let tx_result = tokio::task::spawn_blocking(move || {
                    let rpc = RpcClient::new(&url);
                    let sig: Signature = sig_str.parse().ok()?;
                    let config = RpcTransactionConfig {
                        encoding: Some(solana_transaction_status::UiTransactionEncoding::Json),
                        commitment: Some(CommitmentConfig::confirmed()),
                        max_supported_transaction_version: Some(0),
                    };
                    rpc.get_transaction_with_config(&sig, config).ok()
                })
                .await;

                let tx = match tx_result {
                    Ok(Some(tx)) => tx,
                    _ => continue,
                };

                if let Some(meta) = tx.transaction.meta {
                    // log_messages uses OptionSerializer, convert to Option
                    let logs: Option<Vec<String>> = meta.log_messages.into();
                    if let Some(logs) = logs
                        && let Some(msg) = parse_packet_sent_from_logs(&logs)
                    {
                        // Dedup check
                        if relay_state.read().await.is_duplicate(
                            msg.src_eid,
                            msg.dst_eid,
                            msg.nonce,
                        ) {
                            continue;
                        }

                        info!(
                            nonce = msg.nonce,
                            src_eid = msg.src_eid,
                            dst_eid = msg.dst_eid,
                            "detected PacketSent event"
                        );

                        if message_tx.send(msg).await.is_err() {
                            error!("relay channel closed, watcher stopping");
                            return;
                        }
                    }
                }
            }
        }
    })
}

/// Parse a PacketSent event from Anchor program logs.
/// Anchor emits events as base64-encoded data in "Program data: <base64>" log lines.
fn parse_packet_sent_from_logs(logs: &[String]) -> Option<CrossChainMessage> {
    for log in logs {
        if !log.starts_with("Program data:") {
            continue;
        }

        let b64_data = log.strip_prefix("Program data: ")?.trim();
        let data = base64_decode(b64_data)?;

        // Anchor event format: 8-byte discriminator + borsh-serialized fields
        // PacketSent discriminator = sha256("event:PacketSent")[0..8]
        if data.len() < 8 + 8 + 4 + 32 + 4 + 32 + 32 {
            continue; // too short for PacketSent
        }

        let expected_disc = event_discriminator("PacketSent");
        if data[..8] != expected_disc {
            continue;
        }

        // Deserialize PacketSent fields (Borsh: LE integers, fixed arrays, length-prefixed vecs)
        let mut pos = 8;

        let nonce = u64::from_le_bytes(data[pos..pos + 8].try_into().ok()?);
        pos += 8;

        let src_eid = u32::from_le_bytes(data[pos..pos + 4].try_into().ok()?);
        pos += 4;

        let mut sender = [0u8; 32];
        sender.copy_from_slice(&data[pos..pos + 32]);
        pos += 32;

        let dst_eid = u32::from_le_bytes(data[pos..pos + 4].try_into().ok()?);
        pos += 4;

        let mut receiver = [0u8; 32];
        receiver.copy_from_slice(&data[pos..pos + 32]);
        pos += 32;

        let mut guid = [0u8; 32];
        guid.copy_from_slice(&data[pos..pos + 32]);
        pos += 32;

        // message: Vec<u8>
        let msg_len = u32::from_le_bytes(data.get(pos..pos + 4)?.try_into().ok()?) as usize;
        pos += 4;
        let message = data.get(pos..pos + msg_len)?.to_vec();
        pos += msg_len;

        // options: Vec<u8>
        let opt_len = u32::from_le_bytes(data.get(pos..pos + 4)?.try_into().ok()?) as usize;
        pos += 4;
        let options = data.get(pos..pos + opt_len)?.to_vec();
        pos += opt_len;

        // native_fee: u64
        let native_fee = u64::from_le_bytes(data.get(pos..pos + 8)?.try_into().ok()?);

        return Some(CrossChainMessage {
            id: MessageId(guid),
            src_eid,
            dst_eid,
            sender,
            receiver,
            nonce,
            guid,
            payload: message,
            options,
            native_fee,
            status: MessageStatus::Queued,
            timestamp: 0,
        });
    }

    None
}

/// Anchor event discriminator: sha256("event:<EventName>")[0..8]
fn event_discriminator(name: &str) -> [u8; 8] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(format!("event:{name}").as_bytes());
    let hash = hasher.finalize();
    let mut disc = [0u8; 8];
    disc.copy_from_slice(&hash[..8]);
    disc
}

/// Decode base64 string to bytes. Public for use by delivery module.
pub fn base64_decode_pub(input: &str) -> Option<Vec<u8>> {
    base64_decode(input)
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(input.trim())
        .ok()
}

/// Start the EVM watcher task.
/// Polls eth_getLogs for PacketSent events on Anvil.
pub fn start_evm_watcher(
    rpc_url: String,
    endpoint_address: String,
    message_tx: mpsc::Sender<CrossChainMessage>,
    relay_state: Arc<RwLock<RelayState>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        info!(endpoint = %endpoint_address, "evm watcher started");

        // PacketSent(bytes encodedPayload, bytes options, address sendLibrary)
        // topic0 = keccak256("PacketSent(bytes,bytes,address)")
        let topic0 = compute_evm_event_topic("PacketSent(bytes,bytes,address)");
        let topic0_hex = format!("0x{}", hex_encode(&topic0));

        let mut from_block: u64 = 0;
        let mut poll_interval = tokio::time::interval(Duration::from_secs(1));

        loop {
            poll_interval.tick().await;

            let url = rpc_url.clone();
            let addr = endpoint_address.clone();
            let topic = topic0_hex.clone();
            let from = from_block;

            let logs_result = tokio::task::spawn_blocking(move || {
                let body = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "eth_getLogs",
                    "params": [{
                        "address": addr,
                        "topics": [topic],
                        "fromBlock": format!("0x{:x}", from),
                        "toBlock": "latest"
                    }]
                });

                ureq_post(&url, &body.to_string())
            })
            .await;

            let response_text = match logs_result {
                Ok(Some(text)) => text,
                Ok(None) => continue,
                Err(e) => {
                    error!("evm watcher spawn_blocking panicked: {}", e);
                    continue;
                }
            };

            // Parse JSON response
            let resp: serde_json::Value = match serde_json::from_str(&response_text) {
                Ok(v) => v,
                Err(_) => continue,
            };

            let logs = match resp.get("result").and_then(|r| r.as_array()) {
                Some(logs) => logs,
                None => continue,
            };

            for log in logs {
                let block_hex = log
                    .get("blockNumber")
                    .and_then(|b| b.as_str())
                    .unwrap_or("0x0");
                let block_num =
                    u64::from_str_radix(block_hex.trim_start_matches("0x"), 16).unwrap_or(0);
                from_block = from_block.max(block_num + 1);

                // Parse PacketSent event data
                let data_hex = match log.get("data").and_then(|d| d.as_str()) {
                    Some(d) => d.trim_start_matches("0x"),
                    None => continue,
                };

                let data = match hex_decode(data_hex) {
                    Some(d) => d,
                    None => continue,
                };

                // ABI decode: PacketSent(bytes encodedPayload, bytes options, address sendLibrary)
                // encodedPayload offset (32) + options offset (32) + sendLibrary (32)
                // then encodedPayload length + data, options length + data
                if data.len() < 96 {
                    continue;
                }

                let payload_offset = u256_to_usize(&data[0..32]);
                let options_offset = u256_to_usize(&data[32..64]);

                if payload_offset + 32 > data.len() || options_offset + 32 > data.len() {
                    continue;
                }

                let payload_len = u256_to_usize(&data[payload_offset..payload_offset + 32]);
                let payload_start = payload_offset + 32;
                if payload_start + payload_len > data.len() {
                    continue;
                }
                let encoded_payload = &data[payload_start..payload_start + payload_len];

                let options_len = u256_to_usize(&data[options_offset..options_offset + 32]);
                let options_start = options_offset + 32;
                let options = if options_start + options_len <= data.len() {
                    data[options_start..options_start + options_len].to_vec()
                } else {
                    vec![]
                };

                // Parse LZ packet from encodedPayload
                // LZ V2 packet: nonce(8) + srcEid(4) + sender(32) + dstEid(4) + receiver(32) + guid(32) + message(rest)
                if encoded_payload.len() < 8 + 4 + 32 + 4 + 32 + 32 {
                    continue;
                }

                let nonce =
                    u64::from_be_bytes(encoded_payload[0..8].try_into().unwrap_or_default());
                let src_eid =
                    u32::from_be_bytes(encoded_payload[8..12].try_into().unwrap_or_default());
                let mut sender = [0u8; 32];
                sender.copy_from_slice(&encoded_payload[12..44]);
                let dst_eid =
                    u32::from_be_bytes(encoded_payload[44..48].try_into().unwrap_or_default());
                let mut receiver = [0u8; 32];
                receiver.copy_from_slice(&encoded_payload[48..80]);
                let mut guid = [0u8; 32];
                guid.copy_from_slice(&encoded_payload[80..112]);
                let message = encoded_payload[112..].to_vec();

                if relay_state
                    .read()
                    .await
                    .is_duplicate(src_eid, dst_eid, nonce)
                {
                    continue;
                }

                let msg = CrossChainMessage {
                    id: MessageId(guid),
                    src_eid,
                    dst_eid,
                    sender,
                    receiver,
                    nonce,
                    guid,
                    payload: message,
                    options,
                    native_fee: 0,
                    status: MessageStatus::Queued,
                    timestamp: 0,
                };

                info!(nonce, src_eid, dst_eid, "detected EVM PacketSent event");

                if message_tx.send(msg).await.is_err() {
                    error!("relay channel closed, evm watcher stopping");
                    return;
                }
            }
        }
    })
}

/// Compute keccak256 topic for EVM event signature.
fn compute_evm_event_topic(signature: &str) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};
    let mut hasher = Keccak::v256();
    hasher.update(signature.as_bytes());
    let mut topic = [0u8; 32];
    hasher.finalize(&mut topic);
    topic
}

/// HTTP POST with JSON body. Public wrapper for use by ws_api module.
pub fn ureq_post_pub(url: &str, body: &str) -> Option<String> {
    ureq_post(url, body)
}

fn ureq_post(url: &str, body: &str) -> Option<String> {
    let resp = ureq::post(url)
        .header("Content-Type", "application/json")
        .send(body.as_bytes())
        .ok()?;
    resp.into_body().read_to_string().ok()
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Public hex decode for use by delivery module.
pub fn hex_decode_pub(hex: &str) -> Option<Vec<u8>> {
    hex_decode(hex)
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    let mut i = 0;
    let chars: Vec<u8> = hex.bytes().collect();
    while i + 1 < chars.len() {
        let high = hex_digit(chars[i])?;
        let low = hex_digit(chars[i + 1])?;
        bytes.push((high << 4) | low);
        i += 2;
    }
    Some(bytes)
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn u256_to_usize(bytes: &[u8]) -> usize {
    // Read last 8 bytes as big-endian u64 (sufficient for reasonable sizes)
    if bytes.len() < 32 {
        return 0;
    }
    u64::from_be_bytes(bytes[24..32].try_into().unwrap_or_default()) as usize
}

/// Compute Anchor discriminator for an account type.
pub fn anchor_account_discriminator(type_name: &str) -> [u8; 8] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(format!("account:{type_name}").as_bytes());
    let hash = hasher.finalize();
    let mut disc = [0u8; 8];
    disc.copy_from_slice(&hash[..8]);
    disc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_sent_event_discriminator_matches_known_value() {
        // sha256("event:PacketSent")[0..8] = precomputed
        // If wrong, Solana watcher will never detect PacketSent events.
        let disc = event_discriminator("PacketSent");
        assert_eq!(disc, [0x58, 0x5b, 0x21, 0x43, 0xf8, 0x7a, 0xad, 0x33]);
    }

    #[test]
    fn hex_encode_known_value() {
        assert_eq!(hex_encode(&[0xde, 0xad, 0xbe, 0xef]), "deadbeef");
        assert_eq!(hex_encode(&[0x00, 0x01, 0xff]), "0001ff");
    }

    #[test]
    fn hex_decode_known_value() {
        assert_eq!(
            hex_decode("deadbeef").unwrap(),
            vec![0xde, 0xad, 0xbe, 0xef]
        );
        assert_eq!(hex_decode("0001ff").unwrap(), vec![0x00, 0x01, 0xff]);
        // Uppercase
        assert_eq!(
            hex_decode("DEADBEEF").unwrap(),
            vec![0xde, 0xad, 0xbe, 0xef]
        );
    }

    #[test]
    fn hex_decode_rejects_invalid() {
        assert!(hex_decode("zz").is_none());
        assert!(hex_decode("gg").is_none());
    }

    #[test]
    fn base64_decode_known_values() {
        assert_eq!(base64_decode("SGVsbG8=").unwrap(), b"Hello");
        assert_eq!(base64_decode("YQ==").unwrap(), b"a");
        assert_eq!(base64_decode("YWI=").unwrap(), b"ab");
        assert_eq!(base64_decode("YWJj").unwrap(), b"abc");
        // Empty
        assert_eq!(base64_decode("").unwrap(), b"");
    }

    #[test]
    fn evm_packet_sent_topic_matches_cast_output() {
        // `cast sig-event "PacketSent(bytes,bytes,address)"` =
        // 0x1ab700d4ced0c005b164c0f789fd09fcbb0156d4c2041b8a3bfbcd961cd1567f
        // If wrong, EVM watcher will never detect events from EndpointV2Mock.
        let topic = compute_evm_event_topic("PacketSent(bytes,bytes,address)");
        assert_eq!(
            hex_encode(&topic),
            "1ab700d4ced0c005b164c0f789fd09fcbb0156d4c2041b8a3bfbcd961cd1567f"
        );
    }

    #[test]
    fn u256_to_usize_parses_big_endian() {
        let mut bytes = [0u8; 32];
        bytes[31] = 42;
        assert_eq!(u256_to_usize(&bytes), 42);

        // Larger value: 0x100 = 256
        let mut bytes2 = [0u8; 32];
        bytes2[30] = 1;
        bytes2[31] = 0;
        assert_eq!(u256_to_usize(&bytes2), 256);

        // Zero
        assert_eq!(u256_to_usize(&[0u8; 32]), 0);
    }

    #[test]
    fn parse_packet_sent_from_real_log_format() {
        // Build a realistic "Program data: <base64>" log line with a valid PacketSent event.
        // Then verify parse_packet_sent_from_logs correctly extracts the message.
        let disc = event_discriminator("PacketSent");

        let nonce: u64 = 7;
        let src_eid: u32 = 40168;
        let sender = [0x11; 32];
        let dst_eid: u32 = 40231;
        let receiver = [0x22; 32];
        let guid = [0x33; 32];
        let message = vec![0xaa, 0xbb, 0xcc];
        let options = vec![0xdd];
        let native_fee: u64 = 500_000;

        let mut event_data = Vec::new();
        event_data.extend_from_slice(&disc);
        event_data.extend_from_slice(&nonce.to_le_bytes());
        event_data.extend_from_slice(&src_eid.to_le_bytes());
        event_data.extend_from_slice(&sender);
        event_data.extend_from_slice(&dst_eid.to_le_bytes());
        event_data.extend_from_slice(&receiver);
        event_data.extend_from_slice(&guid);
        event_data.extend_from_slice(&(message.len() as u32).to_le_bytes());
        event_data.extend_from_slice(&message);
        event_data.extend_from_slice(&(options.len() as u32).to_le_bytes());
        event_data.extend_from_slice(&options);
        event_data.extend_from_slice(&native_fee.to_le_bytes());

        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&event_data);

        let logs = vec![
            "Program log: Instruction: Send".to_string(),
            format!("Program data: {b64}"),
            "Program consumed 25000 of 200000 compute units".to_string(),
        ];

        let parsed = parse_packet_sent_from_logs(&logs).unwrap();
        assert_eq!(parsed.nonce, 7);
        assert_eq!(parsed.src_eid, 40168);
        assert_eq!(parsed.dst_eid, 40231);
        assert_eq!(parsed.sender, sender);
        assert_eq!(parsed.receiver, receiver);
        assert_eq!(parsed.guid, guid);
        assert_eq!(parsed.payload, message);
        assert_eq!(parsed.options, options);
        assert_eq!(parsed.native_fee, 500_000);
    }

    #[test]
    fn parse_packet_sent_ignores_non_matching_logs() {
        let logs = vec![
            "Program log: something else".to_string(),
            "Program data: AAAA".to_string(), // too short / wrong discriminator
        ];
        assert!(parse_packet_sent_from_logs(&logs).is_none());
    }
}
