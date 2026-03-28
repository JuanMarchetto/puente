# Contributing to Puente

Thanks for your interest in contributing to Puente! This document explains how to get started.

## Development Setup

### Prerequisites

| Tool | Version | Purpose |
|------|---------|---------|
| Rust | 1.85+ | Core crate |
| Solana CLI | 2.2.x | Deploy programs |
| Solana CLI | 3.1.x | Build programs (edition 2024) |
| Anchor | 0.32.1 | Mock endpoint program |
| Foundry | latest | EndpointV2Mock.sol |
| Node.js | 18+ | TypeScript SDK |
| Surfpool | latest | Local Solana runtime |

### Build from source

```bash
git clone https://github.com/puentedev/puente.git
cd puente

# Build Rust
cargo build

# Build Solidity
cd contracts && forge build && cd ..

# Build mock endpoint (optional — only needed for integration testing)
# After first build, sync the program ID with your generated keypair:
cd programs && anchor build && anchor keys sync && anchor build && cd ..

# Build TypeScript SDK
cd sdk && npm install && npm run build && cd ..
```

### Run tests

```bash
# Rust unit + integration tests
cargo test

# Solidity
cd contracts && forge test

# TypeScript SDK
cd sdk && npm test
```

## Making Changes

### Workflow

1. Fork the repository
2. Create a feature branch from `main`
3. Make your changes
4. Run `cargo fmt --all` and `cargo clippy --workspace`
5. Run `cargo test` — all tests must pass
6. Commit with a descriptive message
7. Open a pull request

### Code Style

- Run `cargo fmt` before committing
- Fix all `cargo clippy` warnings
- No unnecessary `unsafe` blocks
- Tests for new functionality (verify against known values, not just "non-zero")
- Keep error messages actionable — tell the user what to do, not just what failed

### Architecture

```
crates/puente/        # Core library
  src/
    config.rs         # puente.toml parsing
    delivery.rs       # On-chain delivery (mock_verify → lz_receive)
    deploy.rs         # Program deployment (solana program deploy, forge create)
    env.rs            # PuenteEnv lifecycle (start chains, deploy, wire)
    relay.rs          # Relay engine (watchers → delivery loop, traps)
    watcher.rs        # Chain watchers (Solana logs, EVM eth_getLogs)
    ws_api.rs         # JSON-RPC 2.0 WebSocket API

crates/puente-cli/    # CLI binary (puente up, test, doctor, relay)
contracts/            # EndpointV2Mock.sol (Foundry)
programs/             # Mock endpoint Anchor program
sdk/                  # TypeScript SDK
```

### What Needs Help

- Testing against more OFT implementations (see `docs/plans/2026-03-27-stress-test-and-publication.md`)
- EVM-side OApp integration testing
- Additional failure injection patterns
- Documentation improvements
- CI/CD for more platforms

## Reporting Bugs

Open a GitHub issue with:
- Puente version (`puente --version`)
- Tool versions (`puente doctor`)
- Steps to reproduce
- Expected vs actual behavior
- Logs (`RUST_LOG=debug puente up`)

## Security Issues

See [SECURITY.md](SECURITY.md) for vulnerability reporting.
