# Puente Architecture

Puente is a local cross-chain testing environment for LayerZero V2 OFT bridges on Solana.

## Component Diagram

```
+-------------------+     +------------------+
|    Surfpool       |     |      Anvil       |
|  (Local Solana)   |     |   (Local EVM)    |
|  :8899 RPC        |     |  :8545 RPC       |
|  :8900 WS         |     |  :8546 WS        |
+--------+----------+     +--------+---------+
         |                          |
         v                          v
+--------+----------+     +--------+---------+
| Solana Watcher    |     |  EVM Watcher     |
| (WS subscription) |     |  (eth_getLogs)   |
| Parses PacketSent |     | Parses PacketSent|
| from program logs |     | from event topics|
+---------+---------+     +---------+--------+
          |                         |
          +----------+  +-----------+
                     |  |
                     v  v
              +------+--+------+
              |   Relay Engine  |
              |                 |
              | - Message queue |
              | - Trap matching |
              | - Watermark dedup|
              | - Auto/Manual   |
              +--------+--------+
                       |
            +----------+----------+
            |                     |
            v                     v
   +--------+-------+    +-------+--------+
   | Solana Delivery |    | EVM Delivery   |
   | (mock_verify +  |    | (lzReceive     |
   |  lz_receive)    |    |  on Mock.sol)  |
   +--------+--------+    +-------+--------+
            |                      |
            v                      v
   +--------+--------+    +-------+--------+
   | OFT Program     |    | OFT Contract   |
   | (on Surfpool)   |    | (on Anvil)     |
   +-----------------+    +----------------+

              +------------------+
              |   WS API Server  |
              |   :9876          |
              | JSON-RPC 2.0    |
              +--------+---------+
                       |
            +----------+----------+
            |                     |
     +------+------+    +--------+-------+
     | puente CLI  |    | TypeScript SDK |
     +-------------+    +----------------+
```

## Message Flow: EVM → Solana

```
1. User calls send() on EVM OFT contract → EndpointV2Mock.sol emits PacketSent event
2. EVM Watcher polls eth_getLogs, parses PacketSent topic (keccak256)
3. Watcher extracts: nonce, srcEid, sender, dstEid, receiver, guid, message
4. CrossChainMessage sent to Relay via mpsc channel
5. Relay checks: dedup (watermark) → mode (Auto/Manual) → traps
6. If Auto + no traps: Relay calls deliver_evm_to_solana()
7. Delivery:
   a. Resolve OApp program ID from receiver account's owner on Surfpool
   b. Call mock_verify (creates PayloadHash PDA, increments inbound nonce)
   c. Call lz_receive_types (simulation) → get required accounts list
   d. Replace accounts[0] with real payer
   e. Build lz_receive instruction with all accounts
   f. Send transaction to Surfpool
8. OFT program's lz_receive:
   a. Validates peer (sender == registered peer for srcEid)
   b. Calls endpoint.clear() (verifies PayloadHash matches)
   c. Converts amount_sd → amount_ld via sd2ld()
   d. Mints tokens (Native) or unlocks from escrow (Adapter)
   e. Optionally calls send_compose() for compose messages
   f. Emits OFTReceived event
```

## Message Flow: Solana → EVM

```
1. User calls send() on Solana OFT → CPI to mock endpoint → PacketSent in program logs
2. Solana Watcher parses transaction logs for PacketSent discriminator (0x585b2143f87aad33)
3. Watcher extracts packet fields from Borsh-encoded event data
4. CrossChainMessage sent to Relay
5. Relay routes to deliver_solana_to_evm()
6. Delivery:
   a. ABI-encode lzReceive(address, uint32, bytes32, uint64, bytes32, bytes) calldata
   b. Send transaction to Anvil via cast send
7. EndpointV2Mock.sol:
   a. Checks nonce is sequential
   b. Forwards to receiver.lzReceive() via try/catch
   c. Emits PacketDelivered event
```

## PDA Seed Reference

### Mock Endpoint PDAs

| Account | Seed | Program |
|---------|------|---------|
| Endpoint | `[b"Endpoint"]` | mock_endpoint |
| OAppRegistry | `[b"OApp", oapp_pubkey]` | mock_endpoint |
| Nonce | `[b"Nonce", oapp, remote_eid_BE, remote_oapp]` | mock_endpoint |
| PendingNonce | `[b"PendingNonce", oapp, remote_eid_BE, remote_oapp]` | mock_endpoint |
| PayloadHash | `[b"PayloadHash", oapp, src_eid_BE, sender, nonce_BE]` | mock_endpoint |
| Treasury | `[b"Treasury"]` | mock_endpoint |
| SendLibConfig | `[b"SendLibraryConfig", oapp, eid_BE]` | mock_endpoint |
| MessageLibInfo | `[b"MessageLib", lib_pubkey]` | mock_endpoint |
| EventAuthority | `[b"__event_authority"]` | mock_endpoint |

### OFT PDAs (varies by implementation)

| Account | Seed (Official/Zeus) | Seed (Frax) | Program |
|---------|---------------------|-------------|---------|
| OFTStore/Config | `[b"OFT", escrow]` | `[b"Oft", token_mint_or_escrow]` | OFT |
| LzReceiveTypes | `[b"LzReceiveTypes", oft_store]` | `[b"LzReceiveTypes", oft_config]` | OFT |
| Peer | `[b"Peer", oft_store, dst_eid_BE]` | `[b"Peer", oft_config, dst_eid_BE]` | OFT |
| EnforcedOptions | `[b"EnforcedOptions", oft_store, dst_eid_BE]` | `[b"EnforcedOptions", oft_config, dst_eid_BE]` | OFT |

**Note**: All EID values in PDA seeds are **big-endian** (`.to_be_bytes()`).

## CPI Compatibility

### ConstructCPIContext Mapping

LayerZero's Solana SDK uses `ConstructCPIContext` which maps `remaining_accounts` to CPI context:
- `accounts[0]` = target program (CPI program ID)
- `accounts[1..]` = struct fields in declaration order

For `RegisterOApp`:
```
remaining_accounts:
  [0] endpoint_program (CPI target)
  [1] payer
  [2] oapp (OFT store/config PDA)
  [3] oapp_registry PDA
  [4] system_program
  [5] event_authority PDA
  [6] endpoint_program (self-reference)
```

### LzReceiveParams Borsh Layout

```
src_eid:    u32        (4 bytes, LE)
sender:     [u8; 32]   (32 bytes)
nonce:      u64        (8 bytes, LE)
guid:       [u8; 32]   (32 bytes)
message:    Vec<u8>    (4 byte LE length + data)
extra_data: Vec<u8>    (4 byte LE length + data)
```

Total minimum: 84 bytes (empty message + extra_data). With Anchor discriminator: 92 bytes.

## Mock Fidelity Gaps

The mock endpoint simulates LayerZero V2 enough for OFT testing, but does NOT replicate:

| Feature | Real Endpoint | Mock | Impact |
|---------|--------------|------|--------|
| DVN verification | Multi-DVN with configurable security stack | No DVN at all — messages are auto-verified | Cannot test DVN configuration issues |
| Message libraries | ULN302, versioned, upgradeable | Single hardcoded mock | Cannot test library selection/migration |
| Fee estimation | Dynamic fees based on gas price, DVN costs | Fixed `quote_fee_lamports` | Fee amounts don't reflect real costs |
| Worker/Executor | Off-chain infrastructure | Puente relay handles delivery | Cannot test executor behavior |
| Ordered delivery | Strict nonce ordering with `skip()` recovery | Monotonic watermark, no ordering enforcement | Cannot test deadlock/skip scenarios |
| Treasury | Fee collection and distribution | No-op treasury PDA | Cannot test fee withdrawal |
| LayerZero Token | LZ token fees | Not supported | Cannot test LZ token fee path |
| Cross-chain compose | Full lzCompose flow through endpoint | Relay annotates compose status | Compose is only partially tested |
| Gas estimation | Real CU/gas metering | CU from Surfpool (varies from mainnet) | CU numbers are not predictive |

### What IS accurately simulated

- `register_oapp` — creates OAppRegistry PDA with correct structure
- `init_nonce` — creates Nonce + PendingNonce PDAs
- `mock_verify` — creates PayloadHash, increments inbound nonce
- `clear()` — verifies PayloadHash against provided message
- `send()` — emits PacketSent with correct LZ V2 packet format
- PDA seeds — all seeds match the real endpoint exactly
- CPI interface — all CPI calls use the same Anchor interface as the real endpoint
- Borsh serialization — all data structures match exactly

### Recommended test strategy

1. **Unit/integration tests**: Run against Puente (fast, deterministic)
2. **Smoke tests**: Run against testnet (validates real DVN, real fees)
3. **Security tests**: Run against Puente (failure injection not possible on testnet)
