//! Surfpool (Solana) lifecycle management.

use std::time::Instant;

use tracing::info;

use crate::config::SolanaConfig;
use crate::error::{PuenteError, Result};
use crate::process::{ManagedProcess, check_port_available, wait_for_port};

pub struct Surfpool {
    pub process: ManagedProcess,
    pub rpc_url: String,
    pub ws_url: String,
}

impl Surfpool {
    /// Start Surfpool in offline mode.
    pub async fn start(config: &SolanaConfig) -> Result<Self> {
        check_port_available(config.rpc_port)?;
        check_port_available(config.ws_port)?;

        let rpc_port = config.rpc_port.to_string();
        let ws_port = config.ws_port.to_string();

        let start = Instant::now();
        let process = ManagedProcess::spawn(
            "surfpool",
            "surfpool",
            &[
                "start",
                "--no-tui",
                "--no-studio",
                "--no-deploy",
                "--offline",
                "--port",
                &rpc_port,
                "--ws-port",
                &ws_port,
            ],
            &[],
        )
        .await?;

        // Wait for RPC to be responsive
        match wait_for_port(config.rpc_port, 15).await {
            Ok(_) => {
                info!(
                    elapsed = ?start.elapsed(),
                    port = config.rpc_port,
                    "surfpool ready"
                );
            }
            Err(_) => {
                return Err(PuenteError::SurfpoolStartup {
                    stderr: "RPC port not responsive after 15s".into(),
                    elapsed: start.elapsed(),
                });
            }
        }

        Ok(Self {
            process,
            rpc_url: format!("http://127.0.0.1:{}", config.rpc_port),
            ws_url: format!("ws://127.0.0.1:{}", config.ws_port),
        })
    }

    pub async fn shutdown(&mut self) -> Result<()> {
        self.process.shutdown().await
    }
}
