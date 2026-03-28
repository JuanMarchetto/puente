# Phase 2 Cross-Project Analysis

**Date**: 2026-03-27
**Projects Analyzed**: Official LZ OFT, Frax Finance OFT, Zeus Network zBTC

## Implementation Spectrum

| Category | Official LZ | Zeus zBTC | Frax |
|----------|-------------|-----------|------|
| Code divergence | Reference | 0% (clone) | ~40% (fork) |
| Security features | Full | Full | Reduced |
| OFT seed | `b"OFT"` | `b"OFT"` | `b"Oft"` |
| Rate limiters | Dual (in+out) | Dual (in+out) | Single (bidirectional) |
| Pause | Yes | Yes | No |
| Fee system | Yes | Yes | No |
| TVL tracking | Yes | Yes | No |
| overflow-checks | true | true | true |
| Arithmetic safety | saturating | saturating | unchecked (panic on overflow) |
| Extra mint capability | No | No | Yes (`mint_to`) |
| Admin transfer | Delegate | Delegate | Single-step |

## Key Findings

### 1. OFT Forks Diverge Significantly

Zeus represents the "clone" pattern — identical to the reference. Frax represents the "fork" pattern — keeping the core OFT logic but stripping features deemed unnecessary and adding new ones. Neither is inherently wrong, but forks require individual security review.

### 2. Defense-in-Depth Varies

The official OFT provides 3 layers of defense against DVN compromise:
1. **Peer validation** — rejects messages from unregistered senders
2. **Inbound rate limiting** — caps receive amount per time period
3. **Pause mechanism** — allows emergency halt

Frax only has layer 1. This means Frax relies entirely on the DVN configuration for security. If the DVN is compromised, there's no secondary protection.

### 3. Shared Vulnerability: Unchecked sd2ld

All three implementations use `amount_sd * ld2sd_rate` without `checked_mul`. All three have `overflow-checks = true`, which converts this to a panic (safe). But if a fork removes this flag (or uses a different build profile), the multiplication silently wraps — this would be Critical severity.

**Recommendation for Puente**: Add a test that verifies `overflow-checks = true` in the target's Cargo.toml before proceeding with security testing.

### 4. PDA Seed Naming is Not Standardized

The OFT ecosystem doesn't enforce a standard PDA seed. Frax uses `b"Oft"`, others use `b"OFT"`. This means:
- Puente must detect the seed variant per-project
- Cross-project tooling can't assume PDA derivation is the same
- The `LzReceiveTypesAccounts` PDA stores the correct OFT config pubkey, which can be used to infer the seed

### 5. Rate Limiter Architecture Affects Security Posture

| Property | Dual (Official/Zeus) | Single (Frax) |
|----------|---------------------|---------------|
| Inbound limit | Yes (caps receive) | No |
| Outbound limit | Yes (caps send) | Yes |
| Net flow control | Independent | Bidirectional |
| DVN compromise impact | Rate-limited drain | Unlimited drain |
| Complexity | Higher | Lower |

### 6. No Bugs Warranting Bounty Submission

After thorough analysis of Frax (the only project with deviations), the findings are design choices, not exploitable vulnerabilities:
- Missing inbound rate limiter is intentional simplification
- Missing pause is a feature gap, not a bug
- Non-saturating arithmetic is protected by overflow-checks

These findings would not qualify for Frax's bounty program (10% of exploit value — no exploit possible).

## Puente Compatibility

| Feature | Puente Support | Notes |
|---------|---------------|-------|
| `b"OFT"` seed | Tested Phase 1 | Official + Zeus |
| `b"Oft"` seed | Needs adaptation | Frax — PDA derivation differs |
| Dual rate limiter | N/A (endpoint mock) | Real endpoint handles this |
| Single rate limiter | N/A (endpoint mock) | Real endpoint handles this |
| Pause mechanism | N/A | Not tested by relay |
| Token-2022 | Supported | Frax uses `token_interface` |
| `mint_to` instruction | Not exercised | Frax-specific, would need custom test |

## Recommendations for Future Work

1. **Auto-detect OFT seed variant** — read the OFT program's IDL or try both `b"OFT"` and `b"Oft"` during account resolution
2. **Add overflow-checks verification** — parse target's Cargo.toml and warn if `overflow-checks` is not true
3. **Test Token-2022 transfer fees** — deploy a token with transfer fee extension and verify OFT handles it correctly
4. **Test compose messages end-to-end** — deploy an OApp that handles lzCompose and verify compose impersonation is blocked
