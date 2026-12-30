//! Protocol handlers for query execution, cancellation, and result page streaming.

use std::sync::Arc;

use bytes::Bytes;
use data2dash_protocol::{
    Failure, Handlers, Incoming,
    files::PIECE_BYTES,
    queries::{
        CancelAnswer, CancelQuery, EndState, MAX_QUERY_PLAN_BYTES, QueryPlan, ReadRows, RowsPage,
        RunEnd, RunQuery,
    },
    sources::SqlDialect,
};
use data2dash_sqlguard::Dialect;

use super::FeatureContext;
use crate::{
    connectors::{
        ConnectorError, check_fields,
        source_secrets::{SecretBinding, SourceSecretError},
    },
    queries::{CancelOutcome, RunSource, RunSpec, params::bind_query, store::StoreError},
};

pub fn handlers(context: &FeatureContext) -> Handlers {
    let run_ctx = context.clone();
    let cancel_ctx = context.clone();
    let read_ctx = context.clone();

    Handlers::new()
        .on(move |req: RunQuery, incoming: Incoming<RunQuery>| {
            let ctx = run_ctx.clone();
            async move { handle_run_query(&ctx, req, &incoming).await }
        })
        .on(move |req: CancelQuery, _| {
            let ctx = cancel_ctx.clone();
            async move { handle_cancel_query(&ctx, req).await }
        })
        .on(move |req: ReadRows, incoming: Incoming<ReadRows>| {
            let ctx = read_ctx.clone();
            async move { handle_read_rows(&ctx, req, &incoming).await }
        })
}

async fn handle_run_query(
    context: &FeatureContext,
    req: RunQuery,
    incoming: &Incoming<RunQuery>,
) -> Result<RunEnd, Failure> {
    let mut plan_bytes = Vec::new();
    while let Some(chunk) = incoming.receive().await? {
        if plan_bytes.len().saturating_add(chunk.len()) > MAX_QUERY_PLAN_BYTES {
            return Err(Failure::new(
                "query_plan_too_large",
                "query plan exceeds the 2 MiB limit",
            ));
        }
        plan_bytes.extend_from_slice(&chunk);
    }

    let plan: QueryPlan = serde_json::from_slice(&plan_bytes)
        .map_err(|_| Failure::new("invalid_argument", "invalid query plan"))?;

    let QueryPlan::Source {
        source_id,
        kind,
        config,
        sql,
        params,
    } = plan;

    let connector = context
        .connectors
        .get(&kind)
        .ok_or_else(|| Failure::new("connector_not_found", "unknown connector kind"))?;
    let descriptor = connector.descriptor();
    if !descriptor.supports_query {
        return Err(Failure::new(
            "unsupported",
            "connector does not support queries",
        ));
    }
    let Some(sql_dialect) = descriptor.dialect else {
        return Err(Failure::new(
            "unsupported",
            "connector does not have a SQL dialect",
        ));
    };
    let dialect = match sql_dialect {
        SqlDialect::PostgreSql => Dialect::PostgreSql,
        SqlDialect::MySql => Dialect::MySql,
        SqlDialect::Sqlite => Dialect::Sqlite,
        SqlDialect::DuckDb => Dialect::DuckDb,
    };

    check_fields(&descriptor, &config).map_err(config_failure)?;
    connector.validate_config(&config).map_err(config_failure)?;
    let project_dir = context.projects.get(req.project_id).ok().flatten();
    connector
        .check_project(&config, project_dir.as_ref(), Some(source_id))
        .map_err(config_failure)?;

    let binding = SecretBinding::new(req.project_id, &descriptor, &config);
    let secrets = context
        .source_secrets
        .load(source_id, &binding)
        .map_err(secret_failure)?;

    let query = match bind_query(&sql, dialect, &params) {
        Ok(bound) => bound,
        Err(error) => {
            return Ok(RunEnd {
                state: EndState::Failed,
                rows: 0,
                bytes: 0,
                elapsed_ms: 0,
                cut: None,
                parameters: Vec::new(),
                error: Some(error),
            });
        }
    };

    let handle = match context.queries.submit(RunSpec {
        run_id: req.run_id,
        project_id: req.project_id,
        owner: req.owner,
        timeout_secs: req.timeout_secs,
        max_rows: req.max_rows,
        max_bytes: req.max_bytes,
        source: RunSource {
            connector: Arc::clone(&connector),
            source_id: Some(source_id),
            config,
            secrets,
            project_dir,
            query,
        },
    }) {
        Ok(handle) => handle,
        Err(error) => {
            return Ok(RunEnd {
                state: EndState::Failed,
                rows: 0,
                bytes: 0,
                elapsed_ms: 0,
                cut: None,
                parameters: Vec::new(),
                error: Some(error),
            });
        }
    };

    struct CancelOnDrop<'a> {
        engine: &'a crate::queries::Engine,
        project_id: uuid::Uuid,
        run_id: uuid::Uuid,
        disarmed: bool,
    }
    impl Drop for CancelOnDrop<'_> {
        fn drop(&mut self) {
            if !self.disarmed {
                let _ = self.engine.cancel(self.project_id, self.run_id);
            }
        }
    }

    let mut cancel_guard = CancelOnDrop {
        engine: &context.queries,
        project_id: req.project_id,
        run_id: req.run_id,
        disarmed: false,
    };

    let (mut events, mut waiter) = handle.split();
    loop {
        tokio::select! {
            biased;
            () = incoming.stop().cancelled() => {
                let _ = context.queries.cancel(req.project_id, req.run_id);
                let end = waiter.wait_end().await;
                cancel_guard.disarmed = true;
                return Ok(end);
            }
            ev = events.next_event() => {
                if let Some(ev) = ev
                    && incoming.emit(&ev).await.is_err()
                {
                    let _ = context.queries.cancel(req.project_id, req.run_id);
                    let end = waiter.wait_end().await;
                    cancel_guard.disarmed = true;
                    return Ok(end);
                }
            }
            end = waiter.wait_end() => {
                cancel_guard.disarmed = true;
                while let Some(ev) = events.try_next_event() {
                    let _ = incoming.emit(&ev).await;
                }
                return Ok(end);
            }
        }
    }
}

async fn handle_cancel_query(
    context: &FeatureContext,
    req: CancelQuery,
) -> Result<CancelAnswer, Failure> {
    match context
        .queries
        .cancel_and_wait(req.project_id, req.run_id)
        .await
    {
        CancelOutcome::NotFound => Ok(CancelAnswer { found: false }),
        CancelOutcome::Confirmed => Ok(CancelAnswer { found: true }),
        CancelOutcome::Unconfirmed => Err(Failure::new(
            "cancel_unconfirmed",
            "could not confirm that the query stopped on the data source",
        )),
    }
}

async fn handle_read_rows(
    context: &FeatureContext,
    req: ReadRows,
    incoming: &Incoming<ReadRows>,
) -> Result<RowsPage, Failure> {
    let mut opened = context
        .queries
        .open_page(req.project_id, req.run_id, req.offset, req.limit)
        .map_err(store_failure)?;

    let chunk_cap = usize::try_from(PIECE_BYTES).unwrap_or(256 * 1024);
    while let Some(chunk) = opened.next_chunk(chunk_cap).map_err(store_failure)? {
        incoming.send(Bytes::from(chunk)).await?;
    }

    Ok(opened.page)
}

fn config_failure(error: ConnectorError) -> Failure {
    Failure::new("source_config_invalid", error.message)
}

fn secret_failure(error: SourceSecretError) -> Failure {
    let code = match &error {
        SourceSecretError::OtherUse => "source_secret_required",
        SourceSecretError::Deleted => "source_deleted",
        SourceSecretError::Invalid => "secret_decryption_failed",
        SourceSecretError::Store(_) => Failure::INTERNAL,
    };
    Failure::new(code, error.to_string())
}

fn store_failure(error: StoreError) -> Failure {
    match error {
        StoreError::Internal(msg) => Failure::new(Failure::INTERNAL, msg),
        other => Failure::new(other.code(), other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc, time::Duration};

    use data2dash_protocol::{
        Handlers, Peer,
        limits::Timing,
        queries::{
            CancelAnswer, CancelQuery, EndState, MAX_QUERY_PLAN_BYTES, ParamValue, QueryPlan,
            ReadRows, RunOwner, RunParams, RunQuery,
        },
        sources::ConnectorDescriptor,
        transport::{Transport, TransportError},
    };
    use futures_util::{SinkExt, future::BoxFuture, stream};
    use serde_json::{Value, json};
    use tokio::sync::mpsc;
    use uuid::Uuid;

    use super::*;
    use crate::{
        agents::{Agents, Chats, TurnLimits},
        connectors::{
            Connector, ConnectorContext, ConnectorRegistry, DiscoverSink, PreviewPage,
            PreviewRequest, QueryRequest, result::ResultSink, source_secrets::SourceSecrets,
        },
        files::Files,
        identity::IdentityFiles,
        layout::DataLayout,
        projects::ProjectRegistry,
        queries::{Engine, store::ResultStore},
        scripts::unavailable_for_context,
        secrets::SecretStore,
    };

    struct TestConnector {
        desc: ConnectorDescriptor,
    }

    impl TestConnector {
        fn new() -> Self {
            Self {
                desc: ConnectorDescriptor {
                    kind: "test_pg".to_owned(),
                    display_name_key: "test".to_owned(),
                    description_key: "test".to_owned(),
                    category: data2dash_protocol::sources::ConnectorCategory::Database,
                    dialect: Some(SqlDialect::PostgreSql),
                    hierarchy: data2dash_protocol::sources::CatalogHierarchy::TableOnly,
                    supports_preview: false,
                    supports_query: true,
                    fields: Vec::new(),
                    presets: Vec::new(),
                    connection_url: None,
                    file_input: None,
                    read_only_sql: None,
                    oauth: None,
                },
            }
        }
    }

    impl Connector for TestConnector {
        fn descriptor(&self) -> ConnectorDescriptor {
            self.desc.clone()
        }

        fn validate_config(&self, _config: &Value) -> Result<(), ConnectorError> {
            Ok(())
        }

        fn static_warnings(
            &self,
            _config: &Value,
        ) -> Vec<data2dash_protocol::sources::SourceWarning> {
            Vec::new()
        }

        fn test_connection<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
        ) -> BoxFuture<'a, Result<data2dash_protocol::sources::TestSourceAnswer, ConnectorError>>
        {
            Box::pin(async {
                Ok(data2dash_protocol::sources::TestSourceAnswer {
                    ok: true,
                    server_version: None,
                    latency_ms: None,
                    warnings: Vec::new(),
                    error: None,
                })
            })
        }

        fn discover<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
            _sink: &'a mut dyn DiscoverSink,
        ) -> BoxFuture<'a, Result<data2dash_protocol::sources::DiscoverSummary, ConnectorError>>
        {
            Box::pin(async {
                Ok(data2dash_protocol::sources::DiscoverSummary {
                    schema_count: 0,
                    table_count: 0,
                    column_count: 0,
                    warnings: Vec::new(),
                })
            })
        }

        fn preview_page<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
            _req: &'a PreviewRequest,
        ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
            Box::pin(async {
                Err(ConnectorError::new(
                    data2dash_protocol::sources::ConnectorErrorCode::Unsupported,
                    "unused",
                ))
            })
        }

        fn query<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
            _req: &'a QueryRequest,
            sink: &'a mut dyn ResultSink,
        ) -> BoxFuture<'a, Result<(), ConnectorError>> {
            Box::pin(async move {
                sink.columns(vec![data2dash_protocol::queries::QueryColumn {
                    name: "id".to_owned(),
                    data_type: "int4".to_owned(),
                    canonical_type: data2dash_protocol::sources::CanonicalType::Int64,
                    precision: None,
                    scale: None,
                }])
                .await?;
                let _ = sink.row_json(b"[1]\n").await?;
                Ok(())
            })
        }
    }

    async fn setup_peer() -> (Peer, tempfile_dir::TempDirGuard, Uuid) {
        let dir = tempfile_dir::TempDirGuard::new();
        let layout = DataLayout::init(&dir.0, None).unwrap();
        let identity = IdentityFiles::open(layout.root())
            .unwrap()
            .identity()
            .unwrap();
        let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
        let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
        let mut registry = ConnectorRegistry::new();
        registry.register(Arc::new(TestConnector::new()));
        let files = Files::for_tests(&layout, &projects);
        let store = ResultStore::open(layout.results_dir()).unwrap();
        let queries = Arc::new(Engine::new(store));

        let handlers = Arc::new(crate::features::handlers(FeatureContext {
            identity: Arc::new(identity),
            source_secrets: Arc::new(SourceSecrets::new(secrets)),
            projects,
            connectors: Arc::new(registry),
            files,
            agents: Arc::new(Agents::new(
                layout.clone(),
                Chats::open(&layout).unwrap(),
                TurnLimits::default(),
                Vec::new(),
            )),
            scripts: unavailable_for_context(&layout, crate::launcher::UserSwitch::CurrentUser),
            queries,
        }));

        let (a_tx, mut b_rx) = mpsc::channel(32);
        let (b_tx, mut a_rx) = mpsc::channel(32);
        let t_a = Transport::new(
            tokio_util::sync::PollSender::new(a_tx).sink_map_err(|_| TransportError::Lost),
            stream::poll_fn(move |cx| a_rx.poll_recv(cx).map(|item| item.map(Ok))),
        );
        let t_b = Transport::new(
            tokio_util::sync::PollSender::new(b_tx).sink_map_err(|_| TransportError::Lost),
            stream::poll_fn(move |cx| b_rx.poll_recv(cx).map(|item| item.map(Ok))),
        );

        let (peer, client_conn) = Peer::new(t_a, 1, Arc::new(Handlers::new()), Timing::default());
        let (_server_peer, server_conn) = Peer::new(t_b, 1, handlers, Timing::default());
        tokio::spawn(client_conn.run());
        tokio::spawn(server_conn.run());

        (peer, dir, Uuid::now_v7())
    }

    mod tempfile_dir {
        use std::{fs, path::PathBuf};
        use uuid::Uuid;

        pub struct TempDirGuard(pub PathBuf);

        impl TempDirGuard {
            pub fn new() -> Self {
                let p = std::env::temp_dir().join(format!("d2d-qfeat-{}", Uuid::now_v7()));
                fs::create_dir_all(&p).unwrap();
                Self(p)
            }
        }

        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }

    #[tokio::test]
    async fn handler_rejects_oversized_plan_isolates_projects_and_dedups_run_id() {
        let (peer, _dir, source_id) = setup_peer().await;
        let project_a = Uuid::now_v7();
        let project_b = Uuid::now_v7();
        let run_id = Uuid::now_v7();

        // 1. Plan > 2 MiB is rejected cleanly.
        let call = peer
            .call(
                RunQuery {
                    run_id: Uuid::now_v7(),
                    project_id: project_a,
                    owner: RunOwner::System,
                    timeout_secs: 30,
                    max_rows: 100,
                    max_bytes: 1024 * 1024,
                },
                Duration::from_secs(10),
            )
            .await
            .unwrap();
        let huge_chunk = Bytes::from(vec![b'a'; 256 * 1024]);
        for _ in 0..=8 {
            let _ = call.send(huge_chunk.clone()).await;
        }
        let _ = call.end_input().await;
        let err = call.answer().await.unwrap_err();
        assert!(format!("{err:?}").contains("query_plan_too_large"));

        // 2. Run query in project_a and deduplicate same run_id.
        let redacted_check = QueryPlan::Source {
            source_id,
            kind: "test_pg".to_owned(),
            config: json!({ "host": "secret-db.example.com" }),
            sql: "SELECT :secret_p".to_owned(),
            params: RunParams {
                values: BTreeMap::from([(
                    "secret_p".to_owned(),
                    ParamValue::Text("top-secret-param".to_owned()),
                )]),
                date_range: None,
            },
        };
        let plan_dbg = format!("{redacted_check:?}");
        assert!(!plan_dbg.contains("top-secret-param"));
        assert!(!plan_dbg.contains("secret-db.example.com"));
        assert!(!plan_dbg.contains("SELECT :secret_p"));

        let plan_obj = QueryPlan::Source {
            source_id,
            kind: "test_pg".to_owned(),
            config: json!({}),
            sql: "SELECT :secret_p".to_owned(),
            params: RunParams {
                values: BTreeMap::from([(
                    "secret_p".to_owned(),
                    ParamValue::Text("top-secret-param".to_owned()),
                )]),
                date_range: None,
            },
        };
        let plan = serde_json::to_vec(&plan_obj).unwrap();
        assert!(plan.len() < MAX_QUERY_PLAN_BYTES);

        let c1 = peer
            .call(
                RunQuery {
                    run_id,
                    project_id: project_a,
                    owner: RunOwner::System,
                    timeout_secs: 30,
                    max_rows: 100,
                    max_bytes: 1024 * 1024,
                },
                Duration::from_secs(10),
            )
            .await
            .unwrap();
        c1.send(Bytes::from(plan.clone())).await.unwrap();
        c1.end_input().await.unwrap();
        let end1 = c1.answer().await.unwrap();
        assert_eq!(end1.state, EndState::Succeeded);
        assert_eq!(end1.rows, 1);

        // Second request with same run_id returns cached end without error.
        let c2 = peer
            .call(
                RunQuery {
                    run_id,
                    project_id: project_a,
                    owner: RunOwner::System,
                    timeout_secs: 30,
                    max_rows: 100,
                    max_bytes: 1024 * 1024,
                },
                Duration::from_secs(10),
            )
            .await
            .unwrap();
        c2.send(Bytes::from(plan)).await.unwrap();
        c2.end_input().await.unwrap();
        let end2 = c2.answer().await.unwrap();
        assert_eq!(end2, end1);

        // 3. Wrong project cannot cancel or read project_a's result.
        let wrong_cancel: CancelAnswer = peer
            .call(
                CancelQuery {
                    project_id: project_b,
                    run_id,
                },
                Duration::from_secs(5),
            )
            .await
            .unwrap()
            .answer()
            .await
            .unwrap();
        assert!(!wrong_cancel.found);

        let wrong_read = peer
            .call(
                ReadRows {
                    project_id: project_b,
                    run_id,
                    offset: 0,
                    limit: 10,
                },
                Duration::from_secs(5),
            )
            .await
            .unwrap()
            .answer()
            .await
            .unwrap_err();
        assert!(format!("{wrong_read:?}").contains("result_not_found"));

        // Correct project reads page + header cleanly.
        let ok_read = peer
            .call(
                ReadRows {
                    project_id: project_a,
                    run_id,
                    offset: 0,
                    limit: 10,
                },
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        let mut raw = Vec::new();
        while let Some(item) = ok_read.next().await.unwrap() {
            match item {
                data2dash_protocol::Item::Data(chunk) => raw.extend_from_slice(&chunk),
                data2dash_protocol::Item::Event(never) => match never {},
            }
        }
        let page = ok_read.answer().await.unwrap();
        assert_eq!(page.count, 1);
        assert!(page.complete);
        let text = String::from_utf8(raw).unwrap();
        assert!(text.ends_with("\n[1]\n"));
    }

    #[tokio::test]
    async fn dropping_handler_cancels_running_query_via_drop_guard() {
        struct HangUntilCancelConnector {
            started: Arc<tokio::sync::Notify>,
            cancelled: Arc<tokio::sync::Notify>,
        }

        impl Connector for HangUntilCancelConnector {
            fn descriptor(&self) -> ConnectorDescriptor {
                ConnectorDescriptor {
                    kind: "hang_pg".to_owned(),
                    display_name_key: "hang".to_owned(),
                    description_key: "hang".to_owned(),
                    category: data2dash_protocol::sources::ConnectorCategory::Database,
                    dialect: Some(SqlDialect::PostgreSql),
                    hierarchy: data2dash_protocol::sources::CatalogHierarchy::TableOnly,
                    supports_preview: false,
                    supports_query: true,
                    fields: Vec::new(),
                    presets: Vec::new(),
                    connection_url: None,
                    file_input: None,
                    read_only_sql: None,
                    oauth: None,
                }
            }

            fn validate_config(&self, _config: &Value) -> Result<(), ConnectorError> {
                Ok(())
            }

            fn static_warnings(
                &self,
                _config: &Value,
            ) -> Vec<data2dash_protocol::sources::SourceWarning> {
                Vec::new()
            }

            fn test_connection<'a>(
                &'a self,
                _ctx: &'a ConnectorContext<'a>,
            ) -> BoxFuture<'a, Result<data2dash_protocol::sources::TestSourceAnswer, ConnectorError>>
            {
                Box::pin(async { unreachable!() })
            }

            fn discover<'a>(
                &'a self,
                _ctx: &'a ConnectorContext<'a>,
                _sink: &'a mut dyn DiscoverSink,
            ) -> BoxFuture<'a, Result<data2dash_protocol::sources::DiscoverSummary, ConnectorError>>
            {
                Box::pin(async { unreachable!() })
            }

            fn preview_page<'a>(
                &'a self,
                _ctx: &'a ConnectorContext<'a>,
                _req: &'a PreviewRequest,
            ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
                Box::pin(async { unreachable!() })
            }

            fn query<'a>(
                &'a self,
                ctx: &'a ConnectorContext<'a>,
                _req: &'a QueryRequest,
                _sink: &'a mut dyn ResultSink,
            ) -> BoxFuture<'a, Result<(), ConnectorError>> {
                Box::pin(async move {
                    self.started.notify_waiters();
                    ctx.cancel.cancelled().await;
                    self.cancelled.notify_waiters();
                    Err(ConnectorError::cancelled())
                })
            }
        }

        let dir = tempfile_dir::TempDirGuard::new();
        let layout = DataLayout::init(&dir.0, None).unwrap();
        let identity = IdentityFiles::open(layout.root())
            .unwrap()
            .identity()
            .unwrap();
        let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
        let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
        let mut registry = ConnectorRegistry::new();
        let started = Arc::new(tokio::sync::Notify::new());
        let cancelled = Arc::new(tokio::sync::Notify::new());
        registry.register(Arc::new(HangUntilCancelConnector {
            started: started.clone(),
            cancelled: cancelled.clone(),
        }));
        let files = Files::for_tests(&layout, &projects);
        let store = ResultStore::open(layout.results_dir()).unwrap();
        let queries = Arc::new(Engine::new(store));

        let handlers = Arc::new(crate::features::handlers(FeatureContext {
            identity: Arc::new(identity),
            source_secrets: Arc::new(SourceSecrets::new(secrets)),
            projects,
            connectors: Arc::new(registry),
            files,
            agents: Arc::new(Agents::new(
                layout.clone(),
                Chats::open(&layout).unwrap(),
                TurnLimits::default(),
                Vec::new(),
            )),
            scripts: unavailable_for_context(&layout, crate::launcher::UserSwitch::CurrentUser),
            queries: queries.clone(),
        }));

        let (a_tx, mut b_rx) = mpsc::channel(32);
        let (b_tx, mut a_rx) = mpsc::channel(32);
        let t_a = Transport::new(
            tokio_util::sync::PollSender::new(a_tx).sink_map_err(|_| TransportError::Lost),
            stream::poll_fn(move |cx| a_rx.poll_recv(cx).map(|item| item.map(Ok))),
        );
        let t_b = Transport::new(
            tokio_util::sync::PollSender::new(b_tx).sink_map_err(|_| TransportError::Lost),
            stream::poll_fn(move |cx| b_rx.poll_recv(cx).map(|item| item.map(Ok))),
        );
        let (peer, client_conn) = Peer::new(t_a, 1, Arc::new(Handlers::new()), Timing::default());
        let (_server_peer, server_conn) = Peer::new(t_b, 1, handlers, Timing::default());
        let client_task = tokio::spawn(client_conn.run());
        let server_task = tokio::spawn(server_conn.run());

        let plan = serde_json::to_vec(&QueryPlan::Source {
            source_id: Uuid::now_v7(),
            kind: "hang_pg".to_owned(),
            config: json!({}),
            sql: "SELECT 1".to_owned(),
            params: RunParams::default(),
        })
        .unwrap();
        let project_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();
        let call = peer
            .call(
                RunQuery {
                    run_id,
                    project_id,
                    owner: RunOwner::System,
                    timeout_secs: 30,
                    max_rows: 100,
                    max_bytes: 1024 * 1024,
                },
                Duration::from_secs(10),
            )
            .await
            .unwrap();
        call.send(Bytes::from(plan)).await.unwrap();
        call.end_input().await.unwrap();

        tokio::time::timeout(Duration::from_secs(3), started.notified())
            .await
            .expect("query should start executing");

        // Abort the server handler task directly as if the RPC connection task dropped mid-handler.
        server_task.abort();
        drop(call);
        drop(peer);
        client_task.abort();

        tokio::time::timeout(Duration::from_secs(3), cancelled.notified())
            .await
            .expect("dropping handle_run_query must cancel active engine run");
    }
}
