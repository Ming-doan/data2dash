//! Turns the JSON lines of the program into neutral events, and checks that it has only our
//! tools and the chosen sign-in. It reads and writes nothing.

use std::collections::{HashMap, HashSet};

use data2dash_protocol::agents::{TurnDone, TurnEvent};
use serde::Deserialize;
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::{MINIMUM_VERSION, command::full_tool_name};
use crate::{
    agents::{AgentError, AgentEvent, SessionId},
    wizard::config_store::AuthMethod,
};

/// A larger tool input is left out of its event.
const MAX_INPUT_BYTES: usize = 32 * 1024;

/// A longer text goes into more than one event. Escaped as JSON, a piece still fits into one
/// message of the protocol.
const MAX_PIECE_BYTES: usize = 32 * 1024;

#[derive(Debug, PartialEq)]
pub enum Step {
    Event(AgentEvent),
    Done(TurnDone),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Line {
    System(System),
    StreamEvent {
        event: ApiEvent,
        #[serde(default)]
        parent_tool_use_id: Option<String>,
        /// On the end of a message whose stream broke. The program throws these blocks away.
        #[serde(default)]
        abandoned_blocks: Option<Abandoned>,
    },
    Assistant {
        message: Message,
        #[serde(default)]
        uuid: String,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        supersedes: Vec<String>,
        #[serde(default)]
        parent_tool_use_id: Option<String>,
    },
    User {
        message: Message,
        #[serde(default)]
        parent_tool_use_id: Option<String>,
    },
    RateLimitEvent {
        rate_limit_info: RateLimit,
    },
    Result(Box<Outcome>),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
enum System {
    Init {
        session_id: String,
        tools: Vec<String>,
        #[serde(rename = "apiKeySource")]
        api_key_source: String,
        claude_code_version: String,
        #[serde(default)]
        model: Option<String>,
    },
    ApiRetry {
        retry_delay_ms: f64,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ApiEvent {
    MessageStart,
    ContentBlockStart {
        index: u64,
        content_block: Content,
    },
    ContentBlockDelta {
        index: u64,
        delta: Content,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Abandoned {
    from_block_index: u64,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    content: Value,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Content {
    Text {
        #[serde(default)]
        text: String,
    },
    TextDelta {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        #[serde(default)]
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        #[serde(default)]
        is_error: Option<bool>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct RateLimit {
    status: String,
    #[serde(default, rename = "resetsAt")]
    resets_at: Option<i64>,
}

#[derive(Deserialize)]
struct Outcome {
    is_error: bool,
    #[serde(default)]
    errors: Vec<String>,
    #[serde(default)]
    startup_failure_reason: Option<String>,
    #[serde(default)]
    usage: Usage,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Usage {
    input_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    output_tokens: u64,
}

pub struct Parser {
    method: AuthMethod,
    tools: HashSet<String>,
    ready: bool,
    next_block: u32,
    /// The text blocks of the current message, by their index in it.
    blocks: HashMap<u64, u32>,
    /// Text blocks that no message of the program has named yet.
    unnamed: Vec<u32>,
    /// The blocks of each message of the program, for a later one that replaces it.
    named: HashMap<String, Vec<u32>>,
    calls: HashMap<String, String>,
    last_error: Option<String>,
    resets_at: Option<i64>,
}

impl Parser {
    /// `tools` are the plain names of the tools that the program must have, no more and no less.
    pub fn new(method: AuthMethod, tools: &[String]) -> Self {
        Self {
            method,
            tools: tools.iter().map(|tool| full_tool_name(tool)).collect(),
            ready: false,
            next_block: 0,
            blocks: HashMap::new(),
            unnamed: Vec::new(),
            named: HashMap::new(),
            calls: HashMap::new(),
            last_error: None,
            resets_at: None,
        }
    }

    pub fn line(&mut self, line: &[u8]) -> Result<Vec<Step>, AgentError> {
        // A line that is not one of ours is a warning or a new kind of message.
        let Ok(line) = serde_json::from_slice::<Line>(line) else {
            return Ok(Vec::new());
        };
        let mut steps = Vec::new();
        match line {
            Line::System(system) => self.system(system, &mut steps)?,
            Line::Result(outcome) => self.result(&outcome, &mut steps)?,
            // Only the main program may work, and only after its tools are proven.
            Line::User {
                message,
                parent_tool_use_id,
            } if !self.ready || parent_tool_use_id.is_some() => refuse_working_tools(message)?,
            // Before the tools are proven, nothing is passed on.
            _ if !self.ready => {}
            Line::StreamEvent {
                event,
                parent_tool_use_id: None,
                abandoned_blocks,
            } => {
                if let Some(abandoned) = abandoned_blocks {
                    self.abandon(abandoned.from_block_index, &mut steps);
                }
                self.delta(event, &mut steps);
            }
            Line::Assistant {
                message,
                uuid,
                error,
                supersedes,
                parent_tool_use_id: None,
            } => {
                for old in supersedes {
                    let blocks = self.named.remove(&old).unwrap_or_default();
                    remove(blocks, &mut steps);
                }
                match error {
                    Some(error) => self.last_error = Some(error),
                    None => self.assistant(message, uuid, &mut steps),
                }
            }
            Line::User { message, .. } => self.tool_results(message, &mut steps)?,
            Line::RateLimitEvent { rate_limit_info } if rate_limit_info.status == "rejected" => {
                self.resets_at = rate_limit_info.resets_at;
            }
            // There are no subagents.
            _ => {}
        }
        Ok(steps)
    }

    fn system(&mut self, system: System, steps: &mut Vec<Step>) -> Result<(), AgentError> {
        match system {
            System::Init {
                session_id,
                tools,
                api_key_source,
                claude_code_version,
                model,
            } => {
                let listed: HashSet<String> = tools.into_iter().collect();
                if !listed.is_subset(&self.tools) {
                    return Err(AgentError::ToolsNotAllowed);
                }
                if listed != self.tools {
                    return Err(AgentError::ToolsMissing);
                }
                if !uses(self.method, &api_key_source) {
                    let reported = format!("apiKeySource={api_key_source}");
                    return Err(AgentError::OtherLogin(reported));
                }
                if !self.ready {
                    self.ready = true;
                    steps.push(Step::Event(AgentEvent::Ready {
                        session: SessionId(session_id),
                        version: claude_code_version,
                        model,
                    }));
                }
            }
            System::ApiRetry { retry_delay_ms } if self.ready => {
                let after_ms = retry_delay_ms.max(0.0) as u64;
                steps.push(progress(TurnEvent::Retrying { after_ms }));
            }
            System::ApiRetry { .. } | System::Other => {}
        }
        Ok(())
    }

    fn delta(&mut self, event: ApiEvent, steps: &mut Vec<Step>) {
        match event {
            ApiEvent::MessageStart => self.blocks.clear(),
            ApiEvent::ContentBlockStart {
                index,
                content_block: Content::Text { .. },
            } => {
                let block = self.new_block();
                self.blocks.insert(index, block);
            }
            ApiEvent::ContentBlockDelta {
                index,
                delta: Content::TextDelta { text },
            } => {
                let Some(&block) = self.blocks.get(&index) else {
                    return;
                };
                if !self.unnamed.contains(&block) {
                    self.unnamed.push(block);
                }
                steps.push(progress(TurnEvent::Text { block, text }));
            }
            _ => {}
        }
    }

    fn abandon(&mut self, from_index: u64, steps: &mut Vec<Step>) {
        let mut blocks: Vec<u32> = self
            .blocks
            .iter()
            .filter(|(index, _)| **index >= from_index)
            .map(|(_, block)| *block)
            .collect();
        blocks.sort_unstable();
        self.unnamed.retain(|block| !blocks.contains(block));
        remove(blocks, steps);
    }

    fn new_block(&mut self) -> u32 {
        let block = self.next_block;
        self.next_block += 1;
        block
    }

    /// The program sends one such message for each finished block, after its text was streamed.
    /// When no block waits, the program got the answer without a stream, and the text is only
    /// here.
    fn assistant(&mut self, message: Message, uuid: String, steps: &mut Vec<Step>) {
        for content in contents(message) {
            match content {
                Content::Text { text } => {
                    let mut blocks = std::mem::take(&mut self.unnamed);
                    if blocks.is_empty() && !text.is_empty() {
                        let block = self.new_block();
                        whole_text(block, &text, steps);
                        blocks.push(block);
                    }
                    self.named.entry(uuid.clone()).or_default().extend(blocks);
                }
                Content::ToolUse { id, name, input } => {
                    let tool = self.plain_name(&name);
                    self.calls.insert(id.clone(), name);
                    let small = input.to_string().len() <= MAX_INPUT_BYTES;
                    steps.push(progress(TurnEvent::ToolStarted {
                        call_id: id,
                        tool,
                        input: small.then_some(input),
                    }));
                }
                _ => {}
            }
        }
    }

    fn tool_results(&mut self, message: Message, steps: &mut Vec<Step>) -> Result<(), AgentError> {
        for content in contents(message) {
            let Content::ToolResult {
                tool_use_id,
                is_error,
            } = content
            else {
                continue;
            };
            let ok = !is_error.unwrap_or(false);
            let ours = self
                .calls
                .get(&tool_use_id)
                .is_some_and(|name| self.tools.contains(name));
            // A second line of defence: nothing but our tools may ever work.
            if ok && !ours {
                return Err(AgentError::ToolsNotAllowed);
            }
            steps.push(progress(TurnEvent::ToolFinished {
                call_id: tool_use_id,
                ok,
            }));
        }
        Ok(())
    }

    fn result(&mut self, outcome: &Outcome, steps: &mut Vec<Step>) -> Result<(), AgentError> {
        if outcome.is_error {
            return Err(self.failure(outcome));
        }
        if !self.ready {
            return Err(AgentError::Failed("an answer without a start".to_owned()));
        }
        let usage = &outcome.usage;
        steps.push(Step::Done(TurnDone {
            input_tokens: usage.input_tokens
                + usage.cache_creation_input_tokens
                + usage.cache_read_input_tokens,
            output_tokens: usage.output_tokens,
        }));
        Ok(())
    }

    fn failure(&self, outcome: &Outcome) -> AgentError {
        let reason = outcome.startup_failure_reason.as_deref();
        let lost = |error: &String| {
            error.starts_with("No conversation found")
                || error.starts_with("This session was started with")
        };
        if reason == Some("resume_target_not_found") || outcome.errors.iter().any(lost) {
            return AgentError::SessionLost;
        }
        if reason == Some("cli_version_too_old") {
            return AgentError::Outdated {
                found: "unknown".to_owned(),
                minimum: MINIMUM_VERSION,
            };
        }
        match self.last_error.as_deref() {
            Some("authentication_failed") => AgentError::NotLoggedIn,
            Some("oauth_org_not_allowed" | "account_on_hold") => AgentError::AccountRefused,
            Some("rate_limit") => AgentError::UsageLimit {
                resets_at: self.resets_at.and_then(rfc3339),
            },
            Some("billing_error") => AgentError::NoCredit,
            Some("model_not_found") => AgentError::ModelUnavailable,
            Some(_) => AgentError::ProviderError,
            None => AgentError::Failed("the program reported an error".to_owned()),
        }
    }

    fn plain_name(&self, name: &str) -> String {
        let prefix = full_tool_name("");
        let ours = self.tools.contains(name);
        let plain = ours.then(|| name.strip_prefix(&prefix)).flatten();
        plain.unwrap_or(name).to_owned()
    }
}

/// What the program says about its key for each sign-in.
fn uses(method: AuthMethod, api_key_source: &str) -> bool {
    match method {
        AuthMethod::ClaudePlan => api_key_source == "none",
        AuthMethod::AnthropicApiKey => api_key_source == "ANTHROPIC_API_KEY",
        AuthMethod::AnthropicConsole => {
            matches!(api_key_source, "none" | "/login managed key")
        }
        _ => false,
    }
}

fn contents(message: Message) -> Vec<Content> {
    serde_json::from_value(message.content).unwrap_or_default()
}

fn refuse_working_tools(message: Message) -> Result<(), AgentError> {
    let worked = contents(message).iter().any(|content| {
        matches!(content, Content::ToolResult { is_error, .. } if !is_error.unwrap_or(false))
    });
    if worked {
        return Err(AgentError::ToolsNotAllowed);
    }
    Ok(())
}

fn whole_text(block: u32, mut text: &str, steps: &mut Vec<Step>) {
    while !text.is_empty() {
        let (piece, rest) = text.split_at(text.floor_char_boundary(MAX_PIECE_BYTES));
        steps.push(progress(TurnEvent::Text {
            block,
            text: piece.to_owned(),
        }));
        text = rest;
    }
}

fn progress(event: TurnEvent) -> Step {
    Step::Event(AgentEvent::Progress(event))
}

fn remove(blocks: Vec<u32>, steps: &mut Vec<Step>) {
    let removed = blocks
        .into_iter()
        .map(|block| progress(TurnEvent::TextRemoved { block }));
    steps.extend(removed);
}

fn rfc3339(seconds: i64) -> Option<String> {
    let time = OffsetDateTime::from_unix_timestamp(seconds).ok()?;
    time.format(&Rfc3339).ok()
}

#[cfg(test)]
mod tests;
