//! CCTP delivery — signs attestations and delivers messages to the destination chain.
//!
//! For EVM-to-Solana: builds `receiveMessage` instruction for the mock CCTP program.
//! For Solana-to-EVM: builds `receiveMessage(bytes,bytes)` calldata for the EVM mock.

use solana_client::rpc_client::RpcClient;
use solana_sdk::commitment_config::CommitmentConfig;
use solana_sdk::instruction::{AccountMeta, Instruction};
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::Keypair;
use solana_sdk::signer::Signer;
use solana_sdk::transaction::Transaction;
use tracing::{error, info};

use crate::cctp::{self, CctpConfig, CctpMessage};

/// Deliver a CCTP message from EVM to Solana.
///
/// Steps:
/// 1. Parse the CCTP message from the CrossChainMessage payload
/// 2. Sign the attestation with the test attester key
/// 3. Build and submit `receive_message` instruction to the mock CCTP program
pub fn deliver_evm_to_solana(
    rpc_url: &str,
    payer_keypair_path: &str,
    cctp_msg_bytes: &[u8],
    config: &CctpConfig,
) -> crate::Result<String> {
    let rpc = RpcClient::new_with_commitment(rpc_url, CommitmentConfig::confirmed());

    let payer_data = std::fs::read(payer_keypair_path).map_err(crate::PuenteError::Io)?;
    let payer_bytes: Vec<u8> =
        serde_json::from_slice(&payer_data).map_err(crate::PuenteError::Json)?;
    let payer =
        Keypair::try_from(payer_bytes.as_slice()).map_err(|e| crate::PuenteError::MockDeploy {
            message: format!("invalid payer keypair: {e}"),
        })?;

    let cctp_msg = CctpMessage::from_bytes(cctp_msg_bytes).ok_or_else(|| {
        crate::PuenteError::CctpMessageParse {
            message: "failed to parse CCTP message from payload".into(),
        }
    })?;

    // Sign attestation
    let attester_key = config
        .attester_key
        .as_deref()
        .unwrap_or("cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0");

    let attestation = cctp::sign_attestation(cctp_msg_bytes, attester_key)?;

    info!(
        nonce = cctp_msg.nonce,
        src_domain = cctp::domain_to_name(cctp_msg.source_domain),
        dst_domain = cctp::domain_to_name(cctp_msg.destination_domain),
        "delivering CCTP message to Solana"
    );

    // Build receive_message instruction
    let message_transmitter_id: Pubkey = config
        .message_transmitter_id
        .as_deref()
        .unwrap_or(cctp::program_ids::MESSAGE_TRANSMITTER)
        .parse()
        .map_err(|e| crate::PuenteError::Config {
            message: format!("invalid MessageTransmitter ID: {e}"),
        })?;

    let token_messenger_id: Pubkey = config
        .token_messenger_id
        .as_deref()
        .unwrap_or(cctp::program_ids::TOKEN_MESSENGER)
        .parse()
        .map_err(|e| crate::PuenteError::Config {
            message: format!("invalid TokenMessenger ID: {e}"),
        })?;

    let ix = build_receive_message_ix(
        &message_transmitter_id,
        &token_messenger_id,
        &payer.pubkey(),
        &cctp_msg,
        cctp_msg_bytes,
        &attestation,
    )?;

    let blockhash = rpc
        .get_latest_blockhash()
        .map_err(|e| crate::PuenteError::RpcError {
            message: format!("get blockhash: {e}"),
        })?;

    let tx = Transaction::new_signed_with_payer(
        &[ix],
        Some(&payer.pubkey()),
        &[&payer],
        blockhash,
    );

    match rpc.send_and_confirm_transaction_with_spinner_and_commitment(
        &tx,
        CommitmentConfig::confirmed(),
    ) {
        Ok(sig) => {
            info!(sig = %sig, "CCTP receive_message succeeded");
            Ok(sig.to_string())
        }
        Err(e) => {
            error!(error = %e, "CCTP receive_message failed");
            Err(crate::PuenteError::DeliveryFailed {
                message: format!("CCTP receive_message: {e}"),
            })
        }
    }
}

/// Deliver a CCTP message from Solana to EVM.
///
/// Steps:
/// 1. Sign the attestation
/// 2. ABI-encode `receiveMessage(bytes message, bytes attestation)` calldata
/// 3. Submit via `eth_sendTransaction` to Anvil
pub fn deliver_solana_to_evm(
    evm_rpc_url: &str,
    message_transmitter_address: &str,
    private_key: &str,
    cctp_msg_bytes: &[u8],
    config: &CctpConfig,
) -> crate::Result<String> {
    let cctp_msg = CctpMessage::from_bytes(cctp_msg_bytes).ok_or_else(|| {
        crate::PuenteError::CctpMessageParse {
            message: "failed to parse CCTP message from payload".into(),
        }
    })?;

    let attester_key = config
        .attester_key
        .as_deref()
        .unwrap_or("cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0");

    let attestation = cctp::sign_attestation(cctp_msg_bytes, attester_key)?;

    info!(
        nonce = cctp_msg.nonce,
        src_domain = cctp::domain_to_name(cctp_msg.source_domain),
        dst_domain = cctp::domain_to_name(cctp_msg.destination_domain),
        "delivering CCTP message to EVM"
    );

    // Build calldata: receiveMessage(bytes,bytes)
    let selector = receive_message_selector();
    let calldata = encode_receive_message_calldata(&selector, cctp_msg_bytes, &attestation);

    // Send transaction
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "eth_sendTransaction",
        "params": [{
            "from": private_key,
            "to": message_transmitter_address,
            "data": format!("0x{}", hex::encode(&calldata)),
            "gas": "0x100000",
        }],
        "id": 1
    });

    let body_str = serde_json::to_string(&body).map_err(crate::PuenteError::Json)?;
    let resp_str = ureq::post(evm_rpc_url)
        .header("Content-Type", "application/json")
        .send(body_str.as_bytes())
        .map_err(|e| crate::PuenteError::DeliveryFailed {
            message: format!("EVM RPC error: {e}"),
        })?
        .into_body()
        .read_to_string()
        .map_err(|e| crate::PuenteError::DeliveryFailed {
            message: format!("read response: {e}"),
        })?;

    let json: serde_json::Value = serde_json::from_str(&resp_str)
        .map_err(|e| crate::PuenteError::DeliveryFailed {
            message: format!("parse response: {e}"),
        })?;

    if let Some(tx_hash) = json["result"].as_str() {
        info!(tx = tx_hash, "CCTP EVM delivery succeeded");
        Ok(tx_hash.to_string())
    } else {
        let err = json["error"]["message"]
            .as_str()
            .unwrap_or("unknown error");
        Err(crate::PuenteError::DeliveryFailed {
            message: format!("CCTP EVM delivery: {err}"),
        })
    }
}

/// Build the receive_message instruction for the Solana mock CCTP program.
fn build_receive_message_ix(
    message_transmitter_id: &Pubkey,
    token_messenger_id: &Pubkey,
    payer: &Pubkey,
    cctp_msg: &CctpMessage,
    message_bytes: &[u8],
    attestation: &[u8],
) -> crate::Result<Instruction> {
    let (authority_pda, _) =
        cctp::find_message_transmitter_authority_pda(message_transmitter_id);
    let (used_nonces_pda, _) = cctp::find_used_nonces_pda(
        message_transmitter_id,
        cctp_msg.source_domain,
        cctp_msg.nonce,
    );
    let (sender_authority, _) = cctp::find_sender_authority_pda(token_messenger_id);

    // Instruction data: Anchor discriminator + message_bytes (Borsh Vec) + attestation (Borsh Vec)
    let discriminator = crate::delivery::anchor_instruction_discriminator("receive_message");
    let mut data = discriminator.to_vec();

    // Borsh Vec<u8>: 4-byte LE length + bytes
    let msg_len = message_bytes.len() as u32;
    data.extend_from_slice(&msg_len.to_le_bytes());
    data.extend_from_slice(message_bytes);

    let att_len = attestation.len() as u32;
    data.extend_from_slice(&att_len.to_le_bytes());
    data.extend_from_slice(attestation);

    let accounts = vec![
        AccountMeta::new(*payer, true),                                     // payer
        AccountMeta::new_readonly(*payer, true),                            // caller
        AccountMeta::new_readonly(authority_pda, false),                    // authority_pda
        AccountMeta::new(used_nonces_pda, false),                          // used_nonces
        AccountMeta::new_readonly(sender_authority, false),                 // receiver (TokenMessenger)
        AccountMeta::new_readonly(solana_sdk::system_program::ID, false),  // system_program
        AccountMeta::new_readonly(*token_messenger_id, false),             // token_messenger_program
    ];

    Ok(Instruction {
        program_id: *message_transmitter_id,
        accounts,
        data,
    })
}

/// Compute the function selector for `receiveMessage(bytes,bytes)`.
fn receive_message_selector() -> [u8; 4] {
    use tiny_keccak::{Hasher, Keccak};
    let mut hasher = Keccak::v256();
    hasher.update(b"receiveMessage(bytes,bytes)");
    let mut full = [0u8; 32];
    hasher.finalize(&mut full);
    let mut sel = [0u8; 4];
    sel.copy_from_slice(&full[0..4]);
    sel
}

/// ABI-encode calldata for `receiveMessage(bytes message, bytes attestation)`.
fn encode_receive_message_calldata(
    selector: &[u8; 4],
    message: &[u8],
    attestation: &[u8],
) -> Vec<u8> {
    // ABI encoding for two dynamic `bytes` parameters:
    // selector(4) + offset_message(32) + offset_attestation(32)
    // + length_message(32) + message_data(padded) + length_attestation(32) + attestation_data(padded)

    let msg_padded_len = ((message.len() + 31) / 32) * 32;
    let att_padded_len = ((attestation.len() + 31) / 32) * 32;

    let offset_message: u64 = 64; // 2 * 32 bytes for the two offsets
    let offset_attestation: u64 = 64 + 32 + msg_padded_len as u64;

    let mut calldata = Vec::new();
    calldata.extend_from_slice(selector);

    // Offset for message (uint256)
    let mut offset_buf = [0u8; 32];
    offset_buf[24..32].copy_from_slice(&offset_message.to_be_bytes());
    calldata.extend_from_slice(&offset_buf);

    // Offset for attestation (uint256)
    let mut offset_buf2 = [0u8; 32];
    offset_buf2[24..32].copy_from_slice(&offset_attestation.to_be_bytes());
    calldata.extend_from_slice(&offset_buf2);

    // Message: length + data (padded to 32 bytes)
    let mut len_buf = [0u8; 32];
    len_buf[24..32].copy_from_slice(&(message.len() as u64).to_be_bytes());
    calldata.extend_from_slice(&len_buf);
    calldata.extend_from_slice(message);
    calldata.extend_from_slice(&vec![0u8; msg_padded_len - message.len()]);

    // Attestation: length + data (padded to 32 bytes)
    let mut len_buf2 = [0u8; 32];
    len_buf2[24..32].copy_from_slice(&(attestation.len() as u64).to_be_bytes());
    calldata.extend_from_slice(&len_buf2);
    calldata.extend_from_slice(attestation);
    calldata.extend_from_slice(&vec![0u8; att_padded_len - attestation.len()]);

    calldata
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receive_message_selector_is_deterministic() {
        let sel1 = receive_message_selector();
        let sel2 = receive_message_selector();
        assert_eq!(sel1, sel2);
        assert_ne!(sel1, [0u8; 4]);
    }

    #[test]
    fn abi_encode_calldata_structure() {
        let message = vec![0xAA; 100];
        let attestation = vec![0xBB; 65];
        let selector = receive_message_selector();
        let calldata = encode_receive_message_calldata(&selector, &message, &attestation);

        // Starts with selector
        assert_eq!(&calldata[0..4], &selector);

        // First offset points to message data
        let offset1 = u64::from_be_bytes(calldata[28..36].try_into().unwrap());
        assert_eq!(offset1, 64);

        // Message length at offset
        let msg_len_offset = 4 + offset1 as usize;
        let msg_len = u64::from_be_bytes(
            calldata[msg_len_offset + 24..msg_len_offset + 32]
                .try_into()
                .unwrap(),
        );
        assert_eq!(msg_len, 100);
    }
}
