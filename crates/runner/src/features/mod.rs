//! One folder per feature. `docs/protocol.md` says how to add a request kind.

pub mod agents;
pub mod files;
pub mod preview;
pub mod sources;

use std::sync::Arc;

use data2dash_protocol::Handlers;

use crate::{
    agents::Agents,
    connectors::{ConnectorRegistry, source_secrets::SourceSecrets},
    files::Files,
    identity::Identity,
    projects::ProjectRegistry,
};

#[derive(Clone)]
pub struct FeatureContext {
    pub identity: Arc<Identity>,
    pub source_secrets: Arc<SourceSecrets>,
    pub projects: Arc<ProjectRegistry>,
    pub connectors: Arc<ConnectorRegistry>,
    pub files: Arc<Files>,
    pub agents: Arc<Agents>,
}

/// The handlers of all features. One line per feature: `.merge(<name>::handlers(..))`.
pub fn handlers(context: FeatureContext) -> Handlers {
    Handlers::new()
        .merge(sources::handlers(&context))
        .merge(files::handlers(&context))
        .merge(preview::handlers(&context))
        .merge(agents::handlers(&context))
}
