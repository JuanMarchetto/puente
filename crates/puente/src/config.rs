use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::error::{PuenteError, Result};

/// Configuration loaded from `puente.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct PuenteConfig {
    pub solana: SolanaConfig,
    pub evm: EvmConfig,
    pub relay: RelayConfig,
    pub mock: MockConfig,
    /// Wormhole NTT integration (optional — only loaded if section present).
    pub wormhole_ntt: Option<crate::wormhole::WormholeNttConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SolanaConfig {
    pub rpc_port: u16,
    pub ws_port: u16,
    /// Endpoint ID for Solana side.
    pub eid: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EvmConfig {
    pub rpc_port: u16,
    pub ws_port: u16,
    /// Endpoint ID for EVM side.
    pub eid: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RelayConfig {
    /// JSON-RPC WS API port.
    pub api_port: u16,
    pub mode: crate::types::RelayMode,
    /// Channel capacity for message passing (OOM safety net).
    pub channel_capacity: usize,
    pub ws_reconnect_interval_ms: u64,
    pub ws_reconnect_max_attempts: u32,
    pub broadcast_capacity: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MockConfig {
    /// Default quote fee in lamports.
    pub quote_fee_lamports: u64,
    /// LZ Endpoint commit hash this mock targets.
    pub endpoint_commit: String,
    /// Path to the mock endpoint .so binary.
    pub mock_so_path: Option<String>,
}

impl Default for SolanaConfig {
    fn default() -> Self {
        Self {
            rpc_port: 8899,
            ws_port: 8900,
            eid: 40168, // SOLANA_V2_TESTNET
        }
    }
}

impl Default for EvmConfig {
    fn default() -> Self {
        Self {
            rpc_port: 8545,
            ws_port: 8546,
            eid: 40231, // ARBSEP_V2_TESTNET
        }
    }
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            api_port: 9876,
            mode: crate::types::RelayMode::Auto,
            channel_capacity: 4096,
            ws_reconnect_interval_ms: 200,
            ws_reconnect_max_attempts: 5,
            broadcast_capacity: 256,
        }
    }
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            quote_fee_lamports: 1_000_000,
            endpoint_commit: "c09287a".into(),
            mock_so_path: None,
        }
    }
}

impl PuenteConfig {
    /// Load config from a TOML file, falling back to defaults for missing fields.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            tracing::info!("no puente.toml found, using defaults");
            return Ok(Self::default());
        }
        let content = std::fs::read_to_string(path).map_err(PuenteError::Io)?;
        let config: Self = toml::from_str(&content)?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        let config = PuenteConfig::default();
        assert_eq!(config.solana.rpc_port, 8899);
        assert_eq!(config.evm.rpc_port, 8545);
        assert_eq!(config.relay.api_port, 9876);
        assert_eq!(config.mock.quote_fee_lamports, 1_000_000);
    }

    #[test]
    fn partial_toml_uses_defaults() {
        let toml_str = r#"
[solana]
rpc_port = 9999

[mock]
quote_fee_lamports = 500000
"#;
        let config: PuenteConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.solana.rpc_port, 9999);
        assert_eq!(config.solana.ws_port, 8900); // default
        assert_eq!(config.evm.rpc_port, 8545); // default
        assert_eq!(config.mock.quote_fee_lamports, 500_000);
    }

    #[test]
    fn empty_toml_is_all_defaults() {
        let config: PuenteConfig = toml::from_str("").unwrap();
        assert_eq!(config.relay.channel_capacity, 4096);
    }
}
