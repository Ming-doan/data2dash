//! [`ResultSink`] writing query columns and bounded JSON rows into a [`ResultWriter`].

use std::sync::{Arc, Mutex};

use data2dash_protocol::{
    queries::{CutReason, QueryColumn},
    sources::ConnectorErrorCode,
};
use futures_util::future::BoxFuture;
use tokio::sync::watch;

use crate::connectors::{
    ConnectorError,
    result::{Flow, OverLimit, ResultLimits, ResultSink, RowBudget, check_columns},
};

use super::store::{ResultStore, ResultWriter, StoreError};

/// Live counters shared between [`FileResultSink`] and the query engine.
#[derive(Debug, Default)]
pub struct SinkStats {
    pub ready_rows: u64,
    pub bytes: u64,
    pub cut: Option<CutReason>,
    pub storage_error: Option<StoreError>,
}

/// Shared handle to observe streaming progress while the query task runs without missing signals.
#[derive(Clone)]
pub struct SinkProgress {
    inner: Arc<SinkProgressInner>,
}

struct SinkProgressInner {
    stats: Mutex<SinkStats>,
    ready_tx: watch::Sender<u64>,
}

impl Default for SinkProgress {
    fn default() -> Self {
        let (ready_tx, _) = watch::channel(0u64);
        Self {
            inner: Arc::new(SinkProgressInner {
                stats: Mutex::new(SinkStats::default()),
                ready_tx,
            }),
        }
    }
}

impl SinkProgress {
    #[must_use]
    pub fn snapshot(&self) -> (u64, u64, Option<CutReason>, Option<StoreError>) {
        let s = self.inner.stats.lock().expect("sink stats poisoned");
        (s.ready_rows, s.bytes, s.cut, s.storage_error.clone())
    }

    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.ready_tx.subscribe()
    }

    fn update(&self, rows: u64, bytes: u64, cut: Option<CutReason>) {
        let mut s = self.inner.stats.lock().expect("sink stats poisoned");
        s.ready_rows = rows;
        s.bytes = bytes;
        s.cut = cut;
        drop(s);
        let _ = self.inner.ready_tx.send(rows);
    }

    fn set_storage_error(&self, err: StoreError) {
        let mut s = self.inner.stats.lock().expect("sink stats poisoned");
        s.storage_error = Some(err);
    }
}

/// Streams connector output through [`RowBudget`] into an owner-only `.part` result file.
pub struct FileResultSink {
    budget: RowBudget,
    writer: Option<ResultWriter>,
    progress: SinkProgress,
    columns_seen: bool,
}

impl FileResultSink {
    pub fn create(
        store: &ResultStore,
        project_id: uuid::Uuid,
        run_id: uuid::Uuid,
        max_rows: u64,
        max_bytes: u64,
        progress: SinkProgress,
    ) -> Result<Self, StoreError> {
        let writer = store.create(project_id, run_id)?;
        Ok(Self {
            budget: RowBudget::new(ResultLimits {
                max_rows,
                max_bytes,
                over: OverLimit::Cut,
            }),
            writer: Some(writer),
            progress,
            columns_seen: false,
        })
    }

    /// Commits the finished `.part` file as `.ndjson`.
    pub fn finish(mut self) -> Result<(), StoreError> {
        if let Some(writer) = self.writer.take() {
            if !self.columns_seen {
                let mut writer = writer;
                writer.write_header(&[])?;
                writer.finish()?;
            } else {
                writer.finish()?;
            }
        }
        Ok(())
    }

    /// Deletes any incomplete `.part` file when the run did not finish cleanly.
    pub fn abort(mut self) {
        if let Some(writer) = self.writer.take() {
            writer.abort();
        }
    }
}

impl ResultSink for FileResultSink {
    fn columns<'a>(
        &'a mut self,
        columns: Vec<QueryColumn>,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            check_columns(&columns)?;
            let Some(writer) = self.writer.as_mut() else {
                return Err(ConnectorError::new(
                    ConnectorErrorCode::Internal,
                    "result writer is closed",
                ));
            };
            if let Err(err) = writer.write_header(&columns) {
                self.progress.set_storage_error(err);
                return Err(ConnectorError::new(
                    ConnectorErrorCode::Internal,
                    "failed to store query result",
                ));
            }
            self.columns_seen = true;
            Ok(())
        })
    }

    fn row_byte_cap(&self) -> usize {
        self.budget.row_byte_cap()
    }

    fn row_json<'a>(
        &'a mut self,
        json_line: &'a [u8],
    ) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
        Box::pin(async move {
            let flow = self.budget.admit(json_line.len() as u64)?;
            if flow == Flow::Stop {
                self.progress
                    .update(self.budget.rows(), self.budget.bytes(), self.budget.cut());
                return Ok(Flow::Stop);
            }
            let Some(writer) = self.writer.as_mut() else {
                return Err(ConnectorError::new(
                    ConnectorErrorCode::Internal,
                    "result writer is closed",
                ));
            };
            if let Err(err) = writer.write_row_line(json_line) {
                self.progress.set_storage_error(err);
                return Err(ConnectorError::new(
                    ConnectorErrorCode::Internal,
                    "failed to store query result",
                ));
            }
            self.progress
                .update(self.budget.rows(), self.budget.bytes(), self.budget.cut());
            Ok(Flow::More)
        })
    }

    fn row_exceeded_cap<'a>(&'a mut self) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
        Box::pin(async move {
            let flow = self.budget.on_row_exceeded_cap()?;
            self.progress
                .update(self.budget.rows(), self.budget.bytes(), self.budget.cut());
            Ok(flow)
        })
    }
}

#[cfg(test)]
mod tests {
    use data2dash_protocol::sources::CanonicalType;
    use uuid::Uuid;

    use super::super::store::tests::TestDir;
    use super::*;

    fn one_col() -> Vec<QueryColumn> {
        vec![QueryColumn {
            name: "v".to_owned(),
            data_type: "int".to_owned(),
            canonical_type: CanonicalType::Int64,
            precision: None,
            scale: None,
        }]
    }

    #[tokio::test]
    async fn sink_enforces_budget_and_commits_on_finish() {
        let tmp = TestDir::new();
        let store = ResultStore::open(tmp.path().join("results")).unwrap();
        let project_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();
        let progress = SinkProgress::default();
        let mut sink =
            FileResultSink::create(&store, project_id, run_id, 2, 1024, progress.clone()).unwrap();

        sink.columns(one_col()).await.unwrap();
        assert_eq!(sink.row_json(b"[1]\n").await.unwrap(), Flow::More);
        assert_eq!(sink.row_json(b"[2]\n").await.unwrap(), Flow::More);
        assert_eq!(sink.row_json(b"[3]\n").await.unwrap(), Flow::Stop);
        sink.finish().unwrap();

        let (rows, bytes, cut, err) = progress.snapshot();
        assert_eq!(rows, 2);
        assert_eq!(bytes, 8);
        assert_eq!(cut, Some(CutReason::Rows));
        assert!(err.is_none());

        let page = store.open_page(project_id, run_id, 0, 10).unwrap();
        assert_eq!(page.page.count, 2);
        assert!(page.page.complete);
    }

    #[tokio::test]
    async fn sink_abort_deletes_partial_file() {
        let tmp = TestDir::new();
        let store = ResultStore::open(tmp.path().join("results")).unwrap();
        let project_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();
        let progress = SinkProgress::default();
        let mut sink =
            FileResultSink::create(&store, project_id, run_id, 10, 1024, progress).unwrap();

        sink.columns(one_col()).await.unwrap();
        sink.row_json(b"[1]\n").await.unwrap();
        sink.abort();

        assert!(!store.result_path(project_id, run_id).exists());
        assert!(matches!(
            store.open_page(project_id, run_id, 0, 10),
            Err(StoreError::NotFound)
        ));
    }

    #[tokio::test]
    async fn progress_watch_never_loses_update_emitted_before_await() {
        let tmp = TestDir::new();
        let store = ResultStore::open(tmp.path().join("results")).unwrap();
        let project_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();
        let progress = SinkProgress::default();
        let mut rx = progress.subscribe();

        let mut sink =
            FileResultSink::create(&store, project_id, run_id, 10, 1024, progress.clone()).unwrap();
        sink.columns(one_col()).await.unwrap();
        sink.row_json(b"[1]\n").await.unwrap();

        // Update arrived BEFORE awaiting rx.changed(); watch retains it instead of dropping it.
        tokio::time::timeout(std::time::Duration::from_millis(50), rx.changed())
            .await
            .expect("watch channel must retain update sent prior to awaiting")
            .unwrap();
        assert_eq!(*rx.borrow(), 1);
        sink.finish().unwrap();
    }
}
