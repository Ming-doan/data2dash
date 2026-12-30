use axum::{
    extract::{Request, State},
    http::{HeaderName, HeaderValue, header},
    middleware::Next,
    response::Response,
};
use uuid::Uuid;

use crate::state::AppState;

/// Scripts come only from our own files. Styles may be inline, because editor and chart
/// libraries add them while they run.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; object-src 'none'; \
    base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

/// Google Picker dynamically loads Google's Picker script and renders inside a `docs.google.com`
/// iframe. Applied only to the Google Sheets Picker route when Google Picker is configured.
const GOOGLE_PICKER_CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
    script-src 'self' https://apis.google.com https://www.gstatic.com; \
    style-src 'self' 'unsafe-inline' https://www.gstatic.com; \
    img-src 'self' data: blob: https://*.googleusercontent.com https://www.gstatic.com https://ssl.gstatic.com; \
    frame-src 'self' https://docs.google.com; \
    connect-src 'self' https://apis.google.com https://*.googleapis.com https://docs.google.com; \
    object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

const HEADERS: [(HeaderName, &str); 4] = [
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::X_FRAME_OPTIONS, "DENY"),
    (header::REFERRER_POLICY, "same-origin"),
    (
        HeaderName::from_static("permissions-policy"),
        "camera=(), geolocation=(), microphone=()",
    ),
];

fn is_google_picker_route(path: &str, query: Option<&str>) -> bool {
    let mut parts = path.split('/').filter(|segment| !segment.is_empty());
    let (Some("projects"), Some(project_id), Some("sources"), Some("new"), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    if Uuid::parse_str(project_id).is_err() {
        return false;
    }
    query.is_some_and(|q| {
        q.split('&').any(|pair| {
            let (key, val) = pair.split_once('=').unwrap_or((pair, ""));
            key == "kind" && val == "google_sheets"
        })
    })
}

pub async fn set(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let use_picker_csp = state.config.google_sheets_ready()
        && is_google_picker_route(request.uri().path(), request.uri().query());
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    let csp = if use_picker_csp {
        GOOGLE_PICKER_CONTENT_SECURITY_POLICY
    } else {
        CONTENT_SECURITY_POLICY
    };
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(csp),
    );
    for (name, value) in HEADERS {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if state.config.is_https() {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::is_google_picker_route;

    #[test]
    fn picker_csp_applies_only_to_google_sheets_add_or_reconnect_route() {
        let id = "01900000-0000-7000-8000-000000000001";
        assert!(is_google_picker_route(
            &format!("/projects/{id}/sources/new"),
            Some("kind=google_sheets")
        ));
        assert!(is_google_picker_route(
            &format!("/projects/{id}/sources/new"),
            Some("kind=google_sheets&source=abc")
        ));
        assert!(!is_google_picker_route(
            &format!("/projects/{id}/sources/new"),
            Some("kind=postgres")
        ));
        assert!(!is_google_picker_route(
            &format!("/projects/{id}/sources/new"),
            None
        ));
        assert!(!is_google_picker_route(
            &format!("/projects/{id}/sources"),
            Some("kind=google_sheets")
        ));
        assert!(!is_google_picker_route(
            "/api/v1/projects/01900000-0000-7000-8000-000000000001/sources",
            Some("kind=google_sheets")
        ));
    }
}
