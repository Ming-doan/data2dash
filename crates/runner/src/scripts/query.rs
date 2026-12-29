//! Saved-query execution seam for `ctx.query(name, params)`.

use data2dash_protocol::scripts::ScriptColumn;
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryCall {
    pub project_id: Uuid,
    pub name: String,
    pub params: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueryResult {
    pub columns: Vec<ScriptColumn>,
    pub rows: Vec<serde_json::Map<String, Value>>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ScriptQueryError {
    pub message: String,
}

/// Executes saved SQL queries on behalf of a running script (`ctx.query`).
pub trait SavedQueryExecutor: Send + Sync {
    fn execute(
        &self,
        call: QueryCall,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<QueryResult, ScriptQueryError>>;
}

/// Default executor on runners without saved-query execution wired yet.
#[derive(Debug, Default)]
pub struct UnavailableQueryExecutor;

impl SavedQueryExecutor for UnavailableQueryExecutor {
    fn execute(
        &self,
        _call: QueryCall,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<QueryResult, ScriptQueryError>> {
        Box::pin(async {
            Err(ScriptQueryError {
                message: "saved queries are not available on this runner".to_owned(),
            })
        })
    }
}
