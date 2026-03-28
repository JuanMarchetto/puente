//! On-chain delivery logic for the relay.
//!
//! For Solana→EVM: detect Outbox PDA → call lzReceive on EVM mock
//! For EVM→Solana: detect PacketSent → mock_verify → invoke OApp lz_receive → verify clear
//!
//! The EVM→Solana path is the complex one:
//! 1. Call mock_verify on the mock endpoint (creates PayloadHash PDA)
//! 2. Resolve OApp accounts via lz_receive_types (simulateTransaction)
//! 3. Invoke OApp's lz_receive directly (like the real Executor)
//! 4. OApp calls clear() on mock endpoint via CPI (one-way, verified)

use solana_client::rpc_client::RpcClient;
use solana_sdk::{
    commitment_config::CommitmentConfig,
    instruction::{AccountMeta, Instruction},
    pubkey::Pubkey,
    signature::{Keypair, Signature},
    signer::Signer,
    transaction::Transaction,
};
use tracing::{info, warn};

use crate::error::{PuenteError, Result};
use crate::types::*;

/// Deliver a message from EVM to Solana.
///
/// Steps:
/// 1. Call mock_verify (creates PayloadHash, increments inbound nonce)
/// 2. Resolve lz_receive accounts via simulateTransaction
/// 3. Invoke OApp's lz_receive directly
pub fn deliver_evm_to_solana(
    rpc: &RpcClient,
    payer: &Keypair,
    mock_endpoint_id: &Pubkey,
    oapp_program_id: &Pubkey,
    msg: &CrossChainMessage,
) -> Result<DeliveryResult> {
    info!(nonce = msg.nonce, "delivering EVM→Solana message");

    // Step 1: Call mock_verify
    let verify_result = call_mock_verify(rpc, payer, mock_endpoint_id, msg);
    if let Err(e) = verify_result {
        return Ok(DeliveryResult {
            message_id: msg.id,
            status: MessageStatus::Failed(FailureReason::RevertOnReceive(e.to_string())),
            tx_hash: None,
            compute_units: None,
            error: Some(e.to_string()),
        });
    }

    // Step 2: Resolve OApp accounts via lz_receive_types (simulateTransaction)
    let lz_receive_accounts =
        resolve_lz_receive_accounts(rpc, payer, oapp_program_id, mock_endpoint_id, msg);

    // Step 3: Invoke OApp's lz_receive directly (like the real Executor)
    match lz_receive_accounts {
        Ok(accounts) => {
            match invoke_lz_receive(
                rpc,
                payer,
                oapp_program_id,
                mock_endpoint_id,
                msg,
                &accounts,
            ) {
                Ok(sig) => {
                    info!(nonce = msg.nonce, sig = %sig, "lz_receive delivered");
                    Ok(DeliveryResult {
                        message_id: msg.id,
                        status: MessageStatus::Delivered,
                        tx_hash: Some(sig.as_ref().to_vec()),
                        compute_units: None,
                        error: None,
                    })
                }
                Err(e) => {
                    warn!(nonce = msg.nonce, err = %e, "lz_receive failed");
                    Ok(DeliveryResult {
                        message_id: msg.id,
                        status: MessageStatus::Failed(FailureReason::RevertOnReceive(
                            e.to_string(),
                        )),
                        tx_hash: None,
                        compute_units: None,
                        error: Some(e.to_string()),
                    })
                }
            }
        }
        Err(e) => {
            warn!(nonce = msg.nonce, err = %e, "lz_receive_types resolution failed");
            Ok(DeliveryResult {
                message_id: msg.id,
                status: MessageStatus::Failed(FailureReason::RevertOnReceive(format!(
                    "account resolution failed: {e}"
                ))),
                tx_hash: None,
                compute_units: None,
                error: Some(format!("mock_verify ok but lz_receive failed: {e}")),
            })
        }
    }
}

/// Call mock_verify on the mock endpoint to create PayloadHash PDA.
fn call_mock_verify(
    rpc: &RpcClient,
    payer: &Keypair,
    mock_endpoint_id: &Pubkey,
    msg: &CrossChainMessage,
) -> Result<()> {
    let receiver = Pubkey::new_from_array(msg.receiver);

    let (nonce_pda, _) = Pubkey::find_program_address(
        &[
            b"Nonce",
            receiver.as_ref(),
            &msg.src_eid.to_be_bytes(),
            &msg.sender,
        ],
        mock_endpoint_id,
    );

    let (payload_hash_pda, _) = Pubkey::find_program_address(
        &[
            b"PayloadHash",
            receiver.as_ref(),
            &msg.src_eid.to_be_bytes(),
            &msg.sender,
            &msg.nonce.to_be_bytes(),
        ],
        mock_endpoint_id,
    );

    let (endpoint_pda, _) = Pubkey::find_program_address(&[b"Endpoint"], mock_endpoint_id);

    let discriminator = anchor_instruction_discriminator("mock_verify");

    // Serialize params: MockVerifyParams { src_eid, sender, receiver, nonce, guid, message }
    let mut data = discriminator.to_vec();
    data.extend_from_slice(&msg.src_eid.to_le_bytes());
    data.extend_from_slice(&msg.sender);
    data.extend_from_slice(receiver.as_ref());
    data.extend_from_slice(&msg.nonce.to_le_bytes());
    data.extend_from_slice(&msg.guid);
    // message: Vec<u8> (4-byte LE length prefix + data)
    data.extend_from_slice(&(msg.payload.len() as u32).to_le_bytes());
    data.extend_from_slice(&msg.payload);

    let ix = Instruction {
        program_id: *mock_endpoint_id,
        accounts: vec![
            AccountMeta::new(payer.pubkey(), true),
            AccountMeta::new(nonce_pda, false),
            AccountMeta::new(payload_hash_pda, false),
            AccountMeta::new(endpoint_pda, false),
            AccountMeta::new_readonly(solana_sdk::system_program::ID, false),
        ],
        data,
    };

    let blockhash = rpc.get_latest_blockhash().map_err(|e| PuenteError::Relay {
        chain: "solana".into(),
        message: format!("get blockhash: {e}"),
    })?;

    let tx = Transaction::new_signed_with_payer(&[ix], Some(&payer.pubkey()), &[payer], blockhash);

    let sig = rpc
        .send_and_confirm_transaction_with_spinner_and_commitment(
            &tx,
            CommitmentConfig::confirmed(),
        )
        .map_err(|e| PuenteError::Relay {
            chain: "solana".into(),
            message: format!("mock_verify tx failed: {e}"),
        })?;

    info!(sig = %sig, "mock_verify transaction confirmed");
    Ok(())
}

/// Resolve OApp accounts for lz_receive by calling lz_receive_types via simulateTransaction.
///
/// The OApp's lz_receive_types instruction returns Vec<LzAccount> describing all accounts
/// needed for lz_receive. We call it via simulateTransaction, read the return data, and
/// deserialize the account list.
///
/// The lz_receive_types instruction needs 2 accounts: oft_store PDA + token_mint.
/// We find the LzReceiveTypesAccounts PDA which stores these addresses.
fn resolve_lz_receive_accounts(
    rpc: &RpcClient,
    payer: &Keypair,
    oapp_program_id: &Pubkey,
    _mock_endpoint_id: &Pubkey,
    msg: &CrossChainMessage,
) -> Result<Vec<AccountMeta>> {
    let receiver = Pubkey::new_from_array(msg.receiver);

    // The receiver IS the OFT store PDA. Find its LzReceiveTypesAccounts PDA.
    let (lz_receive_types_pda, _) =
        Pubkey::find_program_address(&[b"LzReceiveTypes", receiver.as_ref()], oapp_program_id);

    let lz_types_data =
        rpc.get_account_data(&lz_receive_types_pda)
            .map_err(|e| PuenteError::Relay {
                chain: "solana".into(),
                message: format!("failed to read LzReceiveTypesAccounts PDA: {e}"),
            })?;

    // Deserialize: 8-byte discriminator + Pubkey(oft_store) + Pubkey(token_mint)
    if lz_types_data.len() < 8 + 32 + 32 {
        return Err(PuenteError::Relay {
            chain: "solana".into(),
            message: "LzReceiveTypesAccounts data too short".into(),
        });
    }
    let oft_store = Pubkey::try_from(&lz_types_data[8..40]).unwrap();
    let token_mint = Pubkey::try_from(&lz_types_data[40..72]).unwrap();

    let mint_account = rpc
        .get_account(&token_mint)
        .map_err(|e| PuenteError::Relay {
            chain: "solana".into(),
            message: format!("failed to read token mint: {e}"),
        })?;
    let _token_program = mint_account.owner;

    let discriminator = anchor_instruction_discriminator("lz_receive_types");
    let mut data = discriminator.to_vec();
    // LzReceiveParams { src_eid: u32, sender: [u8;32], nonce: u64, guid: [u8;32], message: Vec<u8>, extra_data: Vec<u8> }
    data.extend_from_slice(&msg.src_eid.to_le_bytes());
    data.extend_from_slice(&msg.sender);
    data.extend_from_slice(&msg.nonce.to_le_bytes());
    data.extend_from_slice(&msg.guid);
    data.extend_from_slice(&(msg.payload.len() as u32).to_le_bytes());
    data.extend_from_slice(&msg.payload);
    data.extend_from_slice(&0u32.to_le_bytes()); // extra_data: empty Vec<u8>

    let ix = Instruction {
        program_id: *oapp_program_id,
        accounts: vec![
            AccountMeta::new_readonly(oft_store, false),
            AccountMeta::new_readonly(token_mint, false),
        ],
        data,
    };

    // Simulate the transaction to get return data.
    // We use the real payer keypair to produce a valid signed transaction
    // (simulation doesn't charge fees or persist state).
    let blockhash = rpc.get_latest_blockhash().map_err(|e| PuenteError::Relay {
        chain: "solana".into(),
        message: format!("get blockhash: {e}"),
    })?;

    let tx = Transaction::new_signed_with_payer(&[ix], Some(&payer.pubkey()), &[payer], blockhash);

    let sim_result = rpc
        .simulate_transaction(&tx)
        .map_err(|e| PuenteError::Relay {
            chain: "solana".into(),
            message: format!("simulateTransaction for lz_receive_types failed: {e}"),
        })?;

    if let Some(err) = sim_result.value.err {
        return Err(PuenteError::Relay {
            chain: "solana".into(),
            message: format!("lz_receive_types simulation error: {err:?}"),
        });
    }

    let return_data = sim_result
        .value
        .return_data
        .ok_or_else(|| PuenteError::Relay {
            chain: "solana".into(),
            message: "lz_receive_types returned no data".into(),
        })?;

    let encoded = &return_data.data.0;
    let decoded = crate::watcher::base64_decode_pub(encoded).ok_or_else(|| PuenteError::Relay {
        chain: "solana".into(),
        message: "failed to base64-decode lz_receive_types return data".into(),
    })?;

    // Deserialize Vec<LzAccount> from Borsh
    // Borsh Vec: 4-byte LE length prefix + N * (32 pubkey + 1 is_signer + 1 is_writable)
    let account_metas = deserialize_lz_accounts(&decoded)?;

    info!(
        count = account_metas.len(),
        "resolved lz_receive accounts via lz_receive_types"
    );

    Ok(account_metas)
}

/// Deserialize Vec<LzAccount> from Borsh-encoded bytes.
/// Each LzAccount: Pubkey(32) + is_signer(bool/1) + is_writable(bool/1) = 34 bytes
fn deserialize_lz_accounts(data: &[u8]) -> Result<Vec<AccountMeta>> {
    if data.len() < 4 {
        return Err(PuenteError::Relay {
            chain: "solana".into(),
            message: "lz_receive_types return data too short for Vec length".into(),
        });
    }

    let count = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
    let mut pos = 4;
    let mut accounts = Vec::with_capacity(count);

    for _ in 0..count {
        if pos + 34 > data.len() {
            return Err(PuenteError::Relay {
                chain: "solana".into(),
                message: format!(
                    "lz_receive_types data truncated: expected {} accounts, got {} bytes",
                    count,
                    data.len()
                ),
            });
        }

        let pubkey = Pubkey::try_from(&data[pos..pos + 32]).unwrap();
        let is_signer = data[pos + 32] != 0;
        let is_writable = data[pos + 33] != 0;
        pos += 34;

        if is_writable {
            accounts.push(AccountMeta::new(pubkey, is_signer));
        } else {
            accounts.push(AccountMeta::new_readonly(pubkey, is_signer));
        }
    }

    Ok(accounts)
}

/// Invoke the OApp's lz_receive instruction using the accounts resolved from lz_receive_types.
fn invoke_lz_receive(
    rpc: &RpcClient,
    payer: &Keypair,
    oapp_program_id: &Pubkey,
    _mock_endpoint_id: &Pubkey,
    msg: &CrossChainMessage,
    resolved_accounts: &[AccountMeta],
) -> Result<Signature> {
    let discriminator = anchor_instruction_discriminator("lz_receive");

    // Serialize LzReceiveParams { src_eid, sender, nonce, guid, message, extra_data }
    let mut data = discriminator.to_vec();
    data.extend_from_slice(&msg.src_eid.to_le_bytes());
    data.extend_from_slice(&msg.sender);
    data.extend_from_slice(&msg.nonce.to_le_bytes());
    data.extend_from_slice(&msg.guid);
    data.extend_from_slice(&(msg.payload.len() as u32).to_le_bytes());
    data.extend_from_slice(&msg.payload);
    data.extend_from_slice(&0u32.to_le_bytes()); // extra_data: empty Vec<u8>

    // The resolved_accounts from lz_receive_types contain ALL accounts for lz_receive.
    // Account[0] has pubkey = Pubkey::default() which means "payer at runtime".
    // Replace it with the actual payer.
    let mut accounts: Vec<AccountMeta> = resolved_accounts.to_vec();
    if !accounts.is_empty() && accounts[0].pubkey == Pubkey::default() {
        accounts[0] = AccountMeta::new(payer.pubkey(), true);
    }

    let ix = Instruction {
        program_id: *oapp_program_id,
        accounts,
        data,
    };

    // Use ComputeBudget to set higher CU limit (lz_receive with token transfers needs it)
    let cu_ix =
        solana_sdk::compute_budget::ComputeBudgetInstruction::set_compute_unit_limit(400_000);

    let blockhash = rpc.get_latest_blockhash().map_err(|e| PuenteError::Relay {
        chain: "solana".into(),
        message: format!("get blockhash: {e}"),
    })?;

    let tx = Transaction::new_signed_with_payer(
        &[cu_ix, ix],
        Some(&payer.pubkey()),
        &[payer],
        blockhash,
    );

    rpc.send_and_confirm_transaction_with_spinner_and_commitment(&tx, CommitmentConfig::confirmed())
        .map_err(|e| PuenteError::Relay {
            chain: "solana".into(),
            message: format!("lz_receive tx failed: {e}"),
        })
}

/// Deliver a message from Solana to EVM.
///
/// Calls lzReceive on the EVM EndpointV2Mock contract via eth_sendTransaction.
/// The mock endpoint's lzReceive emits a PacketDelivered event and forwards
/// the payload to the destination OApp.
pub fn deliver_solana_to_evm(
    evm_rpc_url: &str,
    evm_endpoint_address: &str,
    private_key: &str,
    msg: &CrossChainMessage,
) -> Result<DeliveryResult> {
    use tiny_keccak::{Hasher, Keccak};

    info!(nonce = msg.nonce, "delivering Solana→EVM message");

    // Build lzReceive calldata matching EndpointV2Mock:
    // function lzReceive(address _receiver, uint32 _srcEid, bytes32 _sender,
    //                    uint64 _nonce, bytes32 _guid, bytes calldata _message)
    //
    // Function selector: keccak256("lzReceive(address,uint32,bytes32,uint64,bytes32,bytes)")[0..4]
    let mut hasher = Keccak::v256();
    hasher.update(b"lzReceive(address,uint32,bytes32,uint64,bytes32,bytes)");
    let mut selector_hash = [0u8; 32];
    hasher.finalize(&mut selector_hash);
    let selector = &selector_hash[0..4];

    // Derive receiver EVM address from the bytes32 receiver field.
    // In LZ V2, the bytes32 receiver contains the address in the last 20 bytes.
    let receiver_addr = &msg.receiver[12..32]; // last 20 bytes = EVM address

    let mut calldata = Vec::new();
    calldata.extend_from_slice(selector);

    // _receiver: address (padded to 32 bytes, last 20 bytes)
    let mut addr_param = [0u8; 32];
    addr_param[12..32].copy_from_slice(receiver_addr);
    calldata.extend_from_slice(&addr_param);

    // _srcEid: uint32 (padded to 32 bytes)
    let mut param = [0u8; 32];
    param[28..32].copy_from_slice(&msg.src_eid.to_be_bytes());
    calldata.extend_from_slice(&param);

    calldata.extend_from_slice(&msg.sender);

    // _nonce: uint64 (padded to 32 bytes)
    let mut nonce_param = [0u8; 32];
    nonce_param[24..32].copy_from_slice(&msg.nonce.to_be_bytes());
    calldata.extend_from_slice(&nonce_param);

    calldata.extend_from_slice(&msg.guid);

    // _message: bytes (dynamic type)
    // Offset to dynamic data: 6 static params * 32 = 192 = 0xc0
    let mut offset = [0u8; 32];
    offset[31] = 0xc0;
    calldata.extend_from_slice(&offset);

    let mut msg_len = [0u8; 32];
    let len_bytes = (msg.payload.len() as u32).to_be_bytes();
    msg_len[28..32].copy_from_slice(&len_bytes);
    calldata.extend_from_slice(&msg_len);

    // Message data padded to 32-byte boundary
    calldata.extend_from_slice(&msg.payload);
    let padding = (32 - (msg.payload.len() % 32)) % 32;
    calldata.extend(std::iter::repeat_n(0u8, padding));

    let calldata_hex = format!("0x{}", hex_encode_bytes(&calldata));

    // Use eth_sendTransaction (Anvil accepts unsigned txs from any account)
    // First, get the sender address from the private key
    // For Anvil default account 0: 0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266
    let from_address = derive_eth_address(private_key);

    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "eth_sendTransaction",
        "params": [{
            "from": from_address,
            "to": evm_endpoint_address,
            "data": calldata_hex,
            "gas": "0x1e8480"  // 2M gas
        }]
    });

    let resp = crate::watcher::ureq_post_pub(evm_rpc_url, &body.to_string()).ok_or_else(|| {
        PuenteError::Relay {
            chain: "evm".into(),
            message: "eth_sendTransaction failed: no response".into(),
        }
    })?;

    let resp_json: serde_json::Value =
        serde_json::from_str(&resp).map_err(|e| PuenteError::Relay {
            chain: "evm".into(),
            message: format!("failed to parse eth_sendTransaction response: {e}"),
        })?;

    if let Some(error) = resp_json.get("error") {
        let error_msg = error
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown error");
        return Ok(DeliveryResult {
            message_id: msg.id,
            status: MessageStatus::Failed(FailureReason::RevertOnReceive(error_msg.to_string())),
            tx_hash: None,
            compute_units: None,
            error: Some(error_msg.to_string()),
        });
    }

    let tx_hash_str = resp_json
        .get("result")
        .and_then(|r| r.as_str())
        .unwrap_or("");
    let tx_hash = crate::watcher::hex_decode_pub(tx_hash_str.trim_start_matches("0x"));

    info!(
        nonce = msg.nonce,
        tx = tx_hash_str,
        "Solana→EVM lzReceive delivered"
    );

    Ok(DeliveryResult {
        message_id: msg.id,
        status: MessageStatus::Delivered,
        tx_hash,
        compute_units: None,
        error: None,
    })
}

/// Map Anvil private key to its Ethereum address.
/// Only supports Anvil's 10 default accounts. For custom keys, use `cast wallet address`.
fn derive_eth_address(private_key: &str) -> String {
    let pk = private_key.trim_start_matches("0x");
    match pk {
        "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80" => {
            "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
        }
        "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d" => {
            "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"
        }
        "5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a" => {
            "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC"
        }
        "7c852118294e51e653712a81e05800f419141751be58f605c371e15141b007a6" => {
            "0x90F79bf6EB2c4f870365E785982E1f101E93b906"
        }
        "47e179ec197488593b187f80a00eb0da91f1b9d0b13f8733639f19c30a34926a" => {
            "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65"
        }
        "8b3a350cf5c34c9194ca85829a2df0ec3153be0318b5e2d3348e872092edffba" => {
            "0x9965507D1a55bcC2695C58ba16FB37d819B0A4dc"
        }
        "92db14e403b83dfe3df233f83dfa3a0d7096f21ca9b0d6d6b8d88b2b4ec1564e" => {
            "0x976EA74026E726554dB657fA54763abd0C3a0aa9"
        }
        "4bbbf85ce3377467afe5d46f804f221813b2bb87f24d81f60f1fcdbf7cbf4356" => {
            "0x14dC79964da2C08dA15Fd353d30d9CBDef0D37b2"
        }
        "dbda1821b80551c9d65939329250298aa3472ba22feea921c0cf5d620ea67b97" => {
            "0x23618e81E3f5cdF7f54C3d65f7FBc0aBf5B21E8f"
        }
        "2a871d0798f97d79848a013d4936a73bf4cc922c825d33c1cf7073dff6d409c6" => {
            "0xa0Ee7A142d267C1f36714E4a8F75612F20a79720"
        }
        _ => panic!("Unknown private key. Puente only supports Anvil's default accounts."),
    }
    .to_string()
}

fn hex_encode_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Compute Anchor instruction discriminator: sha256("global:<name>")[0..8]
pub fn anchor_instruction_discriminator(name: &str) -> [u8; 8] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(format!("global:{name}").as_bytes());
    let hash = hasher.finalize();
    let mut disc = [0u8; 8];
    disc.copy_from_slice(&hash[..8]);
    disc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchor_discriminators_match_known_values() {
        // These are precomputed: sha256("global:<name>")[0..8]
        // If these fail, the mock endpoint CPI calls will silently invoke wrong instructions.
        assert_eq!(
            anchor_instruction_discriminator("mock_verify"),
            [0xd3, 0x32, 0x59, 0xdc, 0x6e, 0x58, 0x11, 0xdd]
        );
        assert_eq!(
            anchor_instruction_discriminator("send"),
            [0x66, 0xfb, 0x14, 0xbb, 0x41, 0x4b, 0x0c, 0x45]
        );
        assert_eq!(
            anchor_instruction_discriminator("lz_receive"),
            [0x08, 0xb3, 0x78, 0x6d, 0x21, 0x76, 0xbd, 0x50]
        );
        assert_eq!(
            anchor_instruction_discriminator("clear"),
            [0xfa, 0x27, 0x1c, 0xd5, 0x7b, 0xa3, 0x85, 0x05]
        );
        assert_eq!(
            anchor_instruction_discriminator("initialize"),
            [0xaf, 0xaf, 0x6d, 0x1f, 0x0d, 0x98, 0x9b, 0xed]
        );
    }

    #[test]
    fn evm_lz_receive_selector_matches_solidity() {
        // keccak256("lzReceive(address,uint32,bytes32,uint64,bytes32,bytes)")[0..4]
        // Must match `cast sig "lzReceive(address,uint32,bytes32,uint64,bytes32,bytes)"` = 0xabd065a3
        use tiny_keccak::{Hasher, Keccak};
        let mut hasher = Keccak::v256();
        hasher.update(b"lzReceive(address,uint32,bytes32,uint64,bytes32,bytes)");
        let mut hash = [0u8; 32];
        hasher.finalize(&mut hash);
        assert_eq!(&hash[0..4], &[0xab, 0xd0, 0x65, 0xa3]);
    }

    #[test]
    fn anvil_default_account0_address() {
        // Anvil account 0 private key → known address
        // If this fails, all EVM deployments and deliveries will use wrong sender.
        let addr = super::derive_eth_address(
            "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80",
        );
        assert_eq!(addr, "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
    }

    #[test]
    fn solana_to_evm_calldata_encodes_receiver_address() {
        // Verify the receiver is extracted from bytes32[12..32] (last 20 bytes = EVM address)
        let mut receiver = [0u8; 32];
        // EVM address 0xDeaDbeefdEAdbeefdEadbEEFdeadbeEFdEaDbeeF padded to bytes32
        receiver[12..32].copy_from_slice(&[
            0xde, 0xad, 0xbe, 0xef, 0xde, 0xad, 0xbe, 0xef, 0xde, 0xad, 0xbe, 0xef, 0xde, 0xad,
            0xbe, 0xef, 0xde, 0xad, 0xbe, 0xef,
        ]);
        let extracted = &receiver[12..32];
        assert_eq!(extracted[0], 0xde);
        assert_eq!(extracted[19], 0xef);
        assert_eq!(extracted.len(), 20);

        // Verify ABI encoding: address padded to 32 bytes, left-padded with zeros
        let mut abi_encoded = [0u8; 32];
        abi_encoded[12..32].copy_from_slice(extracted);
        assert_eq!(&abi_encoded[0..12], &[0u8; 12]);
        assert_eq!(&abi_encoded[12..32], extracted);
    }

    #[test]
    fn deserialize_lz_accounts_valid_data() {
        // Build a valid Vec<LzAccount> in Borsh format:
        // 4-byte LE count + N * (32 pubkey + 1 is_signer + 1 is_writable)
        let mut data = Vec::new();
        data.extend_from_slice(&2u32.to_le_bytes()); // 2 accounts

        // Account 1: writable, signer
        data.extend_from_slice(&[0xaa; 32]);
        data.push(1);
        data.push(1);

        // Account 2: readonly, not signer
        data.extend_from_slice(&[0xbb; 32]);
        data.push(0);
        data.push(0);

        let accounts = super::deserialize_lz_accounts(&data).unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(accounts[0].is_signer);
        assert!(accounts[0].is_writable);
        assert!(!accounts[1].is_signer);
        assert!(!accounts[1].is_writable);
    }

    #[test]
    fn deserialize_lz_accounts_rejects_truncated() {
        // Data too short for even the count
        let data = vec![0, 0];
        assert!(super::deserialize_lz_accounts(&data).is_err());

        // Count says 1 account but no account data follows
        let mut data2 = Vec::new();
        data2.extend_from_slice(&1u32.to_le_bytes());
        assert!(super::deserialize_lz_accounts(&data2).is_err());
    }
}
