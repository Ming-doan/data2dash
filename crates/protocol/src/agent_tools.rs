//! Messages and schemas for runner MCP agent tools and runner-to-server catalog/query RPCs.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    queries::{CutReason, EndState, ParameterInfo, RunError},
    request::{Never, Request},
    sources::CanonicalType,
};

/// Strict chart visualization kinds supported by `show_table` and `show_chart`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    Table,
    Number,
    Line,
    Bar,
    Area,
    Pie,
    Scatter,
    Heatmap,
}

/// Optional display formatting for numeric values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum NumberFormat {
    Plain,
    Currency,
    Percent,
}

/// Schema-validated visualization specification emitted to the server/UI (never raw ECharts JSON).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ChartSpec {
    pub kind: ChartKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<String>,
    #[serde(default)]
    pub y: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stacked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<NumberFormat>,
}

/// Kind of visual artifact emitted by `show_table` / `show_chart`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Table,
    Chart,
}

/// Runner-to-server word search across catalog table/column names and descriptions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSearchColumns {
    pub project_id: Uuid,
    #[serde(default)]
    pub user_id: Option<Uuid>,
    pub query: String,
    #[serde(default)]
    pub source_id: Option<Uuid>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl Request for AgentSearchColumns {
    const KIND: &'static str = "agent.search_columns";
    type Event = Never;
    type Answer = AgentSearchColumnsAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSearchColumnsAnswer {
    pub matches: Vec<AgentColumnMatch>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentColumnMatch {
    pub source_id: Uuid,
    pub source_name: String,
    pub database_name: String,
    pub schema_name: String,
    pub table_id: Uuid,
    pub table_name: String,
    pub table_kind: String,
    #[serde(default)]
    pub row_estimate: Option<i64>,
    #[serde(default)]
    pub table_description: Option<String>,
    pub column_name: String,
    pub data_type: String,
    pub canonical_type: CanonicalType,
    pub nullable: bool,
    pub is_primary_key: bool,
    #[serde(default)]
    pub column_description: Option<String>,
}

/// Runner-to-server request to inspect columns and foreign keys of named tables.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDescribeTables {
    pub project_id: Uuid,
    #[serde(default)]
    pub user_id: Option<Uuid>,
    #[serde(default)]
    pub source_id: Option<Uuid>,
    pub tables: Vec<String>,
}

impl Request for AgentDescribeTables {
    const KIND: &'static str = "agent.describe_tables";
    type Event = Never;
    type Answer = AgentDescribeTablesAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDescribeTablesAnswer {
    pub tables: Vec<AgentDescribedTable>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDescribedTable {
    pub source_id: Uuid,
    pub source_name: String,
    pub source_kind: String,
    pub database_name: String,
    pub schema_name: String,
    pub table_name: String,
    pub table_kind: String,
    #[serde(default)]
    pub row_estimate: Option<i64>,
    #[serde(default)]
    pub description: Option<String>,
    pub columns: Vec<AgentDescribedColumn>,
    #[serde(default)]
    pub foreign_keys: Vec<AgentForeignKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDescribedColumn {
    pub name: String,
    pub data_type: String,
    pub canonical_type: CanonicalType,
    pub nullable: bool,
    pub is_primary_key: bool,
    pub is_indexed: bool,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentForeignKey {
    pub constraint_name: String,
    pub from_columns: Vec<String>,
    pub to_database: String,
    pub to_schema: String,
    pub to_table: String,
    pub to_columns: Vec<String>,
}

/// Runner-to-server request to load a project source's connector kind and non-secret config.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentGetSource {
    pub project_id: Uuid,
    pub source_id: Uuid,
    #[serde(default)]
    pub user_id: Option<Uuid>,
}

impl Request for AgentGetSource {
    const KIND: &'static str = "agent.get_source";
    type Event = Never;
    type Answer = AgentSourceInfo;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSourceInfo {
    pub source_id: Uuid,
    pub name: String,
    pub kind: String,
    pub config: Value,
}

impl fmt::Debug for AgentSourceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentSourceInfo")
            .field("source_id", &self.source_id)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("config", &"[REDACTED]")
            .finish()
    }
}

/// Runner-to-server request to record a query executed by an agent tool in `query_runs`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecordQueryRun {
    pub run_id: Uuid,
    pub project_id: Uuid,
    pub source_id: Uuid,
    #[serde(default)]
    pub started_by: Option<Uuid>,
    pub sql: String,
    #[serde(default)]
    pub parameters: Vec<ParameterInfo>,
    pub state: EndState,
    pub row_count: u64,
    pub byte_count: u64,
    #[serde(default)]
    pub cut: Option<CutReason>,
    #[serde(default)]
    pub error: Option<RunError>,
    pub timeout_secs: u32,
    pub elapsed_ms: u64,
}

impl fmt::Debug for AgentRecordQueryRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentRecordQueryRun")
            .field("run_id", &self.run_id)
            .field("project_id", &self.project_id)
            .field("source_id", &self.source_id)
            .field("state", &self.state)
            .field("row_count", &self.row_count)
            .field("sql", &"[REDACTED]")
            .finish()
    }
}

impl Request for AgentRecordQueryRun {
    const KIND: &'static str = "agent.record_query_run";
    type Event = Never;
    type Answer = AgentRecordQueryRunAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.run_id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecordQueryRunAnswer {
    pub recorded: bool,
}

/// Runner-to-server request to create or update a named saved SQL query.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSaveQuery {
    pub idempotency_key: Uuid,
    pub project_id: Uuid,
    pub source_id: Uuid,
    #[serde(default)]
    pub user_id: Option<Uuid>,
    pub name: String,
    pub sql: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub last_run_id: Option<Uuid>,
    #[serde(default)]
    pub last_run_ok: bool,
}

impl fmt::Debug for AgentSaveQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentSaveQuery")
            .field("idempotency_key", &self.idempotency_key)
            .field("project_id", &self.project_id)
            .field("source_id", &self.source_id)
            .field("name", &self.name)
            .field("sql", &"[REDACTED]")
            .finish()
    }
}

impl Request for AgentSaveQuery {
    const KIND: &'static str = "agent.save_query";
    type Event = Never;
    type Answer = AgentSaveQueryAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.idempotency_key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSaveQueryAnswer {
    pub saved_query_id: Uuid,
    pub name: String,
    pub last_run_ok: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn chart_spec_rejects_unknown_kind() {
        let bad = json!({
            "kind": "custom_html",
            "columns": ["a"]
        });
        assert!(serde_json::from_value::<ChartSpec>(bad).is_err());
    }

    #[test]
    fn chart_spec_roundtrips_valid_kinds() {
        let spec = ChartSpec {
            kind: ChartKind::Bar,
            title: Some("Revenue by month".to_owned()),
            columns: vec!["month".to_owned(), "revenue".to_owned()],
            x: Some("month".to_owned()),
            y: vec!["revenue".to_owned()],
            series: None,
            value: None,
            x_label: Some("Month".to_owned()),
            y_label: Some("USD".to_owned()),
            stacked: Some(false),
            format: Some(NumberFormat::Currency),
        };
        let encoded = serde_json::to_value(&spec).unwrap();
        let decoded: ChartSpec = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, spec);
    }
}
