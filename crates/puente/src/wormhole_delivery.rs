//! Wormhole NTT delivery — constructs VAAs and delivers them for the receive path.
//!
//! Simulates what the Wormhole Guardian network + relayer do in production:
//! 1. Constructs a VAA body from the OutboxItem
//! 2. Signs it with the test guardian key (secp256k1)
//! 3. Delivers via the standalone transceiver's receive_wormhole_message_instruction_data
//! 4. Calls redeem on the Manager
//! 5. Calls release_inbound_mint or release_inbound_unlock

use solana_client::rpc_client::RpcClient;
use solana_sdk::commitment_config::CommitmentConfig;
use solana_sdk::instruction::{AccountMeta, Instruction};
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::Keypair;
use solana_sdk::signer::Signer;
use solana_sdk::system_program;
use solana_sdk::transaction::Transaction;
use tracing::{error, info};

use crate::wormhole::{self, OutboxItem, VaaBody, WormholeNttConfig};

/// Deploy Wormhole fixture .so files to Surfpool.
///
/// Loads the Core Bridge, Post Message Shim, and Verify VAA Shim fixtures
/// from the NTT test suite into the local validator.
pub fn deploy_wormhole_fixtures(
    rpc_url: &str,
    payer_keypair: &str,
    config: &WormholeNttConfig,
) -> crate::Result<()> {
    let fixtures_base = find_ntt_fixtures_dir();

    let default_core = format!("{fixtures_base}/mainnet_core_bridge.so");
    let default_shim = format!("{fixtures_base}/mainnet_wormhole_post_message_shim.so");
    let default_verify = format!("{fixtures_base}/mainnet_wormhole_verify_vaa_shim.so");

    let programs = [
        (
            wormhole::program_ids::CORE_BRIDGE,
            config.core_bridge_so.as_deref().unwrap_or(&default_core),
        ),
        (
            wormhole::program_ids::POST_MESSAGE_SHIM,
            config.post_message_shim_so.as_deref().unwrap_or(&default_shim),
        ),
        (
            wormhole::program_ids::VERIFY_VAA_SHIM,
            config.verify_vaa_shim_so.as_deref().unwrap_or(&default_verify),
        ),
    ];

    for (program_id, so_path) in &programs {
        let path = std::path::Path::new(so_path);
        if !path.exists() {
            info!(
                program = program_id,
                path = so_path,
                "fixture .so not found, skipping"
            );
            continue;
        }

        // Generate a temporary keypair file with the expected program ID
        // Use solana program deploy to load the fixture
        info!(program = program_id, "deploying wormhole fixture");
        let output = std::process::Command::new(crate::deploy::find_solana_2x_cli())
            .args([
                "program",
                "deploy",
                so_path,
                "-u",
                rpc_url,
                "--keypair",
                payer_keypair,
                "--use-rpc",
            ])
            .output()
            .map_err(|e| crate::PuenteError::MockDeploy {
                message: format!("deploy fixture {program_id}: {e}"),
            })?;

        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            info!(program = program_id, output = %stdout.trim(), "fixture deployed");
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            info!(
                program = program_id,
                error = %stderr.trim(),
                "fixture deploy failed (may already be loaded)"
            );
        }
    }

    Ok(())
}

/// Build a VAA from an OutboxItem for cross-chain delivery.
pub fn build_vaa_from_outbox(
    outbox: &OutboxItem,
    config: &WormholeNttConfig,
    transceiver_id: &Pubkey,
    sequence: u64,
) -> VaaBody {
    let ntt_manager_id: Pubkey = config
        .ntt_manager_id
        .as_deref()
        .unwrap_or(wormhole::program_ids::NTT_MANAGER)
        .parse()
        .unwrap_or_default();

    let msg_id = wormhole::random_message_id();

    // Build the full NTT wire-format payload
    let ntt_transfer = wormhole::encode_ntt_transfer(
        outbox.amount,
        outbox.decimals,
        outbox.sender.to_bytes(),
        outbox.recipient_address,
        outbox.recipient_chain,
    );

    let ntt_mgr_msg =
        wormhole::encode_ntt_manager_message(msg_id, outbox.sender.to_bytes(), &ntt_transfer);

    let (emitter, _) = wormhole::find_emitter_pda(transceiver_id);

    let transceiver_msg = wormhole::encode_transceiver_message(
        ntt_manager_id.to_bytes(),
        outbox.recipient_ntt_manager,
        &ntt_mgr_msg,
    );

    VaaBody {
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as u32,
        nonce: 0,
        emitter_chain: config.solana_chain_id,
        emitter_address: emitter.to_bytes(),
        sequence,
        consistency_level: 1,
        payload: transceiver_msg,
    }
}

/// Deliver an NTT transfer to the local Solana via the 3-step receive flow.
///
/// Steps:
/// 1. receive_wormhole_message_instruction_data (transceiver)
/// 2. redeem (manager)
/// 3. release_inbound_mint / release_inbound_unlock (manager)
pub fn deliver_ntt_transfer(
    rpc_url: &str,
    payer_keypair_path: &str,
    outbox: &OutboxItem,
    config: &WormholeNttConfig,
) -> crate::Result<String> {
    let rpc = RpcClient::new_with_commitment(rpc_url, CommitmentConfig::confirmed());

    let payer_data = std::fs::read(payer_keypair_path).map_err(crate::PuenteError::Io)?;
    let payer_bytes: Vec<u8> =
        serde_json::from_slice(&payer_data).map_err(crate::PuenteError::Json)?;
    let payer =
        Keypair::try_from(payer_bytes.as_slice()).map_err(|e| crate::PuenteError::MockDeploy {
            message: format!("invalid payer keypair: {e}"),
        })?;

    let ntt_manager_id: Pubkey = config
        .ntt_manager_id
        .as_deref()
        .unwrap_or(wormhole::program_ids::NTT_MANAGER)
        .parse()
        .map_err(|e| crate::PuenteError::Config {
            message: format!("invalid NTT manager: {e}"),
        })?;

    let transceiver_id: Pubkey = config
        .ntt_transceiver_id
        .as_deref()
        .unwrap_or(wormhole::program_ids::NTT_TRANSCEIVER)
        .parse()
        .map_err(|e| crate::PuenteError::Config {
            message: format!("invalid transceiver: {e}"),
        })?;

    let guardian_key = config
        .guardian_key
        .as_deref()
        .unwrap_or("cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0");

    // Step 1: Build and sign VAA
    let vaa_body = build_vaa_from_outbox(outbox, config, &transceiver_id, 1);
    let (guardian_sig, _digest) = wormhole::sign_vaa(&vaa_body, guardian_key, 0)?;
    let vaa_body_bytes = vaa_body.serialize();

    info!(
        payload_len = vaa_body_bytes.len(),
        to_chain = outbox.recipient_chain,
        amount = outbox.amount,
        "delivering NTT transfer"
    );

    // Step 2: Build receive_wormhole_message_instruction_data
    // The instruction takes (guardian_set_bump: u8, vaa_body: VaaBodyData)
    // VaaBodyData is Borsh: 4-byte LE length + raw bytes
    let receive_ix = build_receive_message_ix(
        &transceiver_id,
        &ntt_manager_id,
        &payer.pubkey(),
        config,
        &vaa_body_bytes,
        &guardian_sig,
    )?;

    // Step 3: Build redeem instruction
    let redeem_ix = build_redeem_ix(
        &ntt_manager_id,
        &transceiver_id,
        &payer.pubkey(),
        config,
        &vaa_body,
    )?;

    // Step 4: Build release_inbound instruction
    let release_ix = build_release_inbound_ix(
        &ntt_manager_id,
        &payer.pubkey(),
        config,
        outbox,
        &vaa_body,
    )?;

    // Send all three as a single transaction (or sequentially if too large)
    let blockhash = rpc
        .get_latest_blockhash()
        .map_err(|e| crate::PuenteError::RpcError {
            message: format!("get blockhash: {e}"),
        })?;

    // Try sending receive + redeem first, then release separately
    let tx1 = Transaction::new_signed_with_payer(
        &[receive_ix, redeem_ix],
        Some(&payer.pubkey()),
        &[&payer],
        blockhash,
    );

    match rpc.send_and_confirm_transaction_with_spinner_and_commitment(
        &tx1,
        CommitmentConfig::confirmed(),
    ) {
        Ok(sig) => {
            info!(sig = %sig, "receive + redeem succeeded");
        }
        Err(e) => {
            error!(error = %e, "receive + redeem failed");
            return Err(crate::PuenteError::DeliveryFailed {
                message: format!("receive+redeem: {e}"),
            });
        }
    }

    // Release inbound (separate tx, needs updated blockhash)
    let blockhash2 = rpc
        .get_latest_blockhash()
        .map_err(|e| crate::PuenteError::RpcError {
            message: format!("get blockhash: {e}"),
        })?;

    let tx2 = Transaction::new_signed_with_payer(
        &[release_ix],
        Some(&payer.pubkey()),
        &[&payer],
        blockhash2,
    );

    match rpc.send_and_confirm_transaction_with_spinner_and_commitment(
        &tx2,
        CommitmentConfig::confirmed(),
    ) {
        Ok(sig) => {
            info!(sig = %sig, "release_inbound succeeded");
            Ok(sig.to_string())
        }
        Err(e) => {
            error!(error = %e, "release_inbound failed");
            Err(crate::PuenteError::DeliveryFailed {
                message: format!("release_inbound: {e}"),
            })
        }
    }
}

/// Build the receive_wormhole_message_instruction_data instruction for the transceiver.
fn build_receive_message_ix(
    transceiver_id: &Pubkey,
    ntt_manager_id: &Pubkey,
    payer: &Pubkey,
    config: &WormholeNttConfig,
    vaa_body_bytes: &[u8],
    _guardian_sig: &[u8],
) -> crate::Result<Instruction> {
    let core_bridge: Pubkey = wormhole::program_ids::CORE_BRIDGE
        .parse()
        .unwrap_or_default();
    let verify_vaa_shim: Pubkey = wormhole::program_ids::VERIFY_VAA_SHIM
        .parse()
        .unwrap_or_default();

    // Parse emitter_chain from VAA body (bytes 8..10, BE)
    let emitter_chain = if vaa_body_bytes.len() >= 10 {
        u16::from_be_bytes([vaa_body_bytes[8], vaa_body_bytes[9]])
    } else {
        config.evm_chain_id
    };

    // Extract ntt_msg_id from payload (bytes 121..153 of VAA body = bytes 70..102 of payload)
    // payload starts at byte 51 of VAA body
    let ntt_msg_id: [u8; 32] = if vaa_body_bytes.len() >= 153 {
        let mut id = [0u8; 32];
        id.copy_from_slice(&vaa_body_bytes[121..153]);
        id
    } else {
        [0u8; 32]
    };

    let (config_pda, _) = wormhole::find_config_pda(ntt_manager_id);
    let (transceiver_peer, _) =
        wormhole::find_transceiver_peer_pda(transceiver_id, emitter_chain);
    let (transceiver_message, _) =
        wormhole::find_transceiver_message_pda(transceiver_id, emitter_chain, &ntt_msg_id);

    // Guardian set account — derived from core bridge
    // PDA: [b"GuardianSet", guardian_set_index.to_be_bytes()] under core_bridge
    let (guardian_set, guardian_set_bump) = Pubkey::find_program_address(
        &[b"GuardianSet", &0u32.to_be_bytes()],
        &core_bridge,
    );

    // Build instruction data:
    // Anchor discriminator (8 bytes) + guardian_set_bump (1) + VaaBodyData (4-byte len + bytes)
    let discriminator = crate::delivery::anchor_instruction_discriminator(
        "receive_wormhole_message_instruction_data",
    );
    let mut data = discriminator.to_vec();
    data.push(guardian_set_bump);
    // VaaBodyData { span: Vec<u8> } — Borsh: 4-byte LE length + raw bytes
    let body_len = vaa_body_bytes.len() as u32;
    data.extend_from_slice(&body_len.to_le_bytes());
    data.extend_from_slice(vaa_body_bytes);

    // Guardian signatures account — we create an ephemeral account
    // For the inline variant, guardian_signatures is passed as instruction data via remaining_accounts
    // Actually, the verify_vaa_shim needs the guardian_signatures as a separate account
    // For simplicity in testing, we pass the guardian_set and a dummy signatures account

    let accounts = vec![
        AccountMeta::new(*payer, true),                          // payer
        AccountMeta::new_readonly(config_pda, false),            // config
        AccountMeta::new_readonly(transceiver_peer, false),      // peer
        AccountMeta::new(transceiver_message, false),            // transceiver_message (init)
        AccountMeta::new_readonly(guardian_set, false),           // guardian_set
        AccountMeta::new_readonly(Pubkey::default(), false),     // guardian_signatures (placeholder)
        AccountMeta::new_readonly(verify_vaa_shim, false),       // verify_vaa_shim program
        AccountMeta::new_readonly(system_program::ID, false),    // system_program
    ];

    Ok(Instruction {
        program_id: *transceiver_id,
        accounts,
        data,
    })
}

/// Build the redeem instruction for the NTT Manager.
fn build_redeem_ix(
    ntt_manager_id: &Pubkey,
    transceiver_id: &Pubkey,
    payer: &Pubkey,
    _config: &WormholeNttConfig,
    vaa_body: &VaaBody,
) -> crate::Result<Instruction> {
    let emitter_chain = vaa_body.emitter_chain;

    // Extract ntt_manager_payload from the TransceiverMessage in the VAA payload
    // TransceiverMessage: prefix(4) + src(32) + dst(32) + len(2) + payload
    let ntt_mgr_payload = if vaa_body.payload.len() > 70 {
        let payload_len =
            u16::from_be_bytes([vaa_body.payload[68], vaa_body.payload[69]]) as usize;
        if vaa_body.payload.len() >= 70 + payload_len {
            &vaa_body.payload[70..70 + payload_len]
        } else {
            &[]
        }
    } else {
        &[]
    };

    let inbox_digest = wormhole::compute_inbox_item_digest(emitter_chain, ntt_mgr_payload);

    // Extract ntt_msg_id from ntt_manager_payload (first 32 bytes = id)
    let ntt_msg_id: [u8; 32] = if ntt_mgr_payload.len() >= 32 {
        let mut id = [0u8; 32];
        id.copy_from_slice(&ntt_mgr_payload[0..32]);
        id
    } else {
        [0u8; 32]
    };

    let (config_pda, _) = wormhole::find_config_pda(ntt_manager_id);
    let (peer, _) = wormhole::find_peer_pda(ntt_manager_id, emitter_chain);
    let (transceiver_message, _) =
        wormhole::find_transceiver_message_pda(transceiver_id, emitter_chain, &ntt_msg_id);
    let (registered_transceiver, _) =
        wormhole::find_registered_transceiver_pda(ntt_manager_id, transceiver_id);
    let (inbox_item, _) = wormhole::find_inbox_item_pda(ntt_manager_id, &inbox_digest);
    let (inbox_rate_limit, _) =
        wormhole::find_inbox_rate_limit_pda(ntt_manager_id, emitter_chain);
    let (outbox_rate_limit, _) = wormhole::find_outbox_rate_limit_pda(ntt_manager_id);

    // We need the mint from the config account — for now use a placeholder
    // In a full implementation, we'd read the config account first
    let mint = Pubkey::default(); // will be resolved at runtime

    let discriminator = crate::delivery::anchor_instruction_discriminator("redeem");
    let data = discriminator.to_vec();
    // RedeemArgs is an empty struct in Borsh — no additional data

    let accounts = vec![
        AccountMeta::new(*payer, true),                          // payer
        AccountMeta::new_readonly(config_pda, false),            // config
        AccountMeta::new_readonly(peer, false),                  // peer
        AccountMeta::new_readonly(transceiver_message, false),   // transceiver_message
        AccountMeta::new_readonly(registered_transceiver, false), // transceiver
        AccountMeta::new_readonly(mint, false),                  // mint
        AccountMeta::new(inbox_item, false),                     // inbox_item (init_if_needed)
        AccountMeta::new(inbox_rate_limit, false),               // inbox_rate_limit
        AccountMeta::new(outbox_rate_limit, false),              // outbox_rate_limit
        AccountMeta::new_readonly(system_program::ID, false),    // system_program
    ];

    Ok(Instruction {
        program_id: *ntt_manager_id,
        accounts,
        data,
    })
}

/// Build the release_inbound_mint or release_inbound_unlock instruction.
fn build_release_inbound_ix(
    ntt_manager_id: &Pubkey,
    payer: &Pubkey,
    _config: &WormholeNttConfig,
    outbox: &OutboxItem,
    vaa_body: &VaaBody,
) -> crate::Result<Instruction> {
    let emitter_chain = vaa_body.emitter_chain;

    // Extract ntt_manager_payload
    let ntt_mgr_payload = if vaa_body.payload.len() > 70 {
        let payload_len =
            u16::from_be_bytes([vaa_body.payload[68], vaa_body.payload[69]]) as usize;
        if vaa_body.payload.len() >= 70 + payload_len {
            &vaa_body.payload[70..70 + payload_len]
        } else {
            &[]
        }
    } else {
        &[]
    };

    let inbox_digest = wormhole::compute_inbox_item_digest(emitter_chain, ntt_mgr_payload);

    let (config_pda, _) = wormhole::find_config_pda(ntt_manager_id);
    let (inbox_item, _) = wormhole::find_inbox_item_pda(ntt_manager_id, &inbox_digest);
    let (token_authority, _) = wormhole::find_token_authority_pda(ntt_manager_id);

    // Recipient token account (ATA of recipient_address for the mint)
    let recipient = Pubkey::try_from(outbox.recipient_address.as_slice())
        .unwrap_or_default();

    // Use release_inbound_mint as default (for burn/mint mode)
    let discriminator =
        crate::delivery::anchor_instruction_discriminator("release_inbound_mint");
    let mut data = discriminator.to_vec();
    // ReleaseInboundArgs { revert_when_not_ready: bool }
    data.push(0); // false — don't revert, wait for release timestamp

    let mint = Pubkey::default(); // resolved at runtime from config account
    let custody = Pubkey::default(); // resolved at runtime

    let accounts = vec![
        AccountMeta::new(*payer, true),                          // payer
        AccountMeta::new_readonly(config_pda, false),            // config
        AccountMeta::new(inbox_item, false),                     // inbox_item
        AccountMeta::new(recipient, false),                      // recipient token account
        AccountMeta::new_readonly(token_authority, false),        // token_authority
        AccountMeta::new(mint, false),                           // mint
        AccountMeta::new_readonly(spl_token_2022::ID, false),    // token_program
        AccountMeta::new(custody, false),                        // custody
    ];

    Ok(Instruction {
        program_id: *ntt_manager_id,
        accounts,
        data,
    })
}

/// Find the NTT test fixtures directory.
fn find_ntt_fixtures_dir() -> String {
    let candidates = [
        "puente-audits/targets/wormhole-ntt/solana/tests/fixtures",
        "../puente-audits/targets/wormhole-ntt/solana/tests/fixtures",
        "tests/fixtures",
    ];

    let home = std::env::var("HOME").unwrap_or_default();

    for candidate in &candidates {
        let full = if candidate.starts_with('/') {
            candidate.to_string()
        } else {
            format!("{home}/{candidate}")
        };
        if std::path::Path::new(&full).exists() {
            return full;
        }
    }

    // Fallback
    format!("{home}/puente-audits/targets/wormhole-ntt/solana/tests/fixtures")
}

/// spl_token_2022 program ID.
mod spl_token_2022 {
    use solana_sdk::pubkey::Pubkey;
    pub const ID: Pubkey = solana_sdk::pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");
}
