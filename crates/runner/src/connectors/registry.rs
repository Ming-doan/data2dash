use std::{collections::BTreeMap, sync::Arc};

use data2dash_protocol::sources::ConnectorDescriptor;

use super::Connector;

#[derive(Default)]
pub struct ConnectorRegistry {
    connectors: BTreeMap<String, Arc<dyn Connector>>,
}

impl ConnectorRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, connector: Arc<dyn Connector>) {
        let kind = connector.descriptor().kind;
        self.connectors.insert(kind, connector);
    }

    #[must_use]
    pub fn get(&self, kind: &str) -> Option<Arc<dyn Connector>> {
        self.connectors.get(kind).cloned()
    }

    #[must_use]
    pub fn descriptors(&self) -> Vec<ConnectorDescriptor> {
        self.connectors
            .values()
            .map(|connector| connector.descriptor())
            .collect()
    }
}
