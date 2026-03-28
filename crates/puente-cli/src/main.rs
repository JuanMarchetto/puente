use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "puente",
    version,
    about = "Local cross-chain testing for LayerZero V2 bridges involving Solana"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start Surfpool + Anvil, deploy mock endpoint, run relay
    Up {
        /// Path to puente.toml config file
        #[arg(short, long, default_value = "puente.toml")]
        config: String,

        /// Start relay in manual mode (hold messages until explicitly delivered)
        #[arg(long)]
        manual: bool,
    },

    /// Run tests with automatic environment lifecycle
    Test {
        /// Accept fidelity limits (DVN verification NOT tested)
        #[arg(long)]
        accept_fidelity_limits: bool,

        /// Test command and args (after --)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        cmd: Vec<String>,
    },

    /// Check prerequisites (surfpool, anvil, anchor)
    Doctor,

    /// Relay control subcommands
    Relay {
        #[command(subcommand)]
        action: RelayAction,
    },

    /// Print the fidelity table (mock vs real endpoint differences)
    Fidelity,
}

#[derive(Subcommand)]
enum RelayAction {
    /// Show relay status
    Status,
    /// Deliver next pending message
    DeliverNext,
    /// Deliver all pending messages
    DeliverAll,
    /// List pending messages
    Pending,
    /// Set a failure trap
    When {
        /// Target: chain name, message ID, or '*' for all
        target: String,
        /// Action: drop, pause, resume, fail-<reason>, rogue, forged-origin, fail-compose
        #[arg(long = "then-fail")]
        then_fail: Option<String>,
        #[arg(long = "then-drop")]
        then_drop: bool,
        #[arg(long = "then-pause")]
        then_pause: bool,
    },
    /// Clear all failure traps
    ClearTraps,
}

#[tokio::main]
async fn main() -> Result<()> {
    puente::init_tracing();
    let cli = Cli::parse();

    match cli.command {
        Commands::Up { config, manual } => {
            let config_path = std::path::Path::new(&config);
            let mut puente_config = puente::PuenteConfig::load(config_path)?;
            if manual {
                puente_config.relay.mode = puente::RelayMode::Manual;
            }

            eprintln!("[puente] Starting environment...");
            let mut env = puente::PuenteEnv::new(puente_config).await?;

            eprintln!(
                "[puente] ⚠ SECURITY NOTICE: This is a local mock. DVN verification and trust boundaries are NOT tested."
            );
            eprintln!("[puente] Surfpool: {}", env.connection_info.surfpool_rpc);
            eprintln!("[puente] Anvil:    {}", env.connection_info.anvil_rpc);
            eprintln!("[puente] WS API:   {}", env.connection_info.ws_api);
            // PUENTE_READY on stdout — the SDK listens on stdout for this signal
            println!("PUENTE_READY");

            // Wait for Ctrl+C
            tokio::signal::ctrl_c().await?;
            eprintln!("\n[puente] Shutting down...");
            env.shutdown().await?;
        }
        Commands::Test {
            accept_fidelity_limits,
            cmd,
        } => {
            if !accept_fidelity_limits {
                eprintln!(
                    "[puente] Error: You must pass --accept-fidelity-limits to acknowledge that"
                );
                eprintln!(
                    "         DVN verification and trust boundaries are NOT tested by this tool."
                );
                eprintln!(
                    "         Run: puente test --accept-fidelity-limits -- <your test command>"
                );
                std::process::exit(1);
            }
            eprintln!(
                "[puente] Fidelity limits accepted. DVN verification and trust boundaries NOT tested."
            );

            if cmd.is_empty() {
                eprintln!("[puente] Error: No test command provided. Usage:");
                eprintln!("         puente test --accept-fidelity-limits -- npx vitest run");
                std::process::exit(1);
            }

            // Start environment
            let config_path = std::path::Path::new("puente.toml");
            let puente_config = puente::PuenteConfig::load(config_path)?;
            eprintln!("[puente] Starting environment...");
            let mut env = puente::PuenteEnv::new(puente_config).await?;
            eprintln!("[puente] Environment ready. Running tests...\n");

            // Run the test command
            let test_program = &cmd[0];
            let test_args = &cmd[1..];
            let status = tokio::process::Command::new(test_program)
                .args(test_args)
                .env("PUENTE_WS_URL", &env.connection_info.ws_api)
                .env("PUENTE_SOLANA_RPC", &env.connection_info.surfpool_rpc)
                .env("PUENTE_ANVIL_RPC", &env.connection_info.anvil_rpc)
                .env("PUENTE_MOCK_ENDPOINT", &env.connection_info.mock_endpoint)
                .status()
                .await?;

            eprintln!("\n[puente] Tests finished. Shutting down...");
            env.shutdown().await?;

            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
        }
        Commands::Doctor => {
            eprintln!("[puente] Checking prerequisites...\n");
            let checks = [
                ("surfpool", "surfpool", &["--version"] as &[&str]),
                ("anvil", "anvil", &["--version"]),
                ("solana", "solana", &["--version"]),
                ("anchor", "anchor", &["--version"]),
                ("node", "node", &["--version"]),
            ];

            let mut all_ok = true;
            for (name, cmd, args) in checks {
                match std::process::Command::new(cmd).args(args).output() {
                    Ok(output) if output.status.success() => {
                        let ver = String::from_utf8_lossy(&output.stdout);
                        let ver = ver.trim().lines().next().unwrap_or("unknown");
                        eprintln!("  [ok] {name}: {ver}");
                    }
                    _ => {
                        eprintln!(
                            "  [MISSING] {name}: not found. Install: https://github.com/puentedev/puente#prerequisites"
                        );
                        all_ok = false;
                    }
                }
            }
            eprintln!();
            if all_ok {
                eprintln!("All prerequisites found.");
            } else {
                eprintln!("Some prerequisites are missing. Install them before using puente.");
                std::process::exit(1);
            }
        }
        Commands::Relay { action } => {
            // Connect to the WS API to send relay commands
            use futures_util::{SinkExt, StreamExt};
            use tokio_tungstenite::connect_async;
            use tokio_tungstenite::tungstenite::Message;

            let ws_url = "ws://127.0.0.1:9876";
            let (mut ws, _) = connect_async(ws_url).await.map_err(|e| {
                anyhow::anyhow!(
                    "Failed to connect to relay WS API at {ws_url}: {e}. Is `puente up` running?"
                )
            })?;

            let (method, params) = match &action {
                RelayAction::Status => ("relay_status", serde_json::Value::Null),
                RelayAction::DeliverNext => ("relay_deliverNext", serde_json::Value::Null),
                RelayAction::DeliverAll => ("relay_deliverAll", serde_json::Value::Null),
                RelayAction::Pending => ("relay_pendingMessages", serde_json::Value::Null),
                RelayAction::When {
                    target,
                    then_fail,
                    then_drop,
                    then_pause,
                } => {
                    let action_val = if *then_drop {
                        serde_json::json!("drop")
                    } else if *then_pause {
                        serde_json::json!("pause")
                    } else if let Some(reason) = then_fail {
                        serde_json::json!({ "fail_with": reason })
                    } else {
                        serde_json::json!("drop")
                    };
                    (
                        "relay_when",
                        serde_json::json!({ "target": target, "action": action_val }),
                    )
                }
                RelayAction::ClearTraps => ("relay_clearTraps", serde_json::Value::Null),
            };

            let request = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": params,
            });

            ws.send(Message::Text(request.to_string().into())).await?;

            if let Some(Ok(Message::Text(text))) = ws.next().await {
                let resp: serde_json::Value = serde_json::from_str(&text)?;
                if let Some(result) = resp.get("result") {
                    println!("{}", serde_json::to_string_pretty(result)?);
                } else if let Some(error) = resp.get("error") {
                    eprintln!("Error: {}", serde_json::to_string_pretty(error)?);
                }
            }

            ws.close(None).await.ok();
        }
        Commands::Fidelity => {
            eprintln!("=== Puente Mock Endpoint Fidelity Table ===\n");
            eprintln!(
                "Feature                     | Mock Behavior                    | Real Endpoint              | Severity"
            );
            eprintln!(
                "----------------------------|----------------------------------|----------------------------|----------"
            );
            eprintln!(
                "DVN Verification            | NONE (messages auto-verified)    | Multi-party DVN quorum     | CRITICAL"
            );
            eprintln!(
                "MessageLib CPI              | No-op (accepts remaining_accts)  | Full ULN302 chain          | HIGH"
            );
            eprintln!(
                "Executor Authorization      | Any signer can deliver           | Only authorized Executor   | CRITICAL"
            );
            eprintln!(
                "Account Ownership           | Mock owns all PDAs               | Distributed ownership      | CRITICAL"
            );
            eprintln!(
                "Fee Payment                 | Logged, not transferred          | Through MessageLib          | LOW"
            );
            eprintln!(
                "Receive Library Validation  | None                             | Checks lib + timeout       | MEDIUM"
            );
            eprintln!(
                "Pending Inbound Nonce       | Sequential only                  | Supports out-of-order      | LOW"
            );
            eprintln!(
                "lz_token_fee                | Ignored (always 0)               | Supported                  | LOW"
            );
            eprintln!(
                "Encoded Packet              | Outbox PDA (mock artifact)       | emit_cpi! event            | INFO"
            );
            eprintln!(
                "CU Consumption              | Delta reporting (not simulated)  | Real CPI depth             | INFO"
            );
            eprintln!("\n--- CRITICAL items mean the mock CANNOT test these security properties.");
            eprintln!("--- Always verify on devnet/testnet before mainnet deployment.");
            eprintln!("--- See docs/fidelity.md for full details and attack scenarios.");
        }
    }

    Ok(())
}
