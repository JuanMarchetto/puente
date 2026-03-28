# WebSocket JSON-RPC API Reference

Puente exposes a JSON-RPC 2.0 API over WebSocket for relay control, environment management, and health checks.

**Default endpoint**: `ws://127.0.0.1:9876`

## Connection

```javascript
const ws = new WebSocket('ws://127.0.0.1:9876');
ws.onmessage = (e) => console.log(JSON.parse(e.data));
```

All requests follow JSON-RPC 2.0:
```json
{"jsonrpc": "2.0", "id": 1, "method": "method_name", "params": {}}
```

## Push Notifications

The server pushes `relay_event` notifications whenever a message is detected, delivered, or fails:

```json
{"jsonrpc": "2.0", "method": "relay_event", "params": {"MessageDetected": {"message_id": "...", "src_eid": 40231, "dst_eid": 40168, "nonce": 1}}}
{"jsonrpc": "2.0", "method": "relay_event", "params": {"MessageDelivered": {"message_id": "...", "tx_hash": "..."}}}
{"jsonrpc": "2.0", "method": "relay_event", "params": {"DeliveryFailed": {"message_id": "...", "reason": "peer mismatch"}}}
```

---

## Methods

### `relay_status`

Returns current relay state.

**Params**: none

**Response**:
```json
{
  "mode": "Auto",
  "paused": false,
  "pending": 0,
  "delivered": 5,
  "failed": 1,
  "traps": 0
}
```

---

### `relay_pendingMessages`

Lists messages queued for delivery (Manual mode or paused).

**Params**: none

**Response**:
```json
[
  {"id": "aabb...", "src_eid": 40231, "dst_eid": 40168, "nonce": 1},
  {"id": "ccdd...", "src_eid": 40168, "dst_eid": 40231, "nonce": 2}
]
```

---

### `relay_deliverNext`

Delivers the oldest pending message. Used in Manual mode.

**Params**: none

**Response**:
```json
{"delivered": true, "message_id": "aabb..."}
```

If no messages pending:
```json
{"delivered": false, "reason": "no pending messages"}
```

---

### `relay_deliverAll`

Delivers all pending messages in order.

**Params**: none

**Response**:
```json
{"total": 5, "delivered": 5}
```

---

### `relay_when`

Sets a failure injection trap. The trap fires when a message matches the target.

**Params**:
| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `target` | string | No | `"*"` (all), chain name (`"solana"`, `"ethereum"`), or `"eid:40168"`. Default: `"*"` |
| `action` | string/object | Yes | Trap action (see below) |
| `one_shot` | boolean | No | Remove trap after first match. Default: `false` |

**Action values**:

| Action | Format | Description |
|--------|--------|-------------|
| Drop | `"drop"` | Silently discard the message |
| Pause | `"pause"` | Pause the relay, queue the message |
| Resume | `"resume"` | Unpause the relay |
| FailWith | `{"fail_with": "peer_mismatch"}` | Mark delivery as failed with reason |
| ForgeOrigin | `{"forge_origin": "aabb..."}` | Deliver with forged sender (64 hex chars) |
| DeliverViaRogue | `"deliver_via_rogue"` | Deliver via random program ID (clear() fails) |
| FailCompose | `"fail_compose"` | Deliver lz_receive but skip compose |

**FailWith reasons**: `peer_mismatch`, `replay_rejected`, `bridge_paused`, `insufficient_gas`, `rate_limited`, `verification_rejected`, or any custom string (becomes `RevertOnReceive`).

**Example**:
```json
{"jsonrpc": "2.0", "id": 1, "method": "relay_when", "params": {"target": "solana", "action": {"fail_with": "peer_mismatch"}, "one_shot": true}}
```

**Response**:
```json
{"ok": true}
```

---

### `relay_clearTraps`

Removes all failure injection traps.

**Params**: none

**Response**:
```json
{"ok": true}
```

---

### `relay_messageStatus`

Queries the status of a specific message by ID.

**Params**:
| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `message_id` | string | Yes | 64-char hex message ID |

**Response** (if delivered):
```json
{
  "status": "Delivered",
  "tx_hash": "aabb...",
  "compute_units": 15000,
  "error": null
}
```

**Response** (if pending):
```json
{"status": "Queued", "nonce": 3}
```

**Response** (if unknown):
```json
{"status": "unknown"}
```

---

### `puente_health`

Health check endpoint.

**Params**: none

**Response**:
```json
{"status": "ok", "relay_running": true}
```

---

### `env_reset`

Resets all relay state and reverts Anvil to genesis. Surfpool state is NOT reverted (Surfpool doesn't support snapshots).

**Params**: none

**Response**:
```json
{"ok": true, "relay_reset": true, "anvil_reset": true}
```

---

### `env_snapshot`

Takes an EVM snapshot (Anvil `evm_snapshot`). Use with `env_reset` to restore state.

**Params**: none

**Response**:
```json
{"ok": true, "snapshot_id": "0x1"}
```

---

## Error Codes

| Code | Meaning |
|------|---------|
| -32601 | Method not found |
| -32602 | Invalid params (e.g., bad action in `relay_when`) |
