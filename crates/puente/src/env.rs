//! PuenteEnv — the main runtime struct managing the full lifecycle.

use tracing::{error, info, warn};

use crate::anvil::Anvil;
use crate::config::PuenteConfig;
use crate::error::Result;
use crate::relay::Relay;
use crate::surfpool::Surfpool;
use crate::types::ConnectionInfo;
use crate::ws_api::WsApiServer;

/// The main environment struct. Owns all child processes and state.
pub struct PuenteEnv {
    pub config: PuenteConfig,
    pub surfpool: Surfpool,
    pub anvil: Anvil,
    pub relay: Relay,
    pub mock_endpoint_id: String,
    pub rogue_endpoint_id: Option<String>,
    pub connection_info: ConnectionInfo,
    _ws_handle: tokio::task::JoinHandle<()>,
}

impl PuenteEnv {
    /// Create a new environment: start chains, deploy mocks, start relay + WS API.
    pub async fn new(config: PuenteConfig) -> Result<Self> {
        info!("starting puente environment");

        let surfpool = match Surfpool::start(&config.solana).await {
            Ok(s) => s,
            Err(e) => {
                error!("failed to start surfpool: {}", e);
                return Err(e);
            }
        };

        let anvil = match Anvil::start(&config.evm).await {
            Ok(a) => a,
            Err(e) => {
                error!("failed to start anvil, cleaning up surfpool: {}", e);
                let mut sp = surfpool;
                sp.shutdown().await.ok();
                return Err(e);
            }
        };

        let mut relay = Relay::new(&config.relay);

        let mock_endpoint_id = if let Some(ref so_path) = config.mock.mock_so_path {
            let so_file = std::path::Path::new(so_path);

            if !so_file.exists() {
                info!("mock endpoint .so not found at {so_path}, attempting anchor build");
                if let Err(e) = crate::deploy::build_anchor_program() {
                    warn!("anchor build failed: {e} — mock endpoint must be built manually");
                }
            }

            let home = std::env::var("HOME").unwrap_or_default();
            let keypair_path = format!("{home}/.config/solana/id.json");

            crate::deploy::airdrop_sol(&surfpool.rpc_url, &keypair_path, 100).ok();

            match crate::deploy::deploy_solana_program(
                so_file,
                std::path::Path::new(&format!("{so_path}.keypair.json")),
                &surfpool.rpc_url,
                &keypair_path,
            ) {
                Ok(id) => {
                    info!(program_id = %id, "mock endpoint deployed");
                    id
                }
                Err(e) => {
                    warn!(
                        "mock endpoint deploy failed (will need manual deploy): {}",
                        e
                    );
                    "not-deployed".to_string()
                }
            }
        } else {
            info!("no mock_so_path configured — mock endpoint must be deployed manually");
            "not-deployed".to_string()
        };

        // Anvil's default account 0 private key
        let anvil_private_key =
            "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
        let evm_mock_address = match crate::deploy::deploy_evm_contract(
            "EndpointV2Mock",
            &anvil.rpc_url,
            anvil_private_key,
            &[&config.evm.eid.to_string()],
        ) {
            Ok(addr) => {
                info!(address = %addr, "EVM EndpointV2Mock deployed");
                addr
            }
            Err(e) => {
                // Not fatal — EVM mock may not be available (needs forge)
                warn!("EVM mock deploy failed (Solana-only mode): {}", e);
                "not-deployed".to_string()
            }
        };

        if mock_endpoint_id != "not-deployed" {
            let home = std::env::var("HOME").unwrap_or_default();
            let keypair_path = format!("{home}/.config/solana/id.json");

            match crate::deploy::call_initialize_mock(
                &surfpool.rpc_url,
                &keypair_path,
                &mock_endpoint_id,
                config.solana.eid,
                config.evm.eid,
                config.mock.quote_fee_lamports,
            ) {
                Ok(_) => info!("mock endpoint initialized"),
                Err(e) => warn!(
                    "mock endpoint initialize failed (may already be initialized): {}",
                    e
                ),
            }
        }

        // ── Deploy CCTP mock (optional) ──
        let cctp_evm_address = if let Some(ref cctp_config) = config.cctp {
            // Derive attester address from the test key for the mock contract
            let attester_addr = derive_cctp_attester_address(cctp_config);
            match crate::deploy::deploy_evm_contract(
                "src/MessageTransmitterMock.sol:MessageTransmitterMock",
                &anvil.rpc_url,
                anvil_private_key,
                &[&cctp_config.evm_domain.to_string(), &attester_addr],
            ) {
                Ok(addr) => {
                    info!(address = %addr, "EVM MessageTransmitterMock deployed");
                    Some(addr)
                }
                Err(e) => {
                    warn!("CCTP EVM mock deploy failed: {}", e);
                    None
                }
            }
        } else {
            None
        };

        // Build delivery context (needed by both relay and WS API)
        let home = std::env::var("HOME").unwrap_or_default();
        let delivery_ctx = crate::relay::DeliveryContext {
            solana_rpc_url: surfpool.rpc_url.clone(),
            evm_rpc_url: anvil.rpc_url.clone(),
            payer_keypair_path: format!("{home}/.config/solana/id.json"),
            evm_private_key: anvil_private_key.to_string(),
            mock_endpoint_id: mock_endpoint_id.clone(),
            evm_endpoint_address: evm_mock_address.clone(),
            solana_eid: config.solana.eid,
            evm_eid: config.evm.eid,
            cctp_config: config.cctp.clone(),
            cctp_evm_transmitter_address: cctp_evm_address.clone(),
        };
        relay.set_delivery_context(delivery_ctx.clone());

        // Start WS API server (after delivery context is built)
        let ws_server = WsApiServer::new(
            config.relay.api_port,
            relay.state.clone(),
            relay.event_tx.clone(),
        )
        .with_chain_context(crate::ws_api::ChainContext {
            anvil_rpc_url: anvil.rpc_url.clone(),
            surfpool_rpc_url: surfpool.rpc_url.clone(),
        })
        .with_delivery_context(delivery_ctx);

        let ws_handle = match ws_server.start().await {
            Ok(h) => h,
            Err(e) => {
                error!("failed to start WS API: {}", e);
                let mut sp = surfpool;
                sp.shutdown().await.ok();
                let mut av = anvil;
                av.shutdown().await.ok();
                return Err(e);
            }
        };

        // Start delivery loop (must be after setting delivery context)
        relay.run_delivery_loop().await;

        if mock_endpoint_id != "not-deployed" {
            let _solana_watcher = crate::watcher::start_solana_watcher(
                surfpool.rpc_url.clone(),
                mock_endpoint_id.clone(),
                relay.message_tx.clone(),
                relay.state.clone(),
            );
            info!("solana watcher started");
        }

        if evm_mock_address != "not-deployed" {
            let _evm_watcher = crate::watcher::start_evm_watcher(
                anvil.rpc_url.clone(),
                evm_mock_address.clone(),
                relay.message_tx.clone(),
                relay.state.clone(),
            );
            info!("evm watcher started");
        }

        // ── Start CCTP watchers (optional) ──
        if let Some(ref cctp_addr) = cctp_evm_address {
            if let Some(ref cctp_config) = config.cctp {
                let _cctp_evm_watcher = crate::cctp_watcher::start_evm_cctp_watcher(
                    anvil.rpc_url.clone(),
                    cctp_addr.clone(),
                    cctp_config.clone(),
                    relay.message_tx.clone(),
                );
                info!("CCTP EVM watcher started");
            }
        }

        let connection_info = ConnectionInfo {
            surfpool_rpc: surfpool.rpc_url.clone(),
            surfpool_ws: surfpool.ws_url.clone(),
            anvil_rpc: anvil.rpc_url.clone(),
            anvil_ws: anvil.ws_url.clone(),
            ws_api: format!("ws://127.0.0.1:{}", config.relay.api_port),
            mock_endpoint: mock_endpoint_id.clone(),
            rogue_endpoint: None,
            solana_eid: config.solana.eid,
            evm_eid: config.evm.eid,
            puente_version: env!("CARGO_PKG_VERSION").to_string(),
            started_at: chrono_now(),
        };

        let json = serde_json::to_string_pretty(&connection_info)?;
        std::fs::write(".puente.json", &json).ok();
        info!("wrote .puente.json");

        Ok(Self {
            config,
            surfpool,
            anvil,
            relay,
            mock_endpoint_id,
            rogue_endpoint_id: None,
            connection_info,
            _ws_handle: ws_handle,
        })
    }

    /// Shutdown all processes.
    pub async fn shutdown(&mut self) -> Result<()> {
        info!("shutting down puente environment");
        self._ws_handle.abort();
        self.anvil.shutdown().await.ok();
        self.surfpool.shutdown().await.ok();
        std::fs::remove_file(".puente.json").ok();
        Ok(())
    }
}

/// Derive the Ethereum address from the CCTP attester private key.
fn derive_cctp_attester_address(config: &crate::cctp::CctpConfig) -> String {
    let key_hex = config
        .attester_key
        .as_deref()
        .unwrap_or("cfb12303a19cde580bb4dd771639b0d26bc68353645571a8cff516ab2ee113a0");

    // Derive address from secp256k1 public key
    if let Ok(key_bytes) = hex::decode(key_hex) {
        if let Ok(signing_key) = k256::ecdsa::SigningKey::from_bytes(key_bytes.as_slice().into()) {
            let verifying_key = signing_key.verifying_key();
            let public_key = verifying_key.to_encoded_point(false);
            // Ethereum address = last 20 bytes of keccak256(uncompressed_pubkey[1..])
            use tiny_keccak::{Hasher, Keccak};
            let mut hasher = Keccak::v256();
            hasher.update(&public_key.as_bytes()[1..]); // skip 0x04 prefix
            let mut hash = [0u8; 32];
            hasher.finalize(&mut hash);
            return format!("0x{}", hex::encode(&hash[12..32]));
        }
    }
    // Fallback: zero address (mock will accept any signer)
    "0x0000000000000000000000000000000000000000".to_string()
}

fn chrono_now() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}s-since-epoch", dur.as_secs())
}
