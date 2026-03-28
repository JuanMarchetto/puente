# puente.toml Configuration Reference

Puente reads configuration from `puente.toml` in the current directory. All fields are optional — defaults are used for missing values.

## Full Example

```toml
[solana]
rpc_port = 8899
ws_port = 8900
eid = 40168

[evm]
rpc_port = 8545
ws_port = 8546
eid = 40231

[relay]
api_port = 9876
mode = "Auto"
channel_capacity = 4096
ws_reconnect_interval_ms = 200
ws_reconnect_max_attempts = 5
broadcast_capacity = 256

[mock]
quote_fee_lamports = 1000000
endpoint_commit = "c09287a"
mock_so_path = "target/deploy/mock_endpoint.so"
```

---

## `[solana]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `rpc_port` | u16 | `8899` | Surfpool JSON-RPC port |
| `ws_port` | u16 | `8900` | Surfpool WebSocket port |
| `eid` | u32 | `40168` | LayerZero Endpoint ID for Solana side (40168 = Solana V2 Testnet) |

## `[evm]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `rpc_port` | u16 | `8545` | Anvil JSON-RPC port |
| `ws_port` | u16 | `8546` | Anvil WebSocket port |
| `eid` | u32 | `40231` | LayerZero Endpoint ID for EVM side (40231 = Arbitrum Sepolia V2 Testnet) |

## `[relay]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `api_port` | u16 | `9876` | WS JSON-RPC API port |
| `mode` | string | `"Auto"` | `"Auto"` (immediate delivery) or `"Manual"` (queue for explicit delivery) |
| `channel_capacity` | usize | `4096` | Internal message channel buffer size |
| `ws_reconnect_interval_ms` | u64 | `200` | Watcher WebSocket reconnect interval |
| `ws_reconnect_max_attempts` | u32 | `5` | Max reconnect attempts before giving up |
| `broadcast_capacity` | usize | `256` | Event broadcast channel capacity |

## `[mock]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `quote_fee_lamports` | u64 | `1000000` | Fee returned by mock endpoint's `quote()` |
| `endpoint_commit` | string | `"c09287a"` | LZ endpoint commit this mock targets (informational) |
| `mock_so_path` | string | `null` | Path to pre-built mock endpoint .so. If null, Puente builds it automatically. |

## Endpoint IDs

Common LayerZero V2 endpoint IDs:

| Chain | EID | Notes |
|-------|-----|-------|
| Ethereum Mainnet | 30101 | |
| Arbitrum Mainnet | 30110 | |
| Solana Mainnet | 30168 | |
| Ethereum Sepolia | 40161 | Testnet |
| Arbitrum Sepolia | 40231 | Testnet (default EVM) |
| Solana Testnet | 40168 | Testnet (default Solana) |
