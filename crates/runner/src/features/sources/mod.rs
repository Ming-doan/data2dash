//! Protocol handlers for connector discovery, connection testing, and encrypted secret storage.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use data2dash_protocol::{
    Failure, Handlers, Incoming,
    sources::{
        ConnectorDescriptor, DeleteSourceSecret, DeleteSourceSecretAnswer, DiscoverProgress,
        DiscoverSource, DiscoverSummary, DiscoveredTable, ListConnectors, PutSourceSecret,
        PutSourceSecretAnswer, SealedSecret, TestSource, TestSourceAnswer, secret_aad,
    },
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use uuid::Uuid;

use super::FeatureContext;
use crate::connectors::{Connector, ConnectorContext, ConnectorError, DiscoverSink, SecretMap};

const NDJSON_BATCH_BYTES: usize = 64 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

pub fn handlers(context: &FeatureContext) -> Handlers {
    let list_ctx = context.clone();
    let test_ctx = context.clone();
    let put_ctx = context.clone();
    let delete_ctx = context.clone();
    let discover_ctx = context.clone();

    Handlers::new()
        .on(move |_: ListConnectors, _| {
            let ctx = list_ctx.clone();
            async move { Ok::<Vec<ConnectorDescriptor>, Failure>(ctx.connectors.descriptors()) }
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

fn find_connector(context: &FeatureContext, kind: &str) -> Result<Arc<dyn Connector>, Failure> {
    context
        .connectors
        .get(kind)
        .ok_or_else(|| Failure::new("connector_not_found", "unknown connector kind"))
}

fn ensure_no_secret_keys_in_config(
    connector: &dyn Connector,
    config: &Value,
) -> Result<(), Failure> {
    let Some(obj) = config.as_object() else {
        return Err(Failure::new(
            "source_config_invalid",
            "source config must be a JSON object",
        ));
    };
    let descriptor = connector.descriptor();
    for field in descriptor.fields {
        if field.secret && obj.contains_key(&field.key) {
            return Err(Failure::new(
                "source_config_invalid",
                "secret fields must not be passed in source config",
            ));
        }
    }
    Ok(())
}

fn open_sealed_secrets(
    context: &FeatureContext,
    project_id: Uuid,
    kind: &str,
    envelope: &SealedSecret,
) -> Result<crate::secrets::SecretBytes, Failure> {
    let aad = secret_aad(context.identity.public(), project_id, kind);
    context.identity.open_sealed(envelope, &aad).map_err(|_| {
        Failure::new(
            "secret_decryption_failed",
            "could not decrypt source secret",
        )
    })
}

fn load_saved_secrets(context: &FeatureContext, source_id: Uuid) -> Result<SecretMap, Failure> {
    let stored = context
        .secrets
        .get("source", &source_id.to_string())
        .map_err(|_| Failure::new(Failure::INTERNAL, "failed to read source secret"))?;
    match stored {
        Some(bytes) => SecretMap::from_secret_bytes(&bytes)
            .map_err(|err| Failure::new("source_config_invalid", err.message)),
        None => Ok(SecretMap::empty()),
    }
}

async fn handle_test(
    context: &FeatureContext,
    req: TestSource,
    incoming: &Incoming<TestSource>,
) -> Result<TestSourceAnswer, Failure> {
    let connector = find_connector(context, &req.kind)?;
    ensure_no_secret_keys_in_config(&*connector, &req.config)?;

    let secrets = if let Some(sealed) = &req.sealed_secret {
        let bytes = open_sealed_secrets(context, req.project_id, &req.kind, sealed)?;
        SecretMap::from_secret_bytes(&bytes)
            .map_err(|err| Failure::new("source_config_invalid", err.message))?
    } else if let Some(source_id) = req.source_id {
        load_saved_secrets(context, source_id)?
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
    let _connector = find_connector(context, &req.kind)?;
    let bytes = open_sealed_secrets(context, req.project_id, &req.kind, &req.sealed_secret)?;
    let _validated = SecretMap::from_secret_bytes(&bytes)
        .map_err(|err| Failure::new("source_config_invalid", err.message))?;
    context
        .secrets
        .put("source", &req.source_id.to_string(), bytes.as_bytes())
        .map_err(|_| Failure::new(Failure::INTERNAL, "failed to store source secret"))?;
    Ok(PutSourceSecretAnswer {})
}

async fn handle_delete_secret(
    context: &FeatureContext,
    req: DeleteSourceSecret,
) -> Result<DeleteSourceSecretAnswer, Failure> {
    let deleted = context
        .secrets
        .delete("source", &req.source_id.to_string())
        .map_err(|_| Failure::new(Failure::INTERNAL, "failed to delete source secret"))?;
    Ok(DeleteSourceSecretAnswer { deleted })
}

struct NdjsonDiscoverSink<'a> {
    incoming: &'a Incoming<DiscoverSource>,
    buffer: Vec<u8>,
    tables_discovered: u64,
    last_emitted_at: Instant,
    last_emitted_count: u64,
}

impl<'a> NdjsonDiscoverSink<'a> {
    fn new(incoming: &'a Incoming<DiscoverSource>) -> Self {
        Self {
            incoming,
            buffer: Vec::with_capacity(NDJSON_BATCH_BYTES),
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
            let mut line = serde_json::to_vec(&table).map_err(|_| {
                ConnectorError::invalid_config("failed to serialize discovered table")
            })?;
            line.push(b'\n');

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
    ensure_no_secret_keys_in_config(&*connector, &req.config)?;
    connector
        .validate_config(&req.config)
        .map_err(ConnectorError::to_failure)?;
    let secrets = load_saved_secrets(context, req.source_id)?;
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
