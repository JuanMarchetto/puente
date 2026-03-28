# Security Testing Playbook

How to use Puente for security auditing of LayerZero V2 OFT bridges.

---

## Overview

Puente's failure injection system lets you simulate attack scenarios that are impossible to test on devnet/testnet without controlling the LayerZero infrastructure. Each test pattern below targets a specific security property of the OFT.

## Test Patterns

### Pattern 1: Peer Validation Bypass (ForgeOrigin)

**Security property**: OApp must reject messages from unregistered peers.

**Setup**:
1. Deploy OFT with peer set to `sender_A` on chain with eid `40231`
2. Send a legitimate message from `sender_A` (should succeed)

**Attack**:
```bash
# Forge the sender to an unregistered address
puente relay when --target "*" --action '{"forge_origin":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}' --one-shot
```

Then trigger a message.

**Expected**: OApp's `lz_receive` rejects the forged sender — the peer check in the OApp should compare `origin.sender` against the registered peer for `origin.srcEid` and revert.

**BUG if**: The OApp accepts the message from the forged sender. This means:
- The peer validation is missing or bypassable
- An attacker controlling the Executor could deliver forged messages
- **Severity**: Critical (fund theft via arbitrary cross-chain messages)

**What to check in the OApp**:
```rust
// The OApp should have something like:
let peer = get_peer(origin.src_eid)?;
require!(origin.sender == peer, OftError::InvalidPeer);
```

### Pattern 2: Endpoint Trust Violation (DeliverViaRogue)

**Security property**: OApp must only accept messages from the registered endpoint.

**Setup**:
1. Deploy OFT registered with the mock endpoint (program ID X)
2. Send a legitimate message (should succeed)

**Attack**:
```bash
puente relay when --target "*" --action "deliver_via_rogue" --one-shot
```

Then trigger a message. Puente creates PayloadHash under a random program ID (not the registered endpoint).

**Expected**: The OApp's `clear()` CPI targets the real endpoint → no PayloadHash PDA exists there → transaction reverts.

**BUG if**: The OApp processes the message without verifying the endpoint.  This means:
- The OApp doesn't CPI to the correct endpoint for clear()
- The endpoint_program account is not properly validated
- **Severity**: Critical (bypass verification entirely)

**What to check in the OApp**:
```rust
// The endpoint_program account should be validated:
// 1. Stored in OApp config during registration
// 2. Checked against the passed-in endpoint program
let stored_endpoint = oapp_config.endpoint_program;
require!(ctx.accounts.endpoint.key() == stored_endpoint);
```

### Pattern 3: Nonce Replay Attack

**Security property**: Each nonce must only be processed once.

**Setup**:
1. Send message with nonce=1 → delivered successfully
2. Save the message details (src_eid, sender, nonce, guid, payload)

**Attack**: Attempt to re-deliver the same message.

```bash
# Snapshot before delivery
puente relay snapshot

# Deliver message (nonce=1)
# ... triggers normally ...

# Try to deliver same nonce again
# This requires manual mode or restarting watchers
```

**Expected**: `mock_verify` rejects the duplicate nonce (inbound nonce already advanced past 1).

**BUG if**: The nonce is accepted twice:
- Double-spending is possible (mint tokens twice for one burn)
- **Severity**: Critical (infinite mint)

### Pattern 4: Decimal Manipulation (OFT-Specific)

**Security property**: Token amounts must not gain precision during cross-chain transfer.

**Setup**:
1. Check OFT's shared decimals vs local decimals
2. Compute `ld2sd_rate = 10^(local_decimals - shared_decimals)`

**Attack**: Send amounts that exploit rounding.

```
# If local=9, shared=6, ld2sd_rate=1000
# Send 999 local units → should round to 0 shared units
# Send 1000 local units → should be 1 shared unit
# Send 1001 local units → should still be 1 shared unit (dust lost)
```

**Expected**: Amount received ≤ amount sent (no inflation).

**BUG if**: The receiver gets more tokens than the sender burned:
- Rounding up instead of down
- `ld2sd_rate` computed incorrectly
- Mint decimal manipulation (see ZealynxSecurity C-01 audit finding)
- **Severity**: Critical (inflation attack)

**What to check**:
```rust
// Conversion should truncate, not round up:
let sd_amount = ld_amount / ld2sd_rate;  // truncating division
let dust = ld_amount % ld2sd_rate;       // dust stays on source
```

### Pattern 5: Payload Manipulation

**Security property**: PayloadHash must prevent message tampering.

**Setup**: The relay normally delivers messages faithfully. To test tampering, modify the relay behavior (requires code change or custom trap).

**Attack concept**: Change the payload bytes between `mock_verify` and `lz_receive`. The PayloadHash PDA stores `keccak256(guid || original_message)`. When the OApp calls `clear()`, it passes the modified message. The hash won't match.

**Expected**: `clear()` on the mock endpoint rejects the modified payload (hash mismatch).

**BUG if**: Modified payload passes clear():
- PayloadHash not checked
- Hash computed incorrectly
- **Severity**: High (message integrity violation)

### Pattern 6: Access Control — Direct lz_receive

**Security property**: Only the endpoint should be able to call lz_receive on the OApp.

**Attack**: Call `lz_receive` directly on the OApp, bypassing the endpoint entirely.

```bash
# Build a raw transaction calling lz_receive on the OFT program directly
# without going through the mock endpoint's mock_verify first
```

**Expected**: The OApp checks that the caller is the registered endpoint and rejects direct calls.

**BUG if**: Anyone can call lz_receive:
- No caller validation
- Endpoint program check missing
- **Severity**: Critical (arbitrary message injection)

### Pattern 7: Rate Limiting Verification

**Security property**: OFTs with rate limits should enforce them correctly.

**Attack**: Send 100 messages in rapid succession.

```bash
# Use Auto mode with no traps — all messages deliver immediately
for i in $(seq 1 100); do
  cast send <OFT> "send(...)" ... --rpc-url http://127.0.0.1:8545
done
```

**Expected**: If the OFT has rate limiting, deliveries past the limit should fail with a specific error.

**BUG if**: Rate limiting is not enforced:
- Missing rate limit check in lz_receive
- Rate limit only checked on send() but not receive()
- **Severity**: Medium (can drain liquidity faster than intended)

### Pattern 8: Compose Message Failure

**Security property**: OApp should handle partial delivery (lz_receive succeeds but compose fails) gracefully.

**Attack**:
```bash
puente relay when --target "*" --action "fail_compose" --one-shot
```

**Expected**: lz_receive executes (tokens transferred), but compose step is skipped. OApp state should be consistent — no tokens locked in limbo.

**BUG if**: Tokens are locked or state is inconsistent after compose failure.

---

## Bug Report Preparation

When you find a bug, prepare a report following this structure:

### 1. Classify Severity

| Severity | Impact |
|----------|--------|
| Critical | Direct fund loss, infinite mint, bypass all security |
| High | Fund loss under specific conditions, integrity violation |
| Medium | DOS, rate limit bypass, information leak |
| Low | Non-exploitable edge case, cosmetic security issue |

### 2. Write the PoC

The PoC must be reproducible by someone with:
- The exact same tool versions
- No special environment setup beyond Puente

Include:
- All configuration files
- All deployment commands
- The exact sequence of operations
- Expected vs actual output (with logs/tx hashes)
- Why this constitutes a vulnerability (not just a bug)

### 3. Double-Check Before Submitting

Before submitting to any bug bounty:

1. **Verify on testnet**: If possible, reproduce on the project's testnet deployment
2. **Check known issues**: Search the project's GitHub issues and past audits
3. **Check mock fidelity**: Ensure the bug isn't caused by a Puente mock limitation
4. **Get a second opinion**: Have another developer review the PoC
5. **Read the bounty scope carefully**: Some bounties exclude OFT-level bugs

### 4. Bounty Targets Quick Reference

| Project | Platform | Max Payout | Solana OFT in Scope |
|---------|----------|-----------|-------------------|
| LayerZero | Immunefi | $15M (OFT=Low) | Yes |
| Ondo Finance | Immunefi | $1M (full severity) | Yes (OndoMintBurnAdapter) |
| Frax Finance | Self-run | $10M | Yes (frax-oft-solana) |
| Stargate | Immunefi | $10M | No (EVM only) |
| Ethena | Immunefi | $3M | No (EVM only) |

---

## Phase 2 Findings: Cross-Project Analysis

### Frax OFT Deviations (Medium Severity)

Frax's OFT is a **substantial fork** of the LayerZero reference implementation with these security-relevant deviations:

1. **No inbound rate limiter** — compromised DVN can mint unlimited tokens
2. **No pause mechanism** — cannot halt bridge in emergency
3. **Non-saturating arithmetic** in rate limiter refill — potential DoS with extreme config
4. **Different PDA seed** (`b"Oft"` vs `b"OFT"`) — Puente must handle both
5. **`mint_to` instruction** — additional attack surface for external minting
6. **Single-step admin transfer** — no 2-step confirmation

None of these enable direct exploitation. They reduce defense-in-depth compared to the reference implementation.

### Zeus zBTC: No Deviations

Zeus zBTC is a **byte-for-byte clone** of the official LayerZero OFT. All safety mechanisms intact.

### Shared Vulnerability: Unchecked `sd2ld` Multiplication

All three implementations (official, Frax, Zeus) use `amount_sd * self.ld2sd_rate` without `checked_mul`. All three have `overflow-checks = true` in `[profile.release]`, which causes a panic (safe) on overflow. If this flag were removed, the multiply would silently wrap — this is the #1 thing to verify when auditing any OFT fork.

### Pattern: OFT Forks Drift from Reference

Frax demonstrates that production OFT forks can diverge significantly from the reference. Key areas to audit in any fork:
1. Rate limiter architecture (single vs dual)
2. Pause mechanism presence
3. Arithmetic safety (saturating vs unchecked)
4. Additional minting/admin capabilities
5. PDA seed changes

### Testing Guide for New OFT Targets

When testing a new OFT with Puente:

1. **Check `Cargo.toml`** for `overflow-checks = true`
2. **Check OFT_SEED** — `b"OFT"`, `b"Oft"`, or something else?
3. **Check `lz_receive`** for pause check and inbound rate limit
4. **Check rate limiter arithmetic** for `saturating_mul`/`saturating_add`
5. **List all instructions** — any extra admin/mint capabilities?
6. **Run the full test matrix** from the `/puente-testing` skill
