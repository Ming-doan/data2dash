use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::queries::SavedQueryRow;

fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Clone, Serialize, ToSchema)]
pub struct SavedQuery {
    pub id: Uuid,
    pub project_id: Uuid,
    #[schema(required)]
    pub source_id: Option<Uuid>,
    pub name: String,
    pub sql: String,
    #[schema(required)]
    pub description: Option<String>,
    #[schema(required)]
    pub last_run_id: Option<Uuid>,
    pub last_run_ok: bool,
    #[schema(required)]
    pub created_by: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl fmt::Debug for SavedQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedQuery")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("source_id", &self.source_id)
            .field("name", &self.name)
            .field("sql", &"[REDACTED]")
            .field("last_run_id", &self.last_run_id)
            .field("last_run_ok", &self.last_run_ok)
            .finish()
    }
}

impl From<SavedQueryRow> for SavedQuery {
    fn from(row: SavedQueryRow) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            source_id: row.source_id,
            name: row.name,
            sql: row.sql,
            description: row.description,
            last_run_id: row.last_run_id,
            last_run_ok: row.last_run_ok,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct CreateSavedQuery {
    pub source_id: Option<Uuid>,
    pub name: String,
    pub sql: String,
    pub description: Option<String>,
}

impl fmt::Debug for CreateSavedQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateSavedQuery")
            .field("source_id", &self.source_id)
            .field("name", &self.name)
            .field("sql", &"[REDACTED]")
            .finish()
    }
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateSavedQuery {
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>)]
    pub source_id: Option<Option<Uuid>>,
    pub name: Option<String>,
    pub sql: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<String>)]
    pub description: Option<Option<String>>,
}

impl fmt::Debug for UpdateSavedQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateSavedQuery")
            .field("source_id", &self.source_id)
            .field("name", &self.name)
            .field("has_sql", &self.sql.is_some())
            .finish()
    }
}

#[derive(Default, Deserialize)]
pub struct ListSavedQueriesQuery {
    pub source_id: Option<Uuid>,
}
