//! Standalone stdio MCP bridge (`data2dash-mcp-bridge`) run as the unprivileged `agent` user.
//! Proxies MCP `tools/list` and `tools/call` over a local Unix socket authenticated with a
//! per-turn token (`MCP_SOCKET` and `MCP_TOKEN`).

use std::{path::PathBuf, process::ExitCode};

use data2dash_runner::agents::tools::bridge_proto::{
    BridgeRequest, BridgeResponse, MAX_BRIDGE_FRAME_BYTES,
};
use futures_util::{SinkExt, StreamExt};
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, ErrorCode, Implementation, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig,
    },
    serve_server,
    service::RequestContext,
    transport::io::stdio_pipes,
};
use tokio::net::UnixStream;
use tokio_util::codec::{Framed, LinesCodec};
use zeroize::Zeroizing;

#[derive(Clone)]
struct Bridge {
    socket_path: PathBuf,
    token: Zeroizing<String>,
}

impl Bridge {
    async fn round_trip(&self, req: &BridgeRequest) -> Result<BridgeResponse, McpError> {
        let stream = UnixStream::connect(&self.socket_path)
            .await
            .map_err(|err| {
                McpError::new(
                    ErrorCode::INTERNAL_ERROR,
                    format!("failed to connect to tool socket: {err}"),
                    None,
                )
            })?;
        let mut framed = Framed::new(
            stream,
            LinesCodec::new_with_max_length(MAX_BRIDGE_FRAME_BYTES),
        );
        let encoded = serde_json::to_string(req).map_err(|err| {
            McpError::new(
                ErrorCode::INTERNAL_ERROR,
                format!("failed to encode tool request: {err}"),
                None,
            )
        })?;
        framed.send(encoded).await.map_err(|err| {
            McpError::new(
                ErrorCode::INTERNAL_ERROR,
                format!("failed to send tool request: {err}"),
                None,
            )
        })?;
        let Some(line) = framed.next().await else {
            return Err(McpError::new(
                ErrorCode::INTERNAL_ERROR,
                "tool host closed connection",
                None,
            ));
        };
        let line = line.map_err(|err| {
            McpError::new(
                ErrorCode::INTERNAL_ERROR,
                format!("failed to read tool response: {err}"),
                None,
            )
        })?;
        serde_json::from_str(&line).map_err(|err| {
            McpError::new(
                ErrorCode::INTERNAL_ERROR,
                format!("invalid tool response JSON: {err}"),
                None,
            )
        })
    }
}

impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("data2dash", env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        if let Some(params) = request
            && params.cursor.is_some()
        {
            return Err(McpError::invalid_params(
                "pagination is not supported",
                None,
            ));
        }
        let resp = self
            .round_trip(&BridgeRequest::ListTools {
                token: self.token.as_str().to_owned(),
            })
            .await?;
        match resp {
            BridgeResponse::Tools { tools } => Ok(ListToolsResult {
                tools,
                ..Default::default()
            }),
            BridgeResponse::ProtocolError { code, message } => {
                Err(McpError::new(ErrorCode(code), message, None))
            }
            BridgeResponse::CallResult { .. } => Err(McpError::new(
                ErrorCode::INTERNAL_ERROR,
                "unexpected response to list_tools",
                None,
            )),
        }
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let resp = self
            .round_trip(&BridgeRequest::CallTool {
                token: self.token.as_str().to_owned(),
                name: request.name.into_owned(),
                arguments: request.arguments.unwrap_or_default(),
            })
            .await?;
        match resp {
            BridgeResponse::CallResult { result } => Ok(result.into()),
            BridgeResponse::ProtocolError { code, message } => {
                Err(McpError::new(ErrorCode(code), message, None))
            }
            BridgeResponse::Tools { .. } => Err(McpError::new(
                ErrorCode::INTERNAL_ERROR,
                "unexpected response to call_tool",
                None,
            )),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let Ok(socket) = std::env::var("MCP_SOCKET") else {
        eprintln!("MCP_SOCKET is required");
        return ExitCode::FAILURE;
    };
    let Ok(token) = std::env::var("MCP_TOKEN") else {
        eprintln!("MCP_TOKEN is required");
        return ExitCode::FAILURE;
    };
    if socket.trim().is_empty() || token.trim().is_empty() {
        eprintln!("MCP_SOCKET and MCP_TOKEN must be non-empty");
        return ExitCode::FAILURE;
    }

    let bridge = Bridge {
        socket_path: PathBuf::from(socket),
        token: Zeroizing::new(token),
    };

    let running = match serve_server(bridge, stdio_pipes()).await {
        Ok(running) => running,
        Err(err) => {
            eprintln!("MCP bridge initialization failed: {err}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = running.waiting().await {
        eprintln!("MCP bridge stopped with error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
