use std::sync::Arc;

use sqlx::PgPool;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{config::Config, http::connection_limit::ConnectionLimits};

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
}

impl AppState {
    pub fn new(db: PgPool, config: Config) -> Self {
        let app_sockets =
            ConnectionLimits::new(config.app_sockets_max, config.app_sockets_max_per_address);
        Self {
            db,
            app_sockets,
            config: Arc::new(config),
            shutdown: CancellationToken::new(),
            connections: TaskTracker::new(),
        }
    }
}
