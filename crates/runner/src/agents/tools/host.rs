//! Per-turn MCP tool host listening on a runner-private Unix socket.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, Permissions},
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, RwLock},
};

use data2dash_protocol::{
    Peer,
    agents::{RunTurn, TurnEvent},
};
use futures_util::{SinkExt, StreamExt, future::BoxFuture};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool};
use tokio::{
    net::{UnixListener, UnixStream},
    sync::{mpsc, watch},
};
use tokio_util::{
    codec::{Framed, LinesCodec},
    sync::CancellationToken,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::bridge_proto::{BridgeRequest, BridgeResponse, MAX_BRIDGE_FRAME_BYTES};
use crate::{
    agents::{AgentError, ToolServer},
    client::Status,
    connectors::{ConnectorRegistry, source_secrets::SourceSecrets},
    layout::DataLayout,
    projects::ProjectRegistry,
    queries::Engine as QueryEngine,
};

const BRIDGE_BINARY_NAME: &str = "data2dash-mcp-bridge";
/// Linux `sockaddr_un.sun_path` is 108 bytes including trailing NUL.
const MAX_UNIX_SOCKET_PATH_LEN: usize = 96;

/// Context passed into each [`ToolGroup::call`] invocation.
pub struct ToolExecutionContext<'a> {
    pub project_id: Uuid,
    pub chat_id: Uuid,
    pub user_id: Option<Uuid>,
    pub turn_id: Uuid,
    pub events: &'a mpsc::Sender<TurnEvent>,
    pub host: &'a ToolHost,
    pub turn_state: &'a Arc<TurnRunState>,
    pub cancel: CancellationToken,
}

/// Pluggable group of MCP tools (WP2 core, WP5 dashboards, WP7 scripts, WP8 website).
pub trait ToolGroup: Send + Sync + 'static {
    fn name(&self) -> &'static str;

    fn tools(&self) -> Vec<Tool>;

    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: JsonObject,
        ctx: ToolExecutionContext<'a>,
    ) -> Option<BoxFuture<'a, CallToolResult>>;
}

/// Metadata kept per successful `run_query` inside the current turn.
#[derive(Clone, Debug)]
pub struct RecordedRun {
    pub source_id: Uuid,
    pub sql: String,
}

#[derive(Default)]
struct TurnStateInner {
    active: bool,
    asked_user: bool,
    runs: HashMap<Uuid, RecordedRun>,
}

/// Per-turn mutable state shared across tool calls within that turn.
#[derive(Default)]
pub struct TurnRunState {
    inner: Mutex<TurnStateInner>,
}

impl TurnRunState {
    pub fn activate(&self) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active = true;
    }

    pub fn is_active(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
    }

    /// Marks the turn as waiting on `ask_user`. Returns `false` if already called in this turn.
    pub fn try_mark_asked_user(&self) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.asked_user {
            return false;
        }
        guard.asked_user = true;
        true
    }

    pub fn is_asked_user(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .asked_user
    }

    pub fn record_run(&self, run_id: Uuid, source_id: Uuid, sql: String) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .runs
            .insert(run_id, RecordedRun { source_id, sql });
    }

    pub fn find_matching_run(&self, source_id: Uuid, sql: &str) -> Option<Uuid> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .runs
            .iter()
            .find(|(_, r)| r.source_id == source_id && r.sql == sql)
            .map(|(id, _)| *id)
    }
}

struct ActiveTurnSession {
    project_id: Uuid,
    chat_id: Uuid,
    user_id: Option<Uuid>,
    turn_id: Uuid,
    enabled_groups: HashSet<String>,
    events: mpsc::Sender<TurnEvent>,
    state: Arc<TurnRunState>,
    cancel: CancellationToken,
}

/// Active registration for one turn; dropping or calling [`Self::revoke`] invalidates the
/// per-turn MCP token and cancels any in-flight tool calls.
pub struct TurnRegistration {
    host: Arc<ToolHost>,
    token: Zeroizing<String>,
    state: Arc<TurnRunState>,
    tool_server: Option<ToolServer>,
    revoked: bool,
}

impl TurnRegistration {
    pub fn take_tool_server(&mut self) -> Option<ToolServer> {
        self.tool_server.take()
    }

    /// Marks the turn as ready to accept `tools/call` requests (called on `AgentEvent::Ready`).
    pub fn activate(&self) {
        self.state.activate();
    }

    #[must_use]
    pub fn token(&self) -> &str {
        self.token.as_str()
    }

    pub fn revoke(&mut self) {
        if !self.revoked {
            self.revoked = true;
            self.host.revoke_token(self.token.as_str());
        }
    }
}

impl Drop for TurnRegistration {
    fn drop(&mut self) {
        self.revoke();
    }
}

/// Hosts MCP tools for runner turns and exposes them via a local Unix socket to
/// `data2dash-mcp-bridge`.
pub struct ToolHost {
    socket_path: PathBuf,
    bridge_program: PathBuf,
    queries: Arc<QueryEngine>,
    connectors: Arc<ConnectorRegistry>,
    source_secrets: Arc<SourceSecrets>,
    projects: Arc<ProjectRegistry>,
    status_rx: watch::Receiver<Status>,
    groups: RwLock<Vec<Arc<dyn ToolGroup>>>,
    sessions: Mutex<HashMap<String, Arc<ActiveTurnSession>>>,
    accept_stop: CancellationToken,
    temp_socket_dir: Option<PathBuf>,
}

impl Drop for ToolHost {
    fn drop(&mut self) {
        self.accept_stop.cancel();
        let _ = fs::remove_file(&self.socket_path);
        if let Some(dir) = &self.temp_socket_dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

impl ToolHost {
    pub fn bind(
        layout: &DataLayout,
        queries: Arc<QueryEngine>,
        connectors: Arc<ConnectorRegistry>,
        source_secrets: Arc<SourceSecrets>,
        projects: Arc<ProjectRegistry>,
        status_rx: watch::Receiver<Status>,
    ) -> io::Result<Arc<Self>> {
        Self::bind_with_bridge(
            layout,
            find_bridge_binary(),
            queries,
            connectors,
            source_secrets,
            projects,
            status_rx,
        )
    }

    pub fn bind_with_bridge(
        layout: &DataLayout,
        bridge_program: PathBuf,
        queries: Arc<QueryEngine>,
        connectors: Arc<ConnectorRegistry>,
        source_secrets: Arc<SourceSecrets>,
        projects: Arc<ProjectRegistry>,
        status_rx: watch::Receiver<Status>,
    ) -> io::Result<Arc<Self>> {
        let preferred = layout.agent_mcp_dir().join("tools.sock");
        let (socket_path, temp_socket_dir, socket_mode) =
            if preferred.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_LEN {
                fs::create_dir_all(layout.agent_mcp_dir())?;
                (preferred, None, 0o660)
            } else {
                // Deeply nested test directories can exceed UNIX `sun_path` (108 bytes).
                let dir = PathBuf::from(format!("/tmp/d2d-mcp-{}", Uuid::now_v7().simple()));
                fs::create_dir_all(&dir)?;
                fs::set_permissions(&dir, Permissions::from_mode(0o700))?;
                let sock = dir.join("tools.sock");
                (sock, Some(dir), 0o600)
            };

        let _ = fs::remove_file(&socket_path);
        let listener = UnixListener::bind(&socket_path)?;
        fs::set_permissions(&socket_path, Permissions::from_mode(socket_mode))?;

        let accept_stop = CancellationToken::new();
        let host = Arc::new(Self {
            socket_path,
            bridge_program,
            queries,
            connectors,
            source_secrets,
            projects,
            status_rx,
            groups: RwLock::new(vec![Arc::new(super::core::CoreToolGroup)]),
            sessions: Mutex::new(HashMap::new()),
            accept_stop: accept_stop.clone(),
            temp_socket_dir,
        });

        let accept_host = Arc::clone(&host);
        tokio::spawn(async move {
            accept_loop(accept_host, listener, accept_stop).await;
        });

        Ok(host)
    }

    pub fn register_group(&self, group: Arc<dyn ToolGroup>) {
        let mut groups = self.groups.write().unwrap_or_else(PoisonError::into_inner);
        if !groups.iter().any(|g| g.name() == group.name()) {
            groups.push(group);
        }
    }

    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    #[must_use]
    pub fn queries(&self) -> &Arc<QueryEngine> {
        &self.queries
    }

    #[must_use]
    pub fn connectors(&self) -> &Arc<ConnectorRegistry> {
        &self.connectors
    }

    #[must_use]
    pub fn source_secrets(&self) -> &Arc<SourceSecrets> {
        &self.source_secrets
    }

    #[must_use]
    pub fn projects(&self) -> &Arc<ProjectRegistry> {
        &self.projects
    }

    /// Returns the active server `Peer` if the runner is online.
    pub fn peer(&self) -> Result<Peer, String> {
        match &*self.status_rx.borrow() {
            Status::Online(peer) => Ok(peer.clone()),
            Status::Connecting | Status::Offline | Status::Refused(_) => {
                Err("the runner is not connected to the server".to_owned())
            }
        }
    }

    /// Registers a per-turn 256-bit MCP token in `Pending` state (`list_tools` works immediately;
    /// `call_tool` stays closed until `TurnRegistration::activate` is called on `AgentEvent::Ready`).
    pub fn register_turn(
        self: &Arc<Self>,
        turn: &RunTurn,
        events: mpsc::Sender<TurnEvent>,
    ) -> Result<TurnRegistration, AgentError> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw)
            .map_err(|err| AgentError::Failed(format!("failed to generate MCP token: {err}")))?;
        let token = Zeroizing::new(hex_encode(&raw));

        let mut enabled_groups = HashSet::new();
        enabled_groups.insert("core".to_owned());
        for group in &turn.tool_groups {
            if !group.trim().is_empty() {
                enabled_groups.insert(group.clone());
            }
        }

        let tools = self.tools_for_groups(&enabled_groups);
        let tool_names: Vec<String> = tools.iter().map(|t| t.name.clone().into_owned()).collect();
        let state = Arc::new(TurnRunState::default());

        let session = Arc::new(ActiveTurnSession {
            project_id: turn.project_id,
            chat_id: turn.chat_id,
            user_id: turn.user_id,
            turn_id: turn.turn_id,
            enabled_groups,
            events,
            state: Arc::clone(&state),
            cancel: CancellationToken::new(),
        });

        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(token.as_str().to_owned(), session);

        let tool_server = ToolServer {
            program: self.bridge_program.clone(),
            args: Vec::new(),
            env: vec![
                (
                    "MCP_SOCKET".to_owned(),
                    Zeroizing::new(self.socket_path.display().to_string()),
                ),
                ("MCP_TOKEN".to_owned(), token.clone()),
            ],
            tools: tool_names,
        };

        Ok(TurnRegistration {
            host: Arc::clone(self),
            token,
            state,
            tool_server: Some(tool_server),
            revoked: false,
        })
    }

    fn revoke_token(&self, token: &str) {
        let removed = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(token);
        if let Some(session) = removed {
            session.cancel.cancel();
        }
    }

    fn lookup_session(&self, token: &str) -> Option<Arc<ActiveTurnSession>> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(token)
            .cloned()
    }

    fn tools_for_groups(&self, enabled: &HashSet<String>) -> Vec<Tool> {
        let groups = self.groups.read().unwrap_or_else(PoisonError::into_inner);
        let mut out = Vec::new();
        for group in groups.iter() {
            if enabled.contains(group.name()) {
                out.extend(group.tools());
            }
        }
        out
    }

    /// Lists MCP tools registered for `token` (allowed before `Ready` so Claude Code can finish
    /// `system/init`).
    pub fn list_tools_for_token(&self, token: &str) -> Result<Vec<Tool>, (i32, String)> {
        let session = self
            .lookup_session(token)
            .ok_or_else(|| (-32602, "unknown or expired MCP token".to_owned()))?;
        Ok(self.tools_for_groups(&session.enabled_groups))
    }

    /// Executes one MCP tool call for `token` if the turn is active and not waiting on `ask_user`.
    pub async fn call_tool_for_token(
        &self,
        token: &str,
        name: &str,
        arguments: JsonObject,
        call_cancel: CancellationToken,
    ) -> Result<CallToolResult, (i32, String)> {
        let session = self
            .lookup_session(token)
            .ok_or_else(|| (-32602, "unknown or expired MCP token".to_owned()))?;

        if !session.state.is_active() {
            return Err((-32602, "turn is not active yet".to_owned()));
        }
        if session.state.is_asked_user() {
            return Ok(CallToolResult::error(vec![ContentBlock::text(
                "Turn ended waiting for user input via ask_user. Do not call any more tools; wait for the user's reply.",
            )]));
        }

        let groups = self
            .groups
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();

        let child_cancel = session.cancel.child_token();
        let fut = groups.into_iter().find_map(|group| {
            if !session.enabled_groups.contains(group.name()) {
                return None;
            }
            let ctx = ToolExecutionContext {
                project_id: session.project_id,
                chat_id: session.chat_id,
                user_id: session.user_id,
                turn_id: session.turn_id,
                events: &session.events,
                host: self,
                turn_state: &session.state,
                cancel: child_cancel.clone(),
            };
            // Clone into owned async block so `group` outlives the call future.
            if group.tools().iter().any(|t| t.name == name) {
                let group = Arc::clone(&group);
                let name = name.to_owned();
                let args = arguments.clone();
                let session = Arc::clone(&session);
                let cancel = child_cancel.clone();
                return Some(Box::pin(async move {
                    let ctx = ToolExecutionContext {
                        project_id: session.project_id,
                        chat_id: session.chat_id,
                        user_id: session.user_id,
                        turn_id: session.turn_id,
                        events: &session.events,
                        host: self,
                        turn_state: &session.state,
                        cancel,
                    };
                    match group.call(&name, args, ctx) {
                        Some(f) => f.await,
                        None => CallToolResult::error(vec![ContentBlock::text(format!(
                            "Tool '{name}' is not available."
                        ))]),
                    }
                }) as BoxFuture<'_, CallToolResult>);
            }
            let _ = ctx;
            None
        });

        let Some(fut) = fut else {
            return Err((-32601, format!("unknown tool: {name}")));
        };

        tokio::select! {
            result = fut => Ok(result),
            () = session.cancel.cancelled() => {
                child_cancel.cancel();
                Err((-32000, "turn cancelled".to_owned()))
            }
            () = call_cancel.cancelled() => {
                child_cancel.cancel();
                Err((-32000, "tool call cancelled".to_owned()))
            }
        }
    }
}

async fn accept_loop(host: Arc<ToolHost>, listener: UnixListener, stop: CancellationToken) {
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let host = Arc::clone(&host);
                    tokio::spawn(async move {
                        handle_bridge_connection(host, stream).await;
                    });
                }
                Err(error) => {
                    tracing::warn!(%error, "MCP tool socket accept error");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
    }
}

async fn handle_bridge_connection(host: Arc<ToolHost>, stream: UnixStream) {
    let mut framed = Framed::new(
        stream,
        LinesCodec::new_with_max_length(MAX_BRIDGE_FRAME_BYTES),
    );
    let Some(Ok(line)) = framed.next().await else {
        return;
    };
    let req: BridgeRequest = match serde_json::from_str(&line) {
        Ok(req) => req,
        Err(err) => {
            let _ = send_response(
                &mut framed,
                BridgeResponse::ProtocolError {
                    code: -32700,
                    message: format!("invalid bridge request: {err}"),
                },
            )
            .await;
            return;
        }
    };

    let call_cancel = CancellationToken::new();
    let cancel_on_eof = call_cancel.clone();
    let (mut sink, mut source) = framed.split();
    let eof_watcher = tokio::spawn(async move {
        while let Some(next) = source.next().await {
            if next.is_err() {
                break;
            }
        }
        cancel_on_eof.cancel();
    });

    let response = match req {
        BridgeRequest::ListTools { token } => match host.list_tools_for_token(&token) {
            Ok(tools) => BridgeResponse::Tools { tools },
            Err((code, message)) => BridgeResponse::ProtocolError { code, message },
        },
        BridgeRequest::CallTool {
            token,
            name,
            arguments,
        } => {
            match host
                .call_tool_for_token(&token, &name, arguments, call_cancel)
                .await
            {
                Ok(result) => BridgeResponse::CallResult { result },
                Err((code, message)) => BridgeResponse::ProtocolError { code, message },
            }
        }
    };

    eof_watcher.abort();
    if let Ok(encoded) = serde_json::to_string(&response) {
        let _ = sink.send(encoded).await;
    }
}

async fn send_response(
    framed: &mut Framed<UnixStream, LinesCodec>,
    resp: BridgeResponse,
) -> Result<(), ()> {
    let encoded = serde_json::to_string(&resp).map_err(|_| ())?;
    framed.send(encoded).await.map_err(|_| ())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

fn find_bridge_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("D2D_MCP_BRIDGE") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return path;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(6) {
            let candidate = ancestor.join(BRIDGE_BINARY_NAME);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(format!("/usr/local/bin/{BRIDGE_BINARY_NAME}"))
}
