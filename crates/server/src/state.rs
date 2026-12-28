use std::sync::Arc;

use sqlx::PgPool;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    config::Config,
    features::{
        live::Hub,
        runners::{RefuseAll, Runners},
    },
    http::connection_limit::ConnectionLimits,
};

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: Arc<Config>,
    /// Cancelled when the server has to stop.
    pub shutdown: CancellationToken,
    /// Work that outlives its request, such as websockets. A stop waits for it.
    pub connections: TaskTracker,
    /// How many `/ws/app` websockets may be open.
    pub app_sockets: ConnectionLimits,
    /// How many `/ws/runner` websockets may be open.
    pub runner_sockets: ConnectionLimits,
    /// Sends events to open browsers.
    pub live: Hub,
    /// The connected runners.
    pub runners: Runners,
}

impl AppState {
    pub fn new(db: PgPool, config: Config) -> Self {
        let app_sockets =
            ConnectionLimits::new(config.app_sockets_max, config.app_sockets_max_per_address);
        let runner_sockets = ConnectionLimits::new(
            config.runner_sockets_max,
            config.runner_sockets_max_per_address,
        );
        Self {
            db,
            app_sockets,
            runner_sockets,
            live: Hub::default(),
            // Pairing (#15) puts the real check here.
            runners: Runners::new(RefuseAll),
            config: Arc::new(config),
            shutdown: CancellationToken::new(),
            connections: TaskTracker::new(),
        }
    }
}
