//! Program deployment — deploys mock endpoint .so to Surfpool and
//! EndpointV2Mock.sol to Anvil using CLI tools.
//!
//! Uses `solana program deploy` and `forge create` as subprocesses.
//! This avoids pulling in the full Solana SDK and Alloy as dependencies.

use std::path::Path;
use std::process::Command;

use tracing::{error, info};

use crate::error::{PuenteError, Result};

/// Deploy a Solana program (.so) to a local validator.
/// Returns the program ID.
///
/// Uses `--use-rpc` flag to avoid TPU client issues with Surfpool.
/// Prefers Solana CLI 2.2.x if available (3.1.x has slot leader bugs with Surfpool).
pub fn deploy_solana_program(
    so_path: &Path,
    keypair_path: &Path,
    rpc_url: &str,
    payer_keypair: &str,
) -> Result<String> {
    info!(
        so = %so_path.display(),
        keypair = %keypair_path.display(),
        rpc = rpc_url,
        "deploying solana program"
    );

    let solana_bin = find_solana_2x_cli();

    let output = Command::new(&solana_bin)
        .args([
            "program",
            "deploy",
            so_path.to_str().unwrap_or_default(),
            "--program-id",
            keypair_path.to_str().unwrap_or_default(),
            "-u",
            rpc_url,
            "--keypair",
            payer_keypair,
            "--use-rpc",
        ])
        .output()
        .map_err(|e| PuenteError::MockDeploy {
            message: format!("failed to run solana program deploy: {e}"),
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        error!(%stderr, "solana program deploy failed");
        return Err(PuenteError::MockDeploy {
            message: format!("solana program deploy failed: {stderr}"),
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    // Parse "Program Id: <pubkey>" from output
    for line in stdout.lines() {
        if line.starts_with("Program Id:") {
            let program_id = line.trim_start_matches("Program Id:").trim().to_string();
            info!(program_id, "solana program deployed");
            return Ok(program_id);
        }
    }

    Err(PuenteError::MockDeploy {
        message: "could not parse program ID from deploy output".into(),
    })
}

/// Deploy a Solidity contract to Anvil using forge create.
/// Returns the deployed contract address.
pub fn deploy_evm_contract(
    contract_path: &str,
    rpc_url: &str,
    private_key: &str,
    constructor_args: &[&str],
) -> Result<String> {
    info!(
        contract = contract_path,
        rpc = rpc_url,
        "deploying EVM contract"
    );

    let contracts_dir = find_contracts_dir();

    let mut args = vec![
        "create",
        contract_path,
        "--rpc-url",
        rpc_url,
        "--private-key",
        private_key,
    ];

    if !constructor_args.is_empty() {
        args.push("--constructor-args");
        args.extend(constructor_args);
    }

    // Foundry 1.5+ requires explicit --broadcast to actually send the tx
    args.push("--broadcast");

    let output = Command::new("forge")
        .args(&args)
        .current_dir(&contracts_dir)
        .output()
        .map_err(|e| PuenteError::MockDeploy {
            message: format!("failed to run forge create: {e}"),
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        error!(%stderr, "forge create failed");
        return Err(PuenteError::MockDeploy {
            message: format!("forge create failed: {stderr}"),
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}");
    // Parse "Deployed to: 0x..." from output (may be in stdout or stderr)
    for line in combined.lines() {
        if line.contains("Deployed to:") {
            let addr = line
                .split("Deployed to:")
                .nth(1)
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            info!(address = %addr, "EVM contract deployed");
            return Ok(addr);
        }
    }

    // Log all output for debugging
    if !stdout.is_empty() {
        info!("forge stdout: {stdout}");
    }
    if !stderr.is_empty() {
        info!("forge stderr: {stderr}");
    }

    Err(PuenteError::MockDeploy {
        message: "could not parse contract address from forge output".into(),
    })
}

/// Call the mock endpoint's `initialize` instruction.
/// Creates EndpointSettings, DefaultSendLibraryConfig, MessageLibInfo PDAs.
pub fn call_initialize_mock(
    rpc_url: &str,
    payer_keypair_path: &str,
    mock_endpoint_id: &str,
    eid: u32,
    dst_eid: u32,
    quote_fee: u64,
) -> Result<()> {
    use solana_client::rpc_client::RpcClient;
    #[allow(deprecated)]
    use solana_sdk::system_program;
    use solana_sdk::{
        commitment_config::CommitmentConfig,
        instruction::{AccountMeta, Instruction},
        pubkey::Pubkey,
        signature::Keypair,
        signer::Signer,
        transaction::Transaction,
    };

    let rpc = RpcClient::new(rpc_url);
    let payer_data = std::fs::read(payer_keypair_path).map_err(PuenteError::Io)?;
    let payer_bytes: Vec<u8> = serde_json::from_slice(&payer_data).map_err(PuenteError::Json)?;
    let payer = Keypair::try_from(payer_bytes.as_slice()).map_err(|e| PuenteError::MockDeploy {
        message: format!("invalid payer keypair: {e}"),
    })?;

    let program_id: Pubkey = mock_endpoint_id
        .parse()
        .map_err(|e| PuenteError::MockDeploy {
            message: format!("invalid program id: {e}"),
        })?;

    let (endpoint_pda, _) = Pubkey::find_program_address(&[b"Endpoint"], &program_id);
    let (treasury_pda, _) = Pubkey::find_program_address(&[b"Treasury"], &program_id);
    let (default_send_lib, _) =
        Pubkey::find_program_address(&[b"SendLibraryConfig", &dst_eid.to_be_bytes()], &program_id);
    let (message_lib_info, _) =
        Pubkey::find_program_address(&[b"MessageLib", program_id.as_ref()], &program_id);

    // Build instruction data: discriminator + InitializeParams { eid, dst_eid, quote_fee }
    let discriminator = crate::delivery::anchor_instruction_discriminator("initialize");
    let mut data = discriminator.to_vec();
    data.extend_from_slice(&eid.to_le_bytes());
    data.extend_from_slice(&dst_eid.to_le_bytes());
    data.extend_from_slice(&quote_fee.to_le_bytes());

    let ix = Instruction {
        program_id,
        accounts: vec![
            AccountMeta::new(payer.pubkey(), true),
            AccountMeta::new(endpoint_pda, false),
            AccountMeta::new(treasury_pda, false),
            AccountMeta::new(default_send_lib, false),
            AccountMeta::new(message_lib_info, false),
            AccountMeta::new_readonly(system_program::ID, false),
        ],
        data,
    };

    let blockhash = rpc
        .get_latest_blockhash()
        .map_err(|e| PuenteError::MockDeploy {
            message: format!("get blockhash: {e}"),
        })?;

    let tx = Transaction::new_signed_with_payer(&[ix], Some(&payer.pubkey()), &[&payer], blockhash);

    rpc.send_and_confirm_transaction_with_spinner_and_commitment(
        &tx,
        CommitmentConfig::confirmed(),
    )
    .map_err(|e| PuenteError::MockDeploy {
        message: format!("initialize tx failed: {e}"),
    })?;

    info!(
        "mock endpoint initialized: eid={}, dst_eid={}, fee={}",
        eid, dst_eid, quote_fee
    );
    Ok(())
}

/// Find Solana CLI 2.2.x for Surfpool-compatible deployment.
/// Falls back to the default `solana` on PATH.
pub fn find_solana_2x_cli() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let releases_dir = format!("{home}/.local/share/solana/install/releases");
    if let Ok(entries) = std::fs::read_dir(&releases_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("2.2") || name.starts_with("2.1") {
                let candidate = format!("{}/{}/solana-release/bin/solana", releases_dir, name);
                if std::path::Path::new(&candidate).exists() {
                    info!(version = %name, "using Solana CLI 2.x for Surfpool deployment");
                    return candidate;
                }
            }
        }
    }
    "solana".to_string()
}

/// Airdrop SOL on local validator.
pub fn airdrop_sol(rpc_url: &str, recipient: &str, amount_sol: u64) -> Result<()> {
    let output = Command::new(find_solana_2x_cli())
        .args(["airdrop", &amount_sol.to_string(), recipient, "-u", rpc_url])
        .output()
        .map_err(|e| PuenteError::MockDeploy {
            message: format!("airdrop failed: {e}"),
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(PuenteError::MockDeploy {
            message: format!("airdrop failed: {stderr}"),
        });
    }

    Ok(())
}

/// Build the mock endpoint Anchor program.
/// Looks for the programs/ directory relative to the binary or CWD.
pub fn build_anchor_program() -> Result<()> {
    let programs_dir = find_programs_dir();
    if !programs_dir.join("Anchor.toml").exists() && !programs_dir.join("Cargo.toml").exists() {
        return Err(PuenteError::MockDeploy {
            message: format!("no Anchor project found at {}", programs_dir.display()),
        });
    }

    info!("building mock endpoint with anchor build");

    let output = Command::new("anchor")
        .args(["build"])
        .current_dir(&programs_dir)
        .output()
        .map_err(|e| PuenteError::MockDeploy {
            message: format!("failed to run anchor build: {e}"),
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(PuenteError::MockDeploy {
            message: format!("anchor build failed: {stderr}"),
        });
    }

    info!("anchor build succeeded");
    Ok(())
}

/// Find the programs/ directory containing the Anchor project.
fn find_programs_dir() -> std::path::PathBuf {
    let cwd_programs = std::path::PathBuf::from("programs");
    if cwd_programs.join("Cargo.toml").exists() || cwd_programs.join("Anchor.toml").exists() {
        return cwd_programs;
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        for relative in &["../programs", "../../programs", "../../../programs"] {
            let candidate = parent.join(relative);
            if candidate.join("Cargo.toml").exists() || candidate.join("Anchor.toml").exists() {
                return candidate;
            }
        }
    }

    cwd_programs
}

/// Get the pubkey from a keypair file.
pub fn get_pubkey(keypair_path: &str) -> Result<String> {
    // solana-keygen is version-independent, use the one on PATH
    let output = Command::new("solana-keygen")
        .args(["pubkey", keypair_path])
        .output()
        .map_err(|e| PuenteError::MockDeploy {
            message: format!("solana-keygen failed: {e}"),
        })?;

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Find the contracts/ directory containing the Foundry project.
/// Checks: ./contracts, then the crate's manifest dir, then the puente install path.
fn find_contracts_dir() -> std::path::PathBuf {
    let cwd_contracts = std::path::PathBuf::from("contracts");
    if cwd_contracts.join("foundry.toml").exists() {
        return cwd_contracts;
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let bin_contracts = parent.join("../contracts");
        if bin_contracts.join("foundry.toml").exists() {
            return bin_contracts;
        }
        // Also check ../../contracts (for cargo target/debug layout)
        let dev_contracts = parent.join("../../contracts");
        if dev_contracts.join("foundry.toml").exists() {
            return dev_contracts;
        }
    }

    // Fallback: assume CWD is the project root
    cwd_contracts
}
