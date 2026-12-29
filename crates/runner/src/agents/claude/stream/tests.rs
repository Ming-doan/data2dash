use std::{fs, path::Path};

use data2dash_protocol::agents::TurnEvent;

use super::*;

/// What the parser makes of one file, one short line for each step, and how it ends.
fn play(file: &str, method: AuthMethod, tools: &[&str]) -> (Vec<String>, Option<AgentError>) {
    let tools: Vec<String> = tools.iter().map(|tool| (*tool).to_owned()).collect();
    let mut parser = Parser::new(method, &tools);
    let mut steps = Vec::new();
    for line in file.lines() {
        match parser.line(line.as_bytes()) {
            Ok(new) => steps.extend(new.into_iter().map(short)),
            Err(error) => return (steps, Some(error)),
        }
    }
    (steps, None)
}

fn short(step: Step) -> String {
    match step {
        Step::Done(turn) => format!("done {} {}", turn.input_tokens, turn.output_tokens),
        Step::Event(AgentEvent::Ready { version, .. }) => format!("ready {version}"),
        Step::Event(AgentEvent::Progress(event)) => match event {
            TurnEvent::Text { block, text } => format!("text {block} {text}"),
            TurnEvent::TextRemoved { block } => format!("removed {block}"),
            TurnEvent::ToolStarted { tool, input, .. } => {
                format!("tool {tool} {}", input.unwrap_or_default())
            }
            TurnEvent::ToolFinished { ok, .. } => format!("finished {ok}"),
            TurnEvent::Retrying { .. } => "retrying".to_owned(),
            other => panic!("not from the program: {}", serde_json::json!(other)),
        },
    }
}

macro_rules! recorded {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../tests/claude/recorded/",
            $name,
            ".jsonl"
        ))
    };
}

macro_rules! from_docs {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../tests/claude/from_docs/",
            $name,
            ".jsonl"
        ))
    };
}

/// The name of a recording, its text, the tools of the turn, the steps and the error code.
type Case = (
    &'static str,
    &'static str,
    &'static [&'static str],
    Vec<&'static str>,
    Option<&'static str>,
);

const TOOLS: &[&str] = &["run_query", "ask_user"];
const KEY: AuthMethod = AuthMethod::AnthropicApiKey;

#[test]
fn reads_each_recording() {
    let ready = "ready 2.1.355";
    let hello = ["text 0 Hello ", "text 0 there."];
    let table: [Case; 12] = [
        (
            "text",
            recorded!("text"),
            &[],
            vec![ready, hello[0], hello[1], "done 10 5"],
            None,
        ),
        (
            "tool_call",
            recorded!("tool_call"),
            TOOLS,
            vec![
                ready,
                r#"tool run_query {"command":"id","q":"x"}"#,
                "finished true",
                hello[0],
                hello[1],
                "done 20 10",
            ],
            None,
        ),
        (
            "bash_refused",
            recorded!("bash_refused"),
            TOOLS,
            vec![
                ready,
                r#"tool Bash {"command":"id","q":"x"}"#,
                "finished false",
                hello[0],
                hello[1],
                "done 20 10",
            ],
            None,
        ),
        (
            "cut_stream",
            recorded!("cut_stream"),
            &[],
            vec![
                ready,
                "text 0 Hello ",
                "text 1 there, ",
                "removed 1",
                "text 2 Hello ",
                "text 2 there.",
                "done 20 6",
            ],
            None,
        ),
        (
            "broken_start",
            recorded!("broken_start"),
            &[],
            vec![ready, "text 0 Hello there.", "done 20 6"],
            None,
        ),
        (
            "error_in_block",
            recorded!("error_in_block"),
            &[],
            vec![
                ready,
                "text 0 Hello ",
                "removed 0",
                "text 1 Hello there.",
                "done 20 6",
            ],
            None,
        ),
        (
            "no_stream",
            recorded!("no_stream"),
            &[],
            vec![ready, "text 0 Hello there.", "done 10 5"],
            None,
        ),
        (
            "error_401",
            recorded!("error_401"),
            &[],
            vec![ready],
            Some("agent_not_logged_in"),
        ),
        (
            "error_404",
            recorded!("error_404"),
            &[],
            vec![ready],
            Some("agent_model_unavailable"),
        ),
        (
            "error_429",
            recorded!("error_429"),
            &[],
            vec![ready],
            Some("agent_usage_limit"),
        ),
        (
            "resume_missing",
            recorded!("resume_missing"),
            &[],
            vec![],
            Some("agent_session_lost"),
        ),
        (
            "no_tool_server",
            recorded!("no_tool_server"),
            TOOLS,
            vec![],
            Some("agent_tools_missing"),
        ),
    ];
    for (name, file, tools, steps, code) in table {
        let (seen, error) = play(file, KEY, tools);
        assert_eq!(seen, steps, "{name}");
        assert_eq!(error.as_ref().map(AgentError::code), code, "{name}");
    }
}

#[test]
fn a_run_without_a_sign_in_says_so() {
    let (steps, error) = play(recorded!("no_login"), AuthMethod::ClaudePlan, &[]);

    assert_eq!(steps, ["ready 2.1.355"]);
    assert_eq!(error, Some(AgentError::NotLoggedIn));
}

#[test]
fn a_usage_limit_says_when_it_ends() {
    let (steps, error) = play(from_docs!("usage_limit"), KEY, &[]);

    assert_eq!(steps, ["ready 2.1.355"]);
    let resets_at = Some("2026-12-29T02:06:40Z".to_owned());
    assert_eq!(error, Some(AgentError::UsageLimit { resets_at }));
}

#[test]
fn a_replaced_message_is_removed() {
    let (steps, error) = play(from_docs!("superseded"), KEY, &[]);

    assert_eq!(
        steps,
        [
            "ready 2.1.355",
            "text 0 Old ",
            "text 1 New",
            "removed 0",
            "done 60 5",
        ]
    );
    assert_eq!(error, None);
}

#[test]
fn an_extra_tool_ends_the_turn_before_any_event() {
    let (steps, error) = play(from_docs!("extra_tool"), KEY, &[]);

    assert!(steps.is_empty(), "{steps:?}");
    assert_eq!(error, Some(AgentError::ToolsNotAllowed));
}

#[test]
fn nothing_passes_before_the_start() {
    let (steps, error) = play(from_docs!("hook_first"), KEY, &[]);

    assert_eq!(steps, ["ready 2.1.355", "text 0 Hello", "done 60 5"]);
    assert_eq!(error, None);
}

#[test]
fn another_sign_in_is_refused() {
    for method in [AuthMethod::ClaudePlan, AuthMethod::AnthropicConsole] {
        let (steps, error) = play(recorded!("text"), method, &[]);

        assert!(steps.is_empty(), "{steps:?}");
        let reported = "apiKeySource=ANTHROPIC_API_KEY".to_owned();
        assert_eq!(error, Some(AgentError::OtherLogin(reported)));
    }
}

#[test]
fn a_tool_that_is_not_ours_must_not_work() {
    let worked = recorded!("bash_refused").replace(r#""is_error":true"#, r#""is_error":false"#);

    let (_, error) = play(&worked, KEY, TOOLS);

    assert_eq!(error, Some(AgentError::ToolsNotAllowed));
}

#[test]
fn a_long_answer_without_a_stream_comes_in_pieces() {
    let start = recorded!("text").lines().next().unwrap();
    let mut parser = Parser::new(KEY, &[]);
    parser.line(start.as_bytes()).unwrap();
    // Two bytes each, after one of one byte, so that a cut at the limit would split one.
    let long = format!("a{}", "ä".repeat(MAX_PIECE_BYTES));
    let line = serde_json::json!({ "type": "assistant", "uuid": "u1",
        "message": { "content": [{ "type": "text", "text": long }] } });

    let steps = parser.line(line.to_string().as_bytes()).unwrap();

    assert_eq!(steps.len(), 3);
    let mut joined = String::new();
    for step in steps {
        let Step::Event(AgentEvent::Progress(TurnEvent::Text { block, text })) = step else {
            panic!("not text: {step:?}");
        };
        assert_eq!(block, 0);
        assert!(text.len() <= MAX_PIECE_BYTES);
        joined += &text;
    }
    assert_eq!(joined, long);
}

#[test]
fn a_tool_that_works_before_the_start_or_in_a_subagent_ends_the_turn() {
    let start = recorded!("text").lines().next().unwrap();
    for (before, parent) in [(true, None), (false, Some("toolu_1"))] {
        let mut parser = Parser::new(KEY, &[]);
        if !before {
            parser.line(start.as_bytes()).unwrap();
        }
        let result = |is_error: bool| {
            serde_json::json!({ "type": "user", "parent_tool_use_id": parent,
                "message": { "content": [
                    { "type": "tool_result", "tool_use_id": "toolu_2", "is_error": is_error }
                ] } })
            .to_string()
        };

        assert_eq!(parser.line(result(true).as_bytes()), Ok(Vec::new()));
        assert_eq!(
            parser.line(result(false).as_bytes()),
            Err(AgentError::ToolsNotAllowed)
        );
    }
}

#[test]
fn every_recording_has_the_minimum_version() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/claude/recorded");
    let mut versions = 0;
    for file in fs::read_dir(folder).unwrap() {
        let file = file.unwrap().path();
        for line in fs::read_to_string(&file).unwrap().lines() {
            let line: Value = serde_json::from_str(line).unwrap();
            if let Some(version) = line.get("claude_code_version") {
                assert_eq!(version, MINIMUM_VERSION, "{}", file.display());
                versions += 1;
            }
        }
    }
    assert!(versions > 0);
}
