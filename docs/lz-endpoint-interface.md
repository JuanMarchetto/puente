# LayerZero V2 Endpoint — CPI Interface Reference

**Source:** LZ v2 monorepo (`LayerZero-v2`, commit `c09287a`) + LZ devtools (`devtools`, commit `128b697`)
**Anchor version:** 0.31.1 (pinned in `Anchor.toml`)
**Endpoint Program ID:** `76y77prsiCMvXMjuoZ5VRrhG5qYBrUMYTE5WgHqgjEn6`
**Method:** Source code analysis of `endpoint-interface`, `endpoint` (real program), `oapp` (CPI wrapper), and `oft-solana` (example OApp)
**Devnet status:** All 50 most recent endpoint transactions on devnet failed (ComputeBudgetExceeded). Source code analysis used instead. Empirical verification deferred to Surfpool (Steps 8-9).

---

## 1. PDA Seeds (all confirmed from source)

All PDAs use **big-endian** for integer seeds. This is confirmed by:
- `src_eid.to_be_bytes()` and `dst_eid.to_be_bytes()` throughout
- `nonce.to_be_bytes()` in PayloadHash and Nonce seeds
- `index.to_be_bytes()` in ComposedMessageHash seeds

| PDA | Seeds | Program |
|-----|-------|---------|
| EndpointSettings | `[b"Endpoint"]` | Endpoint |
| OAppRegistry | `[b"OApp", oapp_pubkey]` | Endpoint |
| Nonce | `[b"Nonce", sender_pubkey, dst_eid_BE, receiver_32bytes]` | Endpoint |
| PendingInboundNonce | `[b"PendingNonce", receiver_pubkey, src_eid_BE, sender_32bytes]` | Endpoint |
| PayloadHash | `[b"PayloadHash", receiver_pubkey, src_eid_BE, sender_32bytes, nonce_BE]` | Endpoint |
| ComposedMessageHash | `[b"ComposedMessageHash", from_pubkey, to_pubkey, guid_32bytes, index_BE(u16), keccak256(message)]` | Endpoint |
| SendLibraryConfig | `[b"SendLibraryConfig", sender_pubkey, dst_eid_BE]` | Endpoint |
| DefaultSendLibraryConfig | `[b"SendLibraryConfig", dst_eid_BE]` | Endpoint |
| ReceiveLibraryConfig | `[b"ReceiveLibraryConfig", receiver_pubkey, src_eid_BE]` | Endpoint |
| DefaultReceiveLibraryConfig | `[b"ReceiveLibraryConfig", src_eid_BE]` | Endpoint |
| MessageLibInfo | `[b"MessageLib", messagelib_program_key]` | Endpoint |
| MessageLib PDA | `[b"MessageLib"]` | MessageLib program (NOT Endpoint) |
| Treasury | Not a PDA in real Endpoint — fees go to MessageLib | — |
| EventAuthority (Endpoint) | `[b"__event_authority"]` | Endpoint |
| EventAuthority (OApp) | `[b"__event_authority"]` | OApp program |

**Key endianness confirmation:** All integer seeds use `.to_be_bytes()` (big-endian). No exceptions found in source.

---

## 2. Account State Structs

All from `endpoint-interface/src/state.rs`:

```rust
#[account]
pub struct EndpointSettings {
    pub eid: u32,
    pub bump: u8,
    pub admin: Pubkey,
    pub lz_token_mint: Option<Pubkey>,
}

#[account]
pub struct OAppRegistry {
    pub delegate: Pubkey,
    pub bump: u8,
}

#[account]
pub struct Nonce {
    pub bump: u8,
    pub outbound_nonce: u64,
    pub inbound_nonce: u64,
}

#[account]
pub struct PendingInboundNonce {
    pub nonces: Vec<u64>,  // max 256
    pub bump: u8,
}

#[account]
pub struct PayloadHash {
    pub hash: [u8; 32],
    pub bump: u8,
}

#[account]
pub struct ComposeMessageState {
    pub received: bool,
    pub bump: u8,
}

#[account]
pub struct MessageLibInfo {
    pub message_lib_type: MessageLibType,   // enum { Send, Receive, SendAndReceive }
    pub bump: u8,                           // bump for this PDA (MessageLib seed on Endpoint)
    pub message_lib_bump: u8,               // bump for PDA on messagelib program itself
}

#[account]
pub struct SendLibraryConfig {
    pub message_lib: Pubkey,
    pub bump: u8,
}

#[account]
pub struct ReceiveLibraryConfig {
    pub message_lib: Pubkey,
    pub timeout: Option<ReceiveLibraryTimeout>,
    pub bump: u8,
}
```

Constants:
```rust
pub const EMPTY_PAYLOAD_HASH: [u8; 32] = [0u8; 32];
pub const NIL_PAYLOAD_HASH: [u8; 32] = [0xffu8; 32];
pub const DEFAULT_MESSAGE_LIB: Pubkey = Pubkey::new_from_array([0u8; 32]);
```

---

## 3. Instructions — Account Positions

### 3.1 `register_oapp`

**Caller:** OApp program (via CPI from `init_oft`)

Accounts (from `RegisterOApp` struct):
| # | Name | Type | Signer | Writable | Notes |
|---|------|------|--------|----------|-------|
| 0 | payer | Signer | ✓ | ✓ | Pays for PDA creation |
| 1 | oapp | Signer | ✓ | ✗ | The OApp's PDA, must sign |
| 2 | oapp_registry | PDA | ✗ | ✓ | `[b"OApp", oapp.key]`, init |
| 3 | system_program | Program | ✗ | ✗ | System program |
| 4 | event_authority | PDA | ✗ | ✗ | `[b"__event_authority"]` on Endpoint |
| 5 | program | Program | ✗ | ✗ | Endpoint program itself |

**Params:** `RegisterOAppParams { delegate: Pubkey }`
**CPI wrapper position check:** `oapp == accounts[2].key()` (endpoint_cpi.rs:24)

### 3.2 `init_nonce`

**Caller:** OApp delegate (direct call, NOT CPI)

Accounts (from `InitNonce` struct):
| # | Name | Type | Signer | Writable | Notes |
|---|------|------|--------|----------|-------|
| 0 | delegate | Signer | ✓ | ✓ | Must match OAppRegistry.delegate |
| 1 | oapp_registry | PDA | ✗ | ✗ | `[b"OApp", local_oapp]`, has_one = delegate |
| 2 | nonce | PDA | ✗ | ✓ | `[b"Nonce", local_oapp, remote_eid_BE, remote_oapp]`, init |
| 3 | pending_inbound_nonce | PDA | ✗ | ✓ | `[b"PendingNonce", local_oapp, remote_eid_BE, remote_oapp]`, init |
| 4 | system_program | Program | ✗ | ✗ | System program |

**Params:** `InitNonceParams { local_oapp: Pubkey, remote_eid: u32, remote_oapp: [u8; 32] }`

**Note:** This also creates a `PendingInboundNonce` PDA. The mock should create both, or omit PendingInboundNonce if we don't support out-of-order delivery.

### 3.3 `send`

**Caller:** OApp program (via CPI from OFT's `send`)

Accounts (from `Send` struct):
| # | Name | Type | Signer | Writable | Notes |
|---|------|------|--------|----------|-------|
| 0 | sender | Signer | ✓ | ✗ | OApp PDA |
| 1 | send_library_program | Unchecked | ✗ | ✗ | MessageLib program |
| 2 | send_library_config | PDA | ✗ | ✗ | `[b"SendLibraryConfig", sender, dst_eid_BE]` |
| 3 | default_send_library_config | PDA | ✗ | ✗ | `[b"SendLibraryConfig", dst_eid_BE]` |
| 4 | send_library_info | PDA | ✗ | ✗ | `[b"MessageLib", send_library_key]` (NOT writable) |
| 5 | endpoint | PDA | ✗ | ✗ | `[b"Endpoint"]` |
| 6 | nonce | PDA | ✗ | ✓ | `[b"Nonce", sender, dst_eid_BE, receiver]` |
| 7 | event_authority | PDA | ✗ | ✗ | `[b"__event_authority"]` on Endpoint |
| 8 | program | Program | ✗ | ✗ | Endpoint program itself |
| 9.. | remaining_accounts | | | | Passed to messagelib's send() |

**Params:** `SendParams { dst_eid: u32, receiver: [u8; 32], message: Vec<u8>, options: Vec<u8>, native_fee: u64, lz_token_fee: u64 }`

**Returns:** `MessagingReceipt { guid: [u8; 32], nonce: u64, fee: MessagingFee }`

**CPI wrapper position check:** `sender == accounts[1].key()` (endpoint_cpi.rs:52) — note: position 1 in remaining_accounts, which maps to account index 1 of the CPI accounts.

**OFT's remaining_accounts layout for send CPI:**
The OFT program passes `ctx.remaining_accounts` to `oapp::endpoint_cpi::send()`. These remaining_accounts contain ALL accounts for the Endpoint's `Send` instruction. Position 0 = sender (not in remaining_accounts as it's the first in the endpoint Send struct, but the CPI wrapper maps accounts differently).

Actually, from the `ConstructCPIContext` trait, the accounts array maps directly:
- `accounts[0]` → `sender`
- `accounts[1]` → `send_library_program`
- `accounts[2]` → `send_library_config`
- `accounts[3]` → `default_send_library_config`
- `accounts[4]` → `send_library_info`
- `accounts[5]` → `endpoint`
- `accounts[6]` → `nonce`
- `accounts[7]` → `event_authority`
- `accounts[8]` → `program` (Endpoint)
- `accounts[9..]` → remaining_accounts (for messagelib)

The CPI wrapper checks `sender == accounts[1].key()` which means accounts[1] in the array is the OApp's key (which is the sender). Wait, looking again at the CPI wrapper:

```rust
pub fn send(..., sender: Pubkey, accounts: &[AccountInfo], ...) {
    if sender != accounts[1].key() { // sender check
```

The `accounts` parameter IS `ctx.remaining_accounts` from the OFT. So `accounts[1]` is the 2nd element of the OFT's remaining_accounts — which must be the OApp (sender). This means the OFT's remaining_accounts are laid out as the `Send` struct expects, starting from position 0.

### 3.4 `quote`

**Caller:** OApp program (via CPI from OFT's `quote_send`)

Accounts (from `Quote` struct):
| # | Name | Type | Signer | Writable | Notes |
|---|------|------|--------|----------|-------|
| 0 | send_library_program | Unchecked | ✗ | ✗ | |
| 1 | send_library_config | PDA | ✗ | ✗ | `[b"SendLibraryConfig", sender, dst_eid_BE]` |
| 2 | default_send_library_config | PDA | ✗ | ✗ | `[b"SendLibraryConfig", dst_eid_BE]` |
| 3 | send_library_info | PDA | ✗ | ✗ | `[b"MessageLib", send_library_key]` |
| 4 | endpoint | PDA | ✗ | ✗ | `[b"Endpoint"]` |
| 5 | nonce | PDA | ✗ | ✗ | `[b"Nonce", sender, dst_eid_BE, receiver]` |
| 6.. | remaining_accounts | | | | For messagelib |

**Params:** `QuoteParams { sender: Pubkey, dst_eid: u32, receiver: [u8; 32], message: Vec<u8>, options: Vec<u8>, pay_in_lz_token: bool }`

**Returns:** `MessagingFee { native_fee: u64, lz_token_fee: u64 }`

**Note:** No event_authority in Quote struct (no `#[event_cpi]`). Wait, actually the interface has no event_cpi but let me verify... The Quote struct does NOT have `#[event_cpi]`. Confirmed — no event_authority needed for quote.

### 3.5 `clear`

**Caller:** OApp program (via CPI from OFT's `lz_receive`)

Accounts (from `Clear` struct + `get_accounts_for_clear`):
| # | Name | Type | Signer | Writable | Notes |
|---|------|------|--------|----------|-------|
| 0 | endpoint_program | Program | ✗ | ✗ | The endpoint program |
| 1 | receiver | Signer | ✓ | ✗ | OApp PDA (signs via PDA seeds) |
| 2 | oapp_registry | PDA | ✗ | ✗ | `[b"OApp", receiver]` |
| 3 | nonce | PDA | ✗ | ✓ | `[b"Nonce", receiver, src_eid_BE, sender]` |
| 4 | payload_hash | PDA | ✗ | ✓ | `[b"PayloadHash", receiver, src_eid_BE, sender, nonce_BE]`, close = endpoint |
| 5 | endpoint | PDA | ✗ | ✓ | `[b"Endpoint"]` (receives closed account lamports) |
| 6 | event_authority | PDA | ✗ | ✗ | `[b"__event_authority"]` on Endpoint |
| 7 | program | Program | ✗ | ✗ | Endpoint program itself |

Wait, the `get_accounts_for_clear` function returns:
```rust
vec![
    LzAccount { pubkey: endpoint_program, ... },   // 0: endpoint program
    LzAccount { pubkey: *receiver, ... },           // 1: receiver (OApp)
    LzAccount { pubkey: oapp_registry_account, },   // 2: OAppRegistry
    LzAccount { pubkey: nonce_account, ... },        // 3: Nonce
    LzAccount { pubkey: payload_hash_account, ... }, // 4: PayloadHash
    LzAccount { pubkey: endpoint_settings, ... },    // 5: EndpointSettings
    LzAccount { pubkey: event_authority, ... },      // 6: EventAuthority
    LzAccount { pubkey: endpoint_program, ... },     // 7: Endpoint program (again)
]
```

The Clear struct maps to:
- signer (index 1) = receiver
- oapp_registry (index 2)
- nonce (index 3)
- payload_hash (index 4)
- endpoint (index 5)
- event_authority (index 6) — from #[event_cpi]
- program (index 7)

Index 0 is the endpoint_program passed separately to `CpiContext::new()`.

**Params:** `ClearParams { receiver: Pubkey, src_eid: u32, sender: [u8; 32], nonce: u64, guid: [u8; 32], message: Vec<u8> }`

**Returns:** `[u8; 32]` (the payload hash)

**PayloadHash verification:** `hash_payload(guid, message) = keccak256(guid || message)`

**Close behavior:** PayloadHash account is closed, lamports returned to EndpointSettings PDA.

### 3.6 `send_compose`

**Caller:** OApp program (via CPI from OFT's `lz_receive`, if compose msg exists)

Accounts (from `get_accounts_for_send_compose`):
| # | Name | Source | Signer | Writable | Notes |
|---|------|--------|--------|----------|-------|
| 0 | endpoint_program | Program | ✗ | ✗ | |
| 1 | from | Signer | ✓ | ✗ | OApp PDA |
| 2 | payer | Signer | ✓ | ✓ | Pays for PDA creation (Pubkey::default() in resolution = payer at runtime) |
| 3 | compose_message | PDA | ✗ | ✓ | ComposedMessageHash PDA, init |
| 4 | system_program | Program | ✗ | ✗ | |
| 5 | event_authority | PDA | ✗ | ✗ | `[b"__event_authority"]` on Endpoint |
| 6 | program | Program | ✗ | ✗ | Endpoint program |

**PDA seeds (6 seeds):**
```
[b"ComposedMessageHash", from_pubkey, to_pubkey, guid, index.to_be_bytes(), keccak256(message)]
```

**Params:** `SendComposeParams { to: Pubkey, guid: [u8; 32], index: u16, message: Vec<u8> }`

### 3.7 `clear_compose`

**Caller:** OApp program (via CPI)

Accounts (from `get_accounts_for_clear_compose`):
| # | Name | Source | Signer | Writable | Notes |
|---|------|--------|--------|----------|-------|
| 0 | endpoint_program | Program | ✗ | ✗ | |
| 1 | to | Signer | ✓ | ✗ | Compose recipient |
| 2 | compose_message | PDA | ✗ | ✓ | ComposedMessageHash PDA |
| 3 | event_authority | PDA | ✗ | ✗ | |
| 4 | program | Program | ✗ | ✗ | Endpoint program |

**Params:** `ClearComposeParams { from: Pubkey, guid: [u8; 32], index: u16, message: Vec<u8> }`

**Behavior:** Sets `received = true` on ComposeMessageState. Does NOT close the account.

### 3.8 `set_delegate`

**Caller:** OApp program (via CPI)

Accounts:
| # | Name | Type | Signer | Writable | Notes |
|---|------|------|--------|----------|-------|
| 0 | oapp | Signer | ✓ | ✗ | OApp PDA |
| 1 | oapp_registry | PDA | ✗ | ✓ | `[b"OApp", oapp.key]` |
| 2 | event_authority | PDA | ✗ | ✗ | |
| 3 | program | Program | ✗ | ✗ | Endpoint program |

**Params:** `SetDelegateParams { delegate: Pubkey }` (note: uses `RegisterOAppParams` type alias)

### 3.9 `set_config`

**Caller:** OApp program or delegate (via CPI)

Accounts:
| # | Name | Type | Signer | Writable | Notes |
|---|------|------|--------|----------|-------|
| 0 | signer | Signer | ✓ | ✗ | OApp PDA or delegate |
| 1 | oapp_registry | PDA | ✗ | ✗ | `[b"OApp", oapp]` |
| 2 | message_lib_info | PDA | ✗ | ✗ | `[b"MessageLib", message_lib.key]` |
| 3 | message_lib | PDA | ✗ | ✗ | `[b"MessageLib"]` on messagelib program |
| 4 | message_lib_program | Unchecked | ✗ | ✗ | |
| 5.. | remaining_accounts | | | | For messagelib |

**Params:** `SetConfigParams { oapp: Pubkey, lib: Pubkey, params: ConfigParams }` (from messagelib_interface)

### 3.10 `verify` (real Endpoint only — mock replaces with `mock_verify`)

Not needed for mock. Included for reference.

Accounts:
| # | Name | Type | Signer | Writable | Notes |
|---|------|------|--------|----------|-------|
| 0 | receive_library | Signer | ✓ | ✗ | MessageLib PDA |
| 1 | receive_library_config | PDA | ✗ | ✗ | |
| 2 | default_receive_library_config | PDA | ✗ | ✗ | |
| 3 | nonce | PDA | ✗ | ✓ | |
| 4 | pending_inbound_nonce | PDA | ✗ | ✓ | |
| 5 | payload_hash | PDA | ✗ | ✓ | Must already exist (created by init_verify) |
| ... | event_authority, program | | | | |

### 3.11 `init_verify` (real Endpoint only — mock replaces with `mock_verify`)

Creates PayloadHash PDA with `EMPTY_PAYLOAD_HASH` initially. The `verify` instruction then sets the actual hash.

For the mock: `mock_verify` combines both — creates PayloadHash and sets hash in one instruction.

---

## 4. GUID Computation (confirmed from source)

```rust
// endpoint/src/instructions/oapp/send.rs:162-180
pub fn get_guid(
    nonce: u64,
    src_eid: u32,
    sender: Pubkey,       // OApp program address, NOT payer
    dst_eid: u32,
    receiver: [u8; 32],
) -> [u8; 32] {
    keccak256(
        nonce.to_be_bytes()
        || src_eid.to_be_bytes()
        || sender.to_bytes()
        || dst_eid.to_be_bytes()
        || receiver
    )
}
```

**Confirmed:** Uses `anchor_lang::solana_program::keccak::hash`, concatenation order is nonce→src_eid→sender→dst_eid→receiver, all integers big-endian.

---

## 5. PayloadHash Computation (confirmed from source)

```rust
// endpoint-interface/src/instructions/oapp/clear.rs:49-51
pub fn hash_payload(guid: &[u8; 32], message: &[u8]) -> [u8; 32] {
    hashv(&[&guid[..], &message[..]]).to_bytes()
}
```

Uses `solana_keccak_hasher::hashv` which is keccak256 of concatenated slices.

**Formula:** `keccak256(guid || message)`

---

## 6. OFT's `endpoint_program` Configuration

From `init_oft.rs`:
```rust
ctx.accounts.oft_store.endpoint_program =
    if let Some(endpoint_program) = params.endpoint_program {
        endpoint_program  // ← Custom endpoint (our mock)
    } else {
        ENDPOINT_ID       // ← Default real endpoint
    };
```

The OFT stores `endpoint_program` in `OFTStore` and uses it for ALL subsequent CPIs (send, quote, clear, send_compose, clear_compose, register_oapp). This is the mechanism that allows the mock to work — just pass the mock's program ID during `init_oft`.

---

## 7. `lz_receive_types` — Account Resolution

From `oft-solana/programs/oft/src/instructions/lz_receive_types.rs`:

The `lz_receive_types` instruction returns `Vec<LzAccount>` describing all accounts needed for `lz_receive`:

```
Position 0:  payer (signer, writable) — Pubkey::default() (filled at runtime)
Position 1:  peer PDA (writable)
Position 2:  oft_store PDA (writable)
Position 3:  token_escrow (writable)
Position 4:  to_address (wallet, read-only) — derived from message
Position 5:  token_dest (ATA of to_address, writable) — derived
Position 6:  token_mint (writable)
Position 7:  mint_authority (read-only) — from token_mint.mint_authority
Position 8:  token_program (read-only)
Position 9:  associated_token_program (read-only)
Position 10: system_program (read-only)
Position 11: event_authority on OApp (read-only)
Position 12: OApp program (read-only)

Remaining accounts 0..7: accounts for clear() — from get_accounts_for_clear()
Remaining accounts 7..14: accounts for send_compose() — from get_accounts_for_send_compose() (only if compose msg exists)
```

**Clear accounts** (from `get_accounts_for_clear`):
```
0: endpoint_program (read-only)
1: receiver/OApp (read-only)
2: OAppRegistry PDA (read-only)
3: Nonce PDA (writable)
4: PayloadHash PDA (writable)
5: EndpointSettings PDA (writable)
6: EventAuthority on Endpoint (read-only)
7: endpoint_program again (read-only)
```

**LzAccount struct:**
```rust
pub struct LzAccount {
    pub pubkey: Pubkey,
    pub is_signer: bool,
    pub is_writable: bool,
}
```

Borsh-serialized as `Vec<LzAccount>` in simulateTransaction returnData.

**V1 vs V2:** The example OFT implements `lz_receive_types` (V1). V2 (`lz_receive_types_info` / `lz_receive_types_v2`) is an extension for ALTs and multi-instruction execution. V1 is sufficient for standard OFTs.

---

## 8. OFT `send` — Full Account Layout

The OFT's `Send` instruction takes these explicit accounts:
```
0: signer (payer)
1: peer PDA
2: oft_store PDA
3: token_source (user's token account)
4: token_escrow
5: token_mint
6: token_program
```

Then `ctx.remaining_accounts` contains accounts for the Endpoint `send` CPI:
```
remaining[0]: endpoint_program
remaining[1]: sender (OApp/oft_store PDA) — validated by CPI wrapper
remaining[2]: send_library_program
remaining[3]: send_library_config PDA
remaining[4]: default_send_library_config PDA
remaining[5]: send_library_info PDA
remaining[6]: endpoint PDA
remaining[7]: nonce PDA
remaining[8]: event_authority on Endpoint
remaining[9]: endpoint_program (again, for CPI context)
remaining[10..]: messagelib remaining_accounts
```

**Important:** The OFT validates `ctx.accounts.oft_store.key() == ctx.remaining_accounts[1].key()` (send.rs:126) — position 1 of remaining_accounts must be the OApp.

---

## 9. OFT `lz_receive` — Account Layout (for Executor/Relay)

The OFT's `LzReceive` instruction has explicit accounts:
```
0: payer (signer, writable)
1: peer PDA (writable)
2: oft_store PDA (writable)
3: token_escrow (writable)
4: to_address (CHECK)
5: token_dest (init_if_needed ATA)
6: token_mint (writable)
7: mint_authority (optional)
8: token_program
9: associated_token_program
10: system_program
11: event_authority on OApp
12: OApp program
```

Then `ctx.remaining_accounts`:
```
remaining[0..Clear::MIN_ACCOUNTS_LEN]: accounts for clear() CPI
remaining[Clear::MIN_ACCOUNTS_LEN..]: accounts for send_compose() CPI (if compose msg)
```

`Clear::MIN_ACCOUNTS_LEN` = number of accounts in Clear struct (including event_authority + program) = ~8 accounts.

**The relay/executor invokes lz_receive DIRECTLY on the OApp** — not through the Endpoint. This is the same as production behavior.

---

## 10. Discriminators

All instructions use Anchor's default discriminator: `sha256("global:<instruction_name>")[0..8]`.

Since the mock uses the same Anchor version (0.31.1) and the same instruction names, discriminators should match. However, names must match exactly:
- `register_oapp` (not `registerOapp`)
- `send`
- `quote`
- `clear`
- `send_compose`
- `clear_compose`
- `init_nonce`
- `set_delegate`
- `set_config`

**For `mock_verify`:** This is a mock-only instruction — discriminator doesn't matter since no real program calls it.

**Verification needed:** Build the mock, compare discriminators via IDL. If any mismatch, use `#[instruction(discriminator = [...])]`.

---

## 11. `send()` Behavior in Real Endpoint

1. Increment `nonce.outbound_nonce`
2. Compute GUID (see Section 4)
3. Build Packet struct
4. Assert send library (validate MessageLibInfo)
5. CPI to messagelib's `send()` with remaining_accounts
6. Emit `PacketSentEvent { encoded_packet, options, send_library }`
7. Return `MessagingReceipt { guid, nonce, fee }`

**For mock:** Skip steps 4-5 (no real messagelib). Accept remaining_accounts but ignore them. Transfer native_fee to Treasury PDA. Write Outbox PDA for relay detection.

---

## 12. Nonce Management

- **Outbound:** Incremented in `send()`. Nonce PDA must exist (created by `init_nonce`).
- **Inbound:** Managed by `verify()` / `init_verify()` in real endpoint. For mock: `mock_verify` increments `inbound_nonce` and enforces sequential ordering.
- **PendingInboundNonce:** Used for out-of-order delivery in real endpoint. Mock can skip this.

---

## 13. Fee Handling

- Real: `send()` passes fee to MessageLib, which handles payment
- Mock: `send()` transfers `native_fee` (from params) to Treasury PDA via SOL transfer
- `quote()` returns configurable fee (default: 1,000,000 lamports)

---

## 14. CU Measurements

**NOT MEASURED.** All 50 recent devnet transactions failed. CU reference values will need to be captured when a successful deployment is available, or estimated from the instruction complexity.

**Estimates from source analysis:**
- `register_oapp`: ~30K CU (1 PDA init)
- `init_nonce`: ~40K CU (2 PDA inits)
- `send`: ~80-120K CU (nonce update, GUID compute, messagelib CPI, event emit)
- `quote`: ~40-60K CU (read-only, no state changes besides messagelib CPI)
- `clear`: ~30-40K CU (hash verify, close account)
- `init_verify` + `verify`: ~50-70K CU combined
- Full `lz_receive` flow (OApp + clear CPI): ~150-250K CU

These are rough estimates. Real measurements needed.

---

## 15. Surfpool Validation Results (Steps 8-9) — ALL PASSED ✓

Tested on Surfpool 1.0.0-rc1, SVM 3.0.6, port 8999.

### Day 1 — simulateTransaction ✓
- [x] Start Surfpool — `surfpool start --no-tui --no-studio --no-deploy --offline`
- [x] simulateTransaction returns accounts metadata (confirmed: `result.value.accounts` available)
- [x] simulateTransaction returns `unitsConsumed` (confirmed: 150 CU for system transfer)
- [x] Logs available in simulation result

### Day 1 — Direct Invoke ✓
- [x] Direct SOL transfer works (basic invoke pattern)
- [x] WebSocket subscriptions work (`onAccountChange` fires on state change)
- [x] `surfnet_resetAccount` RPC method available and operational
- [x] **Same .so at two addresses: WORKS** — Deployed LZ endpoint-mock at `HfhDvo...` and `33mtmZ...` simultaneously. Rogue endpoint pattern confirmed viable.

### Known issue
- Surfpool crashed once during rapid sequential program deploys (connection reset). Restart + retry succeeded. May need brief delay between deploys in `puente up`.

---

## 16. Mock Simplifications vs Real Endpoint

| Feature | Real Endpoint | Mock | Impact |
|---------|--------------|------|--------|
| MessageLib CPI | Full ULN302 → DVN → Executor chain | No-op, accept remaining_accounts | Fees not realistic |
| DVN verification | Multi-party verification | None | CRITICAL fidelity gap |
| ReceiveLibrary validation | Checks lib + timeout | None | No receive lib config needed |
| PendingInboundNonce | Supports out-of-order | Sequential only | Minor — OFTs use sequential |
| Fee payment | Through MessageLib | Direct SOL transfer to Treasury | Different flow, same effect |
| PacketSentEvent | Emitted by Endpoint | Outbox PDA instead (for relay detection) | Mock-only mechanism |
| Encoded packet | Full LZ packet encoding | Not needed (relay reads Outbox) | Internal detail |
| lz_token_fee | Supported | Ignored (0 always) | Minor — rarely used |

---

## Source Files Referenced

- `LayerZero-v2/packages/layerzero-v2/solana/anchor-latest/programs/endpoint-interface/src/` — Interface definitions
- `LayerZero-v2/packages/layerzero-v2/solana/programs/programs/endpoint/src/` — Real implementation
- `LayerZero-v2/packages/layerzero-v2/solana/anchor-latest/libs/oapp/src/endpoint_cpi.rs` — CPI wrapper
- `devtools/examples/oft-solana/programs/oft/src/` — OFT example
- `devtools/examples/oft-solana/programs/endpoint-mock/src/` — Existing mock (only register_oapp)
