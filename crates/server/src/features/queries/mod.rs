//! Query run log, live status updates, cancellation, and result page streaming.

#[allow(clippy::module_inception)]
mod queries;
mod routes;
mod rows;
mod runs;
mod types;

use std::time::Duration;

use axum::{extract::DefaultBodyLimit, http::Method, middleware::from_fn};
use data2dash_protocol::queries::MAX_QUERY_PLAN_BYTES;
use utoipa_axum::{router::OpenApiRouter, routes};

pub use self::{
    queries::{
        FinishQueryRun, NewQueryRun, fail_interrupted_runs, find_run, finish_run, insert_run,
        list_runs, mark_cancel_requested, mark_run_running, trim_project_runs,
    },
    runs::QueryRuns,
    types::{CutReasonDto, ParameterInfoDto, QueryRun, QueryRunError, QueryRunState, RunStarter},
};
pub(crate) use self::{rows::PageStream, types::QueryColumnDto};
use crate::{http::rate_limit::MethodClientLimiter, state::AppState};

/// 30 query starts per minute per visitor address.
const START_BURST: u32 = 30;
const START_REPLENISH: Duration = Duration::from_secs(2);
/// Allows 64 KiB SQL + 1 MiB params (including JSON escaping) so route validation returns
/// `400 invalid_parameter` instead of `413 payload_too_large` for payloads near the limit.
const START_QUERY_BODY_LIMIT: usize = MAX_QUERY_PLAN_BYTES + 256 * 1024;

pub fn routes() -> OpenApiRouter<AppState> {
    let start_limiter = MethodClientLimiter::new(Method::POST, START_REPLENISH, START_BURST);
    let list_and_start = OpenApiRouter::new()
        .routes(routes!(routes::list_query_runs, routes::start_query_run))
        .layer(DefaultBodyLimit::max(START_QUERY_BODY_LIMIT))
        .layer(from_fn(move |req, next| {
            let limiter = start_limiter.clone();
            async move { limiter.check(req, next).await }
        }));

    OpenApiRouter::new()
        .merge(list_and_start)
        .routes(routes!(routes::get_query_run))
        .routes(routes!(routes::cancel_query_run))
        .routes(routes!(rows::get_query_run_rows))
}
