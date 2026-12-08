use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jiff::Timestamp;
use tempfile::{TempDir, tempdir};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use crate::usage::{UsageRow, UsageSection, UsageView};

use super::{
    ClientHandle, ConnectionStatus, ConnectionUiState, SNAPSHOT_TIMEOUT, SavedSession, T3Paths,
    UiUpdate, parse_issued_session, ws_url_from_runtime_json,
};

fn render_view(update: &UiUpdate, now: &str) -> UsageView {
    let ts: Timestamp = now.parse().unwrap();
    update.state.view(ts)
}

fn codex_view(pct_left: u8, updated: &str) -> UsageView {
    UsageView::Sections(vec![UsageSection {
        title: "codex".to_owned(),
        updated: Some(updated.to_owned()),
        rows: vec![UsageRow {
            label: "weekly".to_owned(),
            value: format!("{pct_left}% left"),
            reset: None,
        }],
    }])
}

fn codex_snapshot(checked_at: &str, used_percent: u8) -> String {
    format!(
        r#"{{"_tag":"Chunk","requestId":"1","values":[{{"version":1,"type":"snapshot","config":{{"providers":[{{"instanceId":"codex","driver":"codex","enabled":true,"installed":true,"status":"ready","usageLimits":{{"checkedAt":"{checked_at}","windows":[{{"id":"primary","kind":"weekly","label":"Weekly","usedPercent":{used_percent}}}]}}}}]}}}}]}}"#
    )
}

fn codex_delta(checked_at: &str, used_percent: u8) -> String {
    format!(
        r#"{{"_tag":"Chunk","requestId":"1","values":[{{"version":1,"type":"providerStatusDeltas","payload":{{"providers":[{{"instanceId":"codex","driver":"codex","enabled":true,"installed":true,"status":"ready","usageLimits":{{"checkedAt":"{checked_at}","windows":[{{"id":"primary","kind":"weekly","label":"Weekly","usedPercent":{used_percent}}}]}}}}]}}}}]}}"#
    )
}

struct TestRig {
    _dir: TempDir,
    runtime_file: PathBuf,
    session_file: PathBuf,
    handle: Option<ClientHandle>,
    updates: Arc<Mutex<Vec<UiUpdate>>>,
    ui: ConnectionUiState,
    applied: usize,
}

impl TestRig {
    fn start(addr: Option<SocketAddr>, snapshot_timeout: Option<Duration>) -> Self {
        let dir = tempdir().unwrap();
        let runtime_file = dir.path().join("server-runtime.json");
        let session_file = dir.path().join("session.json");
        if let Some(addr) = addr {
            write_server_files(&runtime_file, &session_file, addr);
        }
        let updates: Arc<Mutex<Vec<UiUpdate>>> = Arc::new(Mutex::new(Vec::new()));
        let updates_cb = Arc::clone(&updates);
        let paths = T3Paths {
            runtime_file: runtime_file.clone(),
            cli_bin: dir.path().join("missing-t3-cli"),
            session_file: session_file.clone(),
        };
        let handle = ClientHandle::start_with_config(
            paths,
            snapshot_timeout.unwrap_or(SNAPSHOT_TIMEOUT),
            move |u| {
                updates_cb.lock().unwrap().push(u);
            },
        )
        .unwrap();
        Self {
            _dir: dir,
            runtime_file,
            session_file,
            handle: Some(handle),
            updates,
            ui: ConnectionUiState::default(),
            applied: 0,
        }
    }

    fn write_server(&self, addr: SocketAddr) {
        write_server_files(&self.runtime_file, &self.session_file, addr);
    }

    fn drain(&mut self) -> Vec<UiUpdate> {
        let pending: Vec<UiUpdate> = {
            let guard = self.updates.lock().unwrap();
            guard[self.applied..].to_vec()
        };
        for update in &pending {
            self.applied += 1;
            self.ui.apply_update(update);
        }
        pending
    }

    async fn wait_until(
        &mut self,
        timeout: Duration,
        label: &str,
        mut pred: impl FnMut(&ConnectionUiState, &[UiUpdate]) -> bool,
    ) -> Vec<UiUpdate> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut seen = Vec::new();
        loop {
            seen.extend(self.drain());
            if pred(&self.ui, &seen) {
                return seen;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out: {label}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_raw(
        &self,
        timeout: Duration,
        label: &str,
        mut pred: impl FnMut(&[UiUpdate]) -> bool,
    ) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if pred(&self.updates.lock().unwrap()) {
                return;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out: {label}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn refresh(&mut self) -> u64 {
        let seq = self.handle.as_ref().unwrap().refresh().unwrap();
        self.ui.start_manual_refresh(seq);
        seq
    }

    fn last(&self) -> UiUpdate {
        self.updates.lock().unwrap().last().unwrap().clone()
    }

    async fn shutdown(mut self) {
        if let Some(mut handle) = self.handle.take() {
            tokio::task::spawn_blocking(move || handle.shutdown())
                .await
                .unwrap();
        }
    }
}

fn write_server_files(runtime_file: &Path, session_file: &Path, addr: SocketAddr) {
    let saved = SavedSession {
        token: "test-bearer-token".to_owned(),
        expires_at: "2099-01-01T00:00:00Z".to_owned(),
    };
    fs::write(session_file, serde_json::to_vec(&saved).unwrap()).unwrap();
    fs::write(runtime_file, format!(r#"{{"origin":"http://{addr}"}}"#)).unwrap();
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

    for bad in [
        r#"{"origin":"https://127.0.0.1:3773"}"#,
        r#"{"origin":"http://example.com:3773"}"#,
        r#"{"origin":"http://user@127.0.0.1:3773"}"#,
        r#"{"origin":"http://127.0.0.1:3773/evil"}"#,
        r#"{"origin":"http://"}"#,
    ] {
        assert!(
            ws_url_from_runtime_json(bad).is_err(),
            "expected err: {bad}"
        );
    }
    assert!(parse_issued_session(r#"{"token":"","expiresAt":"2099-01-01T00:00:00Z"}"#).is_err());

    let parsed = parse_issued_session(
        r#"{"sessionId":"s1","token":"tok-123","expiresAt":"2099-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    assert_eq!(parsed.token, "tok-123");
}

#[tokio::test]
async fn streams_limits_sends_ack_and_handles_refresh_over_websocket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let seen_auth = Arc::new(Mutex::new(None::<String>));
    let seen_ack = Arc::new(Mutex::new(false));
    let seen_refreshes = Arc::new(Mutex::new(0usize));
    let seen_auth_srv = Arc::clone(&seen_auth);
    let seen_ack_srv = Arc::clone(&seen_ack);
    let seen_refreshes_srv = Arc::clone(&seen_refreshes);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let mut ws = accept_hdr_async(stream, move |req: &Request, resp: Response| {
            *seen_auth_srv.lock().unwrap() = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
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
            codex_snapshot("2026-12-06T17:00:00Z", 40).into(),
        ))
        .await
        .unwrap();

        while let Some(Ok(msg)) = ws.next().await {
            let Ok(text) = msg.to_text() else { continue };
            let val: serde_json::Value = serde_json::from_str(text).unwrap();
            if val["_tag"] == "Ack" && val["requestId"] == "1" {
                *seen_ack_srv.lock().unwrap() = true;
            } else if val["_tag"] == "Request" && val["tag"] == "server.refreshProviders" {
                assert_eq!(val["payload"]["limitsOnly"], true);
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
                        codex_delta("2026-12-06T17:05:00Z", 100).into(),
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

    let mut rig = TestRig::start(Some(addr), None);
    rig.wait_until(Duration::from_secs(3), "initial Connected", |ui, _| {
        ui.status == ConnectionStatus::Connected
    })
    .await;

    assert_eq!(
        seen_auth.lock().unwrap().as_deref(),
        Some("Bearer test-bearer-token")
    );
    assert_eq!(
        render_view(&rig.last(), "2026-12-06T17:00:00Z"),
        codex_view(60, "updated just now")
    );

    rig.refresh();
    rig.wait_until(Duration::from_secs(3), "failed refresh", |ui, updates| {
        !ui.refreshing
            && ui.status == ConnectionStatus::Connected
            && updates
                .last()
                .is_some_and(|u| u.error.as_deref() == Some("upstream 503"))
    })
    .await;

    rig.refresh();
    rig.wait_until(
        Duration::from_secs(3),
        "successful refresh",
        |ui, updates| {
            !ui.refreshing
                && ui.status == ConnectionStatus::Connected
                && updates.last().is_some_and(|u| {
                    u.error.is_none()
                        && render_view(u, "2026-12-06T17:05:00Z")
                            == codex_view(0, "updated just now")
                })
        },
    )
    .await;

    assert!(
        rig.updates
            .lock()
            .unwrap()
            .iter()
            .any(|u| u.status == ConnectionStatus::Updating && u.refreshing)
    );
    assert!(*seen_ack.lock().unwrap());
    assert_eq!(*seen_refreshes.lock().unwrap(), 2);

    rig.shutdown().await;
    server.await.unwrap();
}

#[tokio::test]
async fn publishes_offline_and_connecting_across_automatic_reconnect() {
    let rig = TestRig::start(None, None);

    rig.wait_raw(Duration::from_secs(4), "two offline retries", |updates| {
        updates.len() >= 2
    })
    .await;

    let before_recovery = {
        let guard = rig.updates.lock().unwrap();
        for update in guard.iter() {
            assert_eq!(update.status, ConnectionStatus::Offline);
            assert!(!update.refreshing);
            assert!(update.error.is_some());
            assert_eq!(
                render_view(update, "2026-12-06T17:00:00Z"),
                UsageView::Empty("No usage data received yet.")
            );
        }
        guard.len()
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    rig.write_server(listener.local_addr().unwrap());

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Text(
            r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"snapshot","config":{"providers":[]}}]}"#
                .into(),
        ))
        .await
        .unwrap();
        while let Some(Ok(_)) = ws.next().await {}
    });

    rig.wait_raw(Duration::from_secs(6), "automatic reconnect", |updates| {
        updates
            .last()
            .is_some_and(|u| u.status == ConnectionStatus::Connected)
    })
    .await;

    let recovery: Vec<(ConnectionStatus, bool, bool)> = rig.updates.lock().unwrap()
        [before_recovery..]
        .iter()
        .map(|u| (u.status, u.refreshing, u.error.is_some()))
        .skip_while(|s| *s == (ConnectionStatus::Offline, false, true))
        .collect();
    assert_eq!(
        recovery,
        vec![
            (ConnectionStatus::Connecting, false, false),
            (ConnectionStatus::Connected, false, false),
        ]
    );

    rig.shutdown().await;
    server.await.unwrap();
}

async fn run_held_handshake_refresh_case(succeed: bool) {
    let mut rig = TestRig::start(None, None);
    rig.wait_raw(Duration::from_secs(3), "queued Offline", |updates| {
        updates
            .iter()
            .any(|u| u.status == ConnectionStatus::Offline)
    })
    .await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = release_rx.await;
        if succeed {
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let _ = ws.next().await;
            ws.send(Message::Text(
                r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"snapshot","config":{"providers":[]}}]}"#
                    .into(),
            ))
            .await
            .unwrap();
            while let Some(Ok(_)) = ws.next().await {}
        } else {
            drop(stream);
            drop(listener);
        }
    });

    rig.write_server(addr);
    rig.wait_raw(
        Duration::from_secs(4),
        "queued automatic Connecting",
        |updates| {
            updates
                .iter()
                .any(|u| u.status == ConnectionStatus::Connecting && !u.refreshing)
        },
    )
    .await;

    // Click Refresh before draining the queued Offline and automatic Connecting updates.
    rig.refresh();
    assert_eq!(rig.ui.status, ConnectionStatus::Connecting);
    assert!(rig.ui.refreshing);

    let queued: Vec<UiUpdate> = rig.updates.lock().unwrap()[rig.applied..].to_vec();
    let mut saw_offline = false;
    let mut saw_auto_connecting = false;
    for update in queued {
        rig.applied += 1;
        saw_offline |= update.status == ConnectionStatus::Offline;
        saw_auto_connecting |= update.status == ConnectionStatus::Connecting && !update.refreshing;
        assert!(!rig.ui.apply_update(&update));
        assert_eq!(rig.ui.status, ConnectionStatus::Connecting);
        assert!(rig.ui.refreshing);
    }
    assert!(saw_offline && saw_auto_connecting);

    release_tx.send(()).unwrap();
    let expected = if succeed {
        ConnectionStatus::Connected
    } else {
        ConnectionStatus::Offline
    };
    rig.wait_until(Duration::from_secs(4), "post-handshake status", |ui, _| {
        ui.status == expected
    })
    .await;
    assert_eq!(rig.ui.status, expected);
    assert!(!rig.ui.refreshing);

    rig.shutdown().await;
    server.await.unwrap();
}

#[tokio::test]
async fn queued_offline_and_connecting_preserve_manual_refresh_across_connect_and_failure() {
    run_held_handshake_refresh_case(true).await;
    run_held_handshake_refresh_case(false).await;
}

#[tokio::test]
async fn stalled_subscription_times_out_and_clears_manual_refresh() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = accepted_tx.send(());
        let _ = release_rx.await;
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        for _ in 0..8 {
            if ws.send(Message::Pong(Vec::new().into())).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });

    let mut rig = TestRig::start(Some(addr), Some(Duration::from_millis(250)));
    if let Err(err) = tokio::time::timeout(Duration::from_secs(3), accepted_rx).await {
        server.abort();
        rig.shutdown().await;
        panic!("test listener did not receive client connection: {err}");
    }

    rig.refresh();
    release_tx.send(()).unwrap();

    rig.wait_until(
        Duration::from_secs(3),
        "stalled subscription Offline",
        |ui, _| ui.status == ConnectionStatus::Offline,
    )
    .await;
    assert!(!rig.ui.refreshing);
    assert_eq!(
        rig.last().error.as_deref(),
        Some("Timed out waiting for T3 Code usage snapshot.")
    );

    rig.shutdown().await;
    server.await.unwrap();
}

#[tokio::test]
async fn reconnect_gates_on_valid_snapshot_and_applies_same_chunk_delta() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let snap_60 = codex_snapshot("2026-12-06T17:00:00Z", 40);
    let invalid_reconnect = r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"providerStatusDeltas","payload":{"providers":[]}},{"version":2,"type":"snapshot","config":{"providers":[]}},{"version":1,"type":"snapshot","config":{}},{"version":1,"type":"snapshot","config":{"providers":[{"instanceId":"codex","enabled":true,"installed":true,"status":"ready"}]}}]}"#;
    let mixed_same_chunk = r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"providerStatusDeltas","payload":{"providers":[]}},{"version":1,"type":"snapshot","config":{"providers":[{"instanceId":"antigravity","driver":"antigravity","enabled":true,"installed":false,"status":"warning","usageLimits":null},{"instanceId":"codex","driver":"codex","enabled":true,"installed":true,"status":"ready","usageLimits":{"checkedAt":"2026-12-06T17:00:00Z","windows":[{"id":"primary","kind":"weekly","label":"Weekly","usedPercent":40}]}}]}},{"version":1,"type":"providerStatusDeltas","payload":{"providers":[{"instanceId":"codex","driver":"codex","enabled":true,"installed":true,"status":"ready","usageLimits":{"checkedAt":"2026-12-06T17:05:00Z","windows":[{"id":"primary","kind":"weekly","label":"Weekly","usedPercent":100}]}}]}}]}"#;

    let (drop_1_tx, drop_1_rx) = tokio::sync::oneshot::channel::<()>();
    let (drop_3_tx, drop_3_rx) = tokio::sync::oneshot::channel::<()>();
    let snap_60_srv = snap_60.clone();

    let server = tokio::spawn(async move {
        // Conn 1: valid snapshot (60% left), then close.
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Text(snap_60_srv.clone().into()))
            .await
            .unwrap();
        let _ = drop_1_rx.await;
        let _ = ws.send(Message::Close(None)).await;
        drop(ws);

        // Conn 2: pre-snapshot delta + malformed snapshots; must time out without Connected.
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Text(invalid_reconnect.into()))
            .await
            .unwrap();
        let _ = ws.next().await; // Ack
        while let Some(Ok(_)) = ws.next().await {}

        // Conn 3: identical valid snapshot must still complete reconnect, then close.
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Text(snap_60_srv.into())).await.unwrap();
        let _ = drop_3_rx.await;
        let _ = ws.send(Message::Close(None)).await;
        drop(ws);

        // Conn 4: pre-snapshot delta (skipped) + snapshot + trailing delta in one chunk.
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Text(mixed_same_chunk.into()))
            .await
            .unwrap();
        while let Some(Ok(_)) = ws.next().await {}
    });

    let mut rig = TestRig::start(Some(addr), Some(Duration::from_millis(300)));
    rig.wait_until(Duration::from_secs(3), "Conn 1 Connected", |ui, _| {
        ui.status == ConnectionStatus::Connected
    })
    .await;

    drop_1_tx.send(()).unwrap();
    rig.wait_until(Duration::from_secs(3), "Conn 1 Offline", |ui, _| {
        ui.status == ConnectionStatus::Offline
    })
    .await;

    // Conn 2: rejected snapshots must never report Connected and must preserve cached 60% left.
    rig.refresh();
    let seen = rig
        .wait_until(Duration::from_secs(3), "Conn 2 timeout Offline", |ui, _| {
            ui.status == ConnectionStatus::Offline
        })
        .await;
    assert!(!seen.iter().any(|u| u.status == ConnectionStatus::Connected));
    assert!(!rig.ui.refreshing);
    assert_eq!(
        render_view(&rig.last(), "2026-12-06T17:00:00Z"),
        codex_view(60, "updated just now")
    );

    // Conn 3: identical valid snapshot still completes Connected and clears spinner.
    rig.refresh();
    rig.wait_until(
        Duration::from_secs(3),
        "Conn 3 identical Connected",
        |ui, _| ui.status == ConnectionStatus::Connected,
    )
    .await;
    assert!(!rig.ui.refreshing);
    assert!(rig.last().error.is_none());

    drop_3_tx.send(()).unwrap();
    rig.wait_until(Duration::from_secs(3), "Conn 3 Offline", |ui, _| {
        ui.status == ConnectionStatus::Offline
    })
    .await;

    // Conn 4: trailing post-snapshot delta in the same chunk applies in wire order.
    rig.refresh();
    rig.wait_until(Duration::from_secs(3), "Conn 4 Connected", |ui, _| {
        ui.status == ConnectionStatus::Connected
    })
    .await;
    assert_eq!(
        render_view(&rig.last(), "2026-12-06T17:05:00Z"),
        codex_view(0, "updated just now")
    );

    rig.shutdown().await;
    server.await.unwrap();
}

#[tokio::test]
async fn unknown_source_kind_and_failed_http_probe_reach_ui() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let mixed_snapshot = r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"snapshot","config":{"providers":[{"instanceId":"codex","driver":"codex","enabled":true,"installed":true,"status":"ready","usageLimits":{"checkedAt":"2026-12-06T17:00:00Z","windows":[{"id":"primary","kind":"weekly","label":"Weekly","usedPercent":40}]}}],"usageLimitSources":[{"id":"future","kind":"futureProvider","label":"Future","accounts":[{"id":"a1"}]}]}}]}"#;
    let http_sources_chunk = r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"usageLimitSourcesUpdated","payload":{"sources":[{"id":"http-broken","kind":"http","label":"Broken HTTP","checkedAt":"2026-12-06T17:01:00Z","accounts":[],"error":"HTTP 502"},{"id":"http-ok","kind":"http","label":"Healthy HTTP","checkedAt":"2026-12-06T17:01:00Z","quotaAccounts":[{"id":"a1","label":"Work","windows":[{"label":"Monthly","usedPercent":25}]}]}]}}]}"#;

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Text(mixed_snapshot.into())).await.unwrap();
        let _ = ws.next().await; // Ack
        ws.send(Message::Text(http_sources_chunk.into()))
            .await
            .unwrap();
        while let Some(Ok(_)) = ws.next().await {}
    });

    let rig = TestRig::start(Some(addr), None);
    rig.wait_raw(Duration::from_secs(3), "failed HTTP update", |updates| {
        updates.last().is_some_and(|u| {
            u.status == ConnectionStatus::Connected
                && u.error.as_deref() == Some("Broken HTTP: HTTP 502")
        })
    })
    .await;

    assert_eq!(
        render_view(&rig.last(), "2026-12-06T17:01:00Z"),
        UsageView::Sections(vec![
            UsageSection {
                title: "codex".to_owned(),
                updated: Some("updated 1m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "weekly".to_owned(),
                    value: "60% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Work".to_owned(),
                updated: Some("updated just now".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "75% left".to_owned(),
                    reset: None,
                }],
            },
        ])
    );

    rig.shutdown().await;
    server.await.unwrap();
}

#[tokio::test]
async fn malformed_exit_leaves_refresh_pending_until_valid_reply() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let (barrier_done_tx, barrier_done_rx) = tokio::sync::oneshot::channel::<()>();
    let (send_valid_tx, send_valid_rx) = tokio::sync::oneshot::channel::<()>();
    let (close_stream_tx, close_stream_rx) = tokio::sync::oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Text(
            codex_snapshot("2026-12-06T17:00:00Z", 40).into(),
        ))
        .await
        .unwrap();

        let mut barrier_done_tx = Some(barrier_done_tx);
        let mut send_valid_rx = Some(send_valid_rx);
        let mut refresh_count = 0usize;
        while let Some(Ok(msg)) = ws.next().await {
            let Ok(text) = msg.to_text() else { continue };
            let val: serde_json::Value = serde_json::from_str(text).unwrap();
            if val["_tag"] == "Request" && val["tag"] == "server.refreshProviders" {
                refresh_count += 1;
                let req_id = val["id"].as_str().unwrap().to_owned();
                if refresh_count == 1 {
                    // Omitted `value` on the subscription request ID must NOT close the stream.
                    ws.send(Message::Text(
                        r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Success"}}"#.into(),
                    ))
                    .await
                    .unwrap();
                    for bad_exit in [
                        serde_json::json!([]),
                        serde_json::json!({ "_tag": "Success" }),
                        serde_json::json!({ "_tag": "Success", "value": null }),
                        serde_json::json!({ "_tag": "Success", "value": {} }),
                        serde_json::json!({ "_tag": "Failure" }),
                        serde_json::json!({ "_tag": "Failure", "cause": [{ "_tag": "Fail" }] }),
                        serde_json::json!({ "_tag": "Failure", "cause": [{ "_tag": "Interrupt" }] }),
                    ] {
                        ws.send(Message::Text(
                            serde_json::json!({
                                "_tag": "Exit",
                                "requestId": req_id,
                                "exit": bad_exit
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                    }
                    ws.send(Message::Ping(b"exit-barrier".to_vec().into()))
                        .await
                        .unwrap();
                    while let Some(Ok(reply)) = ws.next().await {
                        if matches!(&reply, Message::Pong(p) if p.as_ref() == b"exit-barrier") {
                            break;
                        }
                    }
                    let _ = barrier_done_tx.take().unwrap().send(());
                    let _ = send_valid_rx.take().unwrap().await;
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
                } else {
                    ws.send(Message::Text(
                        serde_json::json!({
                            "_tag": "Exit",
                            "requestId": req_id,
                            "exit": {
                                "_tag": "Failure",
                                "cause": [{ "_tag": "Interrupt", "fiberId": null }]
                            }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                    let _ = close_stream_rx.await;
                    ws.send(Message::Text(
                        r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Success","value":null}}"#
                            .into(),
                    ))
                    .await
                    .unwrap();
                    break;
                }
            }
        }
        while let Some(Ok(_)) = ws.next().await {}
    });

    let mut rig = TestRig::start(Some(addr), None);
    rig.wait_until(Duration::from_secs(3), "initial Connected", |ui, _| {
        ui.status == ConnectionStatus::Connected
    })
    .await;

    let seq = rig.refresh();
    rig.wait_until(
        Duration::from_secs(3),
        "client-emitted Updating",
        |_, seen| {
            seen.iter().any(|u| {
                u.refresh_seq >= seq && u.status == ConnectionStatus::Updating && u.refreshing
            })
        },
    )
    .await;

    tokio::time::timeout(Duration::from_secs(3), barrier_done_rx)
        .await
        .expect("timed out waiting for malformed Exit ping/pong barrier")
        .unwrap();
    for update in rig.drain() {
        assert_eq!(update.status, ConnectionStatus::Updating);
    }
    assert_eq!(rig.ui.status, ConnectionStatus::Updating);
    assert!(rig.ui.refreshing);

    send_valid_tx.send(()).unwrap();
    rig.wait_until(Duration::from_secs(3), "valid Exit Connected", |ui, _| {
        ui.status == ConnectionStatus::Connected && !ui.refreshing
    })
    .await;

    // Second refresh: Interrupt with `"fiberId": null` completes immediately.
    let seq2 = rig.refresh();
    let seen = rig
        .wait_until(
            Duration::from_secs(3),
            "Interrupt(fiberId: null) Connected",
            |ui, _| ui.status == ConnectionStatus::Connected && !ui.refreshing,
        )
        .await;
    let err = seen
        .iter()
        .find(|u| u.refresh_seq >= seq2 && u.status == ConnectionStatus::Connected)
        .and_then(|u| u.error.as_deref());
    assert_eq!(err, Some("Refresh failed."));

    // Valid void stream Exit (`"value": null`) closes the stream cleanly.
    close_stream_tx.send(()).unwrap();
    let seen = rig
        .wait_until(
            Duration::from_secs(3),
            "void stream Exit Offline",
            |ui, _| ui.status == ConnectionStatus::Offline,
        )
        .await;
    let close_err = seen
        .iter()
        .find(|u| u.status == ConnectionStatus::Offline)
        .and_then(|u| u.error.as_deref());
    assert_eq!(close_err, Some("T3 Code closed the limits stream."));

    rig.shutdown().await;
    server.await.unwrap();
}

#[tokio::test]
async fn duplicate_key_chunk_acks_and_untrusted_envelope_reconnects() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let snap_60 = codex_snapshot("2026-12-06T17:00:00Z", 40);
    let dup_payload_chunk = r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"providerStatusDeltas","payload":{"providers":[]},"payload":{"providers":[]}}]}"#;
    let delta_20 = codex_delta("2026-12-06T17:01:00Z", 80);
    let dup_request_id_chunk = r#"{"_tag":"Chunk","requestId":"2","requestId":"1","values":[{"version":1,"type":"snapshot","config":{"providers":[]}}]}"#;
    let missing_values_chunk = r#"{"_tag":"Chunk","requestId":"1"}"#;
    let snap_80 = codex_snapshot("2026-12-06T17:02:00Z", 20);

    let (dup_acked_tx, dup_acked_rx) = tokio::sync::oneshot::channel::<()>();
    let (send_delta_tx, send_delta_rx) = tokio::sync::oneshot::channel::<()>();
    let (send_untrusted_tx, send_untrusted_rx) = tokio::sync::oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        // Conn 1: snapshot (60%), duplicate-key payload chunk (must Ack & keep 60%),
        // live delta (20%) gated on Ack, then untrusted duplicate-requestId envelope.
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await; // subscribe
        ws.send(Message::Text(snap_60.into())).await.unwrap();
        let _ = ws.next().await; // Ack 1

        ws.send(Message::Text(dup_payload_chunk.into()))
            .await
            .unwrap();
        let mut got_dup_ack = false;
        while let Some(Ok(msg)) = ws.next().await {
            if let Ok(text) = msg.to_text()
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(text)
                && val["_tag"] == "Ack"
                && val["requestId"] == "1"
            {
                got_dup_ack = true;
                break;
            }
        }
        assert!(got_dup_ack, "expected Ack for duplicate-key payload chunk");
        ws.send(Message::Ping(b"dup-barrier".to_vec().into()))
            .await
            .unwrap();
        while let Some(Ok(reply)) = ws.next().await {
            if matches!(&reply, Message::Pong(p) if p.as_ref() == b"dup-barrier") {
                break;
            }
        }
        let _ = dup_acked_tx.send(());

        let _ = send_delta_rx.await;
        ws.send(Message::Text(delta_20.into())).await.unwrap();
        let _ = ws.next().await; // Ack 3

        let _ = send_untrusted_rx.await;
        ws.send(Message::Text(dup_request_id_chunk.into()))
            .await
            .unwrap();
        while let Some(Ok(_)) = ws.next().await {}

        // Conn 2: Chunk missing `values` must disconnect immediately without clearing cache.
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Text(missing_values_chunk.into()))
            .await
            .unwrap();
        while let Some(Ok(_)) = ws.next().await {}

        // Conn 3: valid snapshot recovers cleanly to 80% left.
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Text(snap_80.into())).await.unwrap();
        while let Some(Ok(_)) = ws.next().await {}
    });

    let mut rig = TestRig::start(Some(addr), None);
    tokio::time::timeout(Duration::from_secs(3), dup_acked_rx)
        .await
        .expect("timed out waiting for Ack on duplicate-key payload chunk")
        .unwrap();
    rig.drain();
    assert_eq!(rig.ui.status, ConnectionStatus::Connected);
    assert_eq!(
        render_view(&rig.last(), "2026-12-06T17:00:00Z"),
        codex_view(60, "updated just now")
    );

    send_delta_tx.send(()).unwrap();
    rig.wait_until(
        Duration::from_secs(3),
        "post-Ack live delta",
        |_, updates| {
            updates.last().is_some_and(|u| {
                render_view(u, "2026-12-06T17:01:00Z") == codex_view(20, "updated just now")
            })
        },
    )
    .await;
    assert_eq!(rig.ui.status, ConnectionStatus::Connected);

    send_untrusted_tx.send(()).unwrap();
    rig.wait_until(
        Duration::from_secs(3),
        "Offline after duplicate requestId",
        |ui, _| ui.status == ConnectionStatus::Offline,
    )
    .await;
    assert_eq!(
        render_view(&rig.last(), "2026-12-06T17:01:00Z"),
        codex_view(20, "updated just now")
    );

    // Conn 2: Chunk missing `values` disconnects immediately and preserves 20% left.
    rig.refresh();
    let seen = rig
        .wait_until(
            Duration::from_secs(3),
            "Offline after Chunk missing values",
            |ui, _| ui.status == ConnectionStatus::Offline,
        )
        .await;
    assert!(!seen.iter().any(|u| u.status == ConnectionStatus::Connected));
    assert_eq!(
        render_view(&rig.last(), "2026-12-06T17:01:00Z"),
        codex_view(20, "updated just now")
    );

    // Conn 3: valid snapshot recovers to 80% left and Connected.
    rig.refresh();
    rig.wait_until(Duration::from_secs(3), "Conn 3 Connected", |ui, _| {
        ui.status == ConnectionStatus::Connected
    })
    .await;
    assert!(!rig.ui.refreshing);
    assert_eq!(
        render_view(&rig.last(), "2026-12-06T17:02:00Z"),
        codex_view(80, "updated just now")
    );

    rig.shutdown().await;
    server.await.unwrap();
}
