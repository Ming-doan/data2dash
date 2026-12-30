use std::sync::Arc;

use sqlx::PgPool;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

use crate::{
    config::Config,
    features::{
        accounts::Accounts,
        chats::ChatTurns,
        live::Hub,
        members::MemberLimits,
        queries::QueryRuns,
        runners::{PairedRunners, Runners},
        sources::{OAuthRefreshLimits, SourceOAuthGateway, Sources},
    },
    http::connection_limit::{ConnectionLimits, Limit},
    mail::Mailer,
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
    pub app_sockets_per_account: Limit<Uuid>,
    /// How many `/ws/runner` websockets may be open.
    pub runner_sockets: ConnectionLimits,
    /// Sends events to open browsers.
    pub live: Hub,
    /// The connected runners.
    pub runners: Runners,
    pub sources: Sources,
    pub source_oauth: SourceOAuthGateway,
    pub oauth_refresh_limits: OAuthRefreshLimits,
    pub query_runs: QueryRuns,
    pub chat_turns: ChatTurns,
    pub accounts: Accounts,
    pub member_limits: MemberLimits,
    pub mailer: Mailer,
}

impl AppState {
    pub fn new(db: PgPool, config: Config) -> Self {
        let app_sockets =
            ConnectionLimits::new(config.app_sockets_max, config.app_sockets_max_per_address);
        let runner_sockets = ConnectionLimits::new(
            config.runner_sockets_max,
            config.runner_sockets_max_per_address,
        );
        let paired = PairedRunners::new(db.clone(), config.public_origin.clone());
        Self {
            db,
            app_sockets,
            runner_sockets,
            live: Hub::default(),
            runners: Runners::new(paired),
            sources: Sources::default(),
            source_oauth: SourceOAuthGateway::new(),
            oauth_refresh_limits: OAuthRefreshLimits::new(),
            query_runs: QueryRuns::default(),
            chat_turns: ChatTurns::default(),
            app_sockets_per_account: Limit::new(config.app_sockets_max_per_account),
            accounts: Accounts::new(config.password_hashes_max),
            member_limits: MemberLimits::new(),
            mailer: Mailer::new(&config.mail),
            config: Arc::new(config),
            shutdown: CancellationToken::new(),
            connections: TaskTracker::new(),
        }
    }

    /// Sends source OAuth requests to a fake provider at `base` instead of Google.
    #[cfg(feature = "fake-providers")]
    pub fn use_source_oauth_at(&mut self, base: &str) {
        self.source_oauth.use_base(base);
    }
}
