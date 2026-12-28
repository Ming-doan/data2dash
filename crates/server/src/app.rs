use axum::{Json, Router, routing::get};
use serde_json::{Value, json};

pub fn router() -> Router {
    Router::new().route("/api/v1", get(about))
}

async fn about() -> Json<Value> {
    Json(json!({ "name": "data2dash", "version": env!("CARGO_PKG_VERSION") }))
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn api_root_names_the_server() {
        let request = Request::get("/api/v1").body(Body::empty()).unwrap();

        let response = router().oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        let about: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(about["name"], "data2dash");
    }
}
