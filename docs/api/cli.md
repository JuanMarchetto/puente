# CLI Reference

## `puente up`

Starts the full Puente environment: Surfpool, Anvil, mock endpoint, relay, and WS API.

```bash
puente up [OPTIONS]
```

**Options**:
| Flag | Description | Default |
|------|-------------|---------|
| `--config <PATH>` | Path to `puente.toml` | `./puente.toml` |
| `--no-surfpool` | Don't start Surfpool (use existing) | false |
| `--no-anvil` | Don't start Anvil (use existing) | false |

**Output**: Writes `.puente.json` with connection details, then prints `PUENTE_READY` when all components are initialized.

**Example**:
```bash
puente up
# Waits for PUENTE_READY, then deploy your OFT
```

---

## `puente doctor`

Checks that all required tools are installed and accessible.

```bash
puente doctor
```

**Checks**: surfpool, anvil, solana, anchor, forge, node

---

## `puente relay status`

Shows current relay status (mode, pending count, delivered count, traps).

```bash
puente relay status
```

---

## `puente relay pending`

Lists pending messages in the relay queue.

```bash
puente relay pending
```

---

## `puente relay deliver-next`

Delivers the next pending message (Manual mode).

```bash
puente relay deliver-next
```

---

## `puente relay deliver-all`

Delivers all pending messages.

```bash
puente relay deliver-all
```

---

## `puente relay when`

Sets a failure injection trap.

```bash
puente relay when --target <TARGET> --action <ACTION> [--one-shot]
```

**Examples**:
```bash
# Drop next message to any chain
puente relay when --target "*" --action drop --one-shot

# Pause relay for Solana messages
puente relay when --target "solana" --action pause

# Fail with specific reason
puente relay when --target "*" --action '{"fail_with":"peer_mismatch"}'

# Forge sender origin
puente relay when --target "*" --action '{"forge_origin":"aabb...64hexchars"}'

# Deliver via rogue endpoint
puente relay when --target "*" --action deliver_via_rogue --one-shot
```

---

## `puente relay clear-traps`

Removes all failure injection traps.

```bash
puente relay clear-traps
```

---

## `puente relay message-status <MESSAGE_ID>`

Queries the status of a specific message.

```bash
puente relay message-status aabb...64hexchars
```

---

## `puente relay reset`

Resets relay state and reverts Anvil to genesis.

```bash
puente relay reset
```

---

## `puente relay snapshot`

Takes an Anvil EVM snapshot. Returns a snapshot ID for later reverting.

```bash
puente relay snapshot
```

---

## `puente test -- <COMMAND>`

Starts the environment, runs a test command, and tears down.

```bash
puente test -- npm test
puente test -- cargo test --test integration
```

Sets environment variables: `SURFPOOL_RPC`, `ANVIL_RPC`, `PUENTE_WS_API`, `MOCK_ENDPOINT`.

---

## Environment Variables

| Variable | Description | Example |
|----------|-------------|---------|
| `SURFPOOL_RPC` | Surfpool RPC URL | `http://127.0.0.1:8899` |
| `ANVIL_RPC` | Anvil RPC URL | `http://127.0.0.1:8545` |
| `PUENTE_WS_API` | WS API URL | `ws://127.0.0.1:9876` |
| `MOCK_ENDPOINT` | Mock endpoint program ID | `9SLge...` |
| `RUST_LOG` | Log level | `debug`, `puente=debug` |
