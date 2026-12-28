use std::{io, net::SocketAddr, time::Duration};

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, StatusCode, header::CACHE_CONTROL},
    middleware::{from_fn, from_fn_with_state},
    response::Response,
    routing::any,
};
use tokio::net::TcpListener;
use tower::ServiceBuilder;

use crate::{
    error::ApiError,
    features::{self, accounts, health},
    http::{client_ip, json_errors, origin, rate_limit, request_log, security_headers, web},
    state::AppState,
};

/// Larger requests need their own `DefaultBodyLimit` on their route.
const BODY_LIMIT: usize = 1024 * 1024;
/// Each visitor address may send this many API requests at once, then ten a second.
const API_BURST: u32 = 100;
const API_REPLENISH: Duration = Duration::from_millis(100);
/// How long a stop waits for open requests. Docker kills a container after ten seconds.
const DRAIN_LIMIT: Duration = Duration::from_secs(8);

pub fn router(state: AppState) -> Router {
    let (api, _) = features::routes().split_for_parts();
    assemble(state, api)
}

/// Puts the limits, headers and logs of the server around the API routes.
pub fn assemble(state: AppState, api: Router<AppState>) -> Router {
    // Every unknown address here answers as the API does, never with the web app.
    let unknown = [
        "/api",
        "/api/",
        "/api/{*path}",
        "/ws",
        "/ws/",
        "/ws/{*path}",
    ];
    let api = unknown
        .into_iter()
        .fold(api, |api, path| api.route(path, any(not_found)))
        .layer(
            ServiceBuilder::new()
                .layer(axum::middleware::map_response(no_store))
                .layer(rate_limit::per_client(API_REPLENISH, API_BURST))
                .layer(from_fn_with_state(state.clone(), origin::require))
                .layer(from_fn(accounts::renew_cookie)),
        );

    let mut app = Router::new().merge(api).merge(health::routes());
    if let Some(dir) = &state.config.web_dir {
        app = app.merge(web::router(dir));
    }

    app.layer(
        ServiceBuilder::new()
            .layer(from_fn_with_state(state.clone(), client_ip::set))
            .layer(from_fn(request_log::log))
            .layer(from_fn_with_state(state.clone(), security_headers::set))
            .layer(from_fn(json_errors::rewrite))
            .layer(DefaultBodyLimit::max(BODY_LIMIT)),
    )
    .with_state(state)
}

/// Serves until `state.shutdown` is cancelled, then closes websockets and finishes requests.
pub async fn serve(listener: TcpListener, state: AppState) -> io::Result<()> {
    let shutdown = state.shutdown.clone();
    let connections = state.connections.clone();
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    let server =
        axum::serve(listener, app).with_graceful_shutdown(shutdown.clone().cancelled_owned());

    let drained = async {
        server.await?;
        connections.close();
        connections.wait().await;
        Ok(())
    };
    let deadline = async {
        shutdown.cancelled().await;
        tokio::time::sleep(DRAIN_LIMIT).await;
    };
    tokio::select! {
        result = drained => result,
        () = deadline => {
            tracing::warn!("stopped with requests still open");
            Ok(())
        }
    }
}

async fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
