//! What a provider answers, read up to a size that no real answer comes near. The time limit of
//! the client covers the whole answer, so a slow one ends too.

use axum::http::StatusCode;
use oauth2::HttpResponse;

const MAX_BYTES: usize = 64 * 1024;

/// Why there is no answer to use. The messages go to the log, so none holds a part of it.
#[derive(Debug, thiserror::Error)]
pub enum AnswerError {
    #[error("no complete answer")]
    Unreachable(#[from] reqwest::Error),
    #[error("the answer is too large")]
    TooLarge,
    #[error("the answer has status {0}")]
    Status(StatusCode),
    #[error("the answer is not readable")]
    Unreadable,
}

/// Sends a request and reads the answer piece by piece, whatever length it announces.
pub async fn send(
    http: reqwest::Client,
    request: reqwest::Request,
) -> Result<HttpResponse, AnswerError> {
    let mut answer = http.execute(request).await?;
    let mut response = HttpResponse::new(Vec::new());
    *response.status_mut() = answer.status();
    *response.headers_mut() = answer.headers().clone();
    while let Some(piece) = answer.chunk().await? {
        if response.body().len() + piece.len() > MAX_BYTES {
            return Err(AnswerError::TooLarge);
        }
        response.body_mut().extend_from_slice(&piece);
    }
    Ok(response)
}
