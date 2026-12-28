//! One folder per feature. `docs/protocol.md` says how to add a request kind.

pub mod sources;

use std::sync::Arc;

use data2dash_protocol::Handlers;

use crate::{
    connectors::ConnectorRegistry, identity::Identity, projects::ProjectRegistry,
    secrets::SecretStore,
};

#[derive(Clone)]
pub struct FeatureContext {
    pub identity: Arc<Identity>,
    pub secrets: Arc<SecretStore>,
    pub projects: Arc<ProjectRegistry>,
    pub connectors: Arc<ConnectorRegistry>,
}

/// The handlers of all features. One line per feature: `.merge(<name>::handlers(..))`.
pub fn handlers(context: FeatureContext) -> Handlers {
    Handlers::new().merge(sources::handlers(&context))
}
