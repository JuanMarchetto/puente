# Testing LayerZero V2 OFT Bridges with Puente

This guide walks through testing a real OFT project using Puente's local cross-chain environment.

---

## Prerequisites

| Tool | Version | Install |
|------|---------|---------|
| Rust | 1.85+ | `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh` |
| Solana CLI | 2.2.x (deploy) + 3.1.x (build) | `sh -c "$(curl -sSfL https://release.anza.xyz/v2.2.20/install)"` |
| Anchor | 0.29+ | `cargo install --git https://github.com/coral-xyz/anchor avm && avm install 0.29.0` |
| Foundry | latest | `curl -L https://foundry.paradigm.xyz \| bash && foundryup` |
| Node.js | 18+ | `nvm install 18` |
| Surfpool | latest | `cargo install surfpool` |

```bash
# Verify all tools
surfpool --version && anvil --version && anchor --version && \
forge --version && solana --version && node --version
```

## Step 1: Install Puente

```bash
# From source
git clone https://github.com/puentedev/puente.git
cd puente
cargo install --path crates/puente-cli

# Or from crates.io (once published)
cargo install puente-cli
```

## Step 2: Check your environment

```bash
puente doctor
```

This verifies surfpool, anvil, solana, anchor, and node are available.

## Step 3: Configure your project

Create `puente.toml` in your project root:

```toml
[solana]
rpc_port = 8899
ws_port = 8900
eid = 40168          # Solana testnet endpoint ID

[evm]
rpc_port = 8545
ws_port = 8546
eid = 40231          # Arbitrum Sepolia endpoint ID

[relay]
api_port = 9876
mode = "Auto"        # or "Manual" for step-by-step debugging

[mock]
# Path to the mock endpoint .so (Puente auto-builds if missing)
mock_so_path = "target/deploy/mock_endpoint.so"
quote_fee_lamports = 1000000
```

## Step 4: Start the environment

```bash
puente up
```

This:
1. Starts Surfpool (local Solana)
2. Starts Anvil (local EVM)
3. Deploys the mock endpoint to Surfpool
4. Deploys EndpointV2Mock.sol to Anvil
5. Initializes the mock endpoint
6. Starts the relay (watchers + delivery loop)
7. Starts the WS API server
8. Writes `.puente.json` with connection details

Wait for `PUENTE_READY` on stdout.

## Step 5: Deploy your OFT

**Important**: Solana CLI 3.1.x crashes when deploying to Surfpool ("Invalid slot range").
Use Solana CLI 2.2.x for deployments. Puente auto-detects it, but for manual deploys:

```bash
# Find your 2.2.x install
SOLANA_2=~/.local/share/solana/install/releases/2.2.20/solana-release/bin/solana
$SOLANA_2 --version  # Should show 2.2.x
```

### Solana OFT

```bash
# Read connection info
cat .puente.json | jq '.surfpool_rpc, .mock_endpoint'

# Airdrop SOL first
$SOLANA_2 airdrop 100 -u http://127.0.0.1:8899 --keypair ~/.config/solana/id.json

# Deploy your OFT program (--use-rpc avoids TPU client bug)
$SOLANA_2 program deploy target/deploy/oft.so \
  --program-id target/deploy/oft-keypair.json \
  -u http://127.0.0.1:8899 \
  --keypair ~/.config/solana/id.json \
  --use-rpc

# Initialize your OFT (project-specific — adapt from your deploy scripts)
# Typically: create OFT store, register with endpoint, set peers
```

### EVM OFT

```bash
# Deploy to Anvil (use cast send --create if forge create does dry-run)
forge create src/MyOFT.sol:MyOFT \
  --rpc-url http://127.0.0.1:8545 \
  --private-key 0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80 \
  --constructor-args <ARGS>

# Alternative if forge create does dry-run instead of broadcasting:
BYTECODE=$(forge inspect src/MyOFT.sol:MyOFT bytecode)
ARGS=$(cast abi-encode "constructor(uint32)" 40231 | sed 's/^0x//')
cast send --rpc-url http://127.0.0.1:8545 \
  --private-key 0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80 \
  --create "${BYTECODE}${ARGS}"
```

## Step 6: Send a cross-chain message

### EVM → Solana

Call `send()` on your EVM OFT contract:

```bash
cast send <YOUR_OFT_ADDRESS> \
  "send((uint32,bytes32,bytes,bytes,bool),address)" \
  "(40168,<RECEIVER_BYTES32>,<MESSAGE>,0x,false)" \
  <REFUND_ADDRESS> \
  --value 0.001ether \
  --rpc-url http://127.0.0.1:8545 \
  --private-key 0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80
```

### Solana → EVM

Call `send` on your Solana OFT via CPI to the mock endpoint.

## Step 7: Monitor delivery

### Via CLI

```bash
# Check relay status
puente relay status

# View pending messages
puente relay pending

# Check specific message
puente relay message-status <MESSAGE_ID>
```

### Via TypeScript SDK

```typescript
import { PuenteEnv } from 'puente-sdk';

const env = await PuenteEnv.attach();

// Wait for delivery
const result = await env.expect.delivered(messageId, { timeout: 10_000 });
console.log('Delivered:', result.tx_hash);
```

## Step 8: Test failure scenarios

### Via CLI

```bash
# Drop next message
puente relay when --target "*" --action drop --one-shot

# Pause relay
puente relay when --target "solana" --action pause

# Inject specific failure
puente relay when --target "ethereum" --action '{"fail_with":"peer_mismatch"}'

# Forge sender origin
puente relay when --target "*" --action '{"forge_origin":"aabbccdd..."}'

# Clear all traps
puente relay clear-traps
```

### Via TypeScript SDK

```typescript
const relay = env.relay;

// Drop next message to Solana
await relay.when('solana').once().thenDrop();

// Fail with specific reason
await relay.when('*').thenFail('peer_mismatch');

// Forge origin
await relay.when('*').once().thenForgeOrigin('aabbccdd...');

// Verify failure
const result = await env.expect.failed(messageId, {
  reason: 'peer_mismatch',
  timeout: 10_000,
});
```

## Step 9: Manual mode debugging

```toml
# puente.toml
[relay]
mode = "Manual"
```

```bash
puente up

# Messages queue instead of auto-delivering
puente relay pending          # See queued messages
puente relay deliver-next     # Deliver one message
puente relay deliver-all      # Deliver all queued messages
```

## Step 10: Environment management

```bash
# Snapshot current state
puente relay snapshot    # Returns snapshot_id

# Reset everything
puente relay reset       # Clears relay state + reverts Anvil

# In tests: snapshot before, revert after
```

## Step 11: CI integration

```bash
# Run tests with Puente managing the environment
puente test -- npm test

# Or with a custom command
puente test -- cargo test --test integration
```

Puente starts the environment, sets env vars (`SURFPOOL_RPC`, `ANVIL_RPC`, `PUENTE_WS_API`, `MOCK_ENDPOINT`), runs your test command, and tears down.

---

## Troubleshooting

| Symptom | Cause | Fix |
|---------|-------|-----|
| `PUENTE_READY` never appears | Surfpool or Anvil failed to start | Check `puente doctor`, ensure ports 8899/8545 are free |
| Mock endpoint `not-deployed` | `.so` not built or wrong path | Run `anchor build` in `programs/`, check `mock_so_path` |
| EVM mock `not-deployed` | `forge` not installed | Install Foundry: `foundryup` |
| Watcher never detects events | Wrong endpoint ID or program ID | Verify `eid` in puente.toml matches your OFT config |
| `lz_receive` fails | Account resolution error | Check that OFT implements `lz_receive_types` instruction |
| `mock_verify` fails | Nonce mismatch | Nonces are sequential — check for skipped or duplicate nonces |
| `lz_receive` Borsh error | Missing `extra_data` field | LzReceiveParams must include `extra_data: Vec<u8>` (even empty) |
| Solana deploy panics | "Invalid slot range" | Use Solana CLI 2.2.x, not 3.1.x. Add `--use-rpc` flag |
| `forge create` dry-run | `--broadcast` ignored | Use `cast send --create` with pre-compiled bytecode instead |
| `DeclaredProgramIdMismatch` | Keypair doesn't match `declare_id!` | Run `anchor keys sync` or update `declare_id!` |
| `init_nonce` ConstraintSeeds | Wrong PDA seed for PendingNonce | Seed is `b"PendingNonce"`, NOT `b"PendingInboundNonce"` |
| `init_nonce` ConstraintHasOne | Wrong delegate signer | Delegate must match `register_oapp`'s delegate param |
| Delivery timeout | Relay paused or trapped | `puente relay status` to check, `puente relay clear-traps` |
