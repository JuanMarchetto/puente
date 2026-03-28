# LayerZero V2 OFT Bridge Attack Vectors -- Comprehensive Bug Hunting Reference

*Compiled: 2026-03-27*
*Scope: LayerZero V2 OFT (Solana + EVM), cross-chain bridge patterns, Anchor/Solana-specific issues*

---

## Table of Contents

1. [OFT-Specific Attack Vectors](#1-oft-specific-attack-vectors)
2. [LayerZero Protocol-Level Vulnerabilities](#2-layerzero-protocol-level-vulnerabilities)
3. [Cross-Chain Bridge General Attack Patterns](#3-cross-chain-bridge-general-attack-patterns)
4. [Solana CPI Security Issues](#4-solana-cpi-security-issues)
5. [Anchor Framework Vulnerabilities](#5-anchor-framework-vulnerabilities)
6. [Audit Findings Summary](#6-audit-findings-summary)
7. [Bug Bounty Targets and Scope](#7-bug-bounty-targets-and-scope)

---

## 1. OFT-Specific Attack Vectors

### 1.1 Shared Decimal Precision Loss / Dust Theft

**Mechanism:** OFT normalizes token amounts to `sharedDecimals` (default 6) before cross-chain transfer. The conversion formula is:
```
decimalConversionRate = 10^(localDecimals - sharedDecimals)
amountSD = amountLD / decimalConversionRate
flooredAmountLD = floor(amountLD / decimalConversionRate) * decimalConversionRate
dust = amountLD - flooredAmountLD
```
The dust is returned to the sender. If custom fee logic or overridden `_debit`/`_credit` functions apply fees BEFORE dust removal, the fee calculation operates on the wrong amount, and the user loses more than intended.

**How to test:**
- Send amounts with maximum dust (e.g., on 18-decimal EVM chain with sharedDecimals=6, send amounts ending in 999999999999)
- Verify dust is correctly refunded to sender
- Check that fee calculations happen in the correct order relative to `_removeDust()`
- Test with amount = 1 wei -- does it round to zero, burning the user's token for nothing?
- Send repeated small amounts that individually round to zero to check cumulative theft

**What makes it exploitable:** Custom OFT implementations that override `_debit()` or apply fees before the standard dust removal. The standard implementation is safe, but forks may not be.

**Severity:** Medium (standard), High (if custom fee logic is present)

---

### 1.2 uint64 Overflow in Shared Decimal Conversion

**Mechanism:** OFT encodes `amountSD` as uint64. When `localDecimals == sharedDecimals` (both 18), `_toSD()` casts the amount directly to uint64 with NO decimal division. Any amount > 2^64-1 (18,446,744,073,709,551,615) silently truncates, meaning a user transferring a large amount receives far less on the destination.

On Solana specifically, balances are already u64, but if sharedDecimals is set to a value equal to localDecimals (e.g., both 9), the same truncation risk exists for amounts exceeding u64 max.

**How to test:**
- Find OFTs where localDecimals == sharedDecimals
- Attempt to send amounts near uint64 max boundary
- Verify the program rejects or correctly handles the overflow
- Check for `checked_mul` / `checked_div` usage in decimal conversion

**What makes it exploitable:** Misconfigured OFTs with sharedDecimals set equal to localDecimals, combined with tokens that have very large supplies.

**Severity:** High

---

### 1.3 Mint/Burn Asymmetry

**Mechanism:** In burn-and-mint OFTs, the source chain burns tokens and the destination chain mints them. If the burn amount (after dust removal and fees) does not exactly equal the mint amount, token supply becomes inconsistent. Over many transactions, this can inflate or deflate the circulating supply.

Specific risk vectors:
- Rounding differences between chains (EVM rounds differently than Solana/Move)
- Fee-on-transfer tokens used with OFT Adapter: the adapter locks fewer tokens than reported
- Different `decimalConversionRate` values on source vs. destination due to misconfigured sharedDecimals

**How to test:**
- Track total supply across all chains before and after a series of transfers
- Send token A->B->C->A in a loop, verify no tokens were created or destroyed (beyond fees)
- Use fee-on-transfer tokens with OFTAdapter to check if locked amount matches reported amount
- Compare `amountReceivedLD` on destination vs `amountSentLD - fees` on source

**What makes it exploitable:** Custom OFT implementations, fee-on-transfer tokens, or rebasing tokens used with the standard OFT/Adapter without proper accommodation.

**Severity:** Critical (if supply can be inflated)

---

### 1.4 Compose Message Impersonation (Tapioca-style)

**Mechanism:** In OFT implementations that support compose messages, the `lzCompose` function processes nested operations after tokens are credited. A discovered vulnerability in Tapioca showed that when compose messages contain nested sub-messages, the first message executes with the correct `srcChainSender`, but subsequent nested messages execute with `address(this)` (the OFT contract itself) as the sender. This allows an attacker to execute arbitrary operations with the OFT's authority.

**How to test:**
- Craft compose messages with multiple nested `_nextMsg` fields
- Check if the `srcChainSender` is correctly propagated through all nested calls
- Verify that the `from` parameter in `lzCompose` is validated against the expected OFT address
- Test compose messages from unauthorized source contracts

**What makes it exploitable:** OFTs that implement compose functionality without propagating the original sender identity through all recursive calls.

**Severity:** Critical

---

### 1.5 Missing `from` / `msg.sender` Validation in lzCompose

**Mechanism:** When implementing `lzCompose`, two separate validations are required:
1. `msg.sender` must be the official EndpointV2 contract
2. `from` parameter must match the expected OFT token contract

Failing to validate either allows unauthorized contracts to trigger composed operations. On Solana, the equivalent is verifying the CPI caller program ID and the originating OApp.

**How to test:**
- Call `lzCompose` directly (not through the Endpoint) with a crafted `from` address
- Call through a fake endpoint with the correct `from` address
- Verify both checks are present and correctly implemented

**What makes it exploitable:** Missing either validation check in the compose receiver.

**Severity:** Critical

---

### 1.6 Rate Limit Bypass

**Mechanism:** The Solana OFT program includes rate limiting (error code 6005 `RateLimitExceeded`). Rate limits are configured per-peer via `PeerConfig`. If rate limits can be bypassed -- by using a different peer, resetting through admin functions, or through arithmetic overflow in the rate limit accounting -- an attacker can drain tokens faster than intended.

**How to test:**
- Check rate limit configuration for each peer
- Verify rate limits cannot be circumvented by splitting across multiple transactions
- Look for arithmetic issues in rate limit accumulator (overflow/underflow)
- Check if rate limits apply to both send and receive directions
- Test if pauser/unpauser roles can reset rate limit state

**What makes it exploitable:** Arithmetic errors in rate limit tracking, or admin roles that can disable limits.

**Severity:** High

---

### 1.7 OFTAdapter Collateral Drain

**Mechanism:** OFTAdapter uses lock-and-mint model. The adapter contract holds locked tokens as collateral for all minted OFTs across chains. Attack vectors:
- Multiple OFTAdapters for the same token break unified liquidity -- destination chain may not have enough tokens to redeem
- Admin/owner can upgrade the adapter contract to drain locked tokens
- Rehypothecation: governance can redirect locked tokens to yield strategies, introducing slashing/loss risk

**How to test:**
- Check if only one adapter exists per token (multiple adapters = broken invariant)
- Verify adapter contract upgradeability and owner permissions
- Test that locked amount always equals total minted across all destination chains
- Check for functions that allow moving locked tokens out of escrow

**What makes it exploitable:** Upgradeable adapter contracts, malicious governance, or multiple adapters creating unbacked minted tokens.

**Severity:** Critical

---

### 1.8 Solana OFT Mint Authority Misconfiguration

**Mechanism:** The Solana OFT requires the Mint Authority to be transferred to the OFTStore PDA for `lz_receive` to work (minting on receive). The OFTStore operates as a "1 of N Multisig" where OFTStore is always required as signer, with optional additional minters.

Attack vectors:
- If additional minters are added that are not properly secured, they can mint tokens outside the OFT flow, inflating supply
- If mint authority is set to "OFTStore only" mode, this is irreversible -- losing the OFT program's upgrade authority means permanent loss of mint control
- If the OFT program itself has a vulnerability, the mint authority gives it unlimited minting power

**How to test:**
- Check `InitOFTParams` for additional minters list
- Verify each additional minter is a secure, audited program
- Test that only the OFTStore (via `lz_receive` CPI path) can invoke mint
- Check if the `InvalidMintAuthority` (error 6007) check is enforced on every receive

**What makes it exploitable:** Additional unaudited minters, or a vulnerability in the OFT program itself that can be leveraged to mint arbitrary amounts.

**Severity:** Critical

---

### 1.9 Slippage Parameter Manipulation

**Mechanism:** The OFT `send` function includes slippage parameters. The `SlippageExceeded` error (code 6003) protects users from receiving less than expected. However, if slippage parameters are not properly validated, or if the `minAmountLD` is set to zero by the caller:
- Frontend manipulation can set minAmountLD=0, accepting any amount
- Sandwich attacks on the destination chain can extract value between debit and credit

**How to test:**
- Send with `minAmountLD = 0` and verify behavior
- Check if the protocol enforces minimum slippage protection
- Verify enforcedOptions cannot be bypassed by extraOptions

**What makes it exploitable:** Missing minimum slippage enforcement at the contract level.

**Severity:** Medium

---

### 1.10 Solana OFT Local Decimals Overflow

**Mechanism:** On Solana, token balances are u64. Setting localDecimals too high (e.g., 18) caps the maximum supply to ~18 whole tokens. If an OFT is configured with 18 local decimals on Solana, the `amountSD * decimalConversionRate` calculation on receive can overflow u64 for any meaningful amount.

**How to test:**
- Check localDecimals configuration in OFTStore
- Calculate max representable amount: 2^64 / 10^localDecimals
- Send amounts near the overflow boundary
- Verify checked arithmetic is used in the conversion

**What makes it exploitable:** Misconfigured localDecimals on Solana where the default should be 9 (SPL standard) but is overridden to match EVM chains.

**Severity:** High

---

## 2. LayerZero Protocol-Level Vulnerabilities

### 2.1 DVN Collusion / Compromise

**Mechanism:** Applications configure their Security Stack as "X of Y of N" DVN requirements. If an application uses a weak configuration (e.g., 1/1/1 -- single required DVN), compromising that one DVN allows forging arbitrary cross-chain messages including fake token mints.

49 DVNs are available. DVN types vary: centralized services, zk-proof based, middleware chains, consortium signers. Mixing types provides defense-in-depth, but many projects use minimal configurations.

**How to test:**
- Query the OApp's DVN configuration on each endpoint
- Check if the configuration is 1/1/1 (single point of failure)
- Verify DVN diversity (not all from same provider)
- Check if application uses default configuration (vulnerable to endpoint library changes)

**What makes it exploitable:** Weak DVN configuration (single DVN) or DVNs controlled by related parties.

**Severity:** Critical

---

### 2.2 Default Configuration Library Swap (Prestwich "Zero Validation")

**Mechanism:** The LayerZero Multisig can:
1. Register a new (malicious) verification library via `newVersion()`
2. Set it as the default receive library via `setDefaultReceiveVersion()`
3. All applications using default configuration are now dragged along to the malicious library

Applications that explicitly set their receive library version are immune. But applications using defaults (common in early deployments) can have their messages intercepted, modified, or forged.

**How to test:**
- Check if the OApp explicitly sets `receiveLibraryAddress` or relies on defaults
- Verify the OApp implements `allowInitializePath` to restrict accepted sources
- Monitor for MessageLib version changes on the endpoint

**What makes it exploitable:** Applications relying on default endpoint configuration rather than explicitly pinning library versions.

**Severity:** Critical (for default-configured apps)

---

### 2.3 UltraLightNode Proof Modification (In-Flight Message Tampering)

**Mechanism:** After DVNs and relayers sign off on messages, the proof validation library (`FPValidator`) parses and delivers packets. The `validateTransactionProof()` function loads a per-chain proof library that receives untrusted input and returns parsed packets. It NEVER validates that `packet.payload` has not been substituted, allowing the proof library to modify payloads in transit.

This is not theoretical -- LayerZero actively uses this for Stargate via `_secureStgPayload()` which rewrites Stargate payloads after verification. The same mechanism can be used to modify any OFT payload.

**How to test:**
- Examine the FPValidator contract for the target chain
- Check if any `_secure*Payload()` functions exist that modify payloads
- Verify the application validates payload integrity independently of the proof library

**What makes it exploitable:** The proof validation architecture allows payload substitution by design.

**Severity:** Critical

---

### 2.4 Ordered Execution Deadlock

**Mechanism:** When ordered execution is enabled, messages must be processed sequentially by nonce. If ANY transaction in the sequence reverts (due to insufficient gas, invalid state, or deliberate sabotage), ALL subsequent messages are blocked until that nonce is resolved.

The `nextNonce()` function determines which nonce is expected next. A stale or incorrect return value creates permanent deadlock. Recovery requires the OApp owner/delegate to call `Endpoint::skip()`.

**How to test:**
- Force a revert in `lz_receive` for a low-nonce message
- Verify that subsequent higher-nonce messages are blocked
- Test the `skip()` recovery mechanism
- Check if `nextNonce()` can return stale values

**What makes it exploitable:** Any condition that causes `lz_receive` to revert, combined with ordered execution mode.

**Severity:** High (DoS)

---

### 2.5 LazyInboundNonce Gas Exhaustion

**Mechanism:** The `_clearPayload` function loops through verified nonces to lazily update `lazyInboundNonce`. If messages are delivered out of order (high nonce first), clearing requires iterating through all preceding nonces. With many queued messages, this exceeds gas limits and causes transaction failure.

On Solana, this translates to compute unit exhaustion.

**How to test:**
- Queue many messages out of order (e.g., deliver nonce 100 before nonces 1-99)
- Attempt to clear nonce 100 and measure compute/gas consumption
- Verify the loop has a bounded iteration count

**What makes it exploitable:** Out-of-order delivery with large nonce gaps, combined with the lazy update pattern.

**Severity:** Medium (DoS)

---

### 2.6 Gas/Compute Limit Enforcement Gap

**Mechanism:** The gas/compute limits specified in `send()` options are NOT enforced by the protocol. The options are "an off-chain agreement with the Executor." This means:
- `lzReceive` can be executed with different `msg.value` than specified
- Gas limits from the sender are not checked at execution time
- Any address can call `lzReceive` through the endpoint (not just the designated executor)

On Solana, the compute budget is set per-transaction and can be manipulated by the executor.

**How to test:**
- Call `lzReceive` with less compute than the options specify
- Verify the application does not depend on `msg.value` from options
- Check if the application encodes expected values in the payload for on-chain validation
- Test calling `lzReceive` from non-executor addresses

**What makes it exploitable:** Applications that rely on execution options for security rather than validating values on-chain.

**Severity:** High

---

### 2.7 Peer Misconfiguration

**Mechanism:** `setPeer()` must be called correctly on BOTH chains. If:
- Only one side has the peer set, messages sent from the unconfigured side will be rejected
- A malicious peer is set (e.g., attacker's contract on destination chain), all cross-chain messages route to the attacker
- Removing a peer does not invalidate in-flight messages already sent to the old peer

**How to test:**
- Check peer configuration on all chains -- verify bidirectional consistency
- Test what happens when a peer is changed while messages are in flight
- Verify only the admin/delegate can call `setPeer()` / `set_peer_config()`
- Check if `setPeer(0)` (zero address) disables a pathway

**What makes it exploitable:** Admin key compromise combined with the ability to redirect all cross-chain traffic.

**Severity:** Critical

---

### 2.8 Pause Asymmetry

**Mechanism:** If pausing is only implemented on one direction (send but not receive, or vice versa), an attacker can exploit the active direction while the other is paused. For example, if send is paused but receive is not, an attacker who already has forged messages in the DVN pipeline can still execute them.

**How to test:**
- Verify that `set_pause` (error code 6008 `Paused`) applies to both `send()` and `lz_receive()`
- Test sending a message, pausing, then attempting to execute the receive
- Check if the pauser role is separate from the admin role

**What makes it exploitable:** Asymmetric pause implementation.

**Severity:** Medium

---

## 3. Cross-Chain Bridge General Attack Patterns

### 3.1 Message Replay

**Mechanism:** Without proper replay protection, a valid cross-chain message can be re-submitted to trigger duplicate execution (e.g., double-mint). LayerZero uses sequential nonces per-pathway and stores processed message hashes.

Historical example: Bridges without chain-specific nonces allowed replaying transactions from forked chains.

**How to test:**
- Re-submit an already-processed message to `lz_receive` / `clear()`
- Verify the nonce is incremented and the payload hash is consumed
- Check that the GUID (nonce + path) cannot be reused
- Test replay across different pathways (same nonce, different srcEid)

**What makes it exploitable:** Missing or broken nonce tracking, or failure to include chain ID in message authentication.

**Severity:** Critical

---

### 3.2 Message Forgery

**Mechanism:** An attacker crafts a fake cross-chain message that passes verification. In LayerZero V2, this requires compromising the DVN set or exploiting the proof validation library. Historical examples:
- **Wormhole ($326M):** Attacker injected a fake sysvar account to bypass signature verification, forging a message to mint 120,000 wETH
- **Nomad ($190M):** Faulty initialization set `committedRoot` to zero, allowing anyone to pass message verification

**How to test:**
- Attempt to call `lz_receive` / `clear()` / `mock_verify()` with crafted payloads
- Verify that all PDA derivations use the correct seeds (srcEid, sender, nonce)
- Check that PayloadHash validation is performed before credit operations
- Test with modified payload bytes while keeping the same hash

**What makes it exploitable:** Weak verification logic, missing hash checks, or PDA seed manipulation.

**Severity:** Critical

---

### 3.3 Validator/Signer Key Compromise

**Mechanism:** Bridges secured by multisig validator sets can be compromised if enough keys are stolen.
- **Ronin ($624M):** 5 of 9 validator keys compromised via spear phishing
- **Harmony Horizon ($100M):** 2 of 5 multisig keys compromised

LayerZero V2's defense is the configurable Security Stack, but a 1/1/1 DVN configuration recreates the single-key problem.

**How to test:**
- Identify all signing authorities in the DVN configuration
- Check multisig thresholds relative to total signers
- Verify key management practices (HSM usage, geographic distribution)
- Test if a compromised DVN can forge messages unilaterally

**What makes it exploitable:** Insufficient multisig threshold, poor key management, social engineering.

**Severity:** Critical

---

### 3.4 Token Supply Accounting Mismatch

**Mechanism:** Bridges must maintain perfect 1:1 correspondence between locked/burned tokens on source and minted/unlocked tokens on destination. Research found 1.83% of cross-chain transactions had amount inconsistencies across four bridges. Sources of mismatch:
- Fee-on-transfer tokens (actual received differs from reported)
- Rebasing tokens (balance changes between lock and message processing)
- Rounding in decimal conversion
- Failed transactions marked as successful

**How to test:**
- Implement cross-chain accounting: sum all locked + sum all minted = constant
- Monitor for discrepancies after each transfer cycle
- Use Puente to simulate rapid bidirectional transfers and verify supply conservation
- Test with fee-on-transfer and rebasing token mocks

**What makes it exploitable:** Any source of discrepancy between debit and credit amounts across chains.

**Severity:** Critical

---

### 3.5 Oracle/Price Manipulation

**Mechanism:** While OFTs do not directly use price oracles, DeFi protocols using bridged OFT tokens on destination chains may depend on price feeds. An attacker can:
- Exploit latency between cross-chain message delivery and price feed updates
- Borrow cheaply on one chain using the OFT as collateral, then crash the price on another chain
- Manipulate AMM pools on the destination chain before the bridged tokens arrive

**How to test:**
- Measure latency between send() and lz_receive() execution
- Check if DeFi integrations use time-weighted or cross-chain aware price feeds
- Simulate cross-chain arbitrage scenarios

**What makes it exploitable:** Price feed latency combined with cross-chain settlement time.

**Severity:** Medium-High (for DeFi integrations)

---

### 3.6 Front-Running / Sandwich Attacks

**Mechanism:** Cross-chain messages are visible in mempool/transaction logs before execution. An attacker can:
- Front-run `lz_receive` by manipulating destination chain state
- Sandwich the receive transaction to extract MEV
- On Solana, transaction ordering in blocks can be influenced by validators

**How to test:**
- Monitor PacketSent events and attempt to front-run the corresponding lz_receive
- Check if the OFT enforces minimum output amounts independent of the sender's slippage settings
- Test with Jito bundles on Solana to simulate MEV extraction

**What makes it exploitable:** Visible cross-chain message content combined with predictable execution timing.

**Severity:** Medium

---

## 4. Solana CPI Security Issues

### 4.1 Arbitrary CPI Invocation

**Mechanism:** If a program invokes another program without verifying the target program ID, an attacker can substitute a malicious program that runs with the caller's authority. In the OFT context, this means verifying that the Endpoint program ID, Token program ID, and all CPI targets are correct.

**How to test:**
- Check all `invoke()` / `invoke_signed()` calls for program ID validation
- Verify Anchor's `Program<'info, T>` type is used (auto-validates)
- Attempt to pass a fake Endpoint program ID in remaining_accounts
- Check that the OFT's CPI to the Endpoint uses the correct program ID

**What makes it exploitable:** Missing program ID verification on any CPI call.

**Severity:** Critical

---

### 4.2 CPI Depth Exhaustion (DoS)

**Mechanism:** Solana enforces max CPI depth of 4. The OFT send instruction already uses 4 levels: OFT -> Endpoint -> ULN -> Worker -> Pricefeed. Any additional CPI into the OFT program (e.g., from a staking program) exceeds the limit and fails. Token-2022 transfer hooks consume one CPI level each, further constraining the budget.

**How to test:**
- Trace the full CPI chain for send() and lz_receive()
- Count CPI depth including Token program calls
- Test with Token-2022 tokens that have transfer hooks enabled
- Verify the program handles CPI depth exceeded errors gracefully

**What makes it exploitable:** Token-2022 transfer hooks or additional wrapper programs that push CPI depth past 4.

**Severity:** Medium (DoS)

---

### 4.3 Account Reloading After CPI

**Mechanism:** After a CPI call on Solana, deserialized accounts contain stale data. Anchor does NOT automatically refresh accounts. If the OFT program reads account state after calling the Endpoint or Token program via CPI, it may operate on outdated balances or nonce values.

**How to test:**
- Identify all account reads that occur AFTER CPI calls
- Check for `account.reload()` calls after CPIs
- Verify that balance checks after token transfers use reloaded state
- Test for state inconsistency between pre-CPI and post-CPI account data

**What makes it exploitable:** Logic that depends on account state that changed during a CPI, without reloading.

**Severity:** High

---

### 4.4 Remaining Accounts Injection

**Mechanism:** LayerZero's Solana OFT uses `ctx.remaining_accounts` extensively to pass dynamic account lists (DVN accounts, endpoint accounts, etc.). These accounts bypass Anchor's standard validation. An attacker can inject malicious accounts in the remaining_accounts array.

The `lz_receive_types` function returns the expected account list, and `lz_receive` should validate that remaining_accounts match. But if validation is incomplete, injected accounts can redirect funds or corrupt state.

**How to test:**
- Compare the accounts returned by `lz_receive_types` with those passed to `lz_receive`
- Insert extra or modified accounts in remaining_accounts
- Check if each remaining account's owner and data are validated
- Verify PDA derivations for all dynamically-passed accounts

**What makes it exploitable:** Insufficient validation of remaining_accounts entries.

**Severity:** High

---

### 4.5 PDA Seed Manipulation

**Mechanism:** PDAs are derived from seeds + program_id. If seed values are attacker-controlled (e.g., derived from user input without sanitization), an attacker can force collisions or derive unintended PDAs. In the OFT context:
- PayloadHash PDA: seeds = ["PayloadHash", srcEid, sender, nonce]
- Nonce PDA: seeds = ["Nonce", srcEid, sender]
- OApp PDA: seeds = ["OApp", oapp_address]

If any seed component is not properly validated, PDA manipulation is possible.

**How to test:**
- Verify canonical bump seeds are stored and reused (not recalculated)
- Check that PDA seeds include all necessary discriminating fields
- Test with crafted srcEid/sender/nonce values to find collisions
- Verify that PDAs cannot be created outside the intended instruction flow

**What makes it exploitable:** Missing seed validation or non-canonical bump usage.

**Severity:** High

---

### 4.6 Token Account Closing / Lamport Drain

**Mechanism:** On Solana, token accounts hold rent-exempt lamports. When tokens are bridged OUT (burned/locked), the source token account may be left with zero token balance but still holds lamports. An attacker can:
- Close the token account to reclaim lamports
- If the program expects the token account to persist (for future receives), closing it breaks the receive path
- Tiny "dust" token balances can permanently trap lamport reserves

**How to test:**
- After a full balance send(), check if the token account can be closed
- Verify that lz_receive creates the ATA if it does not exist (uses Associated Token Program)
- Test receiving tokens to a closed ATA
- Check for `InvalidTokenDest` (error 6004) handling

**What makes it exploitable:** Programs that assume token accounts persist, combined with account closing.

**Severity:** Medium

---

### 4.7 Reentrancy via CPI Callbacks

**Mechanism:** Solana prevents direct reentrancy (A->B->A returns `ReentrancyNotAllowed`). However, indirect patterns can still cause issues:
- A program modifies state, makes a CPI, and the called program triggers an event that causes another transaction to interact with the modified state
- Token-2022 transfer hooks can execute arbitrary code during a transfer CPI
- Compose messages create a callback pattern that, while not true reentrancy, can execute with elevated authority

**How to test:**
- Deploy a malicious token with a transfer hook that attempts to call back into the OFT program
- Test the CEI (Checks-Effects-Interactions) pattern: verify all state updates happen before CPIs
- Check for reentrancy guards / locked flags in the OFTStore

**What makes it exploitable:** Transfer hooks or compose callbacks that interact with OFT state during execution.

**Severity:** Medium (Solana's runtime prevents the worst cases)

---

## 5. Anchor Framework Vulnerabilities

### 5.1 Missing Signer Check

**Mechanism:** If a privileged instruction does not verify `is_signer` on the authority account, anyone can call it by passing the correct pubkey. The Wormhole exploit ($326M) was caused by checking a pubkey without verifying `is_signer`.

**How to test (for OFT):**
- Check `set_oft_config`: requires `admin` as `signer: true` -- verify this is enforced
- Check `set_peer_config`: requires `admin` as `signer: true`
- Check `set_pause`: requires `signer` (pauser/unpauser)
- Check `withdraw_fee`: requires `admin` as `signer: true`
- For each, attempt to call without signing as admin

**What makes it exploitable:** Missing `signer` constraint on admin/authority accounts.

**Severity:** Critical

---

### 5.2 Missing Owner Check

**Mechanism:** Without verifying which program owns an account, an attacker can substitute a malicious account with the same structure but different owner. Anchor's `Account<'info, T>` automatically checks ownership, but `AccountInfo<'info>` and `UncheckedAccount<'info>` do not.

**How to test:**
- Identify all `UncheckedAccount` / `AccountInfo` usage in the OFT program
- For each, verify manual ownership checks are present
- Attempt to pass accounts owned by a different program
- Check that PeerConfig, OFTStore, and other state accounts use `Account<'info, T>`

**What makes it exploitable:** Using `AccountInfo` without manual ownership validation.

**Severity:** Critical

---

### 5.3 Type Cosplay / Discriminator Bypass

**Mechanism:** Anchor uses an 8-byte discriminator at the start of each account to identify its type. If a program deserializes an account without checking the discriminator, an attacker can pass a different account type (e.g., pass a PeerConfig where an OFTStore is expected).

**How to test:**
- Verify all account deserialization checks discriminators (Anchor's `Account<'info, T>` does this automatically)
- Create accounts with the same data layout but different discriminators
- Attempt to pass a crafted account that matches the expected data layout
- Check for raw `try_from_slice` usage that skips discriminator checks

**What makes it exploitable:** Manual deserialization that skips the 8-byte discriminator check.

**Severity:** High

---

### 5.4 Insecure Initialization / Frontrunning

**Mechanism:** Solana programs do not have constructors. Initialization instructions can be called by anyone unless explicitly restricted. An attacker monitoring the mempool can frontrun the initialization to set themselves as admin.

**How to test:**
- Check `init_oft`: verify it can only be called once (PDA already initialized check)
- Verify the `init_oft` caller becomes the admin and this cannot be changed by a frontrunner
- Check if `is_initialized` flags exist and are enforced
- Test calling `init_oft` twice

**What makes it exploitable:** Missing initialization guard or unrestricted initialization caller.

**Severity:** Critical

---

### 5.5 Integer Overflow/Underflow

**Mechanism:** Solana's BPF toolchain compiles in release mode by default, which DISABLES overflow panics. Silent overflows in token balance calculations can cause:
- Minting more tokens than intended
- Fee calculations wrapping to zero
- Rate limit counters overflowing

**How to test:**
- Check `Cargo.toml` for `overflow-checks = true` in `[profile.release]`
- Search for use of `checked_add`, `checked_sub`, `checked_mul`, `checked_div`
- Look for plain arithmetic operators (`+`, `-`, `*`, `/`) on u64 values
- Test with boundary values (0, 1, u64::MAX, u64::MAX-1)

**What makes it exploitable:** Missing overflow checks in release mode combined with arithmetic on user-controlled values.

**Severity:** Critical

---

### 5.6 Duplicate Mutable Accounts

**Mechanism:** If the same account is passed as two different mutable parameters, writes to one clobber the other. In the OFT context, this could mean the same token account is passed as both `token_source` and `token_escrow`.

**How to test:**
- Check for `constraint = account_a.key() != account_b.key()` on mutable account pairs
- Attempt to pass the same account for `token_source` and `token_dest` in send/receive
- Look for any instruction that takes two writable accounts of the same type

**What makes it exploitable:** Missing key-inequality constraints on mutable account pairs.

**Severity:** High

---

### 5.7 Closing Account Revival

**Mechanism:** When an account is closed by transferring all lamports out, it can be "revived" by sending lamports to the address within the same transaction. The old data may persist until the end of the transaction. If the OFT uses account closure for PayloadHash (after clear()), an attacker could revive the account and replay the clear.

**How to test:**
- Close a PayloadHash account via clear()
- Within the same transaction, send lamports to the closed account address
- Check if the account data can be re-read with the old payload hash
- Verify Anchor's `close` constraint zeros data AND sets the discriminator

**What makes it exploitable:** Account revival within the same transaction allowing data reuse.

**Severity:** Medium

---

## 6. Audit Findings Summary

### 6.1 Zellic (May 2024, Sept 2025) -- LayerZero OApp & OFT
- Assessed OApp and OFT implementations
- Multiple assessment rounds covering new features
- Specific findings not publicly disclosed in full

### 6.2 ChainSecurity -- LayerZero OFT/OApp
- Security audit of OFT and OApp contracts
- Covered EVM implementations
- Findings resolved during audit process

### 6.3 OtterSec (Sept 2024) -- LayerZero WAB V2
- Focused on anti-patterns that may lead to future security issues
- General findings about coding practices
- No immediate critical vulnerabilities reported

### 6.4 OpenZeppelin -- Across Protocol OFT Integration
- Differential audit of OFT integration
- Found `_removeDust()` ordering issues with custom fees
- Noted precision loss concerns with sharedDecimals conversion

### 6.5 Dedaub (May 2025) -- LayerZero DVN-AVS
- 1 High, 1 Medium, 1 Low finding
- High: admin role for AVS -- removed from protocol as fix
- All issues resolved during audit

### 6.6 Code4rena (Sept 2025) -- LayerZero Endpoint V2 Sui
- $103,000 audit pool
- Findings not yet publicly detailed

### 6.7 James Prestwich -- "Zero Validation" (Independent Analysis)
- Critical: Endpoint verifier drag-along via default library swap
- Critical: In-flight message payload modification via proof libraries
- Demonstrated active use of payload modification for Stargate
- Showed FPValidator on Aptos substitutes message hashes for block hashes

---

## 7. Bug Bounty Targets and Scope

### LayerZero (Immunefi -- $15M max)
- **In scope:** Endpoint V2, ULN, DVN, Executor, OFT, ONFT
- **Key constraint:** OFT/ONFT findings downgraded to LOW severity and rewards
- **Focus areas:** Endpoint contract vulnerabilities, DVN bypass, message forgery
- **Awarded ~$1M to whitehats to date**

### Ondo Finance (Immunefi -- $1M max, full severity)
- **In scope:** OndoMintBurnAdapter (Solana OFT)
- **Best target:** Solana OFT bugs at full severity rating
- **Focus areas:** Mint authority control, adapter logic, rate limiting

### Frax Finance (Self-run -- $10M, 10% of exploit)
- **In scope:** frax-oft-solana
- **Contact:** docs.frax.finance
- **Focus areas:** Custom OFT modifications, fee logic, governance

### USDT0 (Immunefi -- separate program)
- **In scope:** USDT0 OFT contracts (Tether's burn-and-mint OFT)
- **Focus areas:** Supply conservation, cross-chain accounting

---

## Quick Reference: Attack Severity Matrix

| ID | Attack Vector | Severity | Chain | Category |
|----|--------------|----------|-------|----------|
| 1.1 | Dust/precision theft | Medium-High | All | OFT |
| 1.2 | uint64 overflow | High | All | OFT |
| 1.3 | Mint/burn asymmetry | Critical | All | OFT |
| 1.4 | Compose impersonation | Critical | EVM | OFT |
| 1.5 | Missing compose validation | Critical | All | OFT |
| 1.6 | Rate limit bypass | High | Solana | OFT |
| 1.7 | Adapter collateral drain | Critical | All | OFT |
| 1.8 | Mint authority misconfig | Critical | Solana | OFT |
| 1.9 | Slippage manipulation | Medium | All | OFT |
| 1.10 | Local decimals overflow | High | Solana | OFT |
| 2.1 | DVN collusion | Critical | All | Protocol |
| 2.2 | Default library swap | Critical | All | Protocol |
| 2.3 | Proof payload modification | Critical | All | Protocol |
| 2.4 | Ordered execution deadlock | High | All | Protocol |
| 2.5 | Lazy nonce gas exhaustion | Medium | All | Protocol |
| 2.6 | Gas limit enforcement gap | High | All | Protocol |
| 2.7 | Peer misconfiguration | Critical | All | Protocol |
| 2.8 | Pause asymmetry | Medium | All | Protocol |
| 3.1 | Message replay | Critical | All | Bridge |
| 3.2 | Message forgery | Critical | All | Bridge |
| 3.3 | Validator key compromise | Critical | All | Bridge |
| 3.4 | Supply accounting mismatch | Critical | All | Bridge |
| 3.5 | Oracle/price manipulation | Medium-High | All | Bridge |
| 3.6 | Front-running/sandwich | Medium | All | Bridge |
| 4.1 | Arbitrary CPI | Critical | Solana | CPI |
| 4.2 | CPI depth exhaustion | Medium | Solana | CPI |
| 4.3 | Account reloading | High | Solana | CPI |
| 4.4 | Remaining accounts injection | High | Solana | CPI |
| 4.5 | PDA seed manipulation | High | Solana | CPI |
| 4.6 | Token account closing | Medium | Solana | CPI |
| 4.7 | Reentrancy via callbacks | Medium | Solana | CPI |
| 5.1 | Missing signer check | Critical | Solana | Anchor |
| 5.2 | Missing owner check | Critical | Solana | Anchor |
| 5.3 | Type cosplay | High | Solana | Anchor |
| 5.4 | Insecure initialization | Critical | Solana | Anchor |
| 5.5 | Integer overflow | Critical | Solana | Anchor |
| 5.6 | Duplicate mutable accounts | High | Solana | Anchor |
| 5.7 | Account revival | Medium | Solana | Anchor |

---

## Key Repos to Audit

1. `LayerZero-Labs/devtools/examples/oft-solana` -- official reference implementation
2. `LayerZero-Labs/LayerZero-v2` -- core protocol (EVM + message libraries)
3. `FraxFinance/frax-oft-solana` -- production fork (bounty target)
4. `ZeusNetworkHQ/layerzero-oft-zBTC` -- zBTC bridge
5. `derivexyz/derive-bridges` -- multi-variant OFT template

---

## Sources

- [Zellic -- LayerZero OApp & OFT Audit](https://reports.zellic.io/publications/layerzero-oapp--oft)
- [ChainSecurity -- LayerZero OFT/OApp Security Audit](https://www.chainsecurity.com/security-audit/layerzero-oft-oapp)
- [OtterSec -- LayerZero WAB V2 Assessment](https://resources.cryptocompare.com/asset-management/18538/1738756730749.pdf)
- [James Prestwich -- Zero Validation](https://prestwich.substack.com/p/zero-validation)
- [LayerZero OFT Technical Reference](https://docs.layerzero.network/v2/concepts/technical-reference/oft-reference)
- [LayerZero Solana OFT Program](https://docs.layerzero.network/v2/developers/solana/oft/program)
- [LlamaRisk -- LayerZero OFT Standard: DeFi Exposure & Risk](https://llamarisk.com/research/layerzero-oft-standard-defi-exposure-risk)
- [Zealynx -- Bridge Security Checklist](https://www.zealynx.io/blogs/cross-chain-bridge-security-checklist)
- [Chainlink -- 7 Cross-Chain Bridge Vulnerabilities](https://chain.link/education-hub/cross-chain-bridge-vulnerabilities)
- [Helius -- Hitchhiker's Guide to Solana Program Security](https://www.helius.dev/blog/a-hitchhikers-guide-to-solana-program-security)
- [Solana CPI Security Playbook](https://dev.to/ohmygod/the-solana-cpi-security-playbook-7-cross-program-invocation-patterns-that-prevent-nine-figure-7j6)
- [Solana Program Vulnerabilities Guide](https://gist.github.com/zfedoran/9130d71aa7e23f4437180fd4ad6adc8f)
- [Composable Security -- Tapioca OFT lzCompose Impersonation](https://composable-security.com/blog/tapioca-oft-can-be-impersonated-through-_lzcompose-with-multiple-compose-messages/)
- [LayerZero Immunefi Bug Bounty](https://immunefi.com/bug-bounty/layerzero/)
- [Ondo Finance Immunefi Bug Bounty](https://immunefi.com/bug-bounty/ondofinance/)
- [LayerZero Audits Repository](https://github.com/LayerZero-Labs/Audits)
- [Interoperability Protocol Security Checklist -- LayerZero V2](https://github.com/windhustler/Interoperability-Protocol-Security-Checklist/blob/main/audit-checklists/LayerZeroV2.md)
- [OpenZeppelin -- Across Protocol OFT Integration Audit](https://www.openzeppelin.com/news/across-protocol-oft-integration-differential-audit)
- [Neodyme -- Token-2022 Extension Security](https://neodyme.io/en/blog/token-2022/)
- [OsEc -- Solana Lamport Transfer Safety](https://osec.io/blog/2025-05-14-king-of-the-sol/)
- [CertiK -- Cross-Chain Vulnerabilities 2022](https://www.certik.com/resources/blog/GuBAYoHdhrS1mK9Nyfyto-cross-chain-vulnerabilities-and-bridge-exploits-in-2022)
- [LayerZero Security Analysis (arXiv)](https://arxiv.org/html/2312.09118v2)
- [Code4rena -- LayerZero Endpoint V2 Sui](https://code4rena.com/audits/2025-09-layerzero-endpoint-v2-sui)
- [Dedaub -- LayerZero DVN-AVS Audit](https://dedaub.com/audits/layerzero/layerzero-dvn-avs-may-13-2025/)
