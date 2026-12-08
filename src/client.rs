use std::env;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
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

use crate::usage::{RpcCauseReason, RpcExit, RpcMessage, ServerConfigStreamEvent, UsageState};

const SUBSCRIBE_ID: &str = "1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(10);
const CLI_TIMEOUT: Duration = Duration::from_secs(15);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
const PING_INTERVAL: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const TOKEN_REFRESH_LEAD_SECS: i64 = 3600;
const BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 30];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionStatus {
    Connecting,
    Connected,
    Updating,
    Offline,
}

impl ConnectionStatus {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Updating => "updating",
            Self::Offline => "offline",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ConnectionUiState {
    pub(crate) status: ConnectionStatus,
    pub(crate) refreshing: bool,
    pending_refresh_seq: u64,
}

impl Default for ConnectionUiState {
    fn default() -> Self {
        Self::with_status(ConnectionStatus::Connecting)
    }
}

impl ConnectionUiState {
    pub(crate) fn with_status(status: ConnectionStatus) -> Self {
        Self {
            status,
            refreshing: false,
            pending_refresh_seq: 0,
        }
    }

    pub(crate) fn start_manual_refresh(&mut self, seq: u64) {
        self.pending_refresh_seq = self.pending_refresh_seq.max(seq);
        self.refreshing = true;
        self.status = match self.status {
            ConnectionStatus::Connected | ConnectionStatus::Updating => ConnectionStatus::Updating,
            ConnectionStatus::Connecting | ConnectionStatus::Offline => {
                ConnectionStatus::Connecting
            }
        };
    }

    pub(crate) fn apply_update(&mut self, update: &UiUpdate) -> bool {
        if update.refresh_seq < self.pending_refresh_seq {
            if matches!(
                update.status,
                ConnectionStatus::Connecting | ConnectionStatus::Updating
            ) {
                self.status = update.status;
            }
            return false;
        }
        self.status = update.status;
        self.refreshing = update.refreshing;
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct UiUpdate {
    pub(crate) state: UsageState,
    pub(crate) error: Option<String>,
    pub(crate) status: ConnectionStatus,
    pub(crate) refreshing: bool,
    pub(crate) refresh_seq: u64,
}

#[derive(Debug)]
enum ClientCommand {
    Refresh(u64),
    Shutdown,
}

pub(crate) struct ClientHandle {
    tx: mpsc::UnboundedSender<ClientCommand>,
    next_refresh_seq: AtomicU64,
    runtime: Option<tokio::runtime::Runtime>,
}

impl ClientHandle {
    pub(crate) fn start(
        on_update: impl Fn(UiUpdate) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let paths = T3Paths::discover()?;
        Self::start_with_config(paths, SNAPSHOT_TIMEOUT, on_update)
    }

    fn start_with_config(
        paths: T3Paths,
        snapshot_timeout: Duration,
        on_update: impl Fn(UiUpdate) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|err| format!("Could not start background runtime: {err}"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        runtime.spawn(run_loop(paths, snapshot_timeout, rx, on_update));
        Ok(Self {
            tx,
            next_refresh_seq: AtomicU64::new(1),
            runtime: Some(runtime),
        })
    }

    pub(crate) fn refresh(&self) -> Option<u64> {
        let seq = self.next_refresh_seq.fetch_add(1, Ordering::Relaxed);
        self.tx.send(ClientCommand::Refresh(seq)).ok().map(|()| seq)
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
            "limitsOnly": true,
            "omitProviders": true
        },
        "headers": []
    })
    .to_string()
}

fn non_empty_value_str(value: &serde_json::Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn exit_failure_message(exit: &RpcExit) -> Option<String> {
    let RpcExit::Failure { cause } = exit else {
        return None;
    };
    let msg = cause
        .iter()
        .find_map(|reason| match reason {
            RpcCauseReason::Fail { error } => error
                .pointer("/message")
                .and_then(non_empty_value_str)
                .or_else(|| error.pointer("/detail").and_then(non_empty_value_str))
                .or_else(|| non_empty_value_str(error)),
            RpcCauseReason::Die { defect } => defect
                .pointer("/message")
                .and_then(non_empty_value_str)
                .or_else(|| non_empty_value_str(defect)),
            RpcCauseReason::Interrupt { .. } => None,
        })
        .unwrap_or("Refresh failed.");
    Some(msg.to_owned())
}

struct LoopState {
    usage: UsageState,
    is_offline: bool,
    acked_refresh_seq: u64,
    snapshot_timeout: Duration,
}

async fn run_loop(
    paths: T3Paths,
    snapshot_timeout: Duration,
    mut rx: mpsc::UnboundedReceiver<ClientCommand>,
    on_update: impl Fn(UiUpdate) + Send + Sync + 'static,
) {
    let mut session = LoopState {
        usage: UsageState::default(),
        is_offline: false,
        acked_refresh_seq: 0,
        snapshot_timeout,
    };
    let mut backoff_idx = 0usize;

    loop {
        let mut connected_once = false;
        let outcome = connect_and_stream(
            &paths,
            &mut session,
            &mut rx,
            &on_update,
            &mut connected_once,
        )
        .await;

        match outcome {
            LoopOutcome::Shutdown => return,
            LoopOutcome::Disconnected(err) => {
                if connected_once {
                    backoff_idx = 0;
                }
                session.is_offline = true;
                on_update(UiUpdate {
                    state: session.usage.clone(),
                    error: Some(err),
                    status: ConnectionStatus::Offline,
                    refreshing: false,
                    refresh_seq: session.acked_refresh_seq,
                });
                let wait =
                    Duration::from_secs(BACKOFF_SECS[backoff_idx.min(BACKOFF_SECS.len() - 1)]);
                backoff_idx = (backoff_idx + 1).min(BACKOFF_SECS.len() - 1);

                tokio::select! {
                    biased;
                    cmd = rx.recv() => {
                        match cmd {
                            Some(ClientCommand::Refresh(seq)) => {
                                session.acked_refresh_seq = session.acked_refresh_seq.max(seq);
                                backoff_idx = 0;
                                session.is_offline = false;
                                on_update(UiUpdate {
                                    state: session.usage.clone(),
                                    error: None,
                                    status: ConnectionStatus::Connecting,
                                    refreshing: true,
                                    refresh_seq: session.acked_refresh_seq,
                                });
                            }
                            Some(ClientCommand::Shutdown) | None => return,
                        }
                    }
                    _ = sleep(wait) => {}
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
    session: &mut LoopState,
    rx: &mut mpsc::UnboundedReceiver<ClientCommand>,
    on_update: &(impl Fn(UiUpdate) + Send + Sync),
    connected_once: &mut bool,
) -> LoopOutcome {
    let ws_url = match read_ws_url(&paths.runtime_file) {
        Ok(url) => url,
        Err(err) => return LoopOutcome::Disconnected(err),
    };

    if session.is_offline {
        session.is_offline = false;
        on_update(UiUpdate {
            state: session.usage.clone(),
            error: None,
            status: ConnectionStatus::Connecting,
            refreshing: false,
            refresh_seq: session.acked_refresh_seq,
        });
    }

    let mut ws = match connect_ws(paths, &ws_url).await {
        Ok(stream) => stream,
        Err(err) => return LoopOutcome::Disconnected(err),
    };

    // Fold queued Refresh clicks from while connecting into this connection's initial snapshot;
    // respect Shutdown immediately.
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            ClientCommand::Refresh(seq) => {
                session.acked_refresh_seq = session.acked_refresh_seq.max(seq);
            }
            ClientCommand::Shutdown => {
                let _ = ws.send(Message::Close(None)).await;
                return LoopOutcome::Shutdown;
            }
        }
    }

    if let Err(err) = ws
        .send(Message::Text(subscribe_request_json().into()))
        .await
    {
        return LoopOutcome::Disconnected(format!("Could not subscribe to T3 Code: {err}"));
    }

    let mut next_req_id: u64 = 2;
    let mut snapshot_deadline = Some(Instant::now() + session.snapshot_timeout);
    let mut pending_refresh: Option<(String, Instant)> = None;
    let mut refresh_error: Option<String> = None;
    let mut last_activity = Instant::now();
    let mut ping_ticker = tokio::time::interval(PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping_ticker.tick().await; // consume immediate first tick

    loop {
        let snapshot_sleep = async {
            match snapshot_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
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
                                let mut first_for_connection = false;
                                for raw in values {
                                    let Ok(event) =
                                        serde_json::from_str::<ServerConfigStreamEvent>(raw.get())
                                    else {
                                        continue;
                                    };
                                    if !*connected_once {
                                        if !matches!(event, ServerConfigStreamEvent::Snapshot { .. })
                                        {
                                            continue;
                                        }
                                        *connected_once = true;
                                        snapshot_deadline = None;
                                        first_for_connection = true;
                                    }
                                    if session.usage.apply_event(event) {
                                        changed = true;
                                    }
                                }
                                if changed && pending_refresh.is_none() {
                                    refresh_error = None;
                                }
                                if *connected_once && (changed || first_for_connection) {
                                    let error = refresh_error.clone().or_else(|| session.usage.probe_error());
                                    let refreshing = pending_refresh.is_some();
                                    on_update(UiUpdate {
                                        state: session.usage.clone(),
                                        error,
                                        status: if refreshing {
                                            ConnectionStatus::Updating
                                        } else {
                                            ConnectionStatus::Connected
                                        },
                                        refreshing,
                                        refresh_seq: session.acked_refresh_seq,
                                    });
                                }
                            }
                            Ok(RpcMessage::Exit { request_id, exit }) => {
                                if request_id == SUBSCRIBE_ID {
                                    if exit.as_ref().is_some_and(RpcExit::is_valid_stream_exit) {
                                        return LoopOutcome::Disconnected(
                                            "T3 Code closed the limits stream.".to_owned(),
                                        );
                                    }
                                } else if pending_refresh
                                    .as_ref()
                                    .is_some_and(|(id, _)| id == &request_id)
                                    && let Some(valid_exit) =
                                        exit.as_ref().filter(|e| e.is_valid_refresh_exit())
                                {
                                    pending_refresh = None;
                                    refresh_error = exit_failure_message(valid_exit);
                                    let error = refresh_error.clone().or_else(|| session.usage.probe_error());
                                    on_update(UiUpdate {
                                        state: session.usage.clone(),
                                        error,
                                        status: ConnectionStatus::Connected,
                                        refreshing: false,
                                        refresh_seq: session.acked_refresh_seq,
                                    });
                                }
                            }
                            Ok(RpcMessage::Defect) => {
                                return LoopOutcome::Disconnected("T3 Code reported an RPC error.".to_owned());
                            }
                            Ok(RpcMessage::Chunk { .. } | RpcMessage::Pong | RpcMessage::Other) => {}
                            Err(_) => {
                                return LoopOutcome::Disconnected(
                                    "Received malformed RPC frame from T3 Code.".to_owned(),
                                );
                            }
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
                    Some(ClientCommand::Refresh(seq)) => {
                        session.acked_refresh_seq = session.acked_refresh_seq.max(seq);
                        if *connected_once && pending_refresh.is_none() {
                            let id = next_req_id.to_string();
                            next_req_id += 1;
                            refresh_error = None;
                            if let Err(err) = ws.send(Message::Text(refresh_request_json(&id).into())).await {
                                return LoopOutcome::Disconnected(format!("Connection lost: {err}"));
                            }
                            pending_refresh = Some((id, Instant::now() + REFRESH_TIMEOUT));
                            on_update(UiUpdate {
                                state: session.usage.clone(),
                                error: session.usage.probe_error(),
                                status: ConnectionStatus::Updating,
                                refreshing: true,
                                refresh_seq: session.acked_refresh_seq,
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
            _ = snapshot_sleep => {
                return LoopOutcome::Disconnected(
                    "Timed out waiting for T3 Code usage snapshot.".to_owned(),
                );
            }
            _ = refresh_sleep => {
                pending_refresh = None;
                refresh_error = Some("Refresh timed out.".to_owned());
                on_update(UiUpdate {
                    state: session.usage.clone(),
                    error: refresh_error.clone(),
                    status: ConnectionStatus::Connected,
                    refreshing: false,
                    refresh_seq: session.acked_refresh_seq,
                });
            }
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/client.rs"]
mod tests;
