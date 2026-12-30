//! Runner MCP tool host, formatting, prompt builder, and local bridge protocol.

pub mod bridge_proto;
mod core;
pub mod format;
mod host;
pub mod prompt;

pub use self::host::{ToolExecutionContext, ToolGroup, ToolHost, TurnRegistration};
