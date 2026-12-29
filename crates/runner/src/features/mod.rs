//! One folder per feature. `docs/protocol.md` says how to add a request kind.

pub mod sources;

use std::sync::Arc;

use data2dash_protocol::Handlers;

use crate::{
    connectors::{ConnectorRegistry, source_secrets::SourceSecrets},
    identity::Identity,
    projects::ProjectRegistry,
};

#[derive(Clone)]
pub struct FeatureContext {
    pub identity: Arc<Identity>,
    pub source_secrets: Arc<SourceSecrets>,
    pub projects: Arc<ProjectRegistry>,
    pub connectors: Arc<ConnectorRegistry>,
}

/// The handlers of all features. One line per feature: `.merge(<name>::handlers(..))`.
pub fn handlers(context: FeatureContext) -> Handlers {
    Handlers::new().merge(sources::handlers(&context))
}
