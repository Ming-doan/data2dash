//! Stored secrets of sources, each bound to the one use that it was entered for.
//!
//! The server chooses the project, the kind and the settings of every request, and it is not
//! trusted with the choice of where a password goes. So the runner compares them with what the
//! browser sealed together with the secret. `docs/connectors.md` describes the rules.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use data2dash_protocol::sources::ConnectorDescriptor;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::SecretMap;
use crate::secrets::{SecretBytes, SecretError, SecretStore};

const SCOPE: &str = "source";
/// IDs of deleted sources, without any content.
const DELETED_SCOPE: &str = "deleted_source";

/// What a secret may be used for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SecretBinding {
    project_id: Uuid,
    kind: String,
    destination: Map<String, Value>,
}

impl SecretBinding {
    /// Takes the fields that this runner's own connector declares. A field that is not in the
    /// config stays out, so it is not equal to any value.
    #[must_use]
    pub fn new(project_id: Uuid, descriptor: &ConnectorDescriptor, config: &Value) -> Self {
        let destination = descriptor
            .fields
            .iter()
            .filter(|field| field.destination)
            .filter_map(|field| Some((field.key.clone(), config.get(&field.key)?.clone())))
            .collect();
        Self {
            project_id,
            kind: descriptor.kind.clone(),
            destination,
        }
    }

    pub(crate) fn project_id(&self) -> Uuid {
        self.project_id
    }

    pub(crate) fn kind(&self) -> &str {
        &self.kind
    }
}

/// The content of a sealed envelope.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SealedContent {
    secrets: SecretMap,
    destination: Map<String, Value>,
}

/// Reads an opened envelope. The project and the kind are part of the encryption already.
pub fn read_sealed(
    bytes: &SecretBytes,
    binding: &SecretBinding,
) -> Result<SecretMap, SourceSecretError> {
    let content: SealedContent =
        serde_json::from_slice(bytes.as_bytes()).map_err(|_| SourceSecretError::Invalid)?;
    if content.destination != binding.destination {
        return Err(SourceSecretError::OtherUse);
    }
    Ok(content.secrets)
}

#[derive(Debug, thiserror::Error)]
pub enum SourceSecretError {
    #[error("the secret was entered for other settings")]
    OtherUse,
    #[error("the source was deleted")]
    Deleted,
    #[error("the secret has an unknown form")]
    Invalid,
    #[error(transparent)]
    Store(#[from] SecretError),
}

#[derive(Serialize)]
struct NewRecord<'a> {
    binding: &'a SecretBinding,
    secrets: &'a BTreeMap<String, Zeroizing<String>>,
}

#[derive(Deserialize)]
struct Record {
    binding: SecretBinding,
    secrets: SecretMap,
}

/// The only way to the secrets of sources.
pub struct SourceSecrets {
    store: Arc<SecretStore>,
    changes: Mutex<()>,
}

impl SourceSecrets {
    #[must_use]
    pub fn new(store: Arc<SecretStore>) -> Self {
        Self {
            store,
            changes: Mutex::new(()),
        }
    }

    /// Nothing for a source that has no secret, such as a file.
    pub fn load(
        &self,
        source_id: Uuid,
        binding: &SecretBinding,
    ) -> Result<SecretMap, SourceSecretError> {
        let Some(bytes) = self.store.get(SCOPE, &source_id.to_string())? else {
            return Ok(SecretMap::empty());
        };
        let record: Record =
            serde_json::from_slice(bytes.as_bytes()).map_err(|_| SourceSecretError::Invalid)?;
        if record.binding != *binding {
            return Err(SourceSecretError::OtherUse);
        }
        Ok(record.secrets)
    }

    pub fn put(
        &self,
        source_id: Uuid,
        binding: &SecretBinding,
        secrets: &SecretMap,
    ) -> Result<(), SourceSecretError> {
        let record = NewRecord {
            binding,
            secrets: &secrets.entries,
        };
        let bytes = serde_json::to_vec(&record).map_err(|_| SourceSecretError::Invalid)?;
        let bytes = SecretBytes::new(bytes);
        let id = source_id.to_string();

        let _changing = self.changing();
        if self.store.get(DELETED_SCOPE, &id)?.is_some() {
            return Err(SourceSecretError::Deleted);
        }
        Ok(self.store.put(SCOPE, &id, bytes.as_bytes())?)
    }

    /// Also remembers the ID, because a late request to store the secret can still be on its way.
    pub fn delete(&self, source_id: Uuid) -> Result<bool, SourceSecretError> {
        let id = source_id.to_string();
        let _changing = self.changing();
        self.store.put(DELETED_SCOPE, &id, &[])?;
        Ok(self.store.delete(SCOPE, &id)?)
    }

    fn changing(&self) -> MutexGuard<'_, ()> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
