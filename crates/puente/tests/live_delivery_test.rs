//! Live delivery pipeline test.
//!
//! This test requires running Surfpool (port 8899) and Anvil (port 8545)
//! with mock endpoint and EndpointV2Mock deployed.
//!
//! Run with: cargo test --test live_delivery_test -- --ignored
//!
//! The test is #[ignore] by default to avoid CI failures when chains aren't running.

use puente::deploy;
use puente::oft_codec;
use puente::watcher;

/// Test that the mock endpoint can be initialized.
#[test]
#[ignore]
fn mock_endpoint_initialize() {
    let rpc_url = "http://127.0.0.1:8899";
    let home = std::env::var("HOME").unwrap_or_default();
    let keypair_path = format!("{home}/.config/solana/id.json");
    let mock_endpoint_id = std::env::var("MOCK_ENDPOINT_ID")
        .unwrap_or_else(|_| "9SLgeXuCP8wegAgBrD7gGiw6Dxm2oazG4NBTfjGg9TpF".to_string());

    let result = deploy::call_initialize_mock(
        rpc_url,
        &keypair_path,
        &mock_endpoint_id,
        40168,     // solana eid
        40231,     // evm eid
        1_000_000, // quote fee
    );

    match result {
        Ok(_) => println!("PASS: mock endpoint initialized"),
        Err(e) => {
            let err_str = e.to_string();
            // "already initialized" is acceptable
            if err_str.contains("already") || err_str.contains("0x0") {
                println!("PASS: mock endpoint was already initialized");
            } else {
                panic!("FAIL: mock endpoint initialize failed: {e}");
            }
        }
    }
}

/// Test that the EVM EndpointV2Mock emits correctly formatted PacketSent events
/// that our watcher can parse.
#[test]
#[ignore]
fn evm_packet_sent_event_parseable() {
    let rpc_url = "http://127.0.0.1:8545";
    let endpoint = "0x5FbDB2315678afecb367f032d93F642f64180aa3";

    // Call send() on the endpoint
    let receiver_bytes32 = format!("0x{}", "bb".repeat(32));
    // Build OFT message: send_to(32) + amount_sd(8 BE)
    let send_to = [0xcc; 32];
    let amount_sd: u64 = 1_000_000;
    let payload = oft_codec::encode_oft_message(&send_to, amount_sd, None);
    let payload_hex = format!(
        "0x{}",
        payload
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );

    // Use cast to call send
    let output = std::process::Command::new("cast")
        .args([
            "send",
            endpoint,
            "send((uint32,bytes32,bytes,bytes,bool),address)",
            &format!("(40168,{receiver_bytes32},{payload_hex},0x,false)"),
            "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266",
            "--value",
            "0.001ether",
            "--rpc-url",
            rpc_url,
            "--private-key",
            "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80",
        ])
        .output()
        .expect("failed to run cast send");

    assert!(
        output.status.success(),
        "cast send failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Now fetch logs and verify our watcher can parse them
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "eth_getLogs",
        "params": [{
            "address": endpoint,
            "topics": ["0x1ab700d4ced0c005b164c0f789fd09fcbb0156d4c2041b8a3bfbcd961cd1567f"],
            "fromBlock": "0x0",
            "toBlock": "latest"
        }]
    });

    let resp =
        watcher::ureq_post_pub(rpc_url, &body.to_string()).expect("eth_getLogs request failed");
    let resp_json: serde_json::Value = serde_json::from_str(&resp).expect("invalid JSON");
    let logs = resp_json["result"].as_array().expect("no logs array");

    assert!(!logs.is_empty(), "no PacketSent events found");

    // Parse the last log's data
    let last_log = logs.last().unwrap();
    let data_hex = last_log["data"].as_str().unwrap().trim_start_matches("0x");
    let data = watcher::hex_decode_pub(data_hex).expect("hex decode failed");

    // ABI decode: encodedPayload offset at bytes 0..32
    assert!(data.len() >= 96, "event data too short");

    let payload_offset = u64::from_be_bytes(data[24..32].try_into().unwrap()) as usize;
    assert!(
        payload_offset + 32 <= data.len(),
        "payload offset out of bounds"
    );

    let payload_len = u64::from_be_bytes(
        data[payload_offset + 24..payload_offset + 32]
            .try_into()
            .unwrap(),
    ) as usize;
    let payload_start = payload_offset + 32;
    assert!(
        payload_start + payload_len <= data.len(),
        "payload data out of bounds"
    );

    let encoded_payload = &data[payload_start..payload_start + payload_len];

    // Parse LZ V2 packet
    assert!(
        encoded_payload.len() >= 112,
        "packet too short: {} bytes",
        encoded_payload.len()
    );

    let nonce = u64::from_be_bytes(encoded_payload[0..8].try_into().unwrap());
    let src_eid = u32::from_be_bytes(encoded_payload[8..12].try_into().unwrap());
    let dst_eid = u32::from_be_bytes(encoded_payload[44..48].try_into().unwrap());

    println!("PASS: PacketSent parsed — nonce={nonce}, src_eid={src_eid}, dst_eid={dst_eid}");
    // Nonce may be > 1 if other tests ran first (order-independent)
    assert!(nonce >= 1, "nonce should be >= 1");
    assert_eq!(src_eid, 40231, "src_eid should be 40231 (EVM)");
    assert_eq!(dst_eid, 40168, "dst_eid should be 40168 (Solana)");
}

/// Test that the EVM lzReceive function works (Solana→EVM direction).
#[test]
#[ignore]
fn evm_lz_receive_accepts_message() {
    let rpc_url = "http://127.0.0.1:8545";
    let endpoint = "0x5FbDB2315678afecb367f032d93F642f64180aa3";
    // Use Anvil account 3 as the "receiver" (unique per test to avoid nonce conflicts)
    let receiver = "0x90F79bf6EB2c4f870365E785982E1f101E93b906";

    // Call lzReceive on the endpoint
    let sender_hex = format!("0x{}", "aa".repeat(32));
    let guid_hex = format!("0x{}", "bb".repeat(32));
    let output = std::process::Command::new("cast")
        .args([
            "send",
            endpoint,
            "lzReceive(address,uint32,bytes32,uint64,bytes32,bytes)",
            receiver,
            "40168",        // src_eid (Solana)
            &sender_hex,    // sender
            "1",            // nonce
            &guid_hex,      // guid
            "0x0102030405", // message
            "--gas-limit",
            "500000",
            "--rpc-url",
            rpc_url,
            "--private-key",
            "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80",
        ])
        .output()
        .expect("failed to run cast send");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "lzReceive failed: stdout={stdout}, stderr={stderr}"
    );
    println!("PASS: lzReceive accepted the message");

    // Verify inbound nonce was incremented
    let nonce_output = std::process::Command::new("cast")
        .args([
            "call",
            endpoint,
            "getInboundNonce(address,uint32,bytes32)(uint64)",
            receiver,
            "40168",
            &sender_hex,
            "--rpc-url",
            rpc_url,
        ])
        .output()
        .expect("failed to run cast call");

    let nonce_str = String::from_utf8_lossy(&nonce_output.stdout)
        .trim()
        .to_string();
    println!("Inbound nonce after delivery: {nonce_str}");
    // Parse the nonce — cast may return "1" or "1 [1e0]"
    let nonce_val: u64 = nonce_str
        .split_whitespace()
        .next()
        .unwrap_or("0")
        .parse()
        .unwrap_or(0);
    assert_eq!(nonce_val, 1, "inbound nonce should be 1, got: {nonce_str}");
}

/// Test nonce replay rejection on EVM.
#[test]
#[ignore]
fn evm_lz_receive_rejects_replay() {
    let rpc_url = "http://127.0.0.1:8545";
    let endpoint = "0x5FbDB2315678afecb367f032d93F642f64180aa3";
    // Use Anvil account 4 (unique per test)
    let receiver = "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65";
    let sender_hex = format!("0x{}", "dd".repeat(32));
    let guid_hex = format!("0x{}", "ee".repeat(32));

    // First delivery: nonce=1 should succeed
    let output1 = std::process::Command::new("cast")
        .args([
            "send",
            endpoint,
            "lzReceive(address,uint32,bytes32,uint64,bytes32,bytes)",
            receiver,
            "40168",
            &sender_hex,
            "1",
            &guid_hex,
            "0xaabb",
            "--gas-limit",
            "500000",
            "--rpc-url",
            rpc_url,
            "--private-key",
            "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80",
        ])
        .output()
        .unwrap();
    assert!(
        output1.status.success(),
        "first delivery should succeed: {}",
        String::from_utf8_lossy(&output1.stderr)
    );

    // Replay: nonce=1 again should FAIL (tx reverts)
    let output2 = std::process::Command::new("cast")
        .args([
            "send",
            endpoint,
            "lzReceive(address,uint32,bytes32,uint64,bytes32,bytes)",
            receiver,
            "40168",
            &sender_hex,
            "1",
            &guid_hex,
            "0xaabb",
            "--gas-limit",
            "500000",
            "--rpc-url",
            rpc_url,
            "--private-key",
            "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80",
        ])
        .output()
        .unwrap();

    // With --gas-limit, cast send may exit 0 even on revert.
    // Check the tx receipt status instead.
    let stdout2 = String::from_utf8_lossy(&output2.stdout);
    let status_failed = stdout2.contains("status               0") || !output2.status.success();
    assert!(
        status_failed,
        "replay should be rejected (tx should revert), got: {stdout2}"
    );
    println!("PASS: nonce replay rejected (tx status 0)");
}
