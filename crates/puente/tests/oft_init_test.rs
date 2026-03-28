//! OFT initialization and mock endpoint integration tests.
//!
//! Tests the mock endpoint's instruction chain:
//! initialize → register_oapp → init_nonce → mock_verify → clear
//!
//! Requires: Surfpool (8899) with mock endpoint deployed.
//! Run: cargo test --test oft_init_test -- --ignored --nocapture --test-threads=1

use solana_client::rpc_client::RpcClient;
use solana_sdk::{
    commitment_config::CommitmentConfig,
    instruction::{AccountMeta, Instruction},
    pubkey::Pubkey,
    signature::Keypair,
    signer::Signer,
    system_program,
    transaction::Transaction,
};

// Override with: MOCK_ENDPOINT_ID=<your_id> cargo test --test oft_init_test
fn mock_endpoint_id() -> String {
    std::env::var("MOCK_ENDPOINT_ID")
        .unwrap_or_else(|_| "9SLgeXuCP8wegAgBrD7gGiw6Dxm2oazG4NBTfjGg9TpF".to_string())
}
const RPC_URL: &str = "http://127.0.0.1:8899";

fn get_payer() -> Keypair {
    let home = std::env::var("HOME").unwrap();
    let data = std::fs::read(format!("{home}/.config/solana/id.json")).unwrap();
    let bytes: Vec<u8> = serde_json::from_slice(&data).unwrap();
    Keypair::try_from(bytes.as_slice()).unwrap()
}

fn disc(name: &str) -> [u8; 8] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(format!("global:{name}").as_bytes());
    let hash = h.finalize();
    let mut d = [0u8; 8];
    d.copy_from_slice(&hash[..8]);
    d
}

fn send_tx(
    rpc: &RpcClient,
    payer: &Keypair,
    signers: &[&Keypair],
    ix: Instruction,
) -> Result<String, String> {
    let bh = rpc.get_latest_blockhash().map_err(|e| e.to_string())?;
    let tx = Transaction::new_signed_with_payer(&[ix], Some(&payer.pubkey()), signers, bh);
    rpc.send_and_confirm_transaction_with_spinner_and_commitment(&tx, CommitmentConfig::confirmed())
        .map(|s| s.to_string())
        .map_err(|e| e.to_string())
}

/// Full mock endpoint lifecycle: initialize → register_oapp → init_nonce → mock_verify
#[test]
#[ignore]
fn mock_endpoint_full_lifecycle() {
    let rpc = RpcClient::new(RPC_URL);
    let payer = get_payer();
    let ep_id = mock_endpoint_id();
    let ep: Pubkey = ep_id.parse().unwrap();

    // ── Step 1: Initialize ──
    println!("Step 1: Initialize mock endpoint...");
    let _ = puente::deploy::call_initialize_mock(
        RPC_URL,
        &format!("{}/.config/solana/id.json", std::env::var("HOME").unwrap()),
        &ep_id,
        40168,
        40231,
        1_000_000,
    );
    println!("  PASS: initialized (or already initialized)");

    // ── Step 2: Register OApp ──
    println!("Step 2: Register OApp...");
    let oapp = Keypair::new();
    let (oapp_registry, _) = Pubkey::find_program_address(&[b"OApp", oapp.pubkey().as_ref()], &ep);
    let (event_auth, _) = Pubkey::find_program_address(&[b"__event_authority"], &ep);

    let mut data = disc("register_oapp").to_vec();
    data.extend_from_slice(payer.pubkey().as_ref()); // delegate

    let ix = Instruction {
        program_id: ep,
        accounts: vec![
            AccountMeta::new(payer.pubkey(), true),
            AccountMeta::new_readonly(oapp.pubkey(), true),
            AccountMeta::new(oapp_registry, false),
            AccountMeta::new_readonly(system_program::ID, false),
            AccountMeta::new_readonly(event_auth, false),
            AccountMeta::new_readonly(ep, false),
        ],
        data,
    };

    let sig = send_tx(&rpc, &payer, &[&payer, &oapp], ix).unwrap();
    println!("  PASS: register_oapp — {sig}");

    // Verify OAppRegistry exists
    let reg = rpc.get_account(&oapp_registry).unwrap();
    assert!(reg.data.len() > 8);
    println!("  OAppRegistry: {} bytes", reg.data.len());

    // ── Step 3: Init Nonce ──
    println!("Step 3: Init nonce for pathway...");
    let remote_eid: u32 = 40231;
    let remote_oapp = [0xbb; 32];

    let (nonce_pda, _) = Pubkey::find_program_address(
        &[
            b"Nonce",
            oapp.pubkey().as_ref(),
            &remote_eid.to_be_bytes(),
            &remote_oapp,
        ],
        &ep,
    );
    let (pending_nonce_pda, _) = Pubkey::find_program_address(
        &[
            b"PendingNonce",
            oapp.pubkey().as_ref(),
            &remote_eid.to_be_bytes(),
            &remote_oapp,
        ],
        &ep,
    );

    let mut data = disc("init_nonce").to_vec();
    // InitNonceParams { local_oapp, remote_eid, remote_oapp }
    data.extend_from_slice(oapp.pubkey().as_ref());
    data.extend_from_slice(&remote_eid.to_le_bytes());
    data.extend_from_slice(&remote_oapp);

    let ix = Instruction {
        program_id: ep,
        accounts: vec![
            AccountMeta::new(payer.pubkey(), true),          // delegate
            AccountMeta::new_readonly(oapp_registry, false), // oapp_registry
            AccountMeta::new(nonce_pda, false),              // nonce (init)
            AccountMeta::new(pending_nonce_pda, false),      // pending_inbound_nonce (init)
            AccountMeta::new_readonly(system_program::ID, false),
        ],
        data,
    };

    let sig = send_tx(&rpc, &payer, &[&payer], ix).unwrap();
    println!("  PASS: init_nonce — {sig}");

    // ── Step 4: Mock Verify ──
    println!("Step 4: mock_verify (create PayloadHash)...");
    let nonce: u64 = 1;
    let guid = [0xcc; 32];
    let message = vec![0x01, 0x02, 0x03];

    let receiver = oapp.pubkey(); // The "receiver" in LZ terms is the OApp
    let (payload_hash_pda, _) = Pubkey::find_program_address(
        &[
            b"PayloadHash",
            receiver.as_ref(),
            &remote_eid.to_be_bytes(),
            &remote_oapp,
            &nonce.to_be_bytes(),
        ],
        &ep,
    );
    let (endpoint_pda, _) = Pubkey::find_program_address(&[b"Endpoint"], &ep);

    let mut data = disc("mock_verify").to_vec();
    data.extend_from_slice(&remote_eid.to_le_bytes()); // src_eid
    data.extend_from_slice(&remote_oapp); // sender
    data.extend_from_slice(receiver.as_ref()); // receiver
    data.extend_from_slice(&nonce.to_le_bytes()); // nonce
    data.extend_from_slice(&guid); // guid
    data.extend_from_slice(&(message.len() as u32).to_le_bytes());
    data.extend_from_slice(&message);

    let ix = Instruction {
        program_id: ep,
        accounts: vec![
            AccountMeta::new(payer.pubkey(), true),
            AccountMeta::new(nonce_pda, false),
            AccountMeta::new(payload_hash_pda, false),
            AccountMeta::new(endpoint_pda, false),
            AccountMeta::new_readonly(system_program::ID, false),
        ],
        data,
    };

    let sig = send_tx(&rpc, &payer, &[&payer], ix).unwrap();
    println!("  PASS: mock_verify — {sig}");

    // Verify PayloadHash PDA exists
    let ph = rpc.get_account(&payload_hash_pda).unwrap();
    assert!(ph.data.len() > 8, "PayloadHash PDA should have data");
    println!("  PayloadHash: {} bytes", ph.data.len());

    // Verify nonce was incremented
    let nonce_account = rpc.get_account(&nonce_pda).unwrap();
    // Nonce struct: 8 disc + 1 bump + 8 outbound_nonce + 8 inbound_nonce
    let inbound = u64::from_le_bytes(nonce_account.data[17..25].try_into().unwrap());
    assert_eq!(inbound, 1, "inbound nonce should be 1");
    println!("  PASS: inbound nonce = {inbound}");

    // ── Step 5: Verify mock_verify rejects replay ──
    println!("Step 5: Verify nonce replay rejection...");
    let replay_result = send_tx(&rpc, &payer, &[&payer], {
        let mut data = disc("mock_verify").to_vec();
        data.extend_from_slice(&remote_eid.to_le_bytes());
        data.extend_from_slice(&remote_oapp);
        data.extend_from_slice(receiver.as_ref());
        data.extend_from_slice(&nonce.to_le_bytes()); // same nonce=1
        data.extend_from_slice(&guid);
        data.extend_from_slice(&(message.len() as u32).to_le_bytes());
        data.extend_from_slice(&message);

        Instruction {
            program_id: ep,
            accounts: vec![
                AccountMeta::new(payer.pubkey(), true),
                AccountMeta::new(nonce_pda, false),
                AccountMeta::new(payload_hash_pda, false),
                AccountMeta::new(endpoint_pda, false),
                AccountMeta::new_readonly(system_program::ID, false),
            ],
            data,
        }
    });

    assert!(replay_result.is_err(), "replay with same nonce should fail");
    println!("  PASS: nonce replay rejected");

    println!("\nAll mock endpoint lifecycle tests PASSED.");
}
