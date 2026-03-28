# Phase 1 Test Results: Official LayerZero OFT

**Date**: 2026-03-27
**OFT Source**: `LayerZero-Labs/devtools/examples/oft-solana` (commit: latest main)
**Environment**: Surfpool 1.0.0-rc1 (SVM 3.0.6) + Anvil 1.5.1

## Phase 1.1: Build Status

| Component | Status | Notes |
|-----------|--------|-------|
| OFT Anchor program | PASS | Built with Anchor 0.32.1 |
| `lz_receive_types` in IDL | PASS | Confirmed: 2 accounts (oft_store, token_mint) |
| `lz_receive` in IDL | PASS | 13 accounts + remaining_accounts |
| `LzReceiveParams` struct | PASS | Fields: src_eid, sender, nonce, guid, message, **extra_data** |
| Mock endpoint | PASS | Deployed as `9SLgeXuCP8wegAgBrD7gGiw6Dxm2oazG4NBTfjGg9TpF` |
| EndpointV2Mock.sol | PASS | Deployed at `0x5FbDB2315678afecb367f032d93F642f64180aa3` |

## Phase 1.2: Deployment

| Step | Status | Notes |
|------|--------|-------|
| Surfpool start | PASS | `surfpool start --no-tui --no-studio --no-deploy --offline` |
| Anvil start | PASS | Port 8545, chain ID 0x7a69 |
| Airdrop SOL | PASS | 100 SOL to payer |
| Deploy mock endpoint | PASS | Using Solana CLI 2.2.20 with `--use-rpc` |
| Deploy OFT program | PASS | Required `--use-rpc` flag (first attempt failed without it) |
| Deploy EndpointV2Mock.sol | PASS | Using `cast send --create` (forge create had dry-run issue) |
| Verify EVM eid | PASS | `cast call ... "eid()(uint32)"` returned 40231 |

## Bugs Found in Puente

### Bug P-001: Missing `extra_data` field in LzReceiveParams serialization (CRITICAL)

**Impact**: Every `lz_receive` and `lz_receive_types` call would fail with Borsh deserialization error.

**Root cause**: The real OFT IDL has `extra_data: bytes` after `message` in `LzReceiveParams`. Our Borsh serialization omitted this field.

**Fix**: Added `data.extend_from_slice(&0u32.to_le_bytes())` (empty Vec<u8>) after the message field in both `resolve_lz_receive_accounts` and `invoke_lz_receive`.

**Regression test**: `lz_receive_params_borsh_layout_matches_idl` in `oft_compat_test.rs`

### Bug P-002: Solana CLI 3.1.x crashes when deploying to Surfpool

**Impact**: `solana program deploy` panics with "Invalid slot range" on Surfpool.

**Root cause**: Known Solana CLI 3.1.x TPU client incompatibility with Surfpool's slot leader API.

**Fix**: Auto-detect Solana CLI 2.2.x installation and use it for deployments. Added `--use-rpc` flag to bypass TPU client entirely.

**Function**: `find_solana_2x_cli()` in `deploy.rs`

### Bug P-003: declare_id mismatch in mock endpoint

**Impact**: DeclaredProgramIdMismatch error on deploy if keypair doesn't match.

**Fix**: Updated `declare_id!` to match the keypair: `9SLgeXuCP8wegAgBrD7gGiw6Dxm2oazG4NBTfjGg9TpF`

### Bug P-004: forge create --broadcast dry-run issue

**Impact**: EndpointV2Mock.sol deployment silently does dry-run instead of broadcasting.

**Workaround**: Use `cast send --create` with pre-compiled bytecode instead of `forge create`.

**Note**: This may be a forge version-specific issue. The `deploy_evm_contract` function in deploy.rs uses `forge create` which works in most environments.

## EVM Event Verification

| Check | Status | Value |
|-------|--------|-------|
| PacketSent topic | PASS | `0x1ab700d4ced0c005b164c0f789fd09fcbb0156d4c2041b8a3bfbcd961cd1567f` |
| Packet nonce | PASS | 1 |
| Packet src_eid | PASS | 40231 |
| Packet dst_eid | PASS | 40168 |
| Packet sender | PASS | Anvil account 0 (padded to bytes32) |
| ABI decode payload offset | PASS | 0x60 (96 bytes) |
| LZ V2 packet format | PASS | nonce(8) + srcEid(4) + sender(32) + dstEid(4) + receiver(32) + guid(32) + message |

## Phase 1.3: Live Delivery Tests

| Test | Status | Notes |
|------|--------|-------|
| Mock endpoint initialize | PASS | call_initialize_mock succeeds, handles "already initialized" |
| EVM PacketSent event detection | PASS | Watcher parses nonce, src_eid, dst_eid correctly from eth_getLogs |
| EVM lzReceive accepts message | PASS | EndpointV2Mock forwards to receiver, handles EOA receivers |
| EVM nonce replay rejected | PASS | Second nonce=1 tx reverts with status 0 |

### Bug P-005: EndpointV2Mock try/catch fails on EOA receivers (FIXED)

**Impact**: lzReceive reverted when receiver was an EOA instead of a contract.

**Root cause**: Solidity `try/catch` with external call to EOA causes full transaction revert, not a caught exception.

**Fix**: Added `extcodesize` check — skip `lzReceive` call for EOAs, just emit `PacketDelivered`.

### Bug P-006: Live tests not order-independent (FIXED)

**Impact**: Tests sharing Anvil state interfered with each other's nonce tracking.

**Fix**: Each test uses a unique Anvil account as receiver.

### Bug P-007: `cast send --gas-limit` exits 0 on revert (TEST FIX)

**Impact**: Replay rejection test passed when it shouldn't have — checked exit code instead of tx status.

**Fix**: Parse `status` field from `cast send` stdout instead of checking exit code.

## Phase 1.5: Full OFT Lifecycle (DEFINITIVE VALIDATION)

| Test | Status | Notes |
|------|--------|-------|
| Create SPL token mint (9 decimals) | PASS | Standard SPL Token mint creation |
| init_oft → OFTStore PDA | PASS | Created with correct seeds [b"OFT", escrow] |
| init_oft → LzReceiveTypesAccounts PDA | PASS | Stores oft_store + token_mint pubkeys |
| init_oft → token escrow | PASS | SPL Token InitializeAccount3 |
| init_oft → register_oapp CPI | PASS | OAppRegistry created on mock endpoint |
| LzReceiveTypesAccounts data verified | PASS | oft_store at offset 8, token_mint at offset 40 |
| lz_receive_types simulation | PASS | **Returns 21 accounts** |
| account[0] = Pubkey::default() | PASS | Payer placeholder |
| account[1] = Peer PDA | PASS | Correct derivation |
| account[2] = OFT Store | PASS | Matches init_oft output |

### Bug P-008: OFT program_id_from_env! macro (LEARNING)

The official OFT uses `program_id_from_env!("OFT_ID", "default")`. Must set `OFT_ID=<pubkey>` env var before `anchor build`. Without it, binary bakes in wrong ID → `DeclaredProgramIdMismatch (0x1004)`.

### Bug P-009: ConstructCPIContext account order (LEARNING)

`accounts[0]` in remaining_accounts must be the endpoint program itself (CPI target), not payer. The CpiContext derive macro uses `accounts[0]` as `cpi_program`, `accounts[1..]` as struct fields.

## Remaining Tests

- [ ] Solana→EVM full delivery (send CPI → PacketSent → relay → lzReceive)
- [ ] Failure injection suite (all 9 trap types)
- [ ] Edge cases (100 messages, large payloads, env_reset)
