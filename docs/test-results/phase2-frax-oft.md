# Phase 2 Test Results: Frax Finance OFT (frax-oft-solana)

**Date**: 2026-03-27
**Target**: `FraxFinance/frax-oft-solana` (commit: latest main)
**Bounty**: Up to $10M (self-run, 10% of exploit value)
**Program ID**: `DBQQ2NrApPx8uarKmBtZGTg6jsPk4ya2Mi2hRKZvV2tY`
**Tokens**: FRAX, FXS, sFRAX, FPI, frxETH, sfrxETH (6 deployments, single program)

## Code Review Summary

### Architecture

Frax OFT is a **fork** of the LayerZero reference OFT (`devtools/examples/oft-solana`) with these modifications:
- Custom `OftConfig` (vs `OFTStore` in official)
- `Peer` (vs `PeerConfig` in official)
- Added `mint_to` instruction for external minting
- Added `set_mint_authority` for configurable mint control
- Added `transfer_admin` for admin transfer
- Removed `set_pause`, `withdraw_fee`, TVL tracking
- Single bidirectional rate limiter (vs separate inbound/outbound)

### Critical Deviations from Official LZ OFT

| Feature | Official LZ OFT | Frax OFT | Security Impact |
|---------|-----------------|----------|-----------------|
| OFT PDA seed | `b"OFT"` | `b"Oft"` | None (naming) |
| Inbound rate limiter | `inbound_rate_limiter.try_consume()` | **MISSING** | Medium |
| Outbound rate limiter | `outbound_rate_limiter.try_consume()` | `rate_limiter.try_consume()` on send | Same |
| Receive refill | `outbound_rate_limiter.refill()` | `rate_limiter.refill()` | Same |
| Pause mechanism | `paused` field + `set_pause` | **MISSING** | Medium |
| TVL tracking | `tvl_ld` field | **MISSING** | Low (observability) |
| Fee system | `default_fee_bps` per peer | **MISSING** | Design choice |
| Rate limiter arithmetic | `saturating_mul`/`saturating_add` | Plain `+`/`*` | Low (DoS) |
| Overflow checks | `overflow-checks = true` | `overflow-checks = true` | Same |
| Admin transfer | Delegate pattern | Single-step `transfer_admin` | Low |
| External minting | Not available | `mint_to` instruction | Additional attack surface |

## Findings

### F-001: No Inbound Rate Limiter (Medium)

**Description**: The official LZ OFT has separate `inbound_rate_limiter` and `outbound_rate_limiter` in `PeerConfig`. In `lz_receive`, the official version calls `inbound_rate_limiter.try_consume(amount_received_ld)` which limits how many tokens can be received per time period. Frax's `lz_receive` only calls `rate_limiter.refill(amount_received_ld)`, which **adds** capacity rather than consuming it.

**Impact**: With a compromised DVN (or in our mock testing), there is no limit on how many tokens can be minted/unlocked on the Frax Solana OFT in a given time period. The official implementation provides defense-in-depth: even with a compromised DVN, the inbound rate limiter slows down the drain, giving the team time to react.

**Frax lz_receive.rs:154**:
```rust
// Frax: only refills, no consumption
if let Some(rate_limiter) = ctx.accounts.peer.rate_limiter.as_mut() {
    rate_limiter.refill(amount_received_ld)?;
}
```

**Official lz_receive.rs:101-107**:
```rust
// Official: consumes inbound AND refills outbound
if let Some(rate_limiter) = ctx.accounts.peer.inbound_rate_limiter.as_mut() {
    rate_limiter.try_consume(amount_received_ld)?;
}
if let Some(rate_limiter) = ctx.accounts.peer.outbound_rate_limiter.as_mut() {
    rate_limiter.refill(amount_received_ld)?;
}
```

**Severity**: Medium — requires DVN compromise to exploit, but provides no mitigation once compromised.

**Classification**: Design deviation, not a code bug. Frax chose a simpler bidirectional rate limiter. However, the lack of inbound limiting is a weaker security posture.

---

### F-002: No Pause Mechanism (Medium)

**Description**: The official LZ OFT has `paused: bool` in `OFTStore` and a `set_pause` instruction. In `lz_receive`, the official version checks `require!(!ctx.accounts.oft_store.paused, OFTError::Paused)`. Frax has no `paused` field and no `set_pause` instruction anywhere in the codebase.

**Impact**: If a vulnerability is discovered in the Frax OFT or in the bridge infrastructure, there is no way to temporarily halt the bridge. The only mitigation is to set peers to zero (effectively disabling the bridge), but this requires a separate transaction and doesn't affect messages already in-flight.

**Official lz_receive.rs:74**:
```rust
require!(!ctx.accounts.oft_store.paused, OFTError::Paused);
```

**Frax lz_receive.rs**: No equivalent check exists.

**Severity**: Medium — operational security weakness. Not directly exploitable, but significantly reduces incident response capability.

---

### F-003: Rate Limiter Uses Non-Saturating Arithmetic (Low)

**Description**: The official OFT rate limiter uses `saturating_mul` and `saturating_add` for the refill calculation:
```rust
new_tokens = new_tokens.saturating_add(time_elapsed.saturating_mul(self.refill_per_second));
```

Frax uses plain operators:
```rust
new_tokens += time_elapsed_in_seconds * self.refill_per_second;
```

With `overflow-checks = true` (set in Cargo.toml), overflow causes a **panic** (transaction failure/DoS) instead of wrapping. The official version gracefully caps at `u64::MAX`.

**Impact**: With extreme `refill_per_second` values, the Frax rate limiter could DoS (transaction fails). However, with Solana-standard 9-decimal tokens and reasonable rates (up to 10^9 per second), overflow won't occur for ~584 years.

**Severity**: Low — requires extreme configuration values to trigger. Practically not exploitable.

---

### F-004: Irreversible Mint Authority Removal (Informational)

**Description**: `set_mint_authority(None)` permanently locks out all signers from the `set_mint_authority` and `mint_to` instructions. The `is_valid_signer` function returns `false` for all signers when `ext == OftConfigExt::Native(None)`.

**Impact**: This is actually the **intended secure configuration** — once mint authority is removed, only cross-chain receives (`lz_receive`) can mint tokens. However, it's irreversible and could be a footgun if done accidentally.

**Severity**: Informational — documented design behavior.

---

### F-005: Single-Step Admin Transfer (Low)

**Description**: `transfer_admin` immediately sets `oft_config.admin = params.admin`. There is no pending/accept pattern to prevent typos.

**Impact**: If the admin signs a transaction with a wrong address, admin access is permanently lost. Best practice is a 2-step transfer (propose + accept).

**Severity**: Low — operational risk, requires user error.

---

### F-006: mint_to Adds External Minting Attack Surface (Low)

**Description**: Frax's `mint_to` instruction allows the configured `mint_authority` to mint arbitrary amounts of tokens directly, bypassing the cross-chain flow. The official OFT has no equivalent instruction — only `lz_receive` can mint.

**Impact**: If the `mint_authority` private key is compromised, the attacker can mint unlimited tokens. The mitigation is `set_mint_authority(None)`, which disables external minting.

**Constraints**: The `mint_to` instruction is properly gated:
```rust
constraint = oft_config.ext == OftConfigExt::Native(Some(minter.key())) @OftError::Unauthorized
```

**Severity**: Low — additional attack surface, but properly gated.

---

## Security Test Results

| Test | Vector | Status | Notes |
|------|--------|--------|-------|
| SEC-1.1 | Dust rounding | PASS | amount_sd=0 for dust amounts, no inflation |
| SEC-1.2 | sd2ld overflow | PASS | Bounded by u64::MAX/ld2sd_rate, overflow-checks prevents wrapping |
| SEC-1.3 | Mint/burn asymmetry | PASS | sd2ld(ld2sd(x)) == remove_dust(x) for all amounts |
| SEC-1.4 | Compose impersonation | DOCUMENTED | Requires DVN compromise to forge compose_from |
| SEC-1.5 | Rate limit split bypass | PASS | Cumulative limit enforced across multiple txs |
| SEC-1.6 | Rate limiter overflow | NOTED | Panics instead of saturating (DoS risk with extreme config) |
| SEC-2.1 | ForgeOrigin | PASS | Forged sender produces different PDA derivation |
| SEC-2.2 | DeliverViaRogue | PASS | Rogue endpoint produces different PayloadHash PDA |
| SEC-2.3 | Nonce replay | PASS | Watermark dedup prevents processing same nonce twice |
| SEC-2.4 | Per-chain nonce isolation | PASS | Different (src,dst) pairs have independent watermarks |
| SEC-2.5 | Ordered execution deadlock | N/A | Puente uses monotonic watermarks, not strict ordering |
| SEC-3.1 | Payload modification | PASS | SHA256(guid||msg) hash changes on any modification |
| SEC-3.2 | Zero-length payload | PASS | Safe decoding returns None for truncated input |
| SEC-3.3 | Zero amount transfer | PASS | amount_sd=0 correctly transfers nothing |
| SEC-3.4 | Max amount u64::MAX | PASS | Survives encoding/decoding roundtrip |
| SEC-3.5 | GUID uniqueness | PASS | Different nonce/sender/chain → different GUID |
| SEC-4.1 | PDA big-endian EID | PASS | BE vs LE produces different PDAs, Frax uses BE correctly |
| SEC-4.2 | Nonce PDA seed encoding | PASS | b"PendingNonce" != b"PendingInboundNonce" |
| SEC-4.3 | OFT seed variant | DOCUMENTED | b"Oft" (Frax) != b"OFT" (official), both valid |
| SEC-4.4 | CPI depth | DOCUMENTED | OFT uses 3 levels, 4th is Token-2022 hook limit |
| SEC-4.5 | remaining_accounts | DOCUMENTED | CPI context maps accounts[0]=program, accounts[1..]=fields |
| SEC-5.1 | Missing inbound rate limit | **FINDING** | Frax lacks inbound_rate_limiter (F-001) |
| SEC-5.2 | Missing pause | **FINDING** | Frax lacks pause mechanism (F-002) |
| SEC-5.3 | Irreversible mint removal | **FINDING** | set_mint_authority(None) is permanent (F-004) |
| SEC-5.4 | OFT seed difference | DOCUMENTED | b"Oft" vs b"OFT", PDA derivation differs |
| SEC-5.5 | Rate limiter arithmetic | **FINDING** | Non-saturating math (F-003) |
| SEC-5.6 | Single-step admin | **FINDING** | No 2-step transfer (F-005) |

## Conclusion

**No critical or high-severity bugs found in Frax OFT.**

The Frax OFT is a well-implemented fork of the official LayerZero OFT with `overflow-checks = true`, proper Anchor account validation, and correct use of the LZ V2 CPI interface. The main security deviations are:

1. Missing inbound rate limiter (Medium) — reduced defense-in-depth against DVN compromise
2. Missing pause mechanism (Medium) — reduced incident response capability
3. Non-saturating rate limiter arithmetic (Low) — DoS potential with extreme config

These are design choices that trade simplicity for some defense-in-depth. They are not directly exploitable and do not warrant a bug bounty submission under Frax's program (which targets "10% of exploit value" — these findings don't enable an exploit).

**Puente compatibility**: The Frax OFT is compatible with Puente's testing flow. The main adaptation needed is using `b"Oft"` instead of `b"OFT"` for OFT PDA derivation.
