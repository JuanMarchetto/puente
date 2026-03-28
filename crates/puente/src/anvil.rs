//! Anvil (EVM) lifecycle management.

use std::time::Instant;

use tracing::info;

use crate::config::EvmConfig;
use crate::error::{PuenteError, Result};
use crate::process::{ManagedProcess, check_port_available, wait_for_port};

pub struct Anvil {
    pub process: ManagedProcess,
    pub rpc_url: String,
    pub ws_url: String,
}

impl Anvil {
    /// Start Anvil as a child process.
    pub async fn start(config: &EvmConfig) -> Result<Self> {
        check_port_available(config.rpc_port)?;

        let port = config.rpc_port.to_string();
        let start = Instant::now();

        let process =
            ManagedProcess::spawn("anvil", "anvil", &["--port", &port, "--silent"], &[]).await?;

        match wait_for_port(config.rpc_port, 10).await {
            Ok(_) => {
                info!(
                    elapsed = ?start.elapsed(),
                    port = config.rpc_port,
                    "anvil ready"
                );
            }
            Err(_) => {
                return Err(PuenteError::AnvilStartup {
                    stderr: "RPC port not responsive after 10s".into(),
                    elapsed: start.elapsed(),
                });
            }
        }

        Ok(Self {
            process,
            rpc_url: format!("http://127.0.0.1:{}", config.rpc_port),
            ws_url: format!("ws://127.0.0.1:{}", config.rpc_port), // anvil uses same port
        })
    }

    pub async fn shutdown(&mut self) -> Result<()> {
        self.process.shutdown().await
    }
}
