# Wormhole NTT Bridge Attack Vectors -- Comprehensive Bug Hunting Reference

*Compiled: 2026-03-28*
*Scope: Wormhole Native Token Transfers (NTT) on Solana, Guardian network, Transceiver architecture, cross-chain bridge patterns*

---

## Table of Contents

1. [NTT-Specific Attack Vectors](#1-ntt-specific-attack-vectors)
2. [Wormhole Protocol-Level Vulnerabilities](#2-wormhole-protocol-level-vulnerabilities)
3. [Guardian Network Attack Vectors](#3-guardian-network-attack-vectors)
4. [Transceiver Architecture Vulnerabilities](#4-transceiver-architecture-vulnerabilities)
5. [Rate Limiting and Flow Control](#5-rate-limiting-and-flow-control)
6. [InboxItem and Attestation Voting](#6-inboxitem-and-attestation-voting)
7. [Token Authority and Mode Switching](#7-token-authority-and-mode-switching)
8. [Solana-Specific NTT Vulnerabilities](#8-solana-specific-ntt-vulnerabilities)
9. [NTT Fork Vulnerabilities (Ethena, Custom Deployments)](#9-ntt-fork-vulnerabilities-ethena-custom-deployments)
10. [Audit Findings Summary](#10-audit-findings-summary)
11. [Bug Bounty Targets and Scope](#11-bug-bounty-targets-and-scope)

---

## Background: Wormhole NTT vs LayerZero OFT Trust Model

Wormhole NTT and LayerZero OFT solve the same problem (cross-chain token transfers) but have fundamentally different trust assumptions:

| Property | Wormhole NTT | LayerZero OFT |
|----------|-------------|---------------|
| **Verification** | 13-of-19 Guardian multisig signs VAAs | Configurable DVN set (X of Y of N) |
| **Message format** | VAA (Verifiable Action Approval) | Packet with proof verification |
| **Transceiver** | Pluggable transceivers (Wormhole, Axelar, custom) | DVN + Executor (off-chain) |
| **Threshold model** | Fixed 2/3+1 of Guardian set | Per-app configurable |
| **Rate limiting** | Built into NTT Manager (inbound + outbound) | Optional, app-level |
| **Receive flow** | 3-step: receive -> redeem -> release | 2-step: verify -> lzReceive |
| **Replay protection** | InboxItem digest (keccak of chain_id + payload) | Sequential nonce per pathway |
| **Token modes** | Locking (custody) or Burning (mint authority) | OFT (burn/mint) or OFTAdapter (lock/mint) |
| **Admin trust** | Owner can change mode, transceivers, peers | Owner can change DVN config, peers |

**Key insight:** Wormhole NTT's multi-step receive flow and bitmap-based transceiver voting create a larger attack surface than LayerZero's simpler verify-then-execute model, but NTT's built-in rate limiting provides stronger defense-in-depth.

---

## 1. NTT-Specific Attack Vectors

### 1.1 VAA Replay Attack (InboxItem Digest Collision)

**Mechanism:** Wormhole NTT uses an InboxItem PDA derived from `keccak256(source_chain_id || ntt_manager_payload)` as replay protection. Unlike LayerZero's sequential nonce, NTT relies on the uniqueness of the message digest. If two different transfers produce the same digest, only the first can be processed -- the second is silently deduplicated.

More critically, if an attacker can cause a digest collision (identical chain_id + payload), they could attempt to replay a previous transfer. The NTT message includes a random 32-byte `id` field in the NttManagerMessage, which should make collisions infeasible, but:
- If the `id` generation is predictable (e.g., timestamp-based like the Puente test code uses `SystemTime::now().as_nanos()` hashed with keccak), an attacker who knows the timing could predict and pre-compute collisions
- If a fork or custom implementation uses a deterministic `id` (counter, hash of parameters), collisions become feasible
- The InboxItem PDA is per-NTT-Manager, so a message replayed to a different NTT Manager deployment would derive a different PDA

**How to test:**
- Deliver the same VAA twice -- verify the second delivery fails at `redeem` (InboxItem already initialized)
- Check how the message `id` is generated in the source chain implementation -- is it truly random or deterministic?
- Verify the InboxItem account cannot be closed and re-initialized
- Test cross-deployment replay: take a valid VAA from NTT deployment A and submit it to deployment B
- Verify `compute_inbox_item_digest` includes all necessary fields to prevent cross-chain replay

**What makes it exploitable:** Predictable message IDs, InboxItem account closure allowing re-initialization, or missing chain_id in the digest.

**Severity:** Critical

---

### 1.2 Three-Phase Receive Flow Manipulation

**Mechanism:** NTT's receive path has three distinct steps that execute in separate transactions:
1. **receive_wormhole_message** (Transceiver): Verifies VAA, creates TransceiverMessage PDA
2. **redeem** (Manager): Validates transceiver attestations, creates/updates InboxItem with vote bitmap
3. **release_inbound_mint/unlock** (Manager): Checks rate limits and release timestamp, mints/unlocks tokens

Each step can be called by different parties at different times. This creates attack windows:
- Between step 1 and step 2: The TransceiverMessage exists but tokens are not yet committed -- an attacker can front-run the `redeem` call
- Between step 2 and step 3: The InboxItem exists with votes but tokens are not released -- rate limit parameters could change, or the release timestamp could be manipulated
- Step 3 has `revert_when_not_ready` parameter: if false, the transaction succeeds but does nothing (tokens stay locked in InboxItem)

**How to test:**
- Execute step 1, wait, then execute step 2 with modified accounts
- Execute steps 1+2, then change rate limit config before step 3
- Execute steps 1+2, then call step 3 with `revert_when_not_ready = false` and check if tokens are silently not released
- Test if anyone can call step 3, or only the original recipient
- Verify step 2 cannot be called multiple times to add spurious votes

**What makes it exploitable:** Time gaps between phases allowing state manipulation, or missing caller restrictions on individual phases.

**Severity:** High

---

### 1.3 Decimal Trimming Mismatch

**Mechanism:** NTT includes a `trimmed_amount` concept where amounts are trimmed to fit within 8 bytes for wire encoding. The trimming depends on the token's decimals. When a transfer crosses chains with different decimal configurations:
- Source chain trims amount to fit wire format (may lose precision)
- Destination chain un-trims using its own decimal configuration
- If source decimals > 8, the amount is right-shifted; on receive, it is left-shifted

If the decimal configuration is inconsistent between source and destination NTT deployments, the un-trimmed amount could be larger than the trimmed amount, inflating supply.

**How to test:**
- Compare decimal configuration on source and destination NTT Manager configs
- Send amounts that lose precision during trimming (e.g., amounts with significant low-order digits)
- Verify that `amount_received <= amount_sent` after the round-trip decimal conversion
- Test with Token-2022 tokens that have non-standard decimals
- Check for `checked_mul` / `checked_div` in decimal scaling code

**What makes it exploitable:** Inconsistent decimal configuration between chains or missing checked arithmetic in decimal conversion.

**Severity:** Critical (if supply inflation possible), Medium (if only precision loss)

---

### 1.4 OutboxItem Release Timestamp Manipulation

**Mechanism:** The OutboxItem contains a `release_timestamp` field (i64) that gates when the outbound transfer can be released for VAA signing. This implements a "delay" for large transfers. The `release_inbound` instruction also checks a rate-limit-derived delay on the inbound side.

Attack vectors:
- If `release_timestamp` is set from user-controlled input rather than computed server-side, it could be set to the past
- Clock manipulation: on Solana, `Clock::get()` returns the cluster time, which validators can influence within bounds (~1-2 seconds)
- If the rate limit delay calculation overflows, it could wrap to a past timestamp
- The `released` field is a `u128` bitmap -- if it can be set without proper authorization, tokens release prematurely

**How to test:**
- Check how `release_timestamp` is computed -- is it `Clock::get().unix_timestamp + delay`?
- Test with a transfer just above the rate limit threshold -- verify the delay is correctly applied
- Verify `release_inbound` checks `Clock::get().unix_timestamp >= inbox_item.release_timestamp`
- Test if the release timestamp can be modified after the InboxItem is created
- Check for integer overflow in `current_time + delay` computation

**What makes it exploitable:** User-controllable release timestamps, arithmetic overflow in delay calculation, or missing timestamp validation.

**Severity:** High

---

### 1.5 Peer Validation Bypass in NTT Manager

**Mechanism:** The NTT Manager stores registered peers per chain_id in Peer PDAs. When `redeem` is called, it must verify that the source NTT Manager address in the TransceiverMessage matches the registered peer for that chain. Similarly, the Transceiver stores TransceiverPeer PDAs.

Attack vectors:
- Peer PDA is derived from `[b"peer", chain_id.to_be_bytes()]` -- if chain_id is spoofed in the VAA, a wrong peer could be loaded
- If the peer is set to all-zeros or not initialized, the validation may pass for any source
- Peer can be updated by the owner -- between receive (step 1) and redeem (step 2), the owner could change the peer, invalidating or validating previously invalid messages

**How to test:**
- Send a TransceiverMessage with a source NTT Manager address that does not match the registered peer
- Check if Peer PDA initialization is enforced (Anchor `init` vs `init_if_needed`)
- Verify that chain_id endianness is consistent between PDA derivation and VAA parsing (NTT uses big-endian in PDAs)
- Test with an uninitialized Peer account (no peer set for that chain)
- Attempt to `redeem` with a message from an unregistered chain

**What makes it exploitable:** Missing or bypassable peer validation, or inconsistent chain_id encoding.

**Severity:** Critical

---

### 1.6 Source NTT Manager Spoofing in TransceiverMessage

**Mechanism:** The TransceiverMessage wire format contains `source_ntt_manager` (32 bytes) and `recipient_ntt_manager` (32 bytes). The `redeem` instruction checks that `recipient_ntt_manager` matches the local NTT Manager. But the `source_ntt_manager` must be validated against the registered peer.

If the transceiver accepts a VAA with a `source_ntt_manager` that differs from the registered peer, an attacker could:
- Deploy their own NTT Manager on the source chain
- Send a message with the attacker's NTT Manager as source
- If the peer check is on `recipient_ntt_manager` but not `source_ntt_manager`, the message passes

**How to test:**
- Craft a TransceiverMessage with the correct `recipient_ntt_manager` but spoofed `source_ntt_manager`
- Verify that `redeem` checks `source_ntt_manager == peer.address` for the given chain_id
- Check if the transceiver's `receive_wormhole_message` also validates the source against TransceiverPeer
- Test with a valid VAA signed by real guardians but with a spoofed source manager

**What makes it exploitable:** Peer validation that checks recipient but not source NTT Manager address.

**Severity:** Critical

---

## 2. Wormhole Protocol-Level Vulnerabilities

### 2.1 The Wormhole $326M Hack (February 2022) -- Lessons for NTT

**Mechanism:** The original Wormhole exploit was a signature verification bypass on Solana. The attacker:
1. Called `verify_signatures` with a forged `SignatureSet` and a fake sysvar account
2. The program used `load_instruction_at` to check that Secp256k1 signature verification had been called, but did not verify the sysvar account was the real `Instructions` sysvar
3. The attacker injected a fake instruction sysvar that claimed signature verification passed
4. Used the forged `SignatureSet` to call `complete_wrapped` and mint 120,000 wETH ($326M)

**Relevance to NTT:** The NTT Wormhole Transceiver uses the **Verify VAA Shim** (`verify_vaa_shim`) to verify guardian signatures. If the shim has similar sysvar validation issues, the same class of attack applies.

**How to test:**
- Verify the Verify VAA Shim validates the Instructions sysvar account address (`Sysvar1nstructions1111111111111111111111111`)
- Check that the GuardianSet account is validated as owned by the Core Bridge program
- Attempt to pass a fake GuardianSet account with attacker-controlled guardian keys
- Verify the shim cannot be called with a stale (expired) GuardianSet
- Check that `guardian_set_bump` validation matches the actual PDA bump

**What makes it exploitable:** Sysvar account impersonation or GuardianSet account substitution.

**Severity:** Critical

---

### 2.2 Guardian Set Transition Attack

**Mechanism:** Wormhole guardians can be upgraded via governance VAAs. When a new guardian set is activated, the old set has a grace period during which both sets are valid. During this transition:
- VAAs signed by the OLD guardian set are still accepted
- If old guardian keys are compromised after rotation, they can sign malicious VAAs during the grace period
- The `guardian_set_index` in the VAA header specifies which set to verify against

**How to test:**
- Check the guardian set expiry logic in the Core Bridge / Verify VAA Shim
- Verify that expired guardian sets are rejected (check `guardian_set.expiration_time`)
- Submit a VAA signed with guardian_set_index=0 (the original set) -- should it still be accepted?
- Test with a future `guardian_set_index` that does not yet exist
- Verify the 24-hour grace period implementation

**What makes it exploitable:** Stale guardian keys combined with an overly long grace period, or missing expiry checks.

**Severity:** High

---

### 2.3 VAA Body Manipulation (Pre-Signing)

**Mechanism:** A VAA consists of: `version(1) + guardian_set_index(4) + num_sigs(1) + signatures(66*N) + body`. The body is: `timestamp(4) + nonce(4) + emitter_chain(2) + emitter_address(32) + sequence(8) + consistency_level(1) + payload`. The guardians sign `keccak256(keccak256(body))` (double-hash).

The payload contains the full TransceiverMessage, which contains the NttManagerMessage, which contains the NativeTokenTransfer. If ANY field in this nested structure is not covered by the guardian signature (e.g., appended after signing), it can be manipulated.

**How to test:**
- Verify the entire payload is included in the signed body (no trailing bytes after the signed portion)
- Attempt to append extra bytes to the VAA payload after the signatures
- Check if the TransceiverMessage parser consumes ALL bytes or ignores trailing data
- Verify that `transceiver_payload_len` (the trailing 2-byte field) cannot be used to inject extra data
- Test with a valid VAA where the payload is truncated vs extended

**What makes it exploitable:** Parsers that ignore trailing bytes, allowing post-signature payload extension.

**Severity:** High

---

### 2.4 Emitter Address Validation

**Mechanism:** The VAA body contains `emitter_chain` and `emitter_address`. The emitter is the program that posted the Wormhole message. For NTT, the emitter should be the Transceiver's Emitter PDA. The receiving Transceiver must verify that the emitter matches the registered TransceiverPeer.

Attack vectors:
- If the transceiver checks `emitter_address` against the NTT Manager peer instead of the Transceiver peer, an attacker could spoof messages from the manager directly
- The Emitter PDA is derived as `Pubkey::find_program_address(&[b"emitter"], transceiver_id)` -- if the seed is incorrect, a different PDA could match
- Cross-chain emitter format: Solana uses 32-byte pubkey, EVM pads 20-byte address to 32 bytes -- inconsistent padding could cause validation failures or bypasses

**How to test:**
- Verify the Transceiver checks `vaa.emitter_address == transceiver_peer.address` for `vaa.emitter_chain`
- Forge a VAA with a valid signature but wrong emitter_address
- Test EVM-to-Solana emitter address format (left-padded 20-byte address vs right-padded)
- Check if a VAA from an unregistered emitter chain is accepted

**What makes it exploitable:** Missing or incorrect emitter address validation.

**Severity:** Critical

---

### 2.5 Wormhole $10M Bug Bounty Payout (February 2023) -- Core Bridge Vulnerability

**Mechanism:** Wormhole paid a $10M bounty (the largest at the time) via Immunefi for a critical vulnerability in the Solana Core Bridge. The bug was in the `post_vaa` instruction, which is the legacy (pre-shim) way to verify VAAs. The vulnerability allowed an attacker to craft a specially formed VAA that would pass guardian signature verification despite not having valid signatures.

**Relevance to NTT:** NTT uses the Verify VAA Shim rather than legacy `post_vaa`, but:
- The shim relies on the same Core Bridge guardian set accounts
- If the NTT deployment falls back to legacy verification, the same class of bug could apply
- The fix should be verified in any Core Bridge deployment the NTT transceiver interacts with

**How to test:**
- Verify the NTT transceiver uses the Verify VAA Shim, NOT legacy `post_vaa`
- Check the Core Bridge deployment version -- is it the patched version?
- Verify the Verify VAA Shim does not inherit the same verification logic
- Test with malformed VAAs (truncated signatures, wrong signature count, etc.)

**What makes it exploitable:** Using unpatched Core Bridge or falling back to legacy verification paths.

**Severity:** Critical

---

### 2.6 Consistency Level Exploitation

**Mechanism:** The VAA body includes a `consistency_level` field that indicates finality requirements. On Solana, consistency_level=1 means "confirmed" (not finalized). A message at confirmed consistency could theoretically be rolled back if the block is not finalized.

If the NTT transceiver accepts VAAs with low consistency levels, an attacker could:
- Send a transfer on the source chain at "confirmed" level
- Have guardians sign the VAA at confirmed
- Get the destination to release tokens
- Source chain block rolls back, reverting the lock/burn but keeping the minted tokens

**How to test:**
- Check what consistency_level the source transceiver requests when posting Wormhole messages
- Verify the receiving transceiver validates the consistency_level field
- Test with consistency_level=0 (instant) vs consistency_level=32 (finalized)
- Check guardian behavior: do they sign at confirmed or finalized?

**What makes it exploitable:** Low consistency level combined with source chain reorganization.

**Severity:** Medium (Solana reorgs are rare but possible)

---

## 3. Guardian Network Attack Vectors

### 3.1 Guardian Collusion (13-of-19 Threshold)

**Mechanism:** Wormhole's guardian set consists of 19 validators, requiring 13 signatures (2/3 + 1) for a valid VAA. This is a FIXED threshold -- unlike LayerZero where each app configures its own DVN set. If 13 guardians collude or are compromised:
- They can sign arbitrary VAAs minting unlimited tokens on any chain
- They can sign governance VAAs to change the guardian set to attacker-controlled keys
- There is NO per-application override -- all NTT deployments trust the same guardian set

Guardian identities (as of late 2025): Jump Crypto, Staked, Figment, ChainodeTech, Inotel, HashQuark, ChainLayer, xLabs, Forbole, Staking Fund, Moonlet, P2P Validator, 01Node, MCF, Everstake, Chorus One, Syncnode, Triton, Strangelove.

**How to test:**
- Verify the guardian set index and threshold for the target NTT deployment
- Check if any guardians share infrastructure providers (correlated failure risk)
- Verify the NTT deployment cannot override the guardian threshold (it cannot -- this is a Wormhole protocol property)
- For high-value deployments, assess whether the 13-of-19 threshold provides sufficient security given the TVL

**What makes it exploitable:** Compromise of 13+ guardian keys through coordinated attack, insider threat, or infrastructure compromise.

**Severity:** Critical (protocol-level, not app-fixable)

---

### 3.2 Single Guardian Key Extraction

**Mechanism:** While a single compromised guardian cannot forge a VAA, they can:
- Selectively refuse to sign legitimate VAAs (censorship)
- Sign messages with incorrect data that other guardians may not catch
- Leak signed partial data that reduces the effective threshold

More concerning for NTT: if a project uses a **custom transceiver** with a threshold of 1, a single key compromise is sufficient.

**How to test:**
- Identify all transceivers registered for the NTT deployment
- For each transceiver, determine its verification threshold
- Check if any transceiver uses threshold=1 (single point of failure)
- Verify the NTT Manager's threshold configuration (how many transceivers must attest)

**What makes it exploitable:** Custom transceivers with low thresholds, or NTT Manager configured with threshold=1.

**Severity:** Critical (for threshold=1 configurations)

---

### 3.3 Guardian Denial of Service

**Mechanism:** If 7+ guardians go offline (more than 1/3 of 19), no new VAAs can be signed, halting all NTT transfers. Unlike LayerZero where alternative DVNs can be configured per-app, Wormhole's guardian set is global.

**How to test:**
- Monitor guardian uptime and signing latency
- Check if the NTT deployment has a fallback mechanism (e.g., governance-triggered emergency unlock)
- Verify the NTT deployment's behavior when no new VAAs arrive for an extended period
- Test the "cancel" flow: can locked tokens on the source be recovered if the destination never receives?

**What makes it exploitable:** Coordinated guardian downtime combined with no fallback recovery mechanism.

**Severity:** High (DoS, not fund loss)

---

## 4. Transceiver Architecture Vulnerabilities

### 4.1 Compromised Transceiver Attestation

**Mechanism:** NTT supports multiple transceivers, each of which independently attests to cross-chain messages. The NTT Manager has a `threshold` setting requiring N-of-M transceiver attestations before releasing tokens. The voting is tracked via a bitmap in the InboxItem's `votes` field.

If a transceiver is compromised:
- It can create TransceiverMessage PDAs for arbitrary transfers
- It can attest to non-existent source chain events
- If threshold=1, a single compromised transceiver enables unlimited minting

**How to test:**
- Check the NTT Manager's threshold configuration: `config.threshold`
- Count registered transceivers: how many are there, and what are their types?
- For each transceiver, assess its trust model (Wormhole guardian-backed vs custom)
- Attempt to `redeem` with a TransceiverMessage from a non-registered transceiver
- Verify the `registered_transceiver` PDA is checked during `redeem`

**What makes it exploitable:** Low threshold relative to number of transceivers, or a weak transceiver in the set.

**Severity:** Critical

---

### 4.2 Transceiver Registration Manipulation

**Mechanism:** Transceivers are registered via the `register_transceiver` instruction on the NTT Manager. Only the owner can register a transceiver. The registration creates a `RegisteredTransceiver` PDA. If an attacker gains owner access:
- They can register a malicious transceiver
- The malicious transceiver can attest to arbitrary messages
- Combined with a low threshold, this enables fund theft

Additionally, the transceiver bitmap uses a sequential index (position in registration order). If transceivers can be deregistered and re-registered, bitmap positions could shift, causing previously valid attestations to map to wrong transceivers.

**How to test:**
- Verify `register_transceiver` requires owner signature
- Check if transceivers can be deregistered (and if so, what happens to the bitmap)
- Verify the bitmap index is stable across registrations/deregistrations
- Test registering more transceivers than the bitmap supports (u128 = max 128 transceivers)
- Check if the threshold is automatically adjusted when transceivers are added/removed

**What makes it exploitable:** Owner key compromise, bitmap index instability, or ability to register unlimited transceivers.

**Severity:** High

---

### 4.3 Transceiver Message PDA Collision

**Mechanism:** The TransceiverMessage PDA is derived from `[b"transceiver_message", chain_id.to_be_bytes(), ntt_msg_id]` under the transceiver program. The `ntt_msg_id` is the 32-byte message ID from the NttManagerMessage.

If an attacker can craft a message with the same `chain_id` and `ntt_msg_id` as a legitimate message:
- The TransceiverMessage PDA already exists (initialized by the legitimate message)
- The `receive_wormhole_message` instruction may fail (account already initialized) -- this is a DoS vector
- OR if `init_if_needed` is used instead of `init`, the existing data is kept, which is the safe behavior

**How to test:**
- Send two different VAAs with the same `ntt_msg_id` but different payloads
- Verify the second `receive_wormhole_message` fails with an "already initialized" error
- Check if the TransceiverMessage PDA can be closed and re-initialized with different data
- Verify the `ntt_msg_id` extracted from the VAA payload cannot be manipulated independently

**What makes it exploitable:** `init_if_needed` with write semantics, or TransceiverMessage account closure.

**Severity:** Medium (DoS) / High (if data can be overwritten)

---

### 4.4 Cross-Transceiver Inconsistency

**Mechanism:** When multiple transceivers are used (e.g., Wormhole + Axelar), they independently receive and attest to messages. The NTT Manager combines their votes. If transceivers receive DIFFERENT messages for the same transfer (due to chain reorg, network partition, or malicious behavior):
- The InboxItem could accumulate votes from inconsistent attestations
- One transceiver might attest to amount=100, another to amount=200
- The Manager uses the payload from the FIRST transceiver that calls `redeem`, subsequent transceivers only add votes

**How to test:**
- Register two transceivers with different receive delays
- Have transceiver A attest to transfer X with amount=100
- Have transceiver B attest to transfer X with amount=200 (different payload but same message ID)
- Verify the Manager detects the inconsistency (or document that it does not)
- Check if the InboxItem stores the full payload or just votes

**What makes it exploitable:** Multiple transceivers with inconsistent message content, where the Manager trusts whichever arrives first.

**Severity:** High

---

## 5. Rate Limiting and Flow Control

### 5.1 Rate Limit Bypass via Capacity Refill Arithmetic

**Mechanism:** NTT implements both inbound and outbound rate limiting. The rate limiter uses a "bucket" model: capacity refills over time at a configurable rate. The current capacity is calculated as:

```
time_elapsed = current_time - last_tx_timestamp
refill = time_elapsed * capacity_per_second
current_capacity = min(max_capacity, last_capacity + refill)
```

Attack vectors:
- If `time_elapsed * capacity_per_second` overflows, the refill could wrap to a small value or zero
- If `capacity_per_second` is misconfigured to a very large value, a single time unit refills the entire bucket
- On Solana, `Clock::get().unix_timestamp` is an i64 -- negative time differences are theoretically possible during clock adjustments

**How to test:**
- Check for `checked_mul` / `saturating_mul` in rate limit refill calculation
- Set rate limit to just above a transfer amount, send transfer, wait for partial refill, send again
- Test with `capacity_per_second` set to `u64::MAX / 2` -- does the refill overflow?
- Verify the rate limiter handles clock going backwards (Solana slot time can vary)
- Check if rate limits can be reset by the owner (and whether this is gated behind a timelock)

**What makes it exploitable:** Arithmetic overflow in refill calculation, or admin ability to reset limits without timelock.

**Severity:** High

---

### 5.2 Rate Limit Per-Chain vs Global Confusion

**Mechanism:** NTT has separate rate limit PDAs per chain (`inbox_rate_limit` derived from chain_id) and a global outbox rate limit. If rate limiting is only enforced per-chain on inbound but not globally, an attacker could split a large transfer across many source chains to bypass the effective limit.

**How to test:**
- Check if there is a global inbound rate limit in addition to per-chain limits
- Configure chain A with limit=100 and chain B with limit=100 -- can an attacker drain 200 tokens total?
- Verify the rate limit state is correctly persisted across transactions
- Test rate limit behavior when a new chain is registered (does it start with full capacity or zero?)

**What makes it exploitable:** Per-chain rate limits without a global aggregate limit.

**Severity:** Medium

---

### 5.3 Rate Limit Delay Manipulation (release_inbound timing)

**Mechanism:** When an inbound transfer exceeds the rate limit, the NTT Manager computes a delay and sets a release timestamp on the InboxItem. The `release_inbound_mint/unlock` instruction checks this timestamp. The `revert_when_not_ready` parameter controls behavior:
- `true`: Transaction reverts if timestamp has not passed
- `false`: Transaction succeeds but does NOT release tokens (silent no-op)

Attack vectors:
- If `revert_when_not_ready = false` is used, a caller might think tokens were released when they were not
- The release timestamp is stored in the InboxItem -- if the InboxItem can be modified, the timestamp can be changed
- If the rate limit is set to zero (disabled), all transfers release immediately -- an admin changing this during an attack is a race condition

**How to test:**
- Send a transfer that exceeds rate limit, verify the delay is correctly applied
- Call `release_inbound_mint` with `revert_when_not_ready = false` before the timestamp -- verify tokens are NOT released
- Call again after the timestamp -- verify tokens ARE released
- Check if anyone can call `release_inbound` or only the recipient
- Verify the InboxItem's release timestamp cannot be modified after creation

**What makes it exploitable:** Silent no-op on premature release (user believes transfer completed) or ability to bypass the release timestamp.

**Severity:** Medium

---

### 5.4 Outbox Rate Limit Escape via Fragmentation

**Mechanism:** Outbound rate limits are checked during `transfer_burn` / `transfer_lock`. If the rate limit is 1000 tokens per period, an attacker could:
- Send 999 tokens (below limit)
- Wait for partial refill
- Send 999 more tokens
- Repeat with optimal timing to exceed the intended throughput

The effective throughput depends on the refill rate. If the refill is linear and continuous, fragmentation cannot exceed the mathematical limit, but if the refill is discrete (per-block or per-slot), rounding errors could allow slightly more throughput.

**How to test:**
- Calculate the theoretical maximum throughput given the rate limit parameters
- Send many small transfers timed to maximize total throughput
- Compare actual throughput to expected maximum
- Check if the rate limiter uses continuous or discrete time

**What makes it exploitable:** Discrete time rounding in rate limit calculations allowing throughput exceeding the configured maximum.

**Severity:** Low

---

## 6. InboxItem and Attestation Voting

### 6.1 Bitmap Threshold Attack

**Mechanism:** The InboxItem's `votes` field is a `u128` bitmap where each bit represents a transceiver's attestation. The `redeem` instruction sets the bit for the calling transceiver and checks if the number of set bits meets the threshold.

Attack vectors:
- **Bit manipulation:** If the transceiver index is derived from user input rather than the RegisteredTransceiver PDA, an attacker could vote at an arbitrary bit position
- **Double voting:** Can a transceiver call `redeem` twice to set its bit again? (idempotent, so likely safe, but must verify)
- **Threshold race:** If the threshold is changed AFTER some votes are recorded but BEFORE release, the InboxItem might have enough votes under the old threshold but not the new one (or vice versa)

**How to test:**
- Call `redeem` twice from the same transceiver -- verify the vote count does not increase
- Check how the transceiver's bit index is determined -- is it stored in the RegisteredTransceiver PDA?
- Change the threshold between voting and release -- verify the correct threshold is applied
- Attempt to `redeem` with a transceiver that has bit index > 127 (overflow the u128)
- Test with threshold=0 -- does it release without any attestation?

**What makes it exploitable:** Non-deterministic bit indexing, threshold changes during pending attestations, or threshold=0 configuration.

**Severity:** High

---

### 6.2 InboxItem Account Closure and Re-initialization

**Mechanism:** After tokens are released via `release_inbound`, the InboxItem has served its purpose. If the InboxItem account can be closed (lamports drained) and then re-initialized with the same seeds but different data:
- An attacker could replay the release, minting/unlocking tokens again
- The PDA seeds include the message digest, so the same transfer would re-derive the same PDA

**How to test:**
- After a successful `release_inbound`, attempt to close the InboxItem account
- If closeable, send lamports back to the PDA address and call `redeem` + `release_inbound` again
- Check if the InboxItem has a "released" flag that prevents double-release even if re-initialized
- Verify the InboxItem uses Anchor's `init` constraint (not `init_if_needed`) to prevent re-initialization

**What makes it exploitable:** Closeable InboxItem accounts without a permanent replay guard.

**Severity:** Critical

---

### 6.3 InboxItem Release Status Bitmap Manipulation

**Mechanism:** The `released` field in the InboxItem is a `u128` that tracks which amounts have been released. In the standard implementation, it acts as a boolean (0 = unreleased, non-zero = released). But if the implementation uses it as a bitmap for partial releases:
- Setting specific bits could mark partial amounts as released
- If the bitmap check is `released != 0` (any bit set = fully released), an attacker could set a single bit to prevent the full amount from being released (DoS)
- If the check is bitwise (specific bits for specific amounts), manipulation of individual bits enables partial release bypass

**How to test:**
- Check the exact semantics of the `released` field -- is it a boolean or bitmap?
- After release, inspect the InboxItem's `released` value
- Attempt to modify the `released` field directly (requires program authority)
- Test partial release scenarios if the implementation supports them

**What makes it exploitable:** Ambiguous semantics of the `released` bitmap field.

**Severity:** Medium

---

## 7. Token Authority and Mode Switching

### 7.1 Token Authority PDA Abuse

**Mechanism:** The NTT Manager derives a `token_authority` PDA that holds the mint authority (in Burning mode) or custody token account authority (in Locking mode). This PDA is derived from `[b"token_authority"]` under the NTT Manager program.

Attack vectors:
- If the token's mint authority is transferred to the NTT Manager's token_authority PDA, the NTT Manager has unlimited minting power -- any vulnerability in the Manager enables infinite mint
- The token_authority PDA is the ONLY authority -- there is no multisig or timelock on minting
- If the NTT Manager program is upgradeable, the upgrade authority effectively controls the mint

**How to test:**
- Verify the mint authority of the token -- is it the NTT Manager's token_authority PDA?
- Check if the NTT Manager program is upgradeable (check program account's upgrade authority)
- Verify there is no additional minting path outside the NTT Manager
- Test if `release_inbound_mint` can be called with arbitrary amounts (should be constrained by InboxItem)
- Check if the token_authority PDA can call `mint_to` outside the NTT receive flow

**What makes it exploitable:** Upgradeable NTT Manager program combined with unlimited minting authority.

**Severity:** Critical

---

### 7.2 Mode Switching (Locking to Burning and Vice Versa)

**Mechanism:** NTT supports two modes:
- **Burning:** Burns tokens on send, mints on receive. Requires mint authority.
- **Locking:** Locks tokens in custody on send, unlocks on receive. Requires custody account.

The mode is stored in the NTT Manager config and can be changed by the owner. Switching modes has severe implications:
- **Locking -> Burning:** If custody holds tokens and mode switches to burning, the custody tokens are effectively abandoned. New receives mint new tokens, inflating supply.
- **Burning -> Locking:** If the program had mint authority and switches to locking, it needs a funded custody account. If custody is empty, receives fail.
- **Mid-flight mode switch:** Transfers initiated in one mode but received in another could cause accounting mismatches.

**How to test:**
- Check current mode in the NTT Manager config
- If owner-controlled, test switching modes and verify accounting
- Send a transfer in Locking mode, switch to Burning mode before receive, attempt `release_inbound_mint`
- Verify the correct release instruction is called for the current mode
- Check if calling `release_inbound_mint` in Locking mode (or `release_inbound_unlock` in Burning mode) reverts

**What makes it exploitable:** Mode switching with in-flight transfers, or calling the wrong release instruction for the current mode.

**Severity:** High

---

### 7.3 Custody Account Drain (Locking Mode)

**Mechanism:** In Locking mode, the NTT Manager holds locked tokens in a custody account. The custody account authority is the `token_authority` PDA. If the custody can be drained through any path other than `release_inbound_unlock`:
- Received tokens on other chains become unbacked
- Total supply across chains exceeds the locked amount

Attack vectors:
- Owner upgrade of the NTT Manager program to add a drain function
- Additional instructions in the NTT Manager that transfer from custody
- Token-2022 with transfer hooks that redirect tokens during custody operations

**How to test:**
- Verify the custody account owner is the `token_authority` PDA
- Check all instructions in the NTT Manager that interact with the custody account
- Verify no instruction allows arbitrary transfers from custody
- Test with Token-2022 tokens that have transfer hooks -- does the hook execute during custody operations?
- Check if the custody account can be closed

**What makes it exploitable:** Additional custody access paths or malicious transfer hooks.

**Severity:** Critical

---

### 7.4 Mint Authority Transfer Irreversibility

**Mechanism:** In Burning mode, the token's mint authority must be transferred to the NTT Manager's `token_authority` PDA. This is typically done via a special `transfer_ownership` or setup instruction. Once transferred:
- The original authority loses minting capability
- If the NTT Manager has a bug, there is no fallback minting path
- If the NTT Manager is NOT upgradeable, the mint authority is permanently locked to the PDA
- If the NTT Manager IS upgradeable, the upgrade authority becomes the de facto mint controller

**How to test:**
- Verify the current mint authority matches the expected `token_authority` PDA
- Check if the NTT Manager has a `transfer_ownership` instruction to return mint authority
- Test calling `transfer_ownership` -- who can call it? Is it timelocked?
- Verify there is no way to re-initialize the NTT Manager to change the token_authority PDA
- Check if the program has an upgrade authority and who controls it

**What makes it exploitable:** Irreversible mint authority transfer to a buggy or upgradeable NTT Manager.

**Severity:** High (operational risk)

---

## 8. Solana-Specific NTT Vulnerabilities

### 8.1 Verify VAA Shim Account Validation

**Mechanism:** The NTT Wormhole Transceiver uses a Verify VAA Shim instead of the legacy `post_vaa` instruction. The shim verifies guardian signatures inline using Secp256k1 precompile verification. Critical accounts that must be validated:
- GuardianSet account: must be owned by Core Bridge and not expired
- Instructions sysvar: must be the real sysvar address (lesson from the $326M hack)
- Verify VAA Shim program: must be the correct program ID

**How to test:**
- Pass a fake GuardianSet account owned by a different program
- Pass a fake Instructions sysvar account
- Verify the shim checks guardian set ownership, expiry, and key count
- Test with a GuardianSet that has a threshold mismatch (e.g., 6 guardians but threshold expects 13)
- Check if the shim validates `guardian_set_index` matches the VAA header

**What makes it exploitable:** Insufficient account validation in the Verify VAA Shim.

**Severity:** Critical

---

### 8.2 CPI Authority Escalation via Token Authority PDA

**Mechanism:** The `token_authority` PDA signs CPIs for token operations (mint_to, transfer). The PDA signer seeds are `[b"token_authority"]` with the NTT Manager as program_id. If any instruction in the NTT Manager invokes a CPI using these signer seeds without proper guards:
- Arbitrary token operations could be performed
- The mint/custody could be drained

**How to test:**
- List all `invoke_signed` calls in the NTT Manager that use token_authority seeds
- Verify each call is properly guarded by InboxItem validation
- Check if there is any admin instruction that can invoke token operations with the PDA signer
- Test calling `release_inbound_mint` with a crafted InboxItem that has an inflated amount
- Verify the amount in `release_inbound` is read from the InboxItem (which was set during `redeem` from the VAA payload)

**What makes it exploitable:** CPI calls using the token_authority PDA signer without proper guards.

**Severity:** Critical

---

### 8.3 Remaining Accounts in NTT Instructions

**Mechanism:** NTT instructions on Solana use `remaining_accounts` for dynamic account passing (especially for the Verify VAA Shim integration). These accounts bypass Anchor's standard validation.

**How to test:**
- Identify all NTT instructions that use `ctx.remaining_accounts`
- Check if remaining accounts are validated (owner, data, signer status)
- Attempt to inject malicious accounts in remaining_accounts
- Verify that PDA derivations for remaining accounts are checked against expected values

**What makes it exploitable:** Unvalidated remaining accounts that influence program behavior.

**Severity:** High

---

### 8.4 Token-2022 Compatibility Issues

**Mechanism:** NTT on Solana supports both SPL Token and Token-2022 (Token Extensions). Token-2022 introduces extensions that affect transfer behavior:
- **Transfer hooks:** Execute arbitrary code during transfers -- could re-enter the NTT Manager
- **Transfer fees:** Could cause the received amount to differ from the sent amount
- **Confidential transfers:** Could hide the actual amount transferred
- **Default account state:** Could create accounts in a frozen state

**How to test:**
- Deploy NTT with a Token-2022 token that has a transfer hook
- Verify the transfer hook cannot re-enter or manipulate NTT state
- Test with transfer fees enabled -- does the NTT Manager account for the fee?
- Check CPI depth: Token-2022 transfer with hook uses 2 CPI levels (token program + hook)
- Verify the NTT Manager checks the token program ID (SPL Token vs Token-2022)

**What makes it exploitable:** Transfer hooks that interact with NTT state, or transfer fees causing accounting mismatches.

**Severity:** High

---

### 8.5 Program Upgrade Authority Exploitation

**Mechanism:** If the NTT Manager or Transceiver programs are upgradeable, the upgrade authority can replace the program code to:
- Add a drain function
- Bypass all security checks
- Change the token_authority PDA behavior

This is the ultimate backdoor -- program upgradeability means the upgrade authority has God-mode access to all NTT functionality.

**How to test:**
- Check if the NTT Manager program has an upgrade authority (`solana program show <program_id>`)
- Check if the Transceiver program has an upgrade authority
- Verify the upgrade authority is a multisig or governance contract
- Check if the upgrade authority is timelocked
- If upgradeable, this MUST be documented as a trust assumption

**What makes it exploitable:** Single-key upgrade authority on the NTT Manager or Transceiver.

**Severity:** Critical (trust assumption)

---

### 8.6 Anchor Discriminator Collision in NTT Accounts

**Mechanism:** NTT uses multiple account types (Config, Peer, InboxItem, InboxRateLimit, OutboxRateLimit, RegisteredTransceiver, etc.). Each has an 8-byte Anchor discriminator. If two account types share the same discriminator (sha256 collision in first 8 bytes), one could be substituted for another.

**How to test:**
- Compute Anchor discriminators for all NTT account types: `sha256("account:<AccountName>")[..8]`
- Check for collisions across all NTT Manager and Transceiver account types
- Attempt to pass an InboxRateLimit account where an InboxItem is expected
- Verify Anchor's `Account<'info, T>` type is used (auto-validates discriminator)

**What makes it exploitable:** Discriminator collision combined with insufficient type checking.

**Severity:** Medium (unlikely collision, but worth verifying)

---

## 9. NTT Fork Vulnerabilities (Ethena, Custom Deployments)

### 9.1 Ethena USDe NTT Fork with Token-2022 Transfer Hook

**Mechanism:** Ethena deployed a custom NTT fork for USDe bridging that uses Token-2022 with transfer hooks. The transfer hook enables additional logic during token transfers (e.g., compliance checks, blacklisting). Specific risks:
- The transfer hook adds a CPI level, reducing available depth for other operations
- If the transfer hook reverts, the entire `release_inbound` fails -- creating a DoS vector
- The transfer hook could be upgraded independently of the NTT Manager
- If the hook performs state changes, those changes interact with NTT's own state machine

**How to test:**
- Identify the transfer hook program for the Ethena USDe token
- Check if the hook can revert transfers (blacklist functionality)
- Test `release_inbound_mint` with the hook enabled -- verify CPI depth is sufficient
- Check if the hook program is upgradeable and who controls it
- Verify the hook does not modify any NTT Manager state
- Test what happens when the hook denies a transfer mid-release

**What makes it exploitable:** Hook program upgradeability, hook reverts causing DoS, or hook state interference.

**Severity:** High

---

### 9.2 Custom NTT Manager Instruction Additions

**Mechanism:** NTT forks often add custom instructions to the Manager (e.g., `emergency_drain`, `admin_mint`, `set_fee`). Each additional instruction is an additional attack surface. Common dangerous additions:
- Instructions that interact with the custody account outside the normal receive flow
- Instructions that modify the InboxItem after creation
- Instructions that change the token_authority PDA behavior
- Admin instructions without timelock or multisig protection

**How to test:**
- Diff the fork against the official NTT Manager (wormhole-foundation/example-native-token-transfers)
- List ALL instructions in the forked Manager -- identify any additions
- For each additional instruction, verify access control and state impact
- Check for instructions that can modify InboxItem, Config, Peer, or rate limit state
- Verify no instruction can bypass the receive flow to mint/unlock tokens

**What makes it exploitable:** Forked NTT Manager with additional privileged instructions that bypass security controls.

**Severity:** High (varies by fork)

---

### 9.3 NTT Deployment Configuration Errors

**Mechanism:** NTT requires careful configuration across chains. Common misconfigurations:
- **Wrong peer address:** Setting the peer to a test deployment or wrong chain's Manager
- **Threshold=0 or Threshold>registered_transceivers:** Either no verification or permanent locking
- **Rate limit=0:** No rate limiting at all
- **Wrong mode:** Burning mode without mint authority, or Locking mode without funded custody
- **Decimal mismatch:** Different decimal configurations between paired NTT deployments

**How to test:**
- Read the NTT Manager config account and verify all fields
- Cross-reference peer addresses with the actual NTT Manager addresses on peer chains
- Verify threshold <= number of registered transceivers
- Verify threshold > 0
- Check rate limit configuration (both inbound and outbound)
- Verify mode matches token authority setup (Burning = mint authority, Locking = custody)

**What makes it exploitable:** Any configuration error in the deployment.

**Severity:** Varies (Critical for threshold/peer errors, High for rate limit/mode errors)

---

## 10. Audit Findings Summary

### 10.1 Neodyme -- Wormhole NTT Solana Audit (2024)

- Audited the Solana NTT Manager and Wormhole Transceiver
- Assessed the rate limiting mechanism, InboxItem voting, and token authority management
- Focused on the Verify VAA Shim integration
- Specific findings not fully public; covered account validation and CPI security

### 10.2 OtterSec -- Wormhole NTT (2024)

- Comprehensive audit of the NTT framework across Solana and EVM
- Covered transceiver registration, peer management, and message flow
- Assessed the multi-transceiver voting mechanism
- Reviewed rate limiting arithmetic

### 10.3 Zellic -- Wormhole Core Bridge and NTT

- Multiple assessment rounds
- Covered the Verify VAA Shim used by NTT Wormhole Transceiver
- Assessed guardian signature verification on Solana
- Reviewed the post-$326M-hack security improvements

### 10.4 Trail of Bits -- Wormhole Core Bridge (2022, post-hack)

- Post-incident audit of the Wormhole Core Bridge
- Identified additional account validation issues beyond the original exploit
- Recommended defense-in-depth improvements
- Findings led to the Verify VAA Shim architecture

### 10.5 Immunefi Bounty Payouts

- **$10M payout (Feb 2023):** Critical Solana Core Bridge vulnerability in `post_vaa`
- **$2.5M cumulative smaller payouts:** Various medium/high findings across the ecosystem
- **Active program:** Up to $2.5M for critical findings in NTT scope

### 10.6 Cantina -- Wormhole NTT (2024)

- Assessed the NTT framework focusing on cross-chain accounting invariants
- Reviewed the trimmed amount decimal conversion logic
- Checked for supply conservation across chains

---

## 11. Bug Bounty Targets and Scope

### Wormhole (Immunefi -- $2.5M max)

- **In scope:** Wormhole Core Bridge, NTT Manager, NTT Transceiver, Verify VAA Shim
- **Key focus:** Guardian signature bypass, accounting errors, unauthorized minting
- **Solana programs explicitly in scope**
- **URL:** https://immunefi.com/bug-bounty/wormhole/

### Ethena (Immunefi -- $3M max)

- **In scope:** USDe cross-chain infrastructure including NTT fork
- **Key focus:** Token-2022 transfer hook interactions, NTT Manager deviations
- **EVM contracts primary, but cross-chain logic impacts Solana**

### Lido wstETH NTT (via Wormhole bounty)

- **In scope:** wstETH NTT deployment
- **Key focus:** Locking mode custody security, rate limiting

### Circle CCTP (separate from NTT, but often co-deployed)

- **Not NTT but frequently confused with it**
- **CCTP uses attestation-based minting, not VAA-based**

---

## Quick Reference: Attack Severity Matrix

| ID | Attack Vector | Severity | Category |
|----|--------------|----------|----------|
| 1.1 | VAA replay / InboxItem digest collision | Critical | NTT |
| 1.2 | Three-phase receive flow manipulation | High | NTT |
| 1.3 | Decimal trimming mismatch | Critical/Medium | NTT |
| 1.4 | OutboxItem release timestamp manipulation | High | NTT |
| 1.5 | Peer validation bypass | Critical | NTT |
| 1.6 | Source NTT Manager spoofing | Critical | NTT |
| 2.1 | Sysvar impersonation ($326M-style) | Critical | Wormhole |
| 2.2 | Guardian set transition attack | High | Wormhole |
| 2.3 | VAA body manipulation (post-sign) | High | Wormhole |
| 2.4 | Emitter address validation | Critical | Wormhole |
| 2.5 | Core Bridge vulnerability ($10M bounty class) | Critical | Wormhole |
| 2.6 | Consistency level exploitation | Medium | Wormhole |
| 3.1 | Guardian collusion (13-of-19) | Critical | Guardian |
| 3.2 | Single guardian key extraction | Critical* | Guardian |
| 3.3 | Guardian denial of service | High | Guardian |
| 4.1 | Compromised transceiver attestation | Critical | Transceiver |
| 4.2 | Transceiver registration manipulation | High | Transceiver |
| 4.3 | TransceiverMessage PDA collision | Medium/High | Transceiver |
| 4.4 | Cross-transceiver inconsistency | High | Transceiver |
| 5.1 | Rate limit refill arithmetic overflow | High | Rate Limit |
| 5.2 | Per-chain vs global rate limit confusion | Medium | Rate Limit |
| 5.3 | Release delay manipulation | Medium | Rate Limit |
| 5.4 | Outbox rate limit fragmentation | Low | Rate Limit |
| 6.1 | Bitmap threshold attack | High | InboxItem |
| 6.2 | InboxItem closure and re-initialization | Critical | InboxItem |
| 6.3 | Release status bitmap manipulation | Medium | InboxItem |
| 7.1 | Token authority PDA abuse | Critical | Token |
| 7.2 | Mode switching mid-flight | High | Token |
| 7.3 | Custody account drain | Critical | Token |
| 7.4 | Mint authority transfer irreversibility | High | Token |
| 8.1 | Verify VAA Shim account validation | Critical | Solana |
| 8.2 | CPI authority escalation via token_authority | Critical | Solana |
| 8.3 | Remaining accounts injection | High | Solana |
| 8.4 | Token-2022 compatibility issues | High | Solana |
| 8.5 | Program upgrade authority exploitation | Critical | Solana |
| 8.6 | Anchor discriminator collision | Medium | Solana |
| 9.1 | Ethena transfer hook risks | High | Fork |
| 9.2 | Custom instruction additions | High | Fork |
| 9.3 | Deployment configuration errors | Varies | Fork |

\* Severity depends on transceiver threshold configuration

---

## Puente Test Patterns for Wormhole NTT

### Pattern W1: Forge Guardian Signature

```bash
puente relay when --target "*" --action "forge_guardian" --one-shot
```

Tests: 2.1, 8.1 -- Delivers a VAA signed by a non-guardian key. The transceiver should reject the signature.

### Pattern W2: Replay VAA

```bash
puente relay when --target "*" --action "replay_vaa" --one-shot
```

Tests: 1.1, 6.2 -- Re-delivers an already-processed VAA. The Manager should reject at `redeem` (InboxItem already initialized).

### Pattern W3: Modify Payload

```bash
puente relay when --target "*" --action "modify_payload" --one-shot
```

Tests: 2.3 -- Modifies the payload after guardian signing. The VAA hash verification should fail.

### Pattern W4: Invalid Emitter

```bash
puente relay when --target "*" --action "invalid_emitter" --one-shot
```

Tests: 2.4, 1.6 -- Delivers a VAA with the correct guardian signature but wrong emitter address. The transceiver should reject it against the TransceiverPeer.

### Pattern W5: Stale Guardian Set

```bash
puente relay when --target "*" --action "stale_guardian_set" --one-shot
```

Tests: 2.2 -- Delivers a VAA signed with an old (expired) guardian set index. The Verify VAA Shim should reject the stale set.

---

## Key Repos to Audit

1. `wormhole-foundation/example-native-token-transfers` -- official NTT reference implementation (Solana + EVM)
2. `wormhole-foundation/wormhole` -- Core Bridge (guardian signature verification)
3. `wormhole-foundation/wormhole-solana-sdk` -- Verify VAA Shim and Post Message Shim
4. `ethena-labs/ethena-ntt-transports` -- Ethena USDe NTT fork with Token-2022
5. `wormhole-foundation/wormhole-dashboard` -- NTT deployment monitoring
6. Deployment configs: `deployment/<network>/<token>/` in the NTT repo

---

## Key Differences from LayerZero OFT Attack Vectors

| Attack Surface | LayerZero OFT | Wormhole NTT | Notes |
|---------------|--------------|-------------|-------|
| Verification bypass | DVN collusion (configurable threshold) | Guardian collusion (fixed 13/19) | NTT: fixed trust, no per-app override |
| Replay protection | Sequential nonce per pathway | InboxItem digest (hash-based) | NTT: no ordering guarantee |
| Receive flow | 2-step (verify + lzReceive) | 3-step (receive + redeem + release) | NTT: larger attack window |
| Rate limiting | App-level (optional) | Built-in (inbound + outbound) | NTT: stronger default protection |
| Token modes | OFT (burn) or Adapter (lock) | Burning or Locking (switchable) | NTT: runtime mode switching = risk |
| Compose messages | Supported (lzCompose) | Not in NTT (transfers only) | NTT: smaller attack surface |
| Multi-verifier | X-of-Y DVN config per app | N-of-M transceiver voting bitmap | NTT: bitmap manipulation risks |
| Admin power | setPeer, setDVN, pause | setPeer, register transceiver, set mode, set threshold | NTT: more admin controls = more risk |
| Protocol governance | LayerZero multisig (library swap) | Wormhole guardian governance (guardian set rotation) | Both: protocol-level trust |
| Known exploits | None on V2 (V1 pre-flight bug) | $326M hack (2022), $10M bounty (2023) | NTT: battle-tested but scarred |

---

## Sources

- [Wormhole $326M Exploit Post-Mortem (2022)](https://wormhole.com/blog/wormhole-incident-report-02-02-22)
- [Wormhole $10M Immunefi Bounty (2023)](https://medium.com/immunefi/wormhole-uninitialized-proxy-bugfix-review-90250c41a43a)
- [Wormhole NTT Documentation](https://wormhole.com/docs/build/contract-integrations/native-token-transfers/)
- [Wormhole NTT Architecture Overview](https://wormhole.com/docs/build/contract-integrations/native-token-transfers/architecture/)
- [Wormhole NTT Security Considerations](https://wormhole.com/docs/build/contract-integrations/native-token-transfers/deployment/security/)
- [Wormhole Guardian Network](https://wormhole.com/docs/learn/infrastructure/guardians/)
- [Wormhole Immunefi Bug Bounty](https://immunefi.com/bug-bounty/wormhole/)
- [Neodyme -- Token-2022 Extension Security](https://neodyme.io/en/blog/token-2022/)
- [Wormhole NTT Solana Source (example-native-token-transfers)](https://github.com/wormhole-foundation/example-native-token-transfers)
- [Wormhole Core Bridge Audits (Trail of Bits, OtterSec, Neodyme)](https://github.com/wormhole-foundation/wormhole/tree/main/audits)
- [Ethena USDe NTT Fork Analysis](https://github.com/ethena-labs/ethena-ntt-transports)
- [Helius -- Hitchhiker's Guide to Solana Program Security](https://www.helius.dev/blog/a-hitchhikers-guide-to-solana-program-security)
- [Zellic -- Wormhole Security Assessments](https://reports.zellic.io)
- [Chainlink -- 7 Cross-Chain Bridge Vulnerabilities](https://chain.link/education-hub/cross-chain-bridge-vulnerabilities)
- [Rekt News -- Wormhole (rekt #2)](https://rekt.news/wormhole-rekt/)
