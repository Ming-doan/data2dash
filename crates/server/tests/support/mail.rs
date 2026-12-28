//! Reads what the server sent, from the HTTP API of Mailpit.

use std::time::Duration;

use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, sleep},
};

const PATIENCE: Duration = Duration::from_secs(15);

pub struct Email {
    pub subject: String,
    pub text: String,
    pub html: String,
}

impl Email {
    /// The token of the link to `page` of the web app.
    pub fn token(&self, page: &str) -> String {
        let start = format!("{}/{page}#token=", super::PUBLIC_URL);
        let found = self.text.split_once(&start);
        let (_, rest) = found.unwrap_or_else(|| panic!("no link to {page} in: {}", self.text));
        rest.split_whitespace().next().unwrap().to_owned()
    }
}

async fn api(path: &str) -> Value {
    let port = std::env::var("D2D_MAIL_UI_PORT").unwrap_or_else(|_| "8025".into());
    let mut stream = TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .expect("Mailpit runs: `just test` starts it");
    // HTTP/1.0, so that the body comes in one piece.
    let request = format!("GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let (_, body) = answer.split_once("\r\n\r\n").expect("an HTTP answer");
    serde_json::from_str(body).unwrap_or_else(|_| panic!("Mailpit answered: {answer}"))
}

/// The emails to `address`, the newest first. Tests use addresses of their own.
pub async fn inbox(address: &str) -> Vec<Email> {
    let found = api(&format!("/api/v1/search?query=to:{address}")).await;
    let mut emails = Vec::new();
    for message in found["messages"].as_array().expect("a list of messages") {
        let id = message["ID"].as_str().unwrap();
        let message = api(&format!("/api/v1/message/{id}")).await;
        let part = |name: &str| message[name].as_str().unwrap().to_owned();
        emails.push(Email {
            subject: part("Subject"),
            text: part("Text"),
            html: part("HTML"),
        });
    }
    emails
}

/// Waits for an email that a running server sends after its answer.
pub async fn wait_for(address: &str) -> Email {
    let start = Instant::now();
    loop {
        if let Some(email) = inbox(address).await.into_iter().next() {
            return email;
        }
        assert!(start.elapsed() < PATIENCE, "no email arrived");
        sleep(Duration::from_millis(50)).await;
    }
}
