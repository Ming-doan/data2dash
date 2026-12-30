//! Protocol handlers for connector discovery, connection testing, and encrypted secret storage.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use super::FeatureContext;
use crate::connectors::{
    Connector, ConnectorContext, ConnectorError, DiscoverSink, SecretMap, check_fields,
    source_secrets::{SecretBinding, SourceSecretError, read_sealed},
    sqlite::import_dir::list_import_files,
};
use bytes::Bytes;
use data2dash_protocol::{
    Failure, Handlers, Incoming,
    catalog::{CatalogCheck, CatalogError, MAX_CATALOG_BYTES, MAX_CATALOG_RECORD_BYTES},
    sources::{
        CheckSourceConfig, CheckSourceConfigAnswer, ConnectorDescriptor, DeleteSourceSecret,
        DeleteSourceSecretAnswer, DiscoverProgress, DiscoverSource, DiscoverSummary,
        DiscoveredTable, ListConnectors, ListImportFiles, ListImportFilesAnswer, PutSourceSecret,
        PutSourceSecretAnswer, SealedSecret, TestSource, TestSourceAnswer, secret_aad,
    },
};
use futures_util::future::BoxFuture;

const NDJSON_BATCH_BYTES: usize = 64 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

pub fn handlers(context: &FeatureContext) -> Handlers {
    let list_ctx = context.clone();
    let import_ctx = context.clone();
    let check_ctx = context.clone();
    let test_ctx = context.clone();
    let put_ctx = context.clone();
    let delete_ctx = context.clone();
    let discover_ctx = context.clone();

    Handlers::new()
        .on(move |_: ListConnectors, _| {
            let ctx = list_ctx.clone();
            async move { Ok::<Vec<ConnectorDescriptor>, Failure>(ctx.connectors.descriptors()) }
        })
        .on(move |_: ListImportFiles, _| {
            let ctx = import_ctx.clone();
            async move { handle_list_import_files(&ctx).await }
        })
        .on(move |req: CheckSourceConfig, _| {
            let ctx = check_ctx.clone();
            async move { handle_check_config(&ctx, req).await }
        })
        .on(move |req: TestSource, incoming: Incoming<TestSource>| {
            let ctx = test_ctx.clone();
            async move { handle_test(&ctx, req, &incoming).await }
        })
        .on(move |req: PutSourceSecret, _| {
            let ctx = put_ctx.clone();
            async move { handle_put_secret(&ctx, req).await }
        })
        .on(move |req: DeleteSourceSecret, _| {
            let ctx = delete_ctx.clone();
            async move { handle_delete_secret(&ctx, req).await }
        })
        .on(
            move |req: DiscoverSource, incoming: Incoming<DiscoverSource>| {
                let ctx = discover_ctx.clone();
                async move { handle_discover(&ctx, req, &incoming).await }
            },
        )
}

async fn handle_list_import_files(
    context: &FeatureContext,
) -> Result<ListImportFilesAnswer, Failure> {
    let dir = context.files.import_dir().to_path_buf();
    tokio::task::spawn_blocking(move || list_import_files(&dir))
        .await
        .map_err(|_| Failure::new(Failure::INTERNAL, "failed to list /data/import"))?
        .map_err(config_failure)
}

pub(super) fn find_connector(
    context: &FeatureContext,
    kind: &str,
) -> Result<Arc<dyn Connector>, Failure> {
    context
        .connectors
        .get(kind)
        .ok_or_else(|| Failure::new("connector_not_found", "unknown connector kind"))
}

pub(super) fn config_failure(error: ConnectorError) -> Failure {
    Failure::new("source_config_invalid", error.message)
}

pub(super) fn secret_failure(error: SourceSecretError) -> Failure {
    let code = match &error {
        SourceSecretError::OtherUse => "source_secret_required",
        SourceSecretError::Deleted => "source_deleted",
        SourceSecretError::Invalid => "secret_decryption_failed",
        SourceSecretError::Store(_) => Failure::INTERNAL,
    };
    Failure::new(code, error.to_string())
}

fn open_sealed_secrets(
    context: &FeatureContext,
    binding: &SecretBinding,
    envelope: &SealedSecret,
) -> Result<SecretMap, Failure> {
    let aad = secret_aad(
        context.identity.public(),
        binding.project_id(),
        binding.kind(),
    );
    let bytes = context.identity.open_sealed(envelope, &aad).map_err(|_| {
        Failure::new(
            "secret_decryption_failed",
            "could not decrypt source secret",
        )
    })?;
    read_sealed(&bytes, binding).map_err(secret_failure)
}

async fn handle_check_config(
    context: &FeatureContext,
    req: CheckSourceConfig,
) -> Result<CheckSourceConfigAnswer, Failure> {
    let connector = find_connector(context, &req.kind)?;
    let descriptor = connector.descriptor();
    check_fields(&descriptor, &req.config).map_err(config_failure)?;
    connector
        .validate_config(&req.config)
        .map_err(config_failure)?;
    let project_dir = context.projects.get(req.project_id).ok().flatten();
    connector
        .check_project(&req.config, project_dir.as_ref(), req.source_id)
        .map_err(config_failure)?;
    if let Some(source_id) = req.source_id {
        let binding = SecretBinding::new(req.project_id, &descriptor, &req.config);
        context
            .source_secrets
            .load(source_id, &binding)
            .map_err(secret_failure)?;
    }
    Ok(CheckSourceConfigAnswer {})
}

async fn handle_test(
    context: &FeatureContext,
    req: TestSource,
    incoming: &Incoming<TestSource>,
) -> Result<TestSourceAnswer, Failure> {
    let connector = find_connector(context, &req.kind)?;
    let descriptor = connector.descriptor();
    check_fields(&descriptor, &req.config).map_err(config_failure)?;

    let binding = SecretBinding::new(req.project_id, &descriptor, &req.config);
    let secrets = if let Some(sealed) = &req.sealed_secret {
        open_sealed_secrets(context, &binding, sealed)?
    } else if let Some(source_id) = req.source_id {
        context
            .source_secrets
            .load(source_id, &binding)
            .map_err(secret_failure)?
    } else {
        SecretMap::empty()
    };

    if let Err(err) = connector.validate_config(&req.config) {
        return Ok(TestSourceAnswer {
            ok: false,
            server_version: None,
            latency_ms: None,
            warnings: connector.static_warnings(&req.config),
            error: Some(err.into_detail()),
        });
    }

    let project_dir = context.projects.get(req.project_id).ok().flatten();
    let conn_ctx = ConnectorContext {
        project_id: req.project_id,
        source_id: req.source_id,
        config: &req.config,
        secrets: &secrets,
        project_dir: project_dir.as_ref(),
        cancel: incoming.stop().clone(),
    };
    match connector.test_connection(&conn_ctx).await {
        Ok(answer) => Ok(answer),
        Err(err) => Ok(TestSourceAnswer {
            ok: false,
            server_version: None,
            latency_ms: None,
            warnings: connector.static_warnings(&req.config),
            error: Some(err.into_detail()),
        }),
    }
}

async fn handle_put_secret(
    context: &FeatureContext,
    req: PutSourceSecret,
) -> Result<PutSourceSecretAnswer, Failure> {
    let connector = find_connector(context, &req.kind)?;
    let descriptor = connector.descriptor();
    check_fields(&descriptor, &req.config).map_err(config_failure)?;
    connector
        .validate_config(&req.config)
        .map_err(config_failure)?;
    let binding = SecretBinding::new(req.project_id, &descriptor, &req.config);
    let secrets = open_sealed_secrets(context, &binding, &req.sealed_secret)?;
    context
        .source_secrets
        .put(req.source_id, &binding, &secrets)
        .map_err(secret_failure)?;
    Ok(PutSourceSecretAnswer {})
}

async fn handle_delete_secret(
    context: &FeatureContext,
    req: DeleteSourceSecret,
) -> Result<DeleteSourceSecretAnswer, Failure> {
    context.files.release_source(req.source_id)?;
    crate::connectors::google_sheets::store::remove_source_everywhere(
        context.files.layout(),
        req.source_id,
    );
    let deleted = context
        .source_secrets
        .delete(req.source_id)
        .map_err(secret_failure)?;
    Ok(DeleteSourceSecretAnswer { deleted })
}

struct NdjsonDiscoverSink<'a> {
    incoming: &'a Incoming<DiscoverSource>,
    buffer: Vec<u8>,
    check: CatalogCheck,
    bytes: usize,
    tables_discovered: u64,
    last_emitted_at: Instant,
    last_emitted_count: u64,
}

impl<'a> NdjsonDiscoverSink<'a> {
    fn new(incoming: &'a Incoming<DiscoverSource>) -> Self {
        Self {
            incoming,
            buffer: Vec::with_capacity(NDJSON_BATCH_BYTES),
            check: CatalogCheck::default(),
            bytes: 0,
            tables_discovered: 0,
            last_emitted_at: Instant::now() - PROGRESS_INTERVAL,
            last_emitted_count: 0,
        }
    }

    async fn flush_buffer(&mut self) -> Result<(), ConnectorError> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::from(std::mem::take(&mut self.buffer));
        self.incoming
            .send(chunk)
            .await
            .map_err(|_| ConnectorError::cancelled())
    }

    async fn finish(&mut self) -> Result<(), ConnectorError> {
        self.flush_buffer().await?;
        if self.tables_discovered != self.last_emitted_count {
            self.incoming
                .emit(&DiscoverProgress {
                    tables_discovered: self.tables_discovered,
                })
                .await
                .map_err(|_| ConnectorError::cancelled())?;
            self.last_emitted_count = self.tables_discovered;
        }
        Ok(())
    }
}

impl DiscoverSink for NdjsonDiscoverSink<'_> {
    fn push_table<'a>(
        &'a mut self,
        table: DiscoveredTable,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            self.check.add(&table)?;
            let mut line = serde_json::to_vec(&table).map_err(|_| {
                ConnectorError::invalid_config("failed to serialize discovered table")
            })?;
            line.push(b'\n');
            self.bytes += line.len();
            if line.len() > MAX_CATALOG_RECORD_BYTES || self.bytes > MAX_CATALOG_BYTES {
                return Err(CatalogError::TooLarge.into());
            }

            if !self.buffer.is_empty() && self.buffer.len() + line.len() > NDJSON_BATCH_BYTES {
                self.flush_buffer().await?;
            }
            if line.len() > NDJSON_BATCH_BYTES {
                self.incoming
                    .send(Bytes::from(line))
                    .await
                    .map_err(|_| ConnectorError::cancelled())?;
            } else {
                self.buffer.extend_from_slice(&line);
            }

            self.tables_discovered += 1;
            if self.last_emitted_at.elapsed() >= PROGRESS_INTERVAL {
                self.incoming
                    .emit(&DiscoverProgress {
                        tables_discovered: self.tables_discovered,
                    })
                    .await
                    .map_err(|_| ConnectorError::cancelled())?;
                self.last_emitted_at = Instant::now();
                self.last_emitted_count = self.tables_discovered;
            }
            Ok(())
        })
    }
}

async fn handle_discover(
    context: &FeatureContext,
    req: DiscoverSource,
    incoming: &Incoming<DiscoverSource>,
) -> Result<DiscoverSummary, Failure> {
    let connector = find_connector(context, &req.kind)?;
    let descriptor = connector.descriptor();
    check_fields(&descriptor, &req.config).map_err(config_failure)?;
    connector
        .validate_config(&req.config)
        .map_err(config_failure)?;
    let binding = SecretBinding::new(req.project_id, &descriptor, &req.config);
    let secrets = context
        .source_secrets
        .load(req.source_id, &binding)
        .map_err(secret_failure)?;
    let project_dir = context.projects.get(req.project_id).ok().flatten();
    let conn_ctx = ConnectorContext {
        project_id: req.project_id,
        source_id: Some(req.source_id),
        config: &req.config,
        secrets: &secrets,
        project_dir: project_dir.as_ref(),
        cancel: incoming.stop().clone(),
    };

    let mut sink = NdjsonDiscoverSink::new(incoming);
    let summary = connector
        .discover(&conn_ctx, &mut sink)
        .await
        .map_err(ConnectorError::to_failure)?;
    sink.finish().await.map_err(ConnectorError::to_failure)?;
    Ok(summary)
}
