# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.1.0] - 2026-03-27

### Added
- Core relay engine with auto/manual delivery modes
- Bidirectional delivery: EVM→Solana (mock_verify → lz_receive_types → lz_receive) and Solana→EVM (ABI-encoded lzReceive via eth_sendTransaction)
- Mock endpoint Anchor program with CPI-compatible account layout matching LayerZero V2
- EndpointV2Mock.sol Solidity contract with OApp forwarding via ILayerZeroReceiver
- Chain watchers: Solana (getSignaturesForAddress + PacketSent log parsing), EVM (eth_getLogs + keccak256 topics)
- Failure injection: Drop, Pause, Resume, FailWith, ForgeOrigin, DeliverViaRogue, FailCompose
- JSON-RPC 2.0 WebSocket API (10 methods): relay_status, relay_pendingMessages, relay_deliverNext, relay_deliverAll, relay_when, relay_clearTraps, relay_messageStatus, puente_health, env_reset, env_snapshot
- OFT message codec (`oft_codec`) matching LayerZero V2 msg_codec format
- OApp program ID auto-discovery from receiver account owner
- Auto-build mock endpoint .so if missing
- Auto-detect Solana CLI 2.2.x for Surfpool deployment
- Environment management: env_reset (Anvil evm_revert + relay reset), env_snapshot (evm_snapshot)
- CLI: `puente up`, `puente test`, `puente doctor`, `puente relay` subcommands

### Phase 1: Official OFT Validation (9 bugs found and fixed)
- P-001: Missing `extra_data` field in LzReceiveParams Borsh serialization (Critical)
- P-002: Solana CLI 3.1.x crashes Surfpool — auto-detect 2.2.x + `--use-rpc`
- P-003: declare_id mismatch in mock endpoint keypair
- P-004: `forge create --broadcast` dry-run issue — workaround with `cast send --create`
- P-005: EndpointV2Mock try/catch fails on EOA receivers — added extcodesize check
- P-006: Live tests not order-independent — unique Anvil accounts per test
- P-007: `cast send --gas-limit` exits 0 on revert — parse status field instead
- P-008: OFT `program_id_from_env!` macro requires OFT_ID env var before build
- P-009: ConstructCPIContext account order — accounts[0] = program, accounts[1..] = fields

### Phase 2: Security Audit (Frax OFT + Zeus zBTC)
- Deep code review of `FraxFinance/frax-oft-solana` — 6 findings (Medium/Low/Informational)
  - F-001: No inbound rate limiter (Medium)
  - F-002: No pause mechanism (Medium)
  - F-003: Non-saturating rate limiter arithmetic (Low)
  - F-004: Irreversible mint authority removal (Informational)
  - F-005: Single-step admin transfer (Low)
  - F-006: `mint_to` adds external minting attack surface (Low)
- `ZeusNetworkHQ/layerzero-oft-zBTC`: identical to official LZ OFT, no findings
- Cross-project analysis documenting OFT fork divergence patterns
- 37 attack vectors documented in security reference

### Tests
- 84 regular tests across 7 test files
  - 31 unit tests (delivery, watcher, config, relay, types, oft_codec)
  - 7 OFT compatibility tests (Borsh layout, message format, GUID)
  - 10 relay pipeline tests (traps, dedup, ordering, serde)
  - 33 security tests (7 categories: OFT-specific, peer validation, payload integrity, CPI security, Frax deviations, trap actions, compatibility)
  - 3 WS API tests
- 14 live integration tests (require Surfpool/Anvil)

### Documentation
- Testing guide: `docs/guides/testing-with-puente.md` (11 steps + troubleshooting)
- Security playbook: `docs/guides/security-testing.md` (8 attack patterns + Phase 2 findings)
- Architecture document: `docs/architecture.md` (component diagram, message flows, PDA seeds, fidelity gaps)
- API reference: `docs/api/` (WS API, CLI, puente.toml)
- Test results: Phase 1 official OFT, Phase 2 Frax + Zeus + cross-project analysis
- Attack vectors reference: `docs/security/lz-v2-oft-attack-vectors.md` (37 vectors, 5 categories)

### Security
- keccak256 (tiny-keccak) for EVM event topics — verified against `cast sig-event`
- SHA256 for Anchor discriminators — verified against precomputed values
- All Borsh serialization validated with length checks
- SimulateTransaction uses real payer keypair (not Pubkey::default)
- Account resolution failure returns Failed status (not Delivered)
- overflow-checks = true in all tested OFT implementations
