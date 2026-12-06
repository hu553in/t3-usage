use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jiff::Timestamp;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use super::{
    ClientHandle, SavedSession, T3Paths, UiUpdate, parse_issued_session, ws_url_from_runtime_json,
};

fn render_text(update: &UiUpdate, now: &str) -> String {
    let ts: Timestamp = now.parse().unwrap();
    update
        .state
        .formatted_lines(ts)
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn runtime_url_rejects_non_loopback_and_session_rejects_empty_token() {
    let url = ws_url_from_runtime_json(r#"{"origin":"http://127.0.0.1:3773/"}"#).unwrap();
    assert_eq!(
        url,
        "ws://127.0.0.1:3773/ws?orchestrationProtocol=2&clientCapabilities=httpUsageLimitSources"
    );
    assert!(ws_url_from_runtime_json(r#"{"origin":"http://LOCALHOST:3773"}"#).is_ok());
    assert!(ws_url_from_runtime_json(r#"{"origin":"http://[::1]:3773"}"#).is_ok());

    assert!(ws_url_from_runtime_json(r#"{"origin":"https://127.0.0.1:3773"}"#).is_err());
    assert!(ws_url_from_runtime_json(r#"{"origin":"http://example.com:3773"}"#).is_err());
    assert!(ws_url_from_runtime_json(r#"{"origin":"http://user@127.0.0.1:3773"}"#).is_err());
    assert!(ws_url_from_runtime_json(r#"{"origin":"http://127.0.0.1:3773/evil"}"#).is_err());
    assert!(ws_url_from_runtime_json(r#"{"origin":"http://"}"#).is_err());
    assert!(parse_issued_session(r#"{"token":"","expiresAt":"2099-01-01T00:00:00Z"}"#).is_err());

    let parsed = parse_issued_session(
        r#"{"sessionId":"s1","token":"tok-123","expiresAt":"2099-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    assert_eq!(parsed.token, "tok-123");
}

#[tokio::test]
async fn streams_limits_sends_ack_and_handles_refresh_over_websocket() {
    let dir = tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let runtime_file = dir.path().join("server-runtime.json");
    fs::write(&runtime_file, format!(r#"{{"origin":"http://{addr}"}}"#)).unwrap();

    let session_file = dir.path().join("session.json");
    let saved = SavedSession {
        token: "test-bearer-token".to_owned(),
        expires_at: "2099-01-01T00:00:00Z".to_owned(),
    };
    fs::write(&session_file, serde_json::to_vec(&saved).unwrap()).unwrap();

    let seen_auth = Arc::new(Mutex::new(None::<String>));
    let seen_ack = Arc::new(Mutex::new(false));
    let seen_refreshes = Arc::new(Mutex::new(0usize));
    let seen_auth_srv = Arc::clone(&seen_auth);
    let seen_ack_srv = Arc::clone(&seen_ack);
    let seen_refreshes_srv = Arc::clone(&seen_refreshes);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        // tungstenite's Callback trait fixes the Err type to ErrorResponse.
        #[allow(clippy::result_large_err)]
        let mut ws = accept_hdr_async(stream, move |req: &Request, resp: Response| {
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            *seen_auth_srv.lock().unwrap() = auth;
            Ok(resp)
        })
        .await
        .unwrap();

        let first = ws.next().await.unwrap().unwrap();
        let sub: serde_json::Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
        assert_eq!(sub["_tag"], "Request");
        assert_eq!(sub["tag"], "subscribeServerConfig");
        assert_eq!(sub["payload"]["usageLimitSources"], true);
        assert_eq!(sub["payload"]["providerStatusDeltas"], true);

        ws.send(Message::Text(
            r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"snapshot","config":{"providers":[{"instanceId":"codex","driver":"codex","enabled":true,"installed":true,"status":"ready","usageLimits":{"checkedAt":"2026-12-06T17:00:00Z","windows":[{"id":"primary","kind":"weekly","label":"Weekly","usedPercent":40}]}}]}}]}"#
                .into(),
        ))
        .await
        .unwrap();

        while let Some(Ok(msg)) = ws.next().await {
            let Ok(text) = msg.to_text() else { continue };
            let val: serde_json::Value = serde_json::from_str(text).unwrap();
            if val["_tag"] == "Ack" && val["requestId"] == "1" {
                *seen_ack_srv.lock().unwrap() = true;
            } else if val["_tag"] == "Request" && val["tag"] == "server.refreshProviders" {
                assert_eq!(val["payload"]["omitProviders"], true);
                let count = {
                    let mut guard = seen_refreshes_srv.lock().unwrap();
                    *guard += 1;
                    *guard
                };
                let req_id = val["id"].as_str().unwrap().to_owned();
                if count == 1 {
                    ws.send(Message::Text(
                        serde_json::json!({
                            "_tag": "Exit",
                            "requestId": req_id,
                            "exit": {
                                "_tag": "Failure",
                                "cause": [{ "_tag": "Fail", "error": { "message": "upstream 503" } }]
                            }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                } else {
                    ws.send(Message::Text(
                        r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"providerStatusDeltas","payload":{"providers":[{"instanceId":"codex","driver":"codex","enabled":true,"installed":true,"status":"ready","usageLimits":{"checkedAt":"2026-12-06T17:05:00Z","windows":[{"id":"primary","kind":"weekly","label":"Weekly","usedPercent":100}]}}]}}]}"#
                            .into(),
                    ))
                    .await
                    .unwrap();
                    ws.send(Message::Text(
                        serde_json::json!({
                            "_tag": "Exit",
                            "requestId": req_id,
                            "exit": { "_tag": "Success", "value": { "providers": [] } }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                }
            }
        }
    });

    let updates: Arc<Mutex<Vec<UiUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let updates_cb = Arc::clone(&updates);

    let mut handle = ClientHandle::start_with_paths(
        T3Paths {
            runtime_file,
            cli_bin: dir.path().join("missing-t3-cli"),
            session_file,
        },
        move |u| {
            updates_cb.lock().unwrap().push(u);
        },
    )
    .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if updates
            .lock()
            .unwrap()
            .last()
            .is_some_and(|u| u.state.received_snapshot)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for snapshot"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(
        seen_auth.lock().unwrap().as_deref(),
        Some("Bearer test-bearer-token")
    );
    assert_eq!(
        render_text(
            updates.lock().unwrap().last().unwrap(),
            "2026-12-06T17:00:00Z"
        ),
        "codex\n\nweekly  60% left"
    );

    handle.refresh();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let failed = updates
            .lock()
            .unwrap()
            .last()
            .is_some_and(|u| !u.refreshing && u.error.as_deref() == Some("upstream 503"));
        if failed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for failed refresh"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    handle.refresh();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let done = updates.lock().unwrap().last().is_some_and(|u| {
            !u.refreshing
                && u.error.is_none()
                && render_text(u, "2026-12-06T17:05:00Z") == "codex\n\nweekly  0% left"
        });
        if done {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for refresh"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert!(*seen_ack.lock().unwrap());
    assert_eq!(*seen_refreshes.lock().unwrap(), 2);
    tokio::task::spawn_blocking(move || handle.shutdown())
        .await
        .unwrap();
    server.await.unwrap();
}
