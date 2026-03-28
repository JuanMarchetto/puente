# Puente — Design Specification

**Version:** 1.0.0
**Author:** Juan Patricio Marchetto
**Date:** 2026-03-26
**Status:** Implemented

---

## 1. Overview

### What is Puente

Puente is an open-source tool for local cross-chain testing of LayerZero V2 bridges involving Solana. It spins up Surfpool (Solana) and Anvil (EVM), deploys a CPI-compatible mock of the LayerZero Endpoint, and relays messages between chains — all locally, no testnet, no waiting.

### Why it exists

Every major cross-chain protocol provides local mock testing for EVM-to-EVM flows. **None provide equivalent tooling for Solana.** The gap is confirmed:

- LayerZero's `test-devtools-solana` has 8 npm downloads/month vs 10,000/month for the EVM equivalent
- LayerZero's Solana "endpoint-mock" only implements `register_oapp` — no `send`, no `lz_receive`
- GitHub issue #408 on LayerZero devtools has been open 2+ years requesting this
- The only cross-chain alternative (Wormhole Tilt) requires Kubernetes, 64GB RAM, 30min spin-up, and is Wormhole-only
- Every Solana OFT developer (PayPal PYUSD, Tether USDT0, Ethena USDe, Frax) deploys to testnet for every test iteration

### Scope — LayerZero-first, extensible later

The MVP targets **LayerZero V2 OFT** exclusively. No generic traits or abstractions exist until a second implementation proves what actually varies.

Future protocol support (Phase 2+) requires non-trivial new work. Wormhole's Guardian model (VAA signing, on-chain verification, application-level replay, Transceiver architecture) is fundamentally different from LayerZero's relay-centric DVN model. Adding Wormhole is not "implementing an interface" — it requires a new mock program, new relay architecture, and new verification primitives. See Section 8 Phase 2 for detailed breakdown.

### Target audience

- Developers building **standard** LayerZero V2 OFT bridges involving Solana (the 90% use case)
- Developers testing config correctness, message flow, and compose behavior locally
- Protocol teams evaluating Solana bridge integration

**Not the primary audience:** OApps with custom DVN logic, two-phase verification dependencies, nonce recovery (nilify/burn/committable), or out-of-order delivery requirements. These advanced features are documented in the fidelity table but not exercised by the mock.

### Key principles

1. **Zero program changes** — The developer's OFT program CPIs to the mock endpoint with the same interface as the real one. Only the endpoint program ID changes in the OFT's runtime config (`endpoint_program` field). No recompilation needed.
2. **Simple externally** — The user sees `puente up` or `PuenteEnv.create()`.
3. **LayerZero-first** — Built for LZ V2, designed so other protocols can be added without rewriting the core. But no abstractions until proven.
4. **Failure-first** — Failure injection and manual relay are the primary differentiator.
5. **Surfpool-native** — Surfpool as the sole Solana runtime.
6. **Fidelity over speed** — The mock must match devnet behavior. Where it doesn't, the difference must be documented loudly.
7. **Security boundaries are non-negotiable** — Every test run emits a prominent security notice. CI requires explicit acknowledgment via `--accept-fidelity-limits`.

---

## 2. Architecture

### High-level diagram

```
┌──────────────────────────────────────────────────┐
│                    puente-cli                      │
│     puente up / puente test / puente doctor        │
└───────────────────────┬────────────────────────────┘
                        │ uses
┌───────────────────────▼────────────────────────────┐
│                     puente (lib)                    │
│  PuenteEnv struct (concrete, no traits)             │
│  Surfpool + Anvil lifecycle                         │
│  LZ mock deploy + messagelib PDA bootstrap          │
│  Relay engine (auto/manual, failure injection)      │
│  JSON-RPC 2.0 WebSocket API                         │
└───────────────────────┬────────────────────────────┘
                        │
        ┌───────────────┼──────────────┐
        │               │              │
   Surfpool           Anvil      Mock Endpoint
   (Solana)           (EVM)     (Anchor program)
                                       │
                                 EndpointV2Mock.sol
                                 (LZ's official EVM mock)

┌──────────────────────────────────────────────────┐
│                  puente-sdk (npm)                  │
│  TypeScript — child_process + JSON-RPC 2.0 WS     │
│  PuenteEnv, relay control, assertions, events      │
│  Warm restart: attach to running instance           │
└──────────────────────────────────────────────────┘
```

### Technology choices

| Component | Technology | Rationale |
|-----------|-----------|-----------|
| Core library + CLI | Rust | Single binary, no runtime deps, Solana ecosystem alignment |
| Mock endpoint program | Rust / Anchor | Real LZ Endpoint is Anchor — matching framework ensures discriminator compatibility. Shipped as pre-built .so binary artifact (users don't need Anchor toolchain) |
| TypeScript SDK | child_process + JSON-RPC 2.0 WS | No napi-rs in MVP — simpler distribution. Supports warm restart (attach to running instance) |
| Solana runtime | Surfpool | Becoming the standard. No test-validator fallback |
| EVM runtime | Anvil | Industry standard. **Child process** (not in-process) — isolation prevents Anvil panic from taking down puente. Same spawn/signal/port management as Surfpool |
| EVM mock endpoint | Wrap LayerZero's official EndpointV2Mock.sol | Guaranteed fidelity |
| WebSocket API | JSON-RPC 2.0 | Well-understood protocol, every language has a library |

### Crate structure

| Crate | Responsibility |
|-------|---------------|
| `puente` | PuenteEnv, Surfpool/Anvil lifecycle, relay engine, LZ mock deploy, peer wiring, failure injection, JSON-RPC WS API |
| `puente-cli` | CLI: `up`, `test`, `doctor`, `relay`, `fidelity` |
| `puente-programs/` | Anchor workspace — mock endpoint. Shipped as pre-built .so in releases |
| `puente-sdk/` | npm package: TypeScript SDK via child_process + WS |

### LZ Endpoint version pinning

The mock targets a **specific git commit** of the LZ `oft-solana` example, not a semver range. The commit hash is documented in `puente.toml` as `endpoint_commit` and in the CLI output. When LZ ships Endpoint updates, the mock is re-validated against the new version via Task 0 (transaction dump) and updated.

---

## 3. Data Model

Concrete types, no generic traits. Fixed-size arrays where sizes are known.

```rust
/// 32-byte GUID — the message identifier.
pub struct MessageId(pub [u8; 32]);

/// Cross-chain message.
pub struct CrossChainMessage {
    pub id: MessageId,
    pub src_eid: u32,
    pub dst_eid: u32,
    pub sender: [u8; 32],
    pub receiver: [u8; 32],
    pub nonce: u64,
    pub guid: [u8; 32],
    pub payload: Vec<u8>,
    pub options: Vec<u8>,
    pub native_fee: u64,
    pub status: MessageStatus,
    pub timestamp: u64,
}

pub enum MessageStatus {
    Queued,
    Sent,
    Delivered,
    Failed(FailureReason),
    Dropped,
}

pub enum FailureReason {
    VerificationRejected,
    InsufficientGas,
    PeerMismatch,
    ReplayRejected,
    BridgePaused,
    RateLimited,
    RevertOnReceive(String),
}

pub struct DeliveryResult {
    pub message_id: MessageId,
    pub status: MessageStatus,
    pub tx_hash: Option<Vec<u8>>,    // Vec<u8>: Solana sigs are 64 bytes, EVM tx hashes are 32
    pub mock_compute_units: Option<u64>,  // CU consumed by mock path only (NOT predictive of mainnet)
    pub error: Option<String>,
}

/// Structured errors with context (thiserror in lib, anyhow in CLI).
#[derive(thiserror::Error)]
pub enum PuenteError {
    #[error("surfpool failed to start in {elapsed:?}: {stderr}")]
    SurfpoolStartup { stderr: String, elapsed: Duration },
    #[error("anvil failed to start in {elapsed:?}: {stderr}")]
    AnvilStartup { stderr: String, elapsed: Duration },
    #[error("port {port} in use")]
    PortInUse { port: u16 },
    #[error("mock deploy failed: {message}")]
    MockDeploy { message: String },
    #[error("relay error: {message}")]
    Relay { message: String },
    #[error("CPI fidelity: {message}")]
    Fidelity { message: String },
    #[error("config error: {message}")]
    Config { message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
```

### Failure injection — builder API

```rust
pub enum FailureScenario {
    // Relay-level
    DropMessage { message_id: MessageId },
    PauseBridge,
    ResumeBridge,
    // On-chain (nonce/peer verification)
    ReplayAttempt { message_id: MessageId },
    PeerMismatch { message_id: MessageId },
    // Config correctness tests (NOT full security tests — see fidelity table for scope)
    /// Create PayloadHash on the ROGUE endpoint (different address), then invoke OApp's lz_receive.
    /// The OApp's clear() should target its configured endpoint (Address 1), where no PayloadHash exists → reverts.
    /// Tests that the OApp's endpoint_program config is correct and used consistently.
    /// NOTE: This tests CONFIG CORRECTNESS, not the Wormhole-class exploit (which was account ownership/substitution).
    RogueEndpoint { message_id: MessageId },
    /// Deliver message with a modified sender/origin address (not the configured peer).
    /// Tests that the OApp validates the origin of incoming messages.
    /// Different from PeerMismatch: PeerMismatch sends TO wrong address,
    /// ForgedOrigin sends FROM a fake origin.
    ForgedOrigin { message_id: MessageId, fake_sender: [u8; 32] },
}
```

TypeScript SDK exposes a builder pattern:
```typescript
// Pre-declare (before the action):
env.relay.when('ethereum').thenFail('peer_mismatch');
env.relay.once('ethereum').thenDrop();

// Post-declare (targeting specific message):
env.relay.when(msg.id).thenFail('replay');

// Bridge-level:
env.relay.when('*').thenPause();
env.relay.when('*').thenResume();

// Security tests:
env.relay.when('ethereum').thenDeliverViaRogue();     // PayloadHash on rogue address
env.relay.when('ethereum').thenForgeOrigin('0xdead...'); // modified sender
env.relay.when('ethereum').thenFailCompose();         // lz_receive ok, lzCompose fails

// Test isolation (MVP — uses surfnet_resetAccount + evm_snapshot/revert):
await env.snapshot(); // evm_snapshot + record Surfpool state
await env.reset();    // evm_revert + surfnet_resetAccount + relay state reset + re-bootstrap mock PDAs
```

One API surface. `when()` returns a builder. `once()` auto-clears after first match.

**Auto-clear traps between tests (opt-in):**
```typescript
const env = await PuenteEnv.create({
  autoCleanTraps: true, // clears all traps in afterEach automatically
});
```
Prevents the most common footgun: a trap set in one test leaking into the next.

---

## 4. Mock Endpoint Program

### Critical requirement: byte-for-byte CPI fidelity

**Task 0 (transaction dump from devnet) is the specification.** The mock is built to match observed transactions, not source code. Every account position, discriminator, PDA seed, and return type is derived from the dump. Claims of "verified empirically" in this spec are design targets to be CONFIRMED in Task 0 — not facts until the dump validates them.

### Key architecture insight (from Zarick review)

**The real LZ Endpoint does NOT have an `lz_receive` instruction.** In production, the Executor program invokes the OApp's `lz_receive` DIRECTLY via `invoke()` — the Endpoint is never in the call chain for receive. The Endpoint's role in receive is: (1) `verify` creates the PayloadHash PDA, (2) the OApp calls `clear()` on the Endpoint after processing the message.

**This eliminates the re-entrant CPI problem entirely.** The mock does NOT need an `lz_receive` instruction. The relay invokes the OApp directly, exactly like the real Executor. No MockEndpoint → OApp → MockEndpoint chain. The `clear()` call from the OApp to the MockEndpoint is a simple one-way CPI, not re-entrant.

### Strategy: interface-faithful, internally flat

The real LZ Endpoint chains: Endpoint → ULN302 → DVN → Executor → PriceFeed. The mock is a single Anchor program exposing the same external CPI interface for the instructions the OApp actually calls (send, quote, clear, register_oapp, set_config, etc.). The relay acts as the Executor, invoking the OApp directly.

**Why Anchor:** The real LZ Endpoint is Anchor. Matching framework ensures discriminator compatibility. If any discriminator doesn't match (verified in Task 0), override with `#[instruction(discriminator = [...])]`. **Pin Anchor version to match the real Endpoint's build.**

**Distribution:** The mock .so is shipped as a pre-built binary artifact. Users do not need the Anchor toolchain.

### Complete instruction set (12 instructions)

| Instruction | What it does | Fidelity notes |
|-------------|-------------|---------------|
| `initialize` | Create EndpointSettings PDA, init default SendLibraryConfig, init MessageLibInfo, **bootstrap messagelib PDAs** (with realistic data from Task 0) | Must create ALL PDAs the OFT SDK resolves during `send()` account construction. May need multiple instructions or increased CU budget (`ComputeBudgetInstruction::set_compute_unit_limit(400_000)`) |
| `register_oapp` | Create OAppRegistry PDA, set delegate | Same accounts + seeds + event_authority PDA |
| `init_nonce` | Create Nonce PDA for a (sender, dst_eid, receiver) pathway | Separate instruction, NOT lazy-init in `send()`. The real Endpoint requires explicit nonce init. `init_if_needed` in `send()` would be MORE permissive than production (OApps that skip init_nonce would pass mock but fail on mainnet) |
| `send` | Validate nonce exists + peer + not-paused, compute GUID (real formula), increment outbound_nonce, transfer `native_fee` from instruction args to treasury, write Outbox PDA | Account ordering from Task 0 dump. Accept remaining_accounts (messagelib accounts) — ignore internally |
| `quote` | Return configurable fee from `puente.toml` (default 1M lamports) | Accept remaining_accounts — ignore. Interface matches real Endpoint |
| `mock_verify` | Create PayloadHash PDA with hash = `keccak256(guid \|\| message)`, increment inbound_nonce (enforce sequential ordering) | Mock-only instruction. Called by relay before invoking OApp's `lz_receive`. Combines real `init_verify` + `verify` into one step. Hash formula matches real `clear()` verification (see below) |
| `clear` | Verify PayloadHash hash == `keccak256(guid \|\| message)`, close PayloadHash PDA (`close = endpoint`) | Called by OApp inside its `lz_receive` handler via one-way CPI. Returns `[u8; 32]` (the payload hash). Standard Solana CPI, no re-entrancy. |
| `send_compose` | Store ComposedMessageHash PDA | Seeds: `[b"ComposedMessageHash", from, to, guid, index_BE, keccak256(message)]` — **6 seeds, NOT 5** (the message hash is the 6th seed, matching the real Endpoint) |
| `clear_compose` | Set `received = true` on ComposedMessageHash PDA | Does **NOT close** the account — sets a flag. Real Endpoint does this to prevent re-delivery. The account remains on-chain. |
| `set_config` | Accept config params with **real Endpoint CPI interface**, no-op internally | Deploy scripts call set_send_config / set_receive_config which CPI here |
| `set_delegate` | Update delegate on OAppRegistry | Same as real |
| `pause` / `unpause` | Toggle paused flag | `send` and `clear` check this flag |

### Security testing: same .so at two addresses

Instead of a separate "rogue endpoint" Anchor program (which would require duplicating code), the **same mock .so binary is deployed at two different Surfpool addresses** during `puente up`. Surfpool supports deploying the same program binary at arbitrary addresses.

- **Address 1:** The mock endpoint that the OApp is configured to use
- **Address 2:** A "rogue" deployment at a different address

The `RogueEndpoint` test scenario has the relay call `mock_verify` on Address 2 (creating PayloadHash there), then invoke the OApp's `lz_receive` directly. The OApp then calls `clear()` — the question is WHERE it calls clear:
- If the OApp's config correctly points `endpoint_program` to Address 1, `clear()` goes to Address 1 where no PayloadHash exists → **reverts** (correct, OApp is secure)
- If the OApp doesn't properly use its stored `endpoint_program` and instead uses a passed-in account → the test reveals a config vulnerability

This tests **endpoint config correctness**, which is the application-level security property. It does NOT test the same vulnerability class as the Wormhole exploit (which was account ownership/substitution within the verification layer). The spec is precise about this distinction.

### GUID computation — real formula

```rust
guid = keccak256(
    nonce.to_be_bytes()       // u64 big-endian
    || src_eid.to_be_bytes()  // u32 big-endian
    || sender.to_bytes()      // 32 bytes — OApp program address (NOT payer)
    || dst_eid.to_be_bytes()  // u32 big-endian
    || receiver               // 32 bytes
)
```

Design target. To be verified empirically in Task 0 against a captured devnet GUID.

### Nonce management

- **Outbound:** `init_nonce` creates the Nonce PDA explicitly (matches real Endpoint). `send()` requires the Nonce PDA to already exist. This is STRICTER than `init_if_needed` and matches production behavior — OApps that skip `init_nonce` in their setup will fail against the mock AND against production.
- **Inbound:** `mock_verify` increments `inbound_nonce` and enforces sequential ordering. Out-of-order delivery is rejected.

### Fee handling

- `quote()` returns fees **calibrated from Task 0 measurements** (default if not calibrated: 1,000,000 lamports)
- `send()` transfers `native_fee` from instruction args to Treasury PDA. In production, fees flow to the MessageLib — the mock simplifies this to a direct transfer. Documented in fidelity table as a difference.

### CU reporting — honest, not simulated

**No CU burn loops.** A compute loop does not replicate real CU patterns (account loading, CPI depth, syscall overhead). It gives a number that looks correct but is structurally unrelated to production behavior. This would create false confidence.

Instead, Puente reports the **mock's actual CU consumption** and a **devnet reference** (measured in Task 0):

```
DeliveryResult {
    mock_compute_units: 15_000,  // actual mock CU
    // CLI output adds context:
    // "Mock CU: 15,000. Devnet reference: 80,000 (measured in Task 0)."
    // "Your program has ~120K CU headroom on mainnet. ALWAYS verify on devnet."
}
```

Task 0 records real CU per instruction. These reference values are stored in config and displayed alongside mock CU in CLI output and `DeliveryResult`. The delta is informational, not simulated.

### Messagelib PDA bootstrapping

During `initialize`, the mock creates all PDAs that the OFT SDK resolves client-side:
- SendLibraryConfig, DefaultSendLibraryConfig, MessageLibInfo (documented above)
- **Dummy messagelib-owned PDAs** — exact set determined from Task 0 remaining_accounts analysis. These are populated with **realistic data** (not empty) matching the structure the SDK expects, so client-side validation passes.

Note: `initialize` may require >200K CU default budget. May need `ComputeBudgetInstruction::set_compute_unit_limit` or splitting across multiple txs.

### Mock endpoint accounts

```
MockEndpoint (program)
├── EndpointSettings PDA [b"Endpoint"]                                — eid, admin, paused, bump
├── OAppRegistry PDA [b"OApp", oapp_pubkey]                           — delegate, bump
├── Nonce PDA [b"Nonce", sender, dst_eid_BE, receiver]                — outbound_nonce, inbound_nonce, bump
├── SendLibraryConfig PDA [b"SendLibraryConfig", sender, dst_eid_BE]  — message_lib → self
├── DefaultSendLibraryConfig PDA [b"SendLibraryConfig", dst_eid_BE]   — message_lib → self
├── MessageLibInfo PDA [b"MessageLib", program_key]                   — type, bumps
├── Outbox PDA [b"Outbox", sender, nonce_BE]                           — **MOCK-ONLY** (not in real Endpoint). Includes sender to prevent collision when multiple OApps share the mock. See Outbox lifecycle below
├── PayloadHash PDA [b"PayloadHash", receiver, src_eid_BE, sender, nonce_BE] — for receive verify
├── ComposedMessageHash PDA [b"ComposedMessageHash", from, to, guid, index_BE, keccak256(message)] — for compose (6 seeds)
├── Treasury PDA [b"Treasury"]                                        — receives native_fee
└── [Dummy messagelib PDAs — exact set from Task 0 remaining_accounts]
```

**All PDA seeds and endianness are UNVERIFIED ASSUMPTIONS until Task 0 confirms them. Implementation MUST NOT begin until `validation/pda-seeds.json` artifact exists from Task 0.**

**Note:** The real Endpoint emits outbound messages via `emit_cpi!` (PacketSentEvent) — there is NO on-chain Outbox state. The Outbox PDA is a mock-only artifact so the relay has something to subscribe to via WebSocket.

### Outbox PDA struct and lifecycle (MOCK-ONLY)

```rust
#[account]
pub struct OutboxMessage {
    pub nonce: u64,
    pub src_eid: u32,
    pub sender: Pubkey,
    pub dst_eid: u32,
    pub receiver: [u8; 32],
    pub guid: [u8; 32],
    pub message: Vec<u8>,       // max 1024
    pub options: Vec<u8>,       // max 256
    pub native_fee: u64,
    pub timestamp: i64,
}
```

**Lifecycle:**
1. `send()` creates the Outbox PDA (seeds: `[b"Outbox", sender, nonce_BE]`)
2. Relay's Solana watcher detects it via `onProgramAccountChange` (memcmp filter on Anchor discriminator)
3. Relay reads the account data, deserializes, enqueues the message
4. Relay tracking: nonce watermark per (src_eid, dst_eid). Messages with nonce <= watermark are already processed
5. Outbox PDAs are **never modified or closed** by the relay (relay is off-chain, cannot write program-owned accounts)
6. Outbox PDAs accumulate during a test run. Cleared by `surfnet_resetAccount` between tests
7. **No `picked_up` field.** Detection relies solely on nonce watermark

### EVM side — full design

**Deployment:** `puente up` deploys `EndpointV2Mock.sol` to Anvil using `forge create` with Anvil's default account 0:
```
forge create EndpointV2Mock --rpc-url http://localhost:8545 \
  --private-key 0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80 \
  --constructor-args <eid>
```
The EndpointV2Mock contract address is stored in `.puente.json`.

**Peer wiring:** After deployment, the relay calls `EndpointV2Mock.setDelegate()` and wires the EVM OFT's peer to point to the Solana mock endpoint's OApp. The exact peer registration depends on the EVM OFT's `setPeer()` function. Task 0 captures this flow from devnet.

**PacketSent event detection:** The relay subscribes to Anvil's `eth_subscribe("logs", { address: endpointV2MockAddress, topics: [PacketSent.topic0] })`. The `PacketSent` event ABI (from EndpointV2Mock.sol):
```solidity
event PacketSent(bytes encodedPayload, bytes options, address sendLibrary);
```
The `encodedPayload` contains the LZ packet (nonce, src_eid, sender, dst_eid, receiver, guid, message). The relay decodes this using the packet codec.

**lzReceive delivery (EVM side):** When the Solana relay delivers to EVM, it calls:
```solidity
EndpointV2Mock.lzReceive(Origin memory _origin, address _receiver, bytes32 _guid, bytes calldata _message, bytes calldata _extraData)
```
The relay constructs this call using the `alloy` crate, signs with Anvil account 0, and submits.

**Relay signing:**
- **Solana:** Relay uses a deterministic keypair. Surfpool's `--airdrop-keypair-path` flag specifies a keypair that gets pre-funded. Puente generates a relay keypair at `~/.config/puente/relay-keypair.json` on first run and passes it to Surfpool via `--airdrop-keypair-path`. This keypair is deterministic per-install.
- **EVM:** Relay uses Anvil's default account 0 private key (`0xac0974bec...`). This is deterministic and pre-funded with 10,000 ETH.

### Message flow: Solana → EVM

```
1.  OFT calls send() via CPI to MockEndpoint
2.  MockEndpoint validates: nonce exists, not paused, peer exists
3.  MockEndpoint increments outbound_nonce, computes GUID (real formula)
4.  MockEndpoint transfers native_fee (from instruction args) to Treasury
5.  MockEndpoint writes message to Outbox PDA
6.  Relay detects new Outbox via WS subscription (memcmp filter on Outbox discriminator)
7.  Relay converts to CrossChainMessage
8.  Relay calls EndpointV2Mock.lzReceive() on Anvil
9.  EndpointV2Mock delivers to EVM OFT contract
10. Relay updates status: Delivered (with CU consumed [approximate])
```

### Message flow: EVM → Solana (architecture matches real protocol)

```
1.  EVM OFT calls send() on EndpointV2Mock
2.  EndpointV2Mock emits PacketSent event
3.  Relay detects event via eth_subscribe
4.  Relay converts to CrossChainMessage
5.  Relay calls MockEndpoint.mock_verify() — creates PayloadHash PDA, increments inbound_nonce
6.  Relay resolves OApp accounts via lz_receive_types (simulateTransaction)
7.  Relay DIRECTLY invokes OApp's lz_receive (like the real Executor does — NOT via MockEndpoint)
8.  OApp processes message (its normal logic runs)
9.  OApp calls clear() on MockEndpoint via CPI (standard one-way CPI, no re-entrancy)
10. MockEndpoint verifies PayloadHash, closes it
11. If OApp has composed messages: OApp calls send_compose() on MockEndpoint
12. Relay detects ComposedMessageHash PDA, delivers to OApp's lzCompose
13. OApp calls clear_compose() — sets received = true (does NOT close account)
14. Relay updates status: Delivered
```

**Key difference from v0.4.0:** Steps 6-7 — the relay invokes the OApp directly, NOT through a mock lz_receive instruction on the endpoint. This matches the real protocol where the Executor (not the Endpoint) calls the OApp.

### Account resolution via lz_receive_types — full design

Every OFT implements `lz_receive_types` (V1) or `lz_receive_types_v2` (V2) — mandatory view functions.

**V1 protocol (most deployed OFTs):**

```rust
// OApp returns:
struct LzAccount { pub pubkey: Pubkey, pub is_signer: bool, pub is_writable: bool }
// Relay receives Vec<LzAccount> via simulateTransaction returnData (Borsh-encoded)
```

Relay flow:
1. Build tx with OApp's `lz_receive_types` instruction + message params
2. `simulateTransaction(tx, { sigVerify: false })`
3. Decode base64 `returnData` → Borsh deserialize `Vec<LzAccount>`
4. Signer placeholders (`pubkey: Pubkey::default(), is_signer: true`) are replaced with relay's payer
5. Build actual `lz_receive` invoke using the resolved accounts

**V2 protocol (newer OApps):**

```rust
// Step 1: lz_receive_types_info returns (version: u8, LzReceiveTypesV2Accounts { accounts: Vec<Pubkey> })
// Step 2: lz_receive_types_v2 returns LzReceiveTypesV2Result {
//     context_version: u8,
//     alts: Vec<Pubkey>,             // Address Lookup Tables
//     instructions: Vec<Instruction>, // Execution plan (LzReceive + optional Standard instructions)
// }
// Each instruction has accounts as AccountMetaRef { pubkey: AddressLocator, is_writable: bool }
// AddressLocator = Address(Pubkey) | AltIndex(u8, u8) | Payer | Signer(u8) | Context
```

Relay V2 flow:
1. Try calling `lz_receive_types_info` via simulateTransaction
2. If succeeds and version == 2: call `lz_receive_types_v2` with the returned accounts
3. Resolve `AddressLocator::AltIndex` references by loading the ALT pubkeys
4. Resolve `AddressLocator::Payer` to relay's fee payer
5. Build transaction with all instructions from the execution plan (may include pre/post processing)
6. If `lz_receive_types_info` fails (instruction not found): fall back to V1

**Detection strategy (robust, not fragile error matching):** Before attempting V2, check the OApp's IDL (available on-chain via Anchor's IDL account or from the OApp's published package). If the IDL contains `lz_receive_types_info`, use V2. If not, use V1. This avoids fragile error-code matching on simulateTransaction failures. Fallback for OApps without on-chain IDL: try V2 simulation, catch ANY error (not specific error codes), fall back to V1.

**No cache.** `simulateTransaction` on localhost is <50ms. The complexity of correct cache invalidation (OApp upgrades, state changes, chain restarts) exceeds the cost of calling every time. Cache can be added as an optimization in Phase 2 if profiling shows it matters.

### Day 1 validations (Task 0) — ALL must pass before Task 2 begins

**V1: lz_receive_types via simulateTransaction:** Call `lz_receive_types` on the real oft-solana deployed on Surfpool. Verify `returnData` is present, base64-decodable, and Borsh-deserializable to `Vec<LzAccount>`. Each `LzAccount` must have valid `pubkey`, `is_signer`, `is_writable` fields.

**If simulateTransaction does NOT return returnData on Surfpool — Plan B (concrete):** For the standard `oft-solana`, the `lz_receive` accounts are deterministic from the OFT config. Derive manually:
1. Payer (relay keypair)
2. Peer PDA: `[b"Peer", oft_store, src_eid_BE]`
3. OFT Store PDA
4. Token escrow ATA
5. Destination token account (ATA of recipient + mint)
6. Token mint
7. Token program
8. Associated token program
9. System program
10. Event authority
11. OFT program
12. Clear accounts (8 accounts for endpoint CPI)
This is OApp-specific and only works for the standard oft-solana. Custom OApps would require their own derivation or `lz_receive_types` support. **If Plan B is needed, scope Puente to standard oft-solana in MVP.**

**Direct invoke:** Verify that the relay can call the OApp's `lz_receive` directly via `invoke()` on Surfpool, matching the real Executor pattern.

**surfnet_resetAccount:** Verify `surfnet_resetAccount(program_id, { includeOwnedAccounts: true })` purges all PDAs owned by the program. Verify it does NOT affect accounts owned by other programs. This is the foundation of test isolation.

**surfnet_resetAccount consequences:** After reset, Nonce PDAs and OAppRegistry PDAs are wiped (they're owned by the mock). The test suite must re-run `init_nonce` and `register_oapp` after each reset. Provide a `bootstrap()` helper that does: `initialize` + `register_oapp` + `init_nonce` + `set_peer` in one call.

### Composed message flow (lzCompose) — full design

**Flow:**
```
1.  Relay delivers message → OApp's lz_receive runs
2.  OApp detects composed payload, calls send_compose() on MockEndpoint
3.  MockEndpoint creates ComposedMessageHash PDA [from, to, guid, index_BE, keccak256(message)]
4.  Relay detects new ComposedMessageHash via WS subscription (memcmp on discriminator)
5.  Relay resolves OApp's lzCompose accounts (see compose account resolution below)
6.  Relay directly invokes OApp's lzCompose handler
7.  OApp processes composed message
8.  OApp calls clear_compose() on MockEndpoint — sets received = true (NOT close)
9.  Relay updates status: Compose Delivered
```

**Compose account resolution:** There is no standardized `lz_compose_types` view function in the LZ protocol. The relay resolves compose accounts via:

1. **Try `lz_receive_types` with compose-flagged params** — many OApps include compose accounts in the `lz_receive_types` response (the standard OFT does — it appends 7 compose accounts when the message contains composed data)
2. **For standard oft-solana:** compose accounts are: payer, oft_store, compose endpoint accounts (similar to clear accounts). Derivable from OFT config + compose message params. Exact set captured in Task 0 Step 7b
3. **For custom OApps:** developer provides compose accounts in `puente.toml`:
   ```toml
   [compose]
   accounts_json = "./compose-accounts.json"
   ```
4. **No `lz_compose_types` probing** — this is a non-standard interface that may not exist

**Compose-failure test scenario:** Relay delivers lz_receive successfully, then intentionally fails the lzCompose delivery (via trap). This tests the partial-success state: tokens bridged but follow-up action didn't execute. OApp should handle this gracefully (tokens recoverable, state consistent).

**Dangling PayloadHash recovery:** If `mock_verify` succeeds (PayloadHash created, inbound_nonce incremented) but OApp's `lz_receive` invoke fails, the PayloadHash PDA remains on-chain with an incremented nonce. The relay marks the message as `Failed`. On retry: the relay checks if PayloadHash already exists before calling `mock_verify` again. If it exists, skip to direct invoke. This prevents nonce double-increment.

### Test isolation: Surfpool state reset between tests

Surfpool provides `surfnet_resetAccount` RPC cheatcode with `includeOwnedAccounts: true` — purges all accounts owned by a specific program.

**Between tests, the relay calls:**
```
surfnet_resetAccount(mock_endpoint_program_id, { includeOwnedAccounts: true })
```

This wipes all mock endpoint PDAs (Outbox, PayloadHash, Nonce, etc.) without restarting Surfpool. The OApp's own accounts (OFT config, token accounts) are preserved — they belong to the OApp program, not the mock.

For a full reset (including OApp state): `surfnet_resetNetwork` wipes everything (~instant, no restart).

For the EVM side: Anvil's `evm_snapshot` (returns snapshot ID) + `evm_revert` (rolls back to snapshot) provides point-in-time restore.

**SDK integration:**
```typescript
// Before each test:
await env.reset(); // calls surfnet_resetAccount + evm_revert
// Or per-suite:
beforeAll(() => env.snapshot()); // evm_snapshot + export surfpool state
afterEach(() => env.revert());   // evm_revert + surfnet_resetAccount
```

---

## 5. Fidelity Boundary — What Puente Tests and What It Does NOT

### Security notice (emitted every test run)

```
╔══════════════════════════════════════════════════════════════════╗
║                    PUENTE SECURITY NOTICE                       ║
║                                                                  ║
║  Puente is a DEVELOPMENT tool, not a SECURITY tool.              ║
║                                                                  ║
║  It tests: CPI interface correctness, message flow, lzCompose,   ║
║  config correctness (RogueEndpoint), origin validation           ║
║  (ForgedOrigin), and compose partial-failure recovery.            ║
║                                                                  ║
║  It does NOT test: DVN verification, account ownership attacks   ║
║  ($320M Wormhole class), multi-program trust boundaries,         ║
║  two-phase verification, nonce recovery, real fee economics.     ║
║                                                                  ║
║  A passing Puente test suite does NOT mean your bridge is        ║
║  secure. Full testnet testing + security audit required.         ║
║                                                                  ║
║  Run `puente fidelity` for detailed breakdown.                   ║
╚══════════════════════════════════════════════════════════════════╝
```

This notice is emitted:
- On `puente up` startup
- At the end of `puente test` output
- On `PuenteEnv.create()` in the SDK (logged to console)
- In CI, `puente test` requires `--accept-fidelity-limits` flag or `PUENTE_ACCEPT_FIDELITY_LIMITS=true` env var
- **Even with the flag set**, a one-line reminder prints in every CI output: `[puente] Fidelity limits accepted. DVN verification and trust boundaries NOT tested. See: puente fidelity`

### Fidelity table

| What | Tested? | Severity if missed | Detail |
|------|---------|-------------------|--------|
| CPI account ordering | Yes | — | Verified via Task 0 transaction dump |
| GUID computation | Yes | — | Real formula, verified empirically |
| Nonce management (outbound + inbound) | Yes | — | Sequential enforcement, replay rejection |
| Peer validation | Yes | — | On-chain check |
| Pause/resume | Yes | — | On-chain flag |
| Fee transfer | Yes | — | Lamports transferred from instruction args |
| OApp lz_receive execution | Yes | — | Real CPI, OApp logic runs |
| OApp clear() call | Yes | — | Standard OFT receive flow |
| **DVN verification (attestation, signatures)** | **NO** | **CRITICAL** | Real DVN attestation is not tested. RogueEndpoint tests endpoint CONFIG correctness (OApp points clear() to the right program), but NOT the Wormhole-class exploit (account ownership/substitution within the verification layer). These are different vulnerability classes. |
| **Account ownership/substitution attacks** | **NO** | **CRITICAL** | The $320M Wormhole exploit used spoofed ACCOUNTS, not a wrong program ID. The mock's remaining_accounts are accepted without ownership validation. An OApp that relies on Endpoint/ULN/DVN programs to validate intermediate account ownership will not be tested. This is the hardest gap to close without running real multi-program infrastructure. |
| **MessageLib trust boundaries** | **PARTIAL** | **CRITICAL** | Same fundamental gap as DVN and account ownership — all are multi-program trust boundaries the single mock cannot simulate. RogueEndpoint tests config correctness. ForgedOrigin tests origin. Account ownership across Endpoint/ULN/DVN is NOT tested. |
| **Executor authorization** | **NO** | **HIGH** | The relay acts as the Executor but is NOT a permissioned program. OApps that validate executor identity will need their `endpoint_program` config adjusted for local testing. Real Executor is registered with the Endpoint; mock relay is just a signer. |
| **Two-phase verification (init_verify + verify)** | **NO** | Medium | Real Endpoint separates `init_verify` (creates PayloadHash) and `verify` (confirms it) as distinct transactions callable by different parties. Mock's `mock_verify` combines both in one step. OApps that observe the intermediate state (PayloadHash exists but unverified) will behave differently. |
| **Nonce recovery (committable/nilify/burn)** | **NO** | Medium | Real Endpoint has `nilify` (skip poisonous nonce), `burn` (mark payload as burned), and `committable()` checks. Mock does not implement these. OApps with recovery paths for undeliverable messages cannot test those paths locally. |
| **Out-of-order inbound delivery** | **NO** | Medium | Real Endpoint supports out-of-order delivery via `PendingInboundNonce` PDA. Mock enforces strict sequential ordering. OApps relying on out-of-order delivery (e.g., `committable()` patterns) will behave differently. |
| **remaining_accounts validation** | **NO** | Medium | Mock accepts and ignores remaining_accounts. Real Endpoint passes them to MessageLib which validates them. OApps with incorrect remaining_accounts pass mock but fail production. |
| **Fee calculation accuracy** | **NO** | Low | Mock returns configured fee, not real DVN/executor pricing. Fee transfer is direct (payer → Treasury) vs production (payer → Endpoint → MessageLib → DVN/Executor). |
| **Composed messages (lzCompose)** | **YES** | — | `send_compose` and `clear_compose` in mock. Relay detects composed messages, delivers to OApp's `lzCompose`. Compose partial-failure scenario tests what happens when lz_receive succeeds but lzCompose fails (tokens bridged, follow-up action didn't execute). |
| **Reorg / finality** | **NO** | Medium | Local chains have instant finality. |
| **CU profile accuracy** | **NO** | Medium | Mock uses fewer CPI hops — CU consumption is 30-50% of production. CU-tight programs may pass locally and fail on mainnet. |
| **Custom verification logic** | **NO** | Medium | OApps with custom verify/committable/lzReceive three-step flows may behave differently. |

### "Graduate to testnet" checklist

After Puente tests pass locally, before any production deployment:

1. **Caller validation audit** — Verify your OApp's `lz_receive` handler validates the calling program is the real LZ Endpoint (`ctx.accounts.endpoint.key() == expected_endpoint`). In Puente, the mock makes this call. On mainnet, any program can attempt CPI into your instruction if you don't check.
2. Deploy to Solana devnet with the **real** LZ Endpoint (not the mock)
3. Execute the same test scenarios against devnet
4. **Peer configuration verification** — Verify peer addresses match expected contracts on every chain. A misconfigured peer is an open door.
5. Verify CU consumption matches expectations (compare `DeliveryResult.compute_units` from Puente vs devnet)
6. Test with real DVN verification (configure DVNs on testnet)
7. Test composed messages if your OFT uses `lzCompose`
8. **Rate limiter / capacity testing** — If your OApp has rate limits, test with realistic throughput on testnet
9. **Multisig admin testing** — Test admin operations (pause, config changes, upgrades) through your production multisig flow, not a hot wallet
10. Complete a security audit by a qualified bridge auditor
11. Test on mainnet with small amounts before full deployment

---

## 6. Relay Engine

### Architecture

The relay is two async tasks connected by a **bounded `mpsc` channel (capacity: 4096)**. Watchers use `send().await` (blocking back-pressure). The 4096 cap is an OOM safety net, not an operational limit:

**Watcher task:** Watches both chains, enqueues detected messages
- Solana: WebSocket `onProgramAccountChange` with **memcmp filter on Outbox discriminator** (avoids false notifications from Nonce/OAppRegistry/PayloadHash PDAs). Separate subscription for ComposedMessageHash discriminator
- EVM: `eth_subscribe` for `PacketSent` events from EndpointV2Mock
- On WS disconnect: reconnect with **fixed-interval retry** (200ms, max 5 attempts — exponential backoff is wrong for localhost). After reconnect: **reset nonce watermark unconditionally** (any disconnect might indicate chain restart), then filtered `getProgramAccounts` scan (memcmp: Outbox discriminator, no `picked_up` field — use nonce watermark = 0 after reset to re-discover all undelivered). Dedup handles already-delivered messages
- **Message dedup:** Nonce watermark per (src_eid, dst_eid). Duplicates dropped silently. Watermark resets to 0 on any WS reconnect (simplest correct behavior — redundant scan is cheap, missed messages are not)
- **Back-pressure:** Watcher uses `send().await` (blocking). If channel is full (4096 capacity safety net), watcher blocks until delivery task drains. This is correct behavior — dropping cross-chain messages silently is a correctness bug. In practice the channel never fills for local testing. The 4096 cap exists only as an OOM safety net, not as an operational limit

**Delivery task:** Pops from channel, delivers to destination
- Does NOT hold any lock during I/O
- Config state in `tokio::sync::RwLock` (**explicitly tokio, NOT std**). Clone traps before `.await`
- **Error recovery:** On delivery failure (RPC timeout, simulation error, on-chain revert): mark `Failed(RevertOnReceive(error))`, emit `DeliveryFailed` event, **continue loop**. Never crash. Failed messages queryable via `relay_status`
- **Account funding:** Relay uses Surfpool's pre-funded genesis keypair (auto-airdropped) for Solana txs, Anvil's default account 0 (`0xac0974bec...`) for EVM txs. Both documented in `.puente.json` output

```
[Solana WS watcher] ──→ bounded mpsc(256) ──→ [Delivery task] ──→ invoke OApp directly
[EVM WS watcher]    ──→                    ──→                 ──→ invoke OApp directly
[Compose watcher]   ──→                    ──→                 ──→ invoke OApp.lzCompose
```

No mutex on hot path. Channel is bounded (4096 safety net). Config is RwLock (tokio). No lock ordering issues.

### env.reset() — resets BOTH chain state AND relay state

`env.reset()` must reset everything:
1. **Solana:** `surfnet_resetAccount(mock_program_id, { includeOwnedAccounts: true })` — wipes all mock PDAs
2. **EVM:** `evm_revert(snapshot_id)` — reverts to last snapshot
3. **Relay internal state:** Reset nonce watermarks to 0, drain pending message channel, clear delivery history, clear failure traps (even if `autoCleanTraps` is off)
4. **Re-bootstrap:** After chain reset, call `bootstrap()` helper: `initialize` + `register_oapp` + `init_nonce` + `set_peer` (Nonce and OAppRegistry PDAs were wiped)

This is a **single JSON-RPC call** (`env_reset`) that the relay handles atomically.

### Health check

JSON-RPC method: `puente_health`. Returns:
```json
{
  "surfpool": "ok" | "unreachable" | "degraded",
  "anvil": "ok" | "unreachable",
  "relay": "ok" | "stalled",
  "ws_subscriptions": { "solana": "active" | "disconnected", "evm": "active" | "disconnected" },
  "last_delivery_at": "2026-03-26T14:30:00Z" | null
}
```

The delivery task emits a heartbeat to a shared `AtomicU64` timestamp. The WS API task checks it — if no heartbeat in 10 seconds, `relay` status is `"stalled"`. The SDK's `expect.delivered()` calls `puente_health` on timeout and includes health info in the error message: "delivery timed out: Surfpool is not responding" instead of generic "message not delivered."

### Auto mode

Delivery task runs continuously. **Critical: clone traps out of the RwLock before the async deliver() call.** Holding a read guard across `deliver().await` deadlocks when the SDK sets a new trap (write lock).

```rust
loop {
    select! {
        msg = rx.recv() => match msg {
            Some(msg) => {
                // Clone traps BEFORE async delivery — lock released immediately
                let traps = config.read().await.traps.clone();
                // Lock dropped here ^^^
                if let Some(trap) = check_traps(&traps, &msg) {
                    apply_trap(trap, msg);
                } else {
                    deliver(msg).await; // no lock held during I/O
                }
            }
            None => break, // all watchers dead
        },
        _ = cancel_token.cancelled() => break,
    }
}
```

### Manual mode

Same watchers run (messages queue up). Delivery only happens when user calls `deliver_next()` or `deliver_all()` via the JSON-RPC WS API.

### Failure injection — builder pattern (internal)

```rust
struct FailureTrap {
    target: TrapTarget,    // Chain name, message ID, or "*"
    action: TrapAction,    // Drop, Fail(reason), Pause, Resume
    one_shot: bool,        // Auto-remove after first match
}
```

**Target semantics:** `when('ethereum')` matches messages **destined for** the named chain, not originating from it. This is the delivery-side perspective — you are intercepting delivery to the destination. Documented explicitly to avoid confusion.

### Relay events (emitted via JSON-RPC WS)

```rust
enum RelayEvent {
    MessageDetected { message: CrossChainMessage },
    DeliverySucceeded { message_id: MessageId, tx_hash: Vec<u8>, compute_units: u64 },
    DeliveryFailed { message_id: MessageId, reason: FailureReason },
    BridgePaused,
    BridgeResumed,
}
```

Trimmed to 5 variants. Operational details go to `tracing` structured logging, not events. **Broadcast channel capacity: 256.** When a slow SDK consumer falls behind (`RecvError::Lagged(n)`), the WS API sends an `EventsLost { count: n }` notification. The SDK's `expect.delivered()` has a **poll-based fallback**: if events were lost, it calls `relay_messageStatus(msgId)` (a query, not an event) to check delivery status directly. Events are the fast path; polling is the recovery path. Assertions never give false results due to lost events.

JSON-RPC method `relay_messageStatus(msgId)` returns the current status of a specific message without relying on the event stream.

### Structured logging

All components use `tracing` with spans:
- `[puente::surfpool]` — Surfpool lifecycle
- `[puente::anvil]` — Anvil lifecycle
- `[puente::relay]` — message flow
- `[puente::ws_api]` — SDK connections
- `[puente::mock]` — mock endpoint deploy/interaction

`PUENTE_LOG=debug puente up` produces full trace.

---

## 7. CLI

### Installation

```bash
cargo install puente-cli
```

### Commands

**`puente doctor`** — Check prerequisites with actionable errors
```bash
$ puente doctor
[ok]   surfpool 0.5.2
[ok]   anvil 0.3.1
[ok]   solana-cli 2.1.0
[ok]   Port 8899 available
[ok]   Port 8545 available
[ok]   Port 9876 available (WS API)
[ok]   Mock endpoint binary found

$ puente doctor  # when surfpool missing
[FAIL] surfpool not found
       Install: cargo install surfpool
       Docs: https://surfpool.dev
```

**`puente up`** — Start environment
```
$ puente up
✓ Surfpool started — RPC: http://localhost:8899 (PID 12345)
✓ Anvil started — RPC: http://localhost:8545
✓ MockEndpoint deployed — PnteMock111...
✓ EndpointV2Mock deployed — 0x5FbDB...
✓ Peers wired: Solana (40168) ↔ Ethereum (40161)
✓ Relay started (auto, 0ms delay)
✓ WS API: ws://localhost:9876
✓ Env file: .puente.json

LZ Endpoint version: <commit-hash>

[security notice displayed here]

Puente ready. Ctrl+C to stop.
```

Outputs `.puente.json` for external tool composability:
```json
{
  "solana_rpc": "http://localhost:8899",
  "evm_rpc": "http://localhost:8545",
  "ws_api": "ws://localhost:9876",
  "lz_mock_program_id": "PnteMock111...",
  "lz_mock_evm_address": "0x5FbDB...",
  "endpoint_commit": "<hash>",
  "puente_version": "0.1.0",
  "started_at": "2026-03-26T14:30:00Z"
}
```

**`puente test`** — Run tests with environment
```bash
puente test --accept-fidelity-limits -- npm test
```
Requires `--accept-fidelity-limits` (or env var). Displays security notice at end.

**`puente relay`** — Manual relay control
```bash
puente relay status
puente relay deliver
puente relay deliver --all
puente relay when ethereum --then-fail peer_mismatch
puente relay when '*' --then-pause
```

**`puente fidelity`** — Print fidelity boundary
```bash
puente fidelity  # prints the full fidelity table from Section 5
```

### Process management

- Port check before spawning (`TcpListener::bind` — fail fast with "port N in use, PID M")
- PID files in `/tmp/puente/` with **birth timestamp and random nonce** (not just PID number — prevents PID reuse confusion). On startup, check stale PID via `kill(pid, 0)` AND verify nonce matches
- Graceful shutdown: SIGTERM → `tokio::time::timeout(2s, child.wait())` → SIGKILL
- Process group: `setsid` + `killpg` to ensure Surfpool children are cleaned up
- `CancellationToken` for all spawned async tasks
- SIGINT/SIGTERM handler via `tokio::signal` — triggers cancellation + child SIGTERM
- Capture subprocess stderr in error messages
- **Cleanup on partial startup failure:** If Surfpool starts but mock deployment fails, clean up the already-started Surfpool before propagating the error. `PuenteEnv::new()` has a cleanup-on-partial-failure path, not just cleanup-on-teardown

---

## 8. TypeScript SDK

### Installation

```bash
npm install puente-sdk
```

`npm install` includes pre-built `puente-cli` binaries as platform-specific optional dependencies (same pattern as `esbuild`, `@rollup/rollup-linux-x64-gnu`). **No separate `cargo install` needed.** Supported platforms: `linux-x64`, `linux-arm64`, `darwin-arm64`, `darwin-x64`. Binary is resolved automatically at runtime.

```
puente-sdk/
├── package.json
├── optionalDependencies:
│   ├── @puente/cli-linux-x64
│   ├── @puente/cli-linux-arm64
│   ├── @puente/cli-darwin-arm64
│   └── @puente/cli-darwin-x64
```

For development/bleeding-edge: `cargo install puente-cli` overrides the bundled binary.

### Architecture

SDK spawns the bundled `puente` binary as child process, watches stdout for `PUENTE_READY` signal, connects via JSON-RPC 2.0 WebSocket.

**Warm restart:** `PuenteEnv.create()` tries to attach to a running instance first (PID file + port check). If found, connects in <500ms. If not found, spawns a new instance. This is the **recommended default API** — developers should not need to think about create vs attach.

For explicit control:
- `PuenteEnv.attach({ ws })` — only attach, fail if not running
- `PuenteEnv.start()` — always spawn new, fail if already running

Stale instance detection: if PID file exists but process is dead (or WS port doesn't respond to `relay_status`), silently falls through to start. Users never need to manually clean up PID files.

### API

```typescript
const env = await PuenteEnv.create({
  config: './puente.toml',
  relay: 'manual',
  acceptFidelityLimits: true,
});

// Or attach to running instance:
const env = await PuenteEnv.attach({ ws: 'ws://localhost:9876' });

// Chain RPCs
env.solana.rpcUrl         // "http://localhost:8899"
env.ethereum.rpcUrl       // "http://localhost:8545"

// Mock addresses
env.lz.solana.endpointProgramId
env.lz.ethereum.endpointAddress

// Relay — builder pattern
env.relay.when('ethereum').thenFail('peer_mismatch');
env.relay.once('ethereum').thenDrop();
env.relay.when('*').thenPause();
env.relay.when('*').thenResume();

// Relay — manual delivery
const pending = await env.relay.pendingMessages();
const result = await env.relay.deliverNext();
await env.relay.deliverAll();

// Events
env.relay.on('delivered', (msg) => { /* ... */ });
env.relay.on('failed', (msg, reason) => { /* ... */ });

// Assertions (with timeout)
await env.expect.delivered(msgId, { timeout: 5000 });
await env.expect.failed(msgId, 'ReplayRejected', { timeout: 5000 });

// Teardown
await env.teardown();
```

### Framework integration (Vitest)

```typescript
let env: PuenteEnv;

beforeAll(async () => {
  env = await PuenteEnv.create({
    relay: 'manual',
    acceptFidelityLimits: true,
  });
}, 30_000);

afterAll(() => env.teardown());

it('bridges tokens solana → ethereum', async () => {
  // Send via OFT SDK...
  await env.relay.deliverAll();
  await env.expect.delivered(msgId);
});

it('rejects replay', async () => {
  await env.relay.deliverAll();
  env.relay.when(msgId).thenFail('replay');
  await env.relay.deliverNext();
  await env.expect.failed(msgId, 'ReplayRejected');
});

it('pause blocks operations', async () => {
  env.relay.when('*').thenPause();
  await expect(sendTokens()).rejects.toThrow(/paused/);
  env.relay.when('*').thenResume();
});
```

### Composability

- **Anchor tests:** Set `ANCHOR_PROVIDER_URL` from `.puente.json`. Use `anchor test --skip-local-validator`.
- **Forge tests:** For cross-chain integration tests, connect to Puente's Anvil. For EVM-only unit tests, use `forge test` with LZ's EndpointV2Mock directly (Puente is layer 3, not layer 1/2).
- **Any runner:** Read `.puente.json` for all connection details.

```
Testing pyramid:
1. forge test  — EVM unit tests, cheatcodes, milliseconds
2. anchor test — Solana unit tests, BanksClient, seconds
3. puente test — cross-chain integration, seconds-to-minutes
```

### PuenteRelay.sol interface design (Phase 2 implementation, designed now)

For Forge composability, a Solidity helper contract deployed on Puente's Anvil. This is designed now so Phase 2 implementation is day-one ready:

```solidity
interface IPuenteRelay {
    /// Trigger relay to deliver all pending Solana → EVM messages
    function flush() external;

    /// Query a message's delivery status
    function messageStatus(bytes32 guid) external view returns (uint8 status);

    /// Inject a failure for the next delivery to this chain
    function trapNextDelivery(string calldata failureType) external;

    /// Query Solana account state (via relay RPC proxy)
    function querySolanaAccount(bytes32 pubkey) external view returns (bytes memory data);
}
```

This would enable Solidity-native cross-chain tests:
```solidity
function testCrossChainSend() public {
    myOFT.send{value: fee}(dstEid, recipient, amount, options, fee, "");
    IPuenteRelay(PUENTE_RELAY).flush();
    assertEq(IPuenteRelay(PUENTE_RELAY).messageStatus(guid), 4); // Delivered
}
```

**NOT in MVP.** Designed here so the relay's JSON-RPC methods align with what this contract will need. The `relay_deliverAll`, `relay_messageStatus`, and `relay_when` methods serve double duty: SDK uses them over WS, PuenteRelay.sol will call them via HTTP from the EVM.

---

## 9. Scope: MVP vs Phase 2

### MVP (v0.1.0)

| Component | Scope |
|-----------|-------|
| `puente` | PuenteEnv, Surfpool + Anvil lifecycle (child processes), LZ mock deploy (+PDA bootstrap), relay engine (mpsc + RwLock, direct OApp invoke), JSON-RPC WS API (health check, relay control, env reset/snapshot), tracing, EVM integration (EndpointV2Mock deploy + PacketSent subscription) |
| `puente-cli` | `up`, `test` (with `--accept-fidelity-limits`), `doctor`, `relay`, `fidelity` |
| `puente-programs` | Mock endpoint (12 instructions, NO lz_receive): initialize (+PDA bootstrap), register_oapp, init_nonce (explicit), send (nonce must exist, real GUID, fee transfer, remaining_accounts), quote, mock_verify (PayloadHash + inbound nonce), clear (OApp calls via CPI), send_compose (6-seed PDA), clear_compose (set received=true), set_config (real interface, no-op), set_delegate, pause/unpause. **Relay invokes OApp's lz_receive directly (like real Executor).** |
| `puente-sdk` | npm: PuenteEnv (create + attach), relay builder API, assertions, events |
| Mock .so | Pre-built binary artifact in releases |
| Examples | LayerZero OFT (Solana ↔ EVM), happy path + failure tests |
| Docs | README, getting-started, fidelity.md (with graduate-to-testnet checklist), API reference |
| CI | Build, test, validate real oft-solana against mock, benchmark startup time |

### MVP failure scenarios

| Scenario | On-chain? | Category | Included |
|----------|-----------|----------|----------|
| Happy path (send → deliver) | Yes | Flow | Yes |
| Happy path with lzCompose (send → deliver → compose → deliver compose) | Yes | Flow | Yes |
| Drop message | No (relay) | Flow | Yes |
| Pause / resume bridge | Yes (mock rejects) | Flow | Yes |
| Replay attempt | Yes (inbound nonce rejects) | Flow | Yes |
| Peer mismatch | Yes (delivery reverts) | Flow | Yes |
| **Rogue Endpoint** | Yes (OApp's clear() targets correct endpoint) | **Config correctness** | Yes |
| **Forged Origin** | Yes (OApp rejects non-peer sender) | **Config correctness** | Yes |
| **Compose partial-failure** | Yes (lz_receive ok, lzCompose fails) | **State consistency** | Yes |

### Phase 2 (documented, not implemented)

| Feature | Complexity | Detailed notes |
|---------|-----------|----------------|
| Delay message | Low | Relay-only simulation |
| Reject verification | Low | Relay-only (not real DVN rejection) |
| Insufficient gas | Low | Relay-only |
| Reorder messages | Low | Relay-only |
| Rate limit | Low | Relay-only |
| ~~Snapshot/revert for test isolation~~ | ~~Medium~~ | **Promoted to MVP.** EVM: `evm_snapshot`/`evm_revert`. Solana: `surfnet_resetAccount` + re-bootstrap. `env.reset()` handles both + relay state. |
| napi-rs bindings | Medium | Replace child_process for faster relay commands |
| ~~Composed messages (lzCompose)~~ | ~~High~~ | **Promoted to MVP** — send_compose, clear_compose, relay compose detection + delivery |
| Forge in-EVM relay helper | Medium | PuenteRelay.sol contract for Solidity-native cross-chain tests |
| ~~`--simulate-cu-overhead`~~ | ~~Low~~ | **Removed from MVP.** CU burn loops are misleading (don't replicate real CPI depth patterns). Replaced by CU delta reporting: mock CU + devnet reference in `DeliveryResult`. |
| Wormhole adapter | **Very High** | Requires: (1) mock Wormhole Core Bridge program (VAA post/verify), (2) mock Guardian network (secp256k1 signing, 13/19 threshold), (3) NTT Transceiver mock, (4) application-level replay protection, (5) rate limiter testing, (6) fundamentally different relay model (Guardians observe + sign, not relay-picks-up), (7) consistency levels (instant/safe/finalized — affects Guardian signing timing and NTT rate limiter windows) |
| Hyperlane adapter | High | Mock Mailbox + ISM |
| Move VM runtimes | Medium | Research local validators |
| Web dashboard | Medium | Message status, relay logs UI |
| Docker distribution | Low | Pre-built image for CI |
| Fork mode | Medium | Fork devnet/mainnet, use real endpoints, only mock relayer |

---

## 10. Repository Structure

```
puente/
├── Cargo.toml                  (workspace)
├── puente.toml.example
├── README.md
├── LICENSE                     (MIT — Copyright (c) 2026 Juan Patricio Marchetto)
├── .github/workflows/
│   ├── ci.yml                  (build, test, validate oft-solana, benchmark startup)
│   └── release.yml             (publish crates.io + npm + mock .so artifact)
├── crates/
│   ├── puente/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs          (PuenteEnv)
│   │       ├── types.rs        (CrossChainMessage, MessageStatus, etc.)
│   │       ├── surfpool.rs     (Surfpool process management)
│   │       ├── anvil.rs        (Anvil management)
│   │       ├── lz_mock.rs      (LZ mock deploy + messagelib PDA bootstrap + outbox read)
│   │       ├── relay.rs        (relay: watcher tasks, delivery task, failure traps)
│   │       ├── ws_api.rs       (JSON-RPC 2.0 WebSocket server)
│   │       ├── process.rs      (PID files, SIGTERM, port check, killpg)
│   │       ├── config.rs       (puente.toml parsing)
│   │       └── error.rs        (PuenteError with thiserror, structured context)
│   └── puente-cli/
│       ├── Cargo.toml
│       └── src/
│           ├── main.rs         (anyhow for CLI errors)
│           └── commands/
│               ├── up.rs
│               ├── test.rs
│               ├── doctor.rs
│               ├── relay.rs
│               └── fidelity.rs
├── programs/                   (Anchor workspace)
│   ├── Anchor.toml
│   ├── Cargo.toml
│   ├── mock-endpoint/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── state.rs
│   │       └── instructions/
│   │           ├── initialize.rs    (+ messagelib PDA bootstrap, CU reference values in config)
│   │           ├── register_oapp.rs
│   │           ├── init_nonce.rs     (explicit nonce init — NOT lazy in send)
│   │           ├── send.rs          (nonce must exist, real GUID, fee transfer, remaining_accounts)
│   │           ├── quote.rs         (calibrated fee, remaining_accounts passthrough)
│   │           ├── mock_verify.rs   (create PayloadHash + increment inbound_nonce)
│   │           ├── clear.rs         (verify + close PayloadHash — OApp calls via one-way CPI)
│   │           ├── send_compose.rs  (ComposedMessageHash PDA — 6 seeds incl keccak256(message))
│   │           ├── clear_compose.rs (set received=true, NOT close — OApp calls in lzCompose)
│   │           ├── set_config.rs    (real interface, no-op)
│   │           ├── set_delegate.rs
│   │           ├── pause.rs
│   │           └── unpause.rs
│   └── (rogue endpoint: same mock-endpoint.so deployed at second address by puente — no separate program needed)
├── sdk/
│   ├── package.json
│   ├── src/
│   │   ├── index.ts
│   │   ├── env.ts             (PuenteEnv — create + attach)
│   │   ├── relay.ts           (builder pattern: when/once/thenFail/thenDrop)
│   │   ├── assertions.ts      (expect.delivered, expect.failed)
│   │   ├── rpc.ts             (JSON-RPC 2.0 client)
│   │   └── types.ts
│   └── tests/
├── examples/
│   ├── layerzero-oft/
│   │   ├── README.md
│   │   ├── puente.toml
│   │   ├── programs/
│   │   ├── contracts/
│   │   └── tests/
│   └── README.md
├── validation/
│   ├── devnet-dump/           (Task 0 artifacts)
│   └── oft-solana-compat/     (Task 3 — CI validation)
└── docs/
    ├── getting-started.md
    ├── fidelity.md            (fidelity table + graduate-to-testnet checklist + attack scenarios)
    ├── api-reference.md
    ├── ws-api-schema.md       (JSON-RPC 2.0 method definitions)
    ├── lz-endpoint-interface.md (CPI interface from Task 0)
    └── adding-a-protocol.md   (honest: requires new mock program, new relay, new verification primitives)
```

---

## 11. puente.toml Complete Schema

```toml
[general]
relay_mode = "auto"         # "auto" | "manual"
relay_delay_ms = 0          # delay before auto-delivery (0 = instant)

[solana]
runtime = "surfpool"        # only "surfpool" in MVP
rpc_port = 8899             # Surfpool RPC port
ws_port = 8900              # Surfpool WebSocket port
programs = [                # .so files to deploy via --legacy-anchor-compatibility
    "./target/deploy/my_oft.so"
]

[ethereum]
rpc_port = 8545             # Anvil port
chain_id = 31337            # Anvil chain ID

[lz]
solana_eid = 40168          # Solana devnet endpoint ID
ethereum_eid = 40161        # Ethereum Sepolia endpoint ID
mock_fee_lamports = 1000000 # fee returned by quote() (default 0.001 SOL)
endpoint_commit = ""        # LZ endpoint git commit hash (from Task 0)

[peers]
solana_to_ethereum = { peer_address = "" }  # EVM OFT address (hex, 0x-prefixed)
ethereum_to_solana = { peer_address = "" }  # Solana OFT program address (base58)

[compose]
# Account resolution strategy for lzCompose delivery:
# "auto" = try lz_receive_types, fall back to manual
# "manual" = use accounts_json file
account_resolver = "auto"
accounts_json = ""          # path to manual compose accounts (optional)

[ws_api]
port = 9876                 # JSON-RPC WebSocket API port
```

All fields have defaults. `puente.toml` is optional — `puente up` works with zero config using defaults.

---

## 12. Done Criteria for v0.1.0

1. `puente doctor` passes on clean machine (checks Surfpool version, Anvil, Solana CLI, ports)
2. `puente up` starts in **<15 seconds** (target), <30 seconds (hard limit). Surfpool + Anvil started concurrently
3. Real `oft-solana` example executes send/quote/register_oapp against mock without program modifications
4. EVM→Solana: relay calls mock_verify, directly invokes OApp's lz_receive, OApp calls clear()
5. Send Solana→EVM and EVM→Solana work end-to-end including lzCompose flow
6. All 8 MVP failure scenarios work with tests (happy path, compose happy path, drop, pause/resume, replay, peer mismatch, rogue endpoint, forged origin, compose failure)
7. Security notice emitted on every entry point. CI requires `--accept-fidelity-limits`. One-line reminder even with flag set
8. `npm install puente-sdk` works without `cargo install` (bundled binaries)
9. `PuenteEnv.create()` works in Vitest (auto-attach to running instance)
10. `env.reset()` resets chain state + relay state + re-bootstraps mock PDAs
11. `puente_health` returns accurate liveness status
12. Complete example with happy path + failure tests + compose tests
13. CI includes: build, unit tests, oft-solana validation, startup time benchmark
14. Mock .so + CLI binaries shipped as release artifacts
15. Published on crates.io and npm

---

## 13. License

```
MIT License
Copyright (c) 2026 Juan Patricio Marchetto
```
