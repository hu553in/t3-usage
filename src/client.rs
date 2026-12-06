use std::env;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tokio::process::Command as TokioCommand;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, sleep, timeout};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderValue};

use crate::usage::{RpcMessage, ServerConfigStreamEvent, UsageState};

const SUBSCRIBE_ID: &str = "1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CLI_TIMEOUT: Duration = Duration::from_secs(15);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
const PING_INTERVAL: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const TOKEN_REFRESH_LEAD_SECS: i64 = 3600;
const BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 30];

#[derive(Debug, Clone)]
pub(crate) struct UiUpdate {
    pub(crate) state: UsageState,
    pub(crate) error: Option<String>,
    pub(crate) refreshing: bool,
}

#[derive(Debug)]
enum ClientCommand {
    Refresh,
    Shutdown,
}

pub(crate) struct ClientHandle {
    tx: mpsc::UnboundedSender<ClientCommand>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl ClientHandle {
    pub(crate) fn start(
        on_update: impl Fn(UiUpdate) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let paths = T3Paths::discover()?;
        Self::start_with_paths(paths, on_update)
    }

    fn start_with_paths(
        paths: T3Paths,
        on_update: impl Fn(UiUpdate) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|err| format!("Could not start background runtime: {err}"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        runtime.spawn(run_loop(paths, rx, on_update));
        Ok(Self {
            tx,
            runtime: Some(runtime),
        })
    }

    pub(crate) fn refresh(&self) {
        let _ = self.tx.send(ClientCommand::Refresh);
    }

    pub(crate) fn shutdown(&mut self) {
        let _ = self.tx.send(ClientCommand::Shutdown);
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_millis(300));
        }
    }
}

impl Drop for ClientHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Debug, Clone)]
struct T3Paths {
    runtime_file: PathBuf,
    cli_bin: PathBuf,
    session_file: PathBuf,
}

impl T3Paths {
    fn discover() -> Result<Self, String> {
        let home = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| "HOME environment variable is not set.".to_owned())?;
        let t3_home = env::var_os("T3CODE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".t3"));
        let session_file = home
            .join("Library")
            .join("Application Support")
            .join("T3Usage")
            .join("session.json");
        Ok(Self {
            runtime_file: t3_home.join("userdata").join("server-runtime.json"),
            cli_bin: t3_home.join("bin").join("t3"),
            session_file,
        })
    }
}

#[derive(Debug, Deserialize)]
struct ServerRuntime {
    origin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SavedSession {
    token: String,
    #[serde(rename = "expiresAt")]
    expires_at: String,
}

fn ws_url_from_runtime_json(json: &str) -> Result<String, String> {
    let runtime: ServerRuntime = serde_json::from_str(json)
        .map_err(|err| format!("Invalid T3 Code server-runtime.json: {err}"))?;
    let origin = runtime.origin.trim().trim_end_matches('/');
    let uri: Uri = origin
        .parse()
        .map_err(|err| format!("Invalid T3 Code server origin: {err}"))?;
    if uri.scheme_str() != Some("http") {
        return Err(format!(
            "Unsupported T3 Code server origin scheme (expected http://): {origin}"
        ));
    }
    let authority = uri
        .authority()
        .ok_or_else(|| "T3 Code server origin is missing a host.".to_owned())?;
    let host = authority.host();
    let is_loopback =
        host == "127.0.0.1" || host == "[::1]" || host.eq_ignore_ascii_case("localhost");
    if authority.as_str().contains('@')
        || uri.path() != "/"
        || uri.query().is_some()
        || !is_loopback
    {
        return Err(format!(
            "Refusing non-loopback T3 Code server origin: {origin}"
        ));
    }
    Ok(format!(
        "ws://{authority}/ws?orchestrationProtocol=2&clientCapabilities=httpUsageLimitSources"
    ))
}

fn parse_issued_session(json: &str) -> Result<SavedSession, String> {
    let session: SavedSession = serde_json::from_str(json)
        .map_err(|err| format!("Unexpected output from t3 auth session issue: {err}"))?;
    if session.token.trim().is_empty() {
        return Err("t3 auth session issue returned an empty token.".to_owned());
    }
    Ok(session)
}

fn session_is_fresh(session: &SavedSession, now: Timestamp) -> bool {
    session
        .expires_at
        .parse::<Timestamp>()
        .is_ok_and(|exp| exp.as_second() - now.as_second() > TOKEN_REFRESH_LEAD_SECS)
}

fn read_ws_url(path: &Path) -> Result<String, String> {
    let content = fs::read_to_string(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            "T3 Code is not running.".to_owned()
        } else {
            format!("Could not read {}: {err}", path.display())
        }
    })?;
    ws_url_from_runtime_json(&content)
}

fn read_saved_session(path: &Path) -> Option<SavedSession> {
    let content = fs::read_to_string(path).ok()?;
    let session: SavedSession = serde_json::from_str(&content).ok()?;
    if session.token.trim().is_empty() {
        return None;
    }
    if session_is_fresh(&session, Timestamp::now()) {
        Some(session)
    } else {
        None
    }
}

fn write_saved_session(path: &Path, session: &SavedSession) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec(session).map_err(std::io::Error::other)?;
    let write_res = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        std::io::Write::write_all(&mut file, &bytes)?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
}

async fn issue_session(cli_bin: &Path, session_file: &Path) -> Result<SavedSession, String> {
    if !cli_bin.exists() {
        return Err(format!(
            "T3 Code CLI not found at {}. Open T3 Code once first.",
            cli_bin.display()
        ));
    }
    let mut cmd = TokioCommand::new(cli_bin);
    cmd.args([
        "auth",
        "session",
        "issue",
        "--scope",
        "orchestration:read",
        "--ttl",
        "30d",
        "--label",
        "t3-usage",
        "--json",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true);

    let output = timeout(CLI_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "Timed out waiting for t3 CLI auth.".to_owned())?
        .map_err(|err| format!("Could not run t3 CLI: {err}"))?;

    if !output.status.success() {
        return Err(format!(
            "t3 auth session issue failed (exit {}).",
            output.status.code().unwrap_or(-1)
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|_| "t3 CLI output was not valid UTF-8.".to_owned())?;
    let session = parse_issued_session(&stdout)?;
    let _ = write_saved_session(session_file, &session);
    Ok(session)
}

async fn load_or_issue_token(paths: &T3Paths, force_reissue: bool) -> Result<String, String> {
    if !force_reissue && let Some(saved) = read_saved_session(&paths.session_file) {
        return Ok(saved.token);
    }
    if force_reissue {
        let _ = fs::remove_file(&paths.session_file);
    }
    let session = issue_session(&paths.cli_bin, &paths.session_file).await?;
    Ok(session.token)
}

fn is_auth_rejection(err: &WsError) -> bool {
    matches!(err, WsError::Http(resp) if matches!(resp.status().as_u16(), 401 | 403))
}

fn describe_connect_error(err: &WsError) -> String {
    match err {
        WsError::Io(io_err) if io_err.kind() == std::io::ErrorKind::ConnectionRefused => {
            "T3 Code is not running.".to_owned()
        }
        WsError::Http(resp) => format!("T3 Code rejected connection (HTTP {}).", resp.status()),
        other => format!("Could not connect to T3 Code: {other}"),
    }
}

fn subscribe_request_json() -> String {
    serde_json::json!({
        "_tag": "Request",
        "id": SUBSCRIBE_ID,
        "tag": "subscribeServerConfig",
        "payload": {
            "usageLimitSources": true,
            "workspaceSnapshotsOnDemand": true,
            "providerCatalogsOnDemand": true,
            "providerStatusDeltas": true
        },
        "headers": []
    })
    .to_string()
}

fn ack_json(request_id: &str) -> String {
    serde_json::json!({
        "_tag": "Ack",
        "requestId": request_id
    })
    .to_string()
}

fn ping_json() -> String {
    r#"{"_tag":"Ping"}"#.to_owned()
}

fn refresh_request_json(id: &str) -> String {
    serde_json::json!({
        "_tag": "Request",
        "id": id,
        "tag": "server.refreshProviders",
        "payload": {
            "omitProviders": true
        },
        "headers": []
    })
    .to_string()
}

fn exit_failure_message(exit: &serde_json::Value) -> Option<String> {
    if exit.get("_tag").and_then(serde_json::Value::as_str) != Some("Failure") {
        return None;
    }
    let msg = exit
        .pointer("/cause/0/error/message")
        .or_else(|| exit.pointer("/cause/0/error/detail"))
        .or_else(|| exit.pointer("/cause/0/defect/message"))
        .or_else(|| exit.pointer("/cause/0/defect"))
        .or_else(|| exit.pointer("/cause/message"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Refresh failed.");
    Some(msg.to_owned())
}

async fn run_loop(
    paths: T3Paths,
    mut rx: mpsc::UnboundedReceiver<ClientCommand>,
    on_update: impl Fn(UiUpdate) + Send + Sync + 'static,
) {
    let mut state = UsageState::default();
    let mut backoff_idx = 0usize;

    loop {
        let mut connected_once = false;
        let outcome =
            connect_and_stream(&paths, &mut state, &mut rx, &on_update, &mut connected_once).await;

        match outcome {
            LoopOutcome::Shutdown => return,
            LoopOutcome::Disconnected(err) => {
                if connected_once {
                    backoff_idx = 0;
                }
                on_update(UiUpdate {
                    state: state.clone(),
                    error: Some(err),
                    refreshing: false,
                });
                let wait =
                    Duration::from_secs(BACKOFF_SECS[backoff_idx.min(BACKOFF_SECS.len() - 1)]);
                backoff_idx = (backoff_idx + 1).min(BACKOFF_SECS.len() - 1);

                tokio::select! {
                    _ = sleep(wait) => {}
                    cmd = rx.recv() => {
                        match cmd {
                            Some(ClientCommand::Refresh) => {
                                backoff_idx = 0;
                                on_update(UiUpdate {
                                    state: state.clone(),
                                    error: None,
                                    refreshing: true,
                                });
                            }
                            Some(ClientCommand::Shutdown) | None => return,
                        }
                    }
                }
            }
        }
    }
}

enum LoopOutcome {
    Shutdown,
    Disconnected(String),
}

async fn connect_ws(
    paths: &T3Paths,
    ws_url: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    String,
> {
    let mut force_reissue = false;
    for attempt in 0..2 {
        let token = load_or_issue_token(paths, force_reissue).await?;
        let mut request = ws_url
            .into_client_request()
            .map_err(|err| format!("Invalid T3 Code WebSocket URL: {err}"))?;
        let auth = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "Issued T3 Code token contained invalid header characters.".to_owned())?;
        request.headers_mut().insert(AUTHORIZATION, auth);

        match timeout(CONNECT_TIMEOUT, connect_async(request)).await {
            Ok(Ok((stream, _))) => return Ok(stream),
            Ok(Err(err)) if attempt == 0 && is_auth_rejection(&err) => {
                force_reissue = true;
            }
            Ok(Err(err)) => return Err(describe_connect_error(&err)),
            Err(_) => return Err("Timed out connecting to T3 Code.".to_owned()),
        }
    }
    Err("T3 Code authentication failed.".to_owned())
}

async fn connect_and_stream(
    paths: &T3Paths,
    state: &mut UsageState,
    rx: &mut mpsc::UnboundedReceiver<ClientCommand>,
    on_update: &(impl Fn(UiUpdate) + Send + Sync),
    connected_once: &mut bool,
) -> LoopOutcome {
    let ws_url = match read_ws_url(&paths.runtime_file) {
        Ok(url) => url,
        Err(err) => return LoopOutcome::Disconnected(err),
    };

    let mut ws = match connect_ws(paths, &ws_url).await {
        Ok(stream) => stream,
        Err(err) => return LoopOutcome::Disconnected(err),
    };

    // Discard queued Refresh clicks from while connecting; respect Shutdown immediately.
    while let Ok(cmd) = rx.try_recv() {
        if matches!(cmd, ClientCommand::Shutdown) {
            let _ = ws.send(Message::Close(None)).await;
            return LoopOutcome::Shutdown;
        }
    }

    if let Err(err) = ws
        .send(Message::Text(subscribe_request_json().into()))
        .await
    {
        return LoopOutcome::Disconnected(format!("Could not subscribe to T3 Code: {err}"));
    }

    let mut next_req_id: u64 = 2;
    let mut pending_refresh: Option<(String, Instant)> = None;
    let mut refresh_error: Option<String> = None;
    let mut last_activity = Instant::now();
    let mut ping_ticker = tokio::time::interval(PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping_ticker.tick().await; // consume immediate first tick

    loop {
        let refresh_sleep = async {
            match pending_refresh {
                Some((_, deadline)) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            msg = ws.next() => {
                let Some(msg) = msg else {
                    return LoopOutcome::Disconnected("Disconnected from T3 Code.".to_owned());
                };
                match msg {
                    Ok(Message::Text(text)) => {
                        last_activity = Instant::now();
                        match serde_json::from_str::<RpcMessage>(text.as_str()) {
                            Ok(RpcMessage::Chunk { request_id, values }) if request_id == SUBSCRIBE_ID => {
                                if let Err(err) = ws.send(Message::Text(ack_json(&request_id).into())).await {
                                    return LoopOutcome::Disconnected(format!("Connection lost: {err}"));
                                }
                                let mut changed = false;
                                for value in values {
                                    if let Ok(event) = serde_json::from_value::<ServerConfigStreamEvent>(value)
                                        && state.apply_event(event)
                                    {
                                        changed = true;
                                    }
                                }
                                if changed && pending_refresh.is_none() {
                                    refresh_error = None;
                                }
                                let first_for_connection = !*connected_once && state.received_snapshot;
                                if first_for_connection {
                                    *connected_once = true;
                                }
                                if changed || first_for_connection {
                                    let error = refresh_error.clone().or_else(|| state.probe_error());
                                    on_update(UiUpdate {
                                        state: state.clone(),
                                        error,
                                        refreshing: pending_refresh.is_some(),
                                    });
                                }
                            }
                            Ok(RpcMessage::Exit { request_id, exit }) => {
                                if request_id == SUBSCRIBE_ID {
                                    return LoopOutcome::Disconnected("T3 Code closed the limits stream.".to_owned());
                                }
                                if pending_refresh.as_ref().is_some_and(|(id, _)| id == &request_id) {
                                    pending_refresh = None;
                                    refresh_error = exit_failure_message(&exit);
                                    let error = refresh_error.clone().or_else(|| state.probe_error());
                                    on_update(UiUpdate {
                                        state: state.clone(),
                                        error,
                                        refreshing: false,
                                    });
                                }
                            }
                            Ok(RpcMessage::Defect) => {
                                return LoopOutcome::Disconnected("T3 Code reported an RPC error.".to_owned());
                            }
                            Ok(RpcMessage::Chunk { .. } | RpcMessage::Pong | RpcMessage::Other) | Err(_) => {}
                        }
                    }
                    Ok(Message::Ping(payload)) => {
                        last_activity = Instant::now();
                        if ws.send(Message::Pong(payload)).await.is_err() {
                            return LoopOutcome::Disconnected("Disconnected from T3 Code.".to_owned());
                        }
                    }
                    Ok(Message::Pong(_)) => {
                        last_activity = Instant::now();
                    }
                    Ok(Message::Close(_)) => {
                        return LoopOutcome::Disconnected("T3 Code closed the connection.".to_owned());
                    }
                    Ok(_) => {}
                    Err(err) => {
                        return LoopOutcome::Disconnected(format!("Connection error: {err}"));
                    }
                }
            }
            cmd = rx.recv() => {
                match cmd {
                    Some(ClientCommand::Refresh) => {
                        if pending_refresh.is_none() {
                            let id = next_req_id.to_string();
                            next_req_id += 1;
                            refresh_error = None;
                            if let Err(err) = ws.send(Message::Text(refresh_request_json(&id).into())).await {
                                return LoopOutcome::Disconnected(format!("Connection lost: {err}"));
                            }
                            pending_refresh = Some((id, Instant::now() + REFRESH_TIMEOUT));
                            on_update(UiUpdate {
                                state: state.clone(),
                                error: state.probe_error(),
                                refreshing: true,
                            });
                        }
                    }
                    Some(ClientCommand::Shutdown) | None => {
                        let _ = ws.send(Message::Close(None)).await;
                        return LoopOutcome::Shutdown;
                    }
                }
            }
            _ = ping_ticker.tick() => {
                if last_activity.elapsed() > IDLE_TIMEOUT {
                    return LoopOutcome::Disconnected("T3 Code connection timed out.".to_owned());
                }
                if ws.send(Message::Text(ping_json().into())).await.is_err() {
                    return LoopOutcome::Disconnected("Disconnected from T3 Code.".to_owned());
                }
            }
            _ = refresh_sleep => {
                pending_refresh = None;
                refresh_error = Some("Refresh timed out.".to_owned());
                on_update(UiUpdate {
                    state: state.clone(),
                    error: refresh_error.clone(),
                    refreshing: false,
                });
            }
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/client.rs"]
mod tests;
