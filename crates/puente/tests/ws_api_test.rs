//! Integration test for the WS API server.

use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio::sync::{RwLock, broadcast};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

use puente::relay::{RelayEvent, RelayState};
use puente::types::RelayMode;
use puente::ws_api::WsApiServer;

#[tokio::test]
async fn ws_api_relay_status() {
    let state = Arc::new(RwLock::new(RelayState::new(RelayMode::Auto)));
    let (event_tx, _) = broadcast::channel::<RelayEvent>(16);

    let server = WsApiServer::new(19876, state.clone(), event_tx);
    let _handle = server.start().await.unwrap();

    // Give server a moment to bind
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // Connect as client
    let (mut ws, _) = connect_async("ws://127.0.0.1:19876").await.unwrap();

    // Send relay_status request
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "relay_status",
    });
    ws.send(Message::Text(request.to_string().into()))
        .await
        .unwrap();

    // Read response
    if let Some(Ok(Message::Text(text))) = ws.next().await {
        let resp: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(resp["id"], 1);
        assert!(resp["result"]["paused"] == false);
        assert_eq!(resp["result"]["mode"], "Auto");
        assert_eq!(resp["result"]["pending"], 0);
    } else {
        panic!("expected text response");
    }

    ws.close(None).await.ok();
}

#[tokio::test]
async fn ws_api_set_and_clear_traps() {
    let state = Arc::new(RwLock::new(RelayState::new(RelayMode::Auto)));
    let (event_tx, _) = broadcast::channel::<RelayEvent>(16);

    let server = WsApiServer::new(19877, state.clone(), event_tx);
    let _handle = server.start().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let (mut ws, _) = connect_async("ws://127.0.0.1:19877").await.unwrap();

    // Set a trap
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "relay_when",
        "params": { "target": "ethereum", "action": "drop", "one_shot": true }
    });
    ws.send(Message::Text(request.to_string().into()))
        .await
        .unwrap();

    if let Some(Ok(Message::Text(text))) = ws.next().await {
        let resp: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(resp["result"]["ok"], true);
    }

    // Verify trap was set
    assert_eq!(state.read().await.traps.len(), 1);

    // Clear traps
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "relay_clearTraps",
    });
    ws.send(Message::Text(request.to_string().into()))
        .await
        .unwrap();

    if let Some(Ok(Message::Text(text))) = ws.next().await {
        let resp: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(resp["result"]["ok"], true);
    }

    assert_eq!(state.read().await.traps.len(), 0);

    ws.close(None).await.ok();
}

#[tokio::test]
async fn ws_api_method_not_found() {
    let state = Arc::new(RwLock::new(RelayState::new(RelayMode::Auto)));
    let (event_tx, _) = broadcast::channel::<RelayEvent>(16);

    let server = WsApiServer::new(19878, state, event_tx);
    let _handle = server.start().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let (mut ws, _) = connect_async("ws://127.0.0.1:19878").await.unwrap();

    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "nonexistent_method",
    });
    ws.send(Message::Text(request.to_string().into()))
        .await
        .unwrap();

    if let Some(Ok(Message::Text(text))) = ws.next().await {
        let resp: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
        assert!(
            resp["error"]["message"]
                .as_str()
                .unwrap()
                .contains("nonexistent_method")
        );
    }

    ws.close(None).await.ok();
}
