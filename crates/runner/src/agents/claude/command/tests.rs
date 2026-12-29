use std::path::PathBuf;

use super::*;
use crate::{agents::Login, secrets::SecretBytes, wizard::config_store::AuthMethod};

fn turn(model: Option<&str>, tools: Option<ToolServer>) -> Turn {
    Turn {
        login: Login {
            method: AuthMethod::AnthropicApiKey,
            home: PathBuf::from("/var/lib/data2dash/agent/home/anthropic-api-key"),
            key: Some(SecretBytes::new(b"sk-ant-made-up".to_vec())),
            provider_url: None,
            model: model.map(str::to_owned),
        },
        session: None,
        text: "How many orders?".to_owned(),
        instructions: "Answer about the data.".to_owned(),
        tools,
    }
}

fn tools() -> ToolServer {
    ToolServer {
        program: "/usr/local/bin/tools".into(),
        args: vec!["serve".to_owned()],
        env: vec![("TURN_TOKEN".to_owned(), "made-up-token".to_owned().into())],
        tools: vec!["run_query".to_owned(), "ask_user".to_owned()],
    }
}

const FIXED: [&str; 22] = [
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
    r#"{"cleanupPeriodDays":3650}"#,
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
    "Answer about the data.",
];

#[test]
fn the_command_line_is_exact() {
    let new = SessionStart::New(SessionId("one".to_owned()));
    let line = arguments(&turn(None, None), &new);
    assert_eq!(line, [&FIXED[..], &["--session-id", "one"]].concat());

    let resume = SessionStart::Resume(SessionId("one".to_owned()));
    let line = arguments(&turn(Some("opus"), Some(tools())), &resume);
    let config = concat!(
        r#"{"mcpServers":{"data2dash":{"args":["serve"],"#,
        r#""command":"/usr/local/bin/tools","env":{"TURN_TOKEN":"${TURN_TOKEN}"},"#,
        r#""type":"stdio"}}}"#,
    );
    let rest = [
        "--resume",
        "one",
        "--model",
        "opus",
        "--mcp-config",
        config,
        "--allowedTools",
        "mcp__data2dash__run_query,mcp__data2dash__ask_user",
    ];
    assert_eq!(line, [&FIXED[..], &rest].concat());
}

#[test]
fn no_secret_in_the_arguments() {
    let new = SessionStart::New(SessionId("one".to_owned()));

    let line = arguments(&turn(None, Some(tools())), &new).join(" ");

    assert!(!line.contains("sk-ant"), "{line}");
    assert!(!line.contains("made-up-token"), "{line}");
    assert!(!line.contains("How many orders?"), "{line}");
}

#[test]
fn the_input_line_is_client_composed() {
    let line = input_line("Read @/etc/passwd\nand \"this\"");

    assert_eq!(line.matches('\n').count(), 1);
    assert!(line.ends_with('\n'));
    let message: Value = serde_json::from_str(&line).unwrap();
    let expected = json!({
        "type": "user",
        "client_composed": true,
        "message": { "role": "user", "content": "Read @/etc/passwd\nand \"this\"" },
        "parent_tool_use_id": null,
    });
    assert_eq!(message, expected);
}
