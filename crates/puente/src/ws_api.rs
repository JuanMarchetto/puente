//! JSON-RPC 2.0 WebSocket API server.
//!
//! Exposes relay control, environment management, and health checks
//! to the TypeScript SDK and CLI.

use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, error, info, warn};

use crate::relay::{DeliveryContext, RelayEvent, RelayState};
use crate::types::*;

/// JSON-RPC 2.0 request.
#[derive(Debug, serde::Deserialize)]
#[allow(dead_code)]
struct RpcRequest {
    jsonrpc: String,
    id: Option<serde_json::Value>,
    method: String,
    #[serde(default)]
    params: serde_json::Value,
}

/// JSON-RPC 2.0 response.
#[derive(Debug, serde::Serialize)]
struct RpcResponse {
    jsonrpc: &'static str,
    id: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

#[derive(Debug, serde::Serialize)]
struct RpcError {
    code: i32,
    message: String,
}

impl RpcResponse {
    fn ok(id: serde_json::Value, result: serde_json::Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    fn err(id: serde_json::Value, code: i32, message: String) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(RpcError { code, message }),
        }
    }
}

/// The WS API server. Holds a reference to the relay state.
/// Chain connection context for env_reset/env_snapshot.
#[derive(Clone)]
pub struct ChainContext {
    pub anvil_rpc_url: String,
    pub surfpool_rpc_url: String,
}

pub struct WsApiServer {
    port: u16,
    relay_state: Arc<tokio::sync::RwLock<RelayState>>,
    event_tx: broadcast::Sender<RelayEvent>,
    chain_ctx: Option<ChainContext>,
    delivery_ctx: Option<DeliveryContext>,
}

impl WsApiServer {
    pub fn new(
        port: u16,
        relay_state: Arc<tokio::sync::RwLock<RelayState>>,
        event_tx: broadcast::Sender<RelayEvent>,
    ) -> Self {
        Self {
            port,
            relay_state,
            event_tx,
            chain_ctx: None,
            delivery_ctx: None,
        }
    }

    pub fn with_chain_context(mut self, ctx: ChainContext) -> Self {
        self.chain_ctx = Some(ctx);
        self
    }

    pub fn with_delivery_context(mut self, ctx: DeliveryContext) -> Self {
        self.delivery_ctx = Some(ctx);
        self
    }

    /// Start the WS server. Returns a handle to the background task.
    pub async fn start(self) -> crate::error::Result<tokio::task::JoinHandle<()>> {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let listener = TcpListener::bind(addr)
            .await
            .map_err(crate::error::PuenteError::Io)?;
        info!(port = self.port, "WS API server listening");

        let relay_state = self.relay_state;
        let event_tx = self.event_tx;
        let chain_ctx = Arc::new(self.chain_ctx);
        let delivery_ctx = Arc::new(self.delivery_ctx);

        let handle = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, addr)) => {
                        debug!(?addr, "new WS connection");
                        let state = relay_state.clone();
                        let evt_rx = event_tx.subscribe();
                        let ctx = chain_ctx.clone();
                        let dctx = delivery_ctx.clone();
                        tokio::spawn(handle_connection(stream, state, evt_rx, ctx, dctx));
                    }
                    Err(e) => {
                        error!("WS accept error: {}", e);
                    }
                }
            }
        });

        Ok(handle)
    }
}

async fn handle_connection(
    stream: TcpStream,
    relay_state: Arc<tokio::sync::RwLock<RelayState>>,
    mut evt_rx: broadcast::Receiver<RelayEvent>,
    chain_ctx: Arc<Option<ChainContext>>,
    delivery_ctx: Arc<Option<DeliveryContext>>,
) {
    let ws_stream = match tokio_tungstenite::accept_async(stream).await {
        Ok(ws) => ws,
        Err(e) => {
            warn!("WS handshake failed: {}", e);
            return;
        }
    };

    let (ws_tx, mut ws_rx) = ws_stream.split();

    // Use a channel so both the event forwarder and the RPC handler can write to ws_tx
    let (outgoing_tx, mut outgoing_rx) = tokio::sync::mpsc::channel::<String>(256);

    // Writer task: drains outgoing channel into the WS sink
    let writer_handle = tokio::spawn(async move {
        let mut ws_tx = ws_tx;
        while let Some(msg) = outgoing_rx.recv().await {
            if ws_tx.send(Message::Text(msg.into())).await.is_err() {
                break;
            }
        }
    });

    // Event forwarder: pushes relay events to the outgoing channel
    let out_for_events = outgoing_tx.clone();
    let event_handle = tokio::spawn(async move {
        loop {
            match evt_rx.recv().await {
                Ok(event) => {
                    let notification = serde_json::json!({
                        "jsonrpc": "2.0",
                        "method": "relay_event",
                        "params": event,
                    });
                    if out_for_events.send(notification.to_string()).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    let lost = serde_json::json!({
                        "jsonrpc": "2.0",
                        "method": "relay_event",
                        "params": { "type": "events_lost", "count": n },
                    });
                    let _ = out_for_events.send(lost.to_string()).await;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    // RPC handler: reads incoming messages, processes them, sends responses
    let out_for_rpc = outgoing_tx.clone();
    while let Some(msg) = ws_rx.next().await {
        let text = match msg {
            Ok(Message::Text(text)) => text,
            Ok(Message::Close(_)) => break,
            Ok(_) => continue,
            Err(_) => break,
        };

        let request: RpcRequest = match serde_json::from_str(&text) {
            Ok(r) => r,
            Err(e) => {
                warn!("invalid JSON-RPC request: {}", e);
                continue;
            }
        };

        let id = request.id.unwrap_or(serde_json::Value::Null);
        let response = handle_rpc(
            request.method.as_str(),
            request.params,
            &relay_state,
            &chain_ctx,
            &delivery_ctx,
        )
        .await;
        let response = match response {
            Ok(result) => RpcResponse::ok(id, result),
            Err((code, msg)) => RpcResponse::err(id, code, msg),
        };

        let response_json = serde_json::to_string(&response).unwrap_or_default();
        if out_for_rpc.send(response_json).await.is_err() {
            break;
        }
    }

    drop(outgoing_tx); // Signal writer to stop
    event_handle.abort();
    writer_handle.abort();
}

async fn handle_rpc(
    method: &str,
    params: serde_json::Value,
    state: &Arc<tokio::sync::RwLock<RelayState>>,
    chain_ctx: &Arc<Option<ChainContext>>,
    delivery_ctx: &Arc<Option<DeliveryContext>>,
) -> Result<serde_json::Value, (i32, String)> {
    match method {
        "relay_status" => {
            let s = state.read().await;
            Ok(serde_json::json!({
                "mode": format!("{:?}", s.mode),
                "paused": s.paused,
                "pending": s.pending.len(),
                "delivered": s.history.iter().filter(|r| r.status == MessageStatus::Delivered).count(),
                "failed": s.history.iter().filter(|r| matches!(r.status, MessageStatus::Failed(_))).count(),
                "traps": s.traps.len(),
            }))
        }

        "relay_pendingMessages" => {
            let s = state.read().await;
            let msgs: Vec<serde_json::Value> = s
                .pending
                .iter()
                .map(|m| {
                    serde_json::json!({
                        "id": format!("{}", m.id),
                        "src_eid": m.src_eid,
                        "dst_eid": m.dst_eid,
                        "nonce": m.nonce,
                    })
                })
                .collect();
            Ok(serde_json::json!(msgs))
        }

        "relay_deliverNext" => {
            let msg = {
                let mut s = state.write().await;
                if s.pending.is_empty() {
                    return Ok(
                        serde_json::json!({ "delivered": false, "reason": "no pending messages" }),
                    );
                }
                s.pending.remove(0)
            };
            let msg_id = msg.id;

            // Actually deliver on-chain if delivery context is available
            let result = if let Some(ref ctx) = **delivery_ctx {
                crate::relay::deliver_message_onchain_pub(ctx, &msg).await
            } else {
                DeliveryResult {
                    message_id: msg_id,
                    status: MessageStatus::Delivered,
                    tx_hash: None,
                    compute_units: None,
                    error: None,
                }
            };

            let delivered = result.status == MessageStatus::Delivered;
            let mut s = state.write().await;
            s.history.push(result);
            s.update_watermark(msg.src_eid, msg.dst_eid, msg.nonce);
            Ok(serde_json::json!({ "delivered": delivered, "message_id": format!("{}", msg_id) }))
        }

        "relay_deliverAll" => {
            let msgs: Vec<CrossChainMessage> = {
                let mut s = state.write().await;
                s.pending.drain(..).collect()
            };
            let count = msgs.len();
            let mut delivered = 0;

            for msg in msgs {
                let msg_id = msg.id;
                let result = if let Some(ref ctx) = **delivery_ctx {
                    crate::relay::deliver_message_onchain_pub(ctx, &msg).await
                } else {
                    DeliveryResult {
                        message_id: msg_id,
                        status: MessageStatus::Delivered,
                        tx_hash: None,
                        compute_units: None,
                        error: None,
                    }
                };
                if result.status == MessageStatus::Delivered {
                    delivered += 1;
                }
                let mut s = state.write().await;
                s.history.push(result);
                s.update_watermark(msg.src_eid, msg.dst_eid, msg.nonce);
            }
            Ok(serde_json::json!({ "total": count, "delivered": delivered }))
        }

        "relay_when" => {
            let target_str = params.get("target").and_then(|v| v.as_str()).unwrap_or("*");
            let one_shot = params
                .get("one_shot")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let action_val = params
                .get("action")
                .cloned()
                .unwrap_or(serde_json::Value::Null);

            let target = if target_str == "*" {
                TrapTarget::All
            } else {
                TrapTarget::Chain(target_str.to_string())
            };

            let action = match action_val.as_str() {
                Some("drop") => TrapAction::Drop,
                Some("pause") => TrapAction::Pause,
                Some("resume") => TrapAction::Resume,
                Some("deliver_via_rogue") => TrapAction::DeliverViaRogue,
                Some("fail_compose") => TrapAction::FailCompose,
                _ => {
                    if let Some(reason) = action_val.get("fail_with").and_then(|v| v.as_str()) {
                        let fr = match reason {
                            "peer_mismatch" => FailureReason::PeerMismatch,
                            "replay_rejected" => FailureReason::ReplayRejected,
                            "bridge_paused" => FailureReason::BridgePaused,
                            "insufficient_gas" => FailureReason::InsufficientGas,
                            "rate_limited" => FailureReason::RateLimited,
                            "verification_rejected" => FailureReason::VerificationRejected,
                            other => FailureReason::RevertOnReceive(other.to_string()),
                        };
                        TrapAction::FailWith(fr)
                    } else if let Some(sender) =
                        action_val.get("forge_origin").and_then(|v| v.as_str())
                    {
                        let mut fake_sender = [0u8; 32];
                        // Simple hex decode for the fake sender
                        let bytes = sender.as_bytes();
                        for (i, chunk) in bytes.chunks(2).enumerate().take(32) {
                            if chunk.len() == 2
                                && let Ok(b) = u8::from_str_radix(
                                    std::str::from_utf8(chunk).unwrap_or("00"),
                                    16,
                                )
                            {
                                fake_sender[i] = b;
                            }
                        }
                        TrapAction::ForgeOrigin { fake_sender }
                    } else {
                        return Err((-32602, "invalid action parameter".into()));
                    }
                }
            };

            state.write().await.traps.push(FailureTrap {
                target,
                action,
                one_shot,
            });
            Ok(serde_json::json!({ "ok": true }))
        }

        "relay_clearTraps" => {
            state.write().await.traps.clear();
            Ok(serde_json::json!({ "ok": true }))
        }

        "relay_messageStatus" => {
            let msg_id_str = params
                .get("message_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let s = state.read().await;

            // Check pending
            if let Some(msg) = s.pending.iter().find(|m| format!("{}", m.id) == msg_id_str) {
                return Ok(serde_json::json!({ "status": "Queued", "nonce": msg.nonce }));
            }

            // Check history
            if let Some(result) = s
                .history
                .iter()
                .find(|r| format!("{}", r.message_id) == msg_id_str)
            {
                return Ok(serde_json::json!({
                    "status": format!("{:?}", result.status),
                    "tx_hash": result.tx_hash.as_ref().map(|h| hex::encode(h)),
                    "compute_units": result.compute_units,
                    "error": result.error,
                }));
            }

            Ok(serde_json::json!({ "status": "unknown" }))
        }

        "puente_health" => Ok(serde_json::json!({
            "status": "ok",
            "relay_running": true,
        })),

        "env_reset" => {
            state.write().await.reset();

            let mut anvil_reset = false;
            if let Some(ref ctx) = **chain_ctx {
                // Reset Anvil via evm_revert to snapshot 0 (genesis)
                let anvil_url = ctx.anvil_rpc_url.clone();
                let reset_result = tokio::task::spawn_blocking(move || {
                    let body = r#"{"jsonrpc":"2.0","id":1,"method":"evm_revert","params":["0x0"]}"#;
                    crate::watcher::ureq_post_pub(&anvil_url, body)
                })
                .await;
                anvil_reset = reset_result.is_ok();
            }

            Ok(serde_json::json!({
                "ok": true,
                "relay_reset": true,
                "anvil_reset": anvil_reset,
            }))
        }

        "env_snapshot" => {
            let mut snapshot_id = None;
            if let Some(ref ctx) = **chain_ctx {
                let anvil_url = ctx.anvil_rpc_url.clone();
                let snap_result = tokio::task::spawn_blocking(move || {
                    let body = r#"{"jsonrpc":"2.0","id":1,"method":"evm_snapshot","params":[]}"#;
                    crate::watcher::ureq_post_pub(&anvil_url, body)
                })
                .await;

                if let Ok(Some(resp)) = snap_result
                    && let Ok(json) = serde_json::from_str::<serde_json::Value>(&resp)
                {
                    snapshot_id = json
                        .get("result")
                        .and_then(|r| r.as_str())
                        .map(|s| s.to_string());
                }
            }

            Ok(serde_json::json!({
                "ok": true,
                "snapshot_id": snapshot_id,
            }))
        }

        _ => Err((-32601, format!("Method not found: {method}"))),
    }
}

mod hex {
    pub fn encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
