//! The command line and the input of one message.

use serde_json::{Map, Value, json};

use crate::agents::{SessionId, ToolServer, Turn};

const SERVER: &str = "data2dash";
/// Sessions stay for ten years. Without it the program removes them after 30 days.
const SETTINGS: &str = r#"{"cleanupPeriodDays":3650}"#;

pub enum SessionStart {
    New(SessionId),
    Resume(SessionId),
}

/// The name under which the program lists a tool of our server.
pub fn full_tool_name(tool: &str) -> String {
    format!("mcp__{SERVER}__{tool}")
}

pub fn arguments(turn: &Turn, session: &SessionStart) -> Vec<String> {
    let fixed = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--setting-sources",
        "",
        "--settings",
        SETTINGS,
        "--tools",
        "",
        "--strict-mcp-config",
        "--permission-mode",
        "dontAsk",
        "--permission-prompts",
        "none",
        "--disable-slash-commands",
        "--no-chrome",
        "--system-prompt",
    ];
    let mut arguments: Vec<String> = fixed.map(str::to_owned).to_vec();
    arguments.push(turn.instructions.clone());
    let (flag, session) = match session {
        SessionStart::New(id) => ("--session-id", id),
        SessionStart::Resume(id) => ("--resume", id),
    };
    arguments.extend([flag.to_owned(), session.0.clone()]);
    if let Some(model) = &turn.login.model {
        arguments.extend(["--model".to_owned(), model.clone()]);
    }
    if let Some(server) = &turn.tools {
        let allowed: Vec<String> = server.tools.iter().map(|t| full_tool_name(t)).collect();
        arguments.extend([
            "--mcp-config".to_owned(),
            mcp_config(server),
            "--allowedTools".to_owned(),
            allowed.join(","),
        ]);
    }
    arguments
}

/// The values of the variables are not here, because every process can read the command line.
/// The program puts them in from its own environment.
fn mcp_config(server: &ToolServer) -> String {
    let env: Map<String, Value> = server
        .env
        .iter()
        .map(|(name, _)| (name.clone(), Value::String(format!("${{{name}}}"))))
        .collect();
    json!({
        "mcpServers": {
            SERVER: {
                "type": "stdio",
                "command": server.program,
                "args": server.args,
                "env": env,
            }
        }
    })
    .to_string()
}

/// `client_composed` makes the program take the text as it is. Without it, `@/path` in a message
/// would send that file to the AI service, and `/name` would run a command.
pub fn input_line(text: &str) -> String {
    let message = json!({
        "type": "user",
        "client_composed": true,
        "message": { "role": "user", "content": text },
        "parent_tool_use_id": null,
    });
    format!("{message}\n")
}

#[cfg(test)]
mod tests;
