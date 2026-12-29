//! A small server that plays the Messages API with fixed answers, so that the real program can
//! run without an account and without a model.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::sleep,
};

#[derive(Clone)]
pub enum Answer {
    Text,
    /// Text, but only after this long.
    Late(Duration),
    /// Calls these tools at once, and answers with text when their results are back.
    Tools(Vec<(&'static str, Value)>),
    /// The first stream breaks off in its second block.
    Cut,
    /// The first stream breaks off before its first block.
    BrokenStart,
    /// The first stream reports an error inside its first block.
    ErrorInBlock,
    /// A request for a stream gets a 404.
    NoStream,
    Error(u16),
}

pub struct Api {
    pub address: String,
    received: Arc<Mutex<Vec<String>>>,
}

impl Api {
    pub async fn start(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let received = Arc::new(Mutex::new(Vec::new()));
        let kept = received.clone();
        tokio::spawn(async move {
            let count = Arc::new(AtomicU32::new(0));
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(serve(stream, answer.clone(), count.clone(), kept.clone()));
            }
        });
        Self { address, received }
    }

    /// The request line and the body of everything that arrived.
    pub fn received(&self) -> Vec<String> {
        self.received.lock().unwrap().clone()
    }
}

async fn serve(
    mut stream: TcpStream,
    answer: Answer,
    count: Arc<AtomicU32>,
    received: Arc<Mutex<Vec<String>>>,
) {
    let Some((line, body)) = read_request(&mut stream).await else {
        return;
    };
    received.lock().unwrap().push(format!("{line}\n{body}"));
    if let Answer::Late(wait) = answer {
        sleep(wait).await;
    }
    let response = if !line.starts_with("POST /v1/messages") || line.contains("count_tokens") {
        json_response(200, &json!({ "input_tokens": 1 }))
    } else if let Answer::Error(code) = answer {
        let kind = match code {
            401 => "authentication_error",
            404 => "not_found_error",
            429 => "rate_limit_error",
            _ => "api_error",
        };
        let error =
            json!({ "type": "error", "error": { "type": kind, "message": "fixed answer" } });
        json_response(code, &error)
    } else {
        let request: Value = serde_json::from_str(&body).unwrap();
        if request["stream"] != true {
            json_response(200, &whole_message(&request))
        } else if matches!(answer, Answer::NoStream) {
            let error = json!({ "type": "error", "error": {
                "type": "not_found_error", "message": "fixed answer",
            }});
            json_response(404, &error)
        } else {
            let number = count.fetch_add(1, Ordering::Relaxed) + 1;
            events(&answer, number, &request)
        }
    };
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..end]).into_owned();
            let length = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if bytes.len() >= end + 4 + length {
                let body = String::from_utf8_lossy(&bytes[end + 4..end + 4 + length]).into_owned();
                return Some((head.lines().next()?.to_owned(), body));
            }
        }
        let read = stream.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
}

fn json_response(code: u16, body: &Value) -> String {
    let body = body.to_string();
    format!(
        "HTTP/1.1 {code} Fixed\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         x-should-retry: false\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// The answer to a request without a stream.
fn whole_message(request: &Value) -> Value {
    json!({
        "id": "msg_whole", "type": "message", "role": "assistant", "model": request["model"],
        "content": [{ "type": "text", "text": "Hello there." }],
        "stop_reason": "end_turn", "stop_sequence": null,
        "usage": { "input_tokens": 10, "output_tokens": 5 },
    })
}

/// One stream of server-sent events. It ends with the connection, so a broken one is only shorter.
fn events(answer: &Answer, count: u32, request: &Value) -> String {
    let mut out = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
        .to_owned();
    let mut event = |name: &str, mut data: Value| {
        data["type"] = json!(name);
        out += &format!("event: {name}\ndata: {data}\n\n");
    };
    let usage = json!({ "input_tokens": 10, "output_tokens": 1 });
    event(
        "message_start",
        json!({ "message": {
            "id": format!("msg_{count:04}"), "type": "message", "role": "assistant",
            "model": request["model"], "content": [], "stop_reason": null,
            "stop_sequence": null, "usage": usage,
        }}),
    );
    if matches!(answer, Answer::BrokenStart) {
        return out;
    }
    let answered = request["messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .rev()
                .find(|message| message["role"] == "user")
        })
        .and_then(|message| message["content"].as_array())
        .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_result"));
    let text = |index: u32, pieces: &[&str], event: &mut dyn FnMut(&str, Value)| {
        event(
            "content_block_start",
            json!({ "index": index, "content_block": { "type": "text", "text": "" } }),
        );
        for piece in pieces {
            event(
                "content_block_delta",
                json!({ "index": index, "delta": { "type": "text_delta", "text": piece } }),
            );
        }
    };
    let stop = |index: u32, event: &mut dyn FnMut(&str, Value)| {
        event("content_block_stop", json!({ "index": index }));
    };
    let reason = match answer {
        Answer::Tools(calls) if !answered => {
            for (index, (name, input)) in (0u32..).zip(calls) {
                event(
                    "content_block_start",
                    json!({ "index": index, "content_block": {
                        "type": "tool_use", "id": format!("toolu_{index:04}"),
                        "name": name, "input": {},
                    }}),
                );
                event(
                    "content_block_delta",
                    json!({ "index": index, "delta": {
                        "type": "input_json_delta", "partial_json": input.to_string(),
                    }}),
                );
                stop(index, &mut event);
            }
            "tool_use"
        }
        Answer::ErrorInBlock if count == 1 => {
            text(0, &["Hello "], &mut event);
            let error = json!({ "type": "overloaded_error", "message": "fixed answer" });
            event("error", json!({ "error": error }));
            return out;
        }
        Answer::Cut if count == 1 => {
            text(0, &["Hello "], &mut event);
            stop(0, &mut event);
            text(1, &["there, "], &mut event);
            return out;
        }
        _ => {
            text(0, &["Hello ", "there."], &mut event);
            stop(0, &mut event);
            "end_turn"
        }
    };
    event(
        "message_delta",
        json!({ "delta": { "stop_reason": reason, "stop_sequence": null },
                "usage": { "output_tokens": 5 } }),
    );
    event("message_stop", json!({}));
    out
}
