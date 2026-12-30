use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use data2dash_protocol::sources::{
    CanonicalType, CatalogHierarchy, ConnectorCategory, ConnectorDescriptor, ConnectorErrorCode,
    DiscoverSummary, DiscoveredColumn, DiscoveredForeignKey, DiscoveredTable, FieldGroup,
    FieldKind, FieldSpec, SourceWarning, TableKind, TestSourceAnswer, WarningCode, WarningSeverity,
};
use futures_util::future::BoxFuture;
use serde_json::Value;

use super::{
    CellValue, Connector, ConnectorContext, ConnectorError, DEFAULT_QUERY_MAX_BYTES, DiscoverSink,
    Flow, JsonRowWriter, MAX_PREVIEW_OFFSET, OverLimit, PageCursor, PreviewPage, PreviewRequest,
    QueryColumn, QueryParam, QueryRequest, ResultColumn, ResultLimits, ResultSink, RowBudget,
    write_row,
};

/// In-memory connector used exclusively for tests and the shared conformance suite.
pub struct MemoryConnector {
    schema_version: AtomicU32,
}

impl Default for MemoryConnector {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryConnector {
    #[must_use]
    pub fn new() -> Self {
        Self {
            schema_version: AtomicU32::new(1),
        }
    }

    pub fn set_schema_version(&self, version: u32) {
        self.schema_version.store(version, Ordering::Relaxed);
    }

    fn effective_schema_version(&self, config: &Value) -> u32 {
        config
            .get("schema_version")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or_else(|| self.schema_version.load(Ordering::Relaxed))
    }

    fn check_credentials(&self, ctx: &ConnectorContext<'_>) -> Result<(), ConnectorError> {
        if let Some(expected) = ctx.config.get("expected_password").and_then(Value::as_str) {
            let Some(actual) = ctx.secrets.get("password") else {
                return Err(ConnectorError::missing_secret(
                    "missing required source password",
                ));
            };
            if actual != expected {
                return Err(ConnectorError::authentication_failed(
                    "authentication failed for memory source",
                ));
            }
        }
        Ok(())
    }

    fn build_tables(&self, config: &Value) -> Vec<DiscoveredTable> {
        if let Some(table_count) = config.get("table_count").and_then(Value::as_u64) {
            let schema_count = config
                .get("schema_count")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1);
            let columns_per_table = config
                .get("columns_per_table")
                .and_then(Value::as_u64)
                .unwrap_or(4)
                .max(1);

            let mut tables = Vec::with_capacity(table_count as usize);
            for i in 0..table_count {
                let schema_idx = i % schema_count;
                let columns = (0..columns_per_table)
                    .map(|col_idx| DiscoveredColumn {
                        name: if col_idx == 0 {
                            "id".to_owned()
                        } else {
                            format!("col_{col_idx}")
                        },
                        ordinal_position: (col_idx + 1) as i32,
                        data_type: if col_idx == 0 { "bigint" } else { "text" }.to_owned(),
                        canonical_type: if col_idx == 0 {
                            CanonicalType::Int64
                        } else {
                            CanonicalType::Text
                        },
                        nullable: col_idx != 0,
                        is_primary_key: col_idx == 0,
                        primary_key_position: (col_idx == 0).then_some(1),
                        is_indexed: col_idx == 0,
                        comment: None,
                    })
                    .collect();
                tables.push(DiscoveredTable {
                    database_name: "memory".to_owned(),
                    schema_name: format!("schema_{schema_idx}"),
                    name: format!("table_{i:04}"),
                    kind: TableKind::Table,
                    row_estimate: Some(25),
                    comment: None,
                    columns,
                    foreign_keys: Vec::new(),
                });
            }
            return tables;
        }

        let version = self.effective_schema_version(config);
        if version <= 1 {
            vec![
                DiscoveredTable {
                    database_name: "memory".to_owned(),
                    schema_name: "public".to_owned(),
                    name: "orders".to_owned(),
                    kind: TableKind::Table,
                    row_estimate: Some(25),
                    comment: Some("Orders table v1".to_owned()),
                    columns: vec![
                        DiscoveredColumn {
                            name: "id".to_owned(),
                            ordinal_position: 1,
                            data_type: "bigint".to_owned(),
                            canonical_type: CanonicalType::Int64,
                            nullable: false,
                            is_primary_key: true,
                            primary_key_position: Some(1),
                            is_indexed: true,
                            comment: Some("Order primary key".to_owned()),
                        },
                        DiscoveredColumn {
                            name: "customer_id".to_owned(),
                            ordinal_position: 2,
                            data_type: "bigint".to_owned(),
                            canonical_type: CanonicalType::Int64,
                            nullable: false,
                            is_primary_key: false,
                            primary_key_position: None,
                            is_indexed: true,
                            comment: Some("Customer ID v1".to_owned()),
                        },
                        DiscoveredColumn {
                            name: "amount".to_owned(),
                            ordinal_position: 3,
                            data_type: "integer".to_owned(),
                            canonical_type: CanonicalType::Int64,
                            nullable: false,
                            is_primary_key: false,
                            primary_key_position: None,
                            is_indexed: false,
                            comment: Some("Amount v1".to_owned()),
                        },
                        DiscoveredColumn {
                            name: "legacy_note".to_owned(),
                            ordinal_position: 4,
                            data_type: "text".to_owned(),
                            canonical_type: CanonicalType::Text,
                            nullable: true,
                            is_primary_key: false,
                            primary_key_position: None,
                            is_indexed: false,
                            comment: Some("Removed in v2".to_owned()),
                        },
                    ],
                    foreign_keys: vec![DiscoveredForeignKey {
                        constraint_name: "orders_customer_fk".to_owned(),
                        from_columns: vec!["customer_id".to_owned()],
                        to_database: "memory".to_owned(),
                        to_schema: "public".to_owned(),
                        to_table: "customers".to_owned(),
                        to_columns: vec!["id".to_owned()],
                    }],
                },
                DiscoveredTable {
                    database_name: "memory".to_owned(),
                    schema_name: "public".to_owned(),
                    name: "customers".to_owned(),
                    kind: TableKind::Table,
                    row_estimate: Some(10),
                    comment: None,
                    columns: vec![DiscoveredColumn {
                        name: "id".to_owned(),
                        ordinal_position: 1,
                        data_type: "bigint".to_owned(),
                        canonical_type: CanonicalType::Int64,
                        nullable: false,
                        is_primary_key: true,
                        primary_key_position: Some(1),
                        is_indexed: true,
                        comment: None,
                    }],
                    foreign_keys: Vec::new(),
                },
                DiscoveredTable {
                    database_name: "memory".to_owned(),
                    schema_name: "public".to_owned(),
                    name: "legacy_table".to_owned(),
                    kind: TableKind::Table,
                    row_estimate: Some(0),
                    comment: None,
                    columns: vec![DiscoveredColumn {
                        name: "id".to_owned(),
                        ordinal_position: 1,
                        data_type: "bigint".to_owned(),
                        canonical_type: CanonicalType::Int64,
                        nullable: false,
                        is_primary_key: true,
                        primary_key_position: Some(1),
                        is_indexed: true,
                        comment: None,
                    }],
                    foreign_keys: Vec::new(),
                },
            ]
        } else {
            vec![
                DiscoveredTable {
                    database_name: "memory".to_owned(),
                    schema_name: "public".to_owned(),
                    name: "orders".to_owned(),
                    kind: TableKind::Table,
                    row_estimate: Some(42),
                    comment: Some("Orders table v2".to_owned()),
                    columns: vec![
                        DiscoveredColumn {
                            name: "id".to_owned(),
                            ordinal_position: 1,
                            data_type: "bigint".to_owned(),
                            canonical_type: CanonicalType::Int64,
                            nullable: false,
                            is_primary_key: true,
                            primary_key_position: Some(1),
                            is_indexed: true,
                            comment: Some("Order primary key".to_owned()),
                        },
                        DiscoveredColumn {
                            name: "customer_id".to_owned(),
                            ordinal_position: 2,
                            data_type: "bigint".to_owned(),
                            canonical_type: CanonicalType::Int64,
                            nullable: false,
                            is_primary_key: false,
                            primary_key_position: None,
                            is_indexed: true,
                            comment: Some("Customer ID v2".to_owned()),
                        },
                        DiscoveredColumn {
                            name: "amount".to_owned(),
                            ordinal_position: 3,
                            data_type: "numeric(12,2)".to_owned(),
                            canonical_type: CanonicalType::Decimal,
                            nullable: false,
                            is_primary_key: false,
                            primary_key_position: None,
                            is_indexed: false,
                            comment: Some("Amount v2".to_owned()),
                        },
                        DiscoveredColumn {
                            name: "currency".to_owned(),
                            ordinal_position: 4,
                            data_type: "text".to_owned(),
                            canonical_type: CanonicalType::Text,
                            nullable: false,
                            is_primary_key: false,
                            primary_key_position: None,
                            is_indexed: false,
                            comment: Some("ISO currency code".to_owned()),
                        },
                    ],
                    foreign_keys: vec![DiscoveredForeignKey {
                        constraint_name: "orders_customer_fk".to_owned(),
                        from_columns: vec!["customer_id".to_owned()],
                        to_database: "memory".to_owned(),
                        to_schema: "public".to_owned(),
                        to_table: "customers".to_owned(),
                        to_columns: vec!["id".to_owned()],
                    }],
                },
                DiscoveredTable {
                    database_name: "memory".to_owned(),
                    schema_name: "public".to_owned(),
                    name: "customers".to_owned(),
                    kind: TableKind::Table,
                    row_estimate: Some(10),
                    comment: None,
                    columns: vec![DiscoveredColumn {
                        name: "id".to_owned(),
                        ordinal_position: 1,
                        data_type: "bigint".to_owned(),
                        canonical_type: CanonicalType::Int64,
                        nullable: false,
                        is_primary_key: true,
                        primary_key_position: Some(1),
                        is_indexed: true,
                        comment: None,
                    }],
                    foreign_keys: Vec::new(),
                },
                DiscoveredTable {
                    database_name: "memory".to_owned(),
                    schema_name: "public".to_owned(),
                    name: "new_table".to_owned(),
                    kind: TableKind::Table,
                    row_estimate: Some(5),
                    comment: None,
                    columns: vec![DiscoveredColumn {
                        name: "id".to_owned(),
                        ordinal_position: 1,
                        data_type: "bigint".to_owned(),
                        canonical_type: CanonicalType::Int64,
                        nullable: false,
                        is_primary_key: true,
                        primary_key_position: Some(1),
                        is_indexed: true,
                        comment: None,
                    }],
                    foreign_keys: Vec::new(),
                },
            ]
        }
    }
}

fn field(key: &str, kind: FieldKind, group: FieldGroup) -> FieldSpec {
    FieldSpec {
        key: key.to_owned(),
        label_key: format!("connectors.fields.{key}"),
        help_key: None,
        placeholder: None,
        kind,
        group,
        required: false,
        secret: false,
        destination: false,
        default_value: None,
        validation: None,
        options: Vec::new(),
    }
}

impl Connector for MemoryConnector {
    fn descriptor(&self) -> ConnectorDescriptor {
        ConnectorDescriptor {
            kind: "memory".to_owned(),
            display_name_key: "connectors.memory.name".to_owned(),
            description_key: "connectors.memory.description".to_owned(),
            category: ConnectorCategory::Database,
            dialect: None,
            hierarchy: CatalogHierarchy::DatabaseSchemaTable,
            supports_preview: true,
            supports_query: true,
            fields: vec![
                FieldSpec {
                    destination: true,
                    ..field("host", FieldKind::Text, FieldGroup::Connection)
                },
                FieldSpec {
                    destination: true,
                    ..field("port", FieldKind::Number, FieldGroup::Connection)
                },
                FieldSpec {
                    destination: true,
                    ..field("tls_mode", FieldKind::Text, FieldGroup::Tls)
                },
                FieldSpec {
                    secret: true,
                    ..field("password", FieldKind::Password, FieldGroup::Authentication)
                },
                field("expected_password", FieldKind::Text, FieldGroup::Advanced),
                field(
                    "emit_write_warning",
                    FieldKind::Boolean,
                    FieldGroup::Advanced,
                ),
                field("invalid", FieldKind::Boolean, FieldGroup::Advanced),
                field("schema_version", FieldKind::Number, FieldGroup::Advanced),
                field("table_count", FieldKind::Number, FieldGroup::Advanced),
                field("schema_count", FieldKind::Number, FieldGroup::Advanced),
                field("columns_per_table", FieldKind::Number, FieldGroup::Advanced),
                field("batch_delay_ms", FieldKind::Number, FieldGroup::Advanced),
            ],
            presets: Vec::new(),
            connection_url: None,
            file_input: None,
            oauth: None,
            read_only_sql: None,
        }
    }

    fn validate_config(&self, config: &Value) -> Result<(), ConnectorError> {
        if !config.is_object() {
            return Err(ConnectorError::invalid_config(
                "connector config must be a JSON object",
            ));
        }
        if config.get("invalid").and_then(Value::as_bool) == Some(true) {
            return Err(ConnectorError::invalid_config("invalid test config"));
        }
        Ok(())
    }

    fn static_warnings(&self, config: &Value) -> Vec<SourceWarning> {
        if config.get("emit_write_warning").and_then(Value::as_bool) == Some(true) {
            vec![SourceWarning {
                code: WarningCode::WriteRights,
                severity: WarningSeverity::Warning,
                message_key: "warnings.write_rights".to_owned(),
                details: None,
            }]
        } else {
            Vec::new()
        }
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
    ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>> {
        Box::pin(async move {
            self.validate_config(ctx.config)?;
            self.check_credentials(ctx)?;
            Ok(TestSourceAnswer {
                ok: true,
                server_version: Some("memory-1.0".to_owned()),
                latency_ms: Some(1),
                warnings: self.static_warnings(ctx.config),
                error: None,
            })
        })
    }

    fn discover<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        sink: &'a mut dyn DiscoverSink,
    ) -> BoxFuture<'a, Result<DiscoverSummary, ConnectorError>> {
        Box::pin(async move {
            self.validate_config(ctx.config)?;
            self.check_credentials(ctx)?;

            let tables = self.build_tables(ctx.config);
            let batch_delay_ms = ctx
                .config
                .get("batch_delay_ms")
                .and_then(Value::as_u64)
                .unwrap_or(0);

            let mut schemas = std::collections::HashSet::new();
            let mut column_count = 0u64;
            let table_count = tables.len() as u64;

            for (idx, table) in tables.into_iter().enumerate() {
                if ctx.cancel.is_cancelled() {
                    return Err(ConnectorError::cancelled());
                }
                schemas.insert((table.database_name.clone(), table.schema_name.clone()));
                column_count += table.columns.len() as u64;
                sink.push_table(table).await?;
                if batch_delay_ms > 0 && (idx + 1) % 50 == 0 {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(batch_delay_ms)) => {}
                        () = ctx.cancel.cancelled() => return Err(ConnectorError::cancelled()),
                    }
                }
            }

            Ok(DiscoverSummary {
                schema_count: schemas.len() as u64,
                table_count,
                column_count,
                warnings: self.static_warnings(ctx.config),
            })
        })
    }

    fn browse_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        // Sorted in memory, so every column is in order.
        self.preview_page(ctx, req)
    }

    fn preview_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        Box::pin(async move {
            self.validate_config(ctx.config)?;
            self.check_credentials(ctx)?;
            let offset = match &req.cursor {
                None => 0u64,
                Some(PageCursor::Offset(o)) => {
                    if *o > MAX_PREVIEW_OFFSET {
                        return Err(ConnectorError::invalid_config(
                            "preview offset exceeds maximum of 10000",
                        ));
                    }
                    *o
                }
                Some(PageCursor::Keyset(_)) => {
                    return Err(ConnectorError::invalid_config(
                        "keyset cursor unsupported by memory connector",
                    ));
                }
            };
            let total = 25u64;
            let limit = u64::from(req.clamped_page_size());
            let end = (offset + limit).min(total);
            let mut budget = RowBudget::new(ResultLimits {
                max_rows: limit,
                max_bytes: DEFAULT_QUERY_MAX_BYTES,
                over: OverLimit::Cut,
            });
            let mut rows = Vec::with_capacity((end - offset) as usize);
            let mut line = Vec::new();
            for idx in offset..end {
                let cells = [
                    CellValue::Int64((idx + 1) as i64),
                    CellValue::Text(format!("row-{idx}")),
                ];
                let cap = budget.row_byte_cap();
                write_row(&cells, &mut line, cap)?;
                if budget.admit(line.len() as u64)? == Flow::Stop {
                    break;
                }
                rows.push(line.clone());
            }
            let next = offset + rows.len() as u64;
            let next_cursor = (next < total).then_some(PageCursor::Offset(next));
            Ok(PreviewPage {
                columns: vec![
                    ResultColumn {
                        name: "id".to_owned(),
                        data_type: "bigint".to_owned(),
                        canonical_type: CanonicalType::Int64,
                    },
                    ResultColumn {
                        name: "label".to_owned(),
                        data_type: "text".to_owned(),
                        canonical_type: CanonicalType::Text,
                    },
                ],
                rows,
                next_cursor,
                total_rows_estimate: Some(total),
            })
        })
    }

    fn query<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a QueryRequest,
        sink: &'a mut dyn ResultSink,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            self.validate_config(ctx.config)?;
            self.check_credentials(ctx)?;
            let normalized = req.raw_sql_for_test().trim().to_ascii_uppercase();
            for keyword in [
                "INSERT", "UPDATE", "DELETE", "DROP", "ALTER", "CREATE", "TRUNCATE",
            ] {
                if normalized.starts_with(keyword) {
                    return Err(ConnectorError::read_only_violation(
                        "only read-only queries are permitted",
                    ));
                }
            }
            if normalized.contains("SLEEP") {
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(30)) => {
                        return Err(ConnectorError::new(ConnectorErrorCode::QueryTimeout, "query timed out"));
                    }
                    () = ctx.cancel.cancelled() => {
                        return Err(ConnectorError::cancelled());
                    }
                }
            }

            let columns = vec![
                QueryColumn {
                    name: "id".to_owned(),
                    data_type: "bigint".to_owned(),
                    canonical_type: CanonicalType::Int64,
                    precision: None,
                    scale: None,
                },
                QueryColumn {
                    name: "param".to_owned(),
                    data_type: "text".to_owned(),
                    canonical_type: CanonicalType::Text,
                    precision: None,
                    scale: None,
                },
            ];
            sink.columns(columns).await?;

            if normalized.contains("WHERE 1 = 0") {
                return Ok(());
            }

            let param_text = match req.params.first() {
                Some(
                    QueryParam::Text(text)
                    | QueryParam::Decimal(text)
                    | QueryParam::Timestamp(text),
                ) => text.clone(),
                Some(QueryParam::Int64(n)) => n.to_string(),
                Some(QueryParam::Date(d)) => d.to_string(),
                _ => "default".to_owned(),
            };
            let mut row_buf = Vec::new();
            for i in 0..10 {
                let cap = sink.row_byte_cap();
                if cap == 0 {
                    if sink.row_exceeded_cap().await? == Flow::Stop {
                        break;
                    }
                    continue;
                }
                let encoded = (|| {
                    let mut w = JsonRowWriter::begin(&mut row_buf, cap)?;
                    w.begin_cell()?;
                    w.write_i64((i + 1) as i64)?;
                    w.begin_cell()?;
                    w.write_str(&param_text)?;
                    w.finish()?;
                    Ok::<(), super::RowBudgetExceeded>(())
                })();
                let flow = match encoded {
                    Ok(()) => sink.row_json(&row_buf).await?,
                    Err(_) => sink.row_exceeded_cap().await?,
                };
                if flow == Flow::Stop {
                    break;
                }
            }
            Ok(())
        })
    }
}
