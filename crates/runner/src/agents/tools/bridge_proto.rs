//! Local Unix-socket wire protocol between `data2dash-mcp-bridge` (running as `agent`) and
//! `ToolHost` (inside `data2dash-runner`).

use std::fmt;

use rmcp::model::{CallToolResult, JsonObject, Tool};
use serde::{Deserialize, Serialize};

/// Maximum framed JSON line size on the local MCP socket (2 MiB).
pub const MAX_BRIDGE_FRAME_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeRequest {
    ListTools {
        token: String,
    },
    CallTool {
        token: String,
        name: String,
        arguments: JsonObject,
    },
}

impl fmt::Debug for BridgeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ListTools { .. } => f
                .debug_struct("BridgeRequest::ListTools")
                .field("token", &"[REDACTED]")
                .finish(),
            Self::CallTool { name, .. } => f
                .debug_struct("BridgeRequest::CallTool")
                .field("token", &"[REDACTED]")
                .field("name", name)
                .field("arguments", &"[REDACTED]")
                .finish(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeResponse {
    Tools { tools: Vec<Tool> },
    CallResult { result: CallToolResult },
    ProtocolError { code: i32, message: String },
}
