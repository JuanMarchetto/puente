# Phase 2 Test Results: Zeus Network zBTC OFT

**Date**: 2026-03-27
**Target**: `ZeusNetworkHQ/layerzero-oft-zBTC` (latest main)
**Bounty**: Unconfirmed
**Program ID**: `program_id_from_env!("OFT_ID", "9UovNrJD8pQyBLheeHNayuG1wJSEAoxkmM14vw5gcsTT")`

## Code Review Summary

**The Zeus zBTC OFT is a byte-for-byte clone of the official LayerZero OFT reference implementation (`devtools/examples/oft-solana`).** No code modifications whatsoever.

### Comparison

| Feature | Zeus zBTC | Official LZ | Frax |
|---------|-----------|-------------|------|
| Code changes | None | Reference | Substantial fork |
| OFT_SEED | `b"OFT"` | `b"OFT"` | `b"Oft"` |
| Inbound rate limiter | Yes (dual model) | Yes | Missing |
| Pause mechanism | Yes (paused + pauser/unpauser) | Yes | Missing |
| Rate limiter arithmetic | `saturating_mul`/`saturating_add` | Same | Plain `+`/`*` |
| overflow-checks | `true` | `true` | `true` |
| TVL tracking | Yes (`tvl_ld`) | Yes | Missing |
| Fee system | Yes (`fee_bps`) | Yes | Missing |
| Extra instructions | None | N/A | 7 extra |

## Findings

**No security findings.** The Zeus zBTC OFT inherits all security properties (and limitations) of the official LayerZero OFT reference implementation:

- Inbound + outbound rate limiters ✓
- Pause mechanism ✓
- Saturating arithmetic in rate limiter ✓
- Overflow checks enabled ✓
- Proper peer validation ✓
- Endpoint trust via clear() ✓

The only potential concern is the unchecked `sd2ld` multiplication (`amount_sd * ld2sd_rate`), which is present in ALL three implementations. It's protected by `overflow-checks = true` causing a panic (safe, rejects the tx) rather than silent wrapping.

## Puente Compatibility

Zeus zBTC is fully compatible with Puente using the same flow as the official OFT tested in Phase 1. Uses `b"OFT"` seed (same as our mock endpoint expects).
