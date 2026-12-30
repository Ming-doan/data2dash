//! Runner-private NDJSON result file store with atomic writes, retention eviction, and safe
//! concurrent page reads.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use data2dash_protocol::queries::{
    MAX_PAGE_BYTES, MAX_PAGE_ROWS, QueryColumn, ResultHeader, RowsPage, RunError,
};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use uuid::Uuid;

pub const DEFAULT_RESULT_TTL: Duration = Duration::from_secs(3600);
pub const DEFAULT_MAX_RESULTS_PER_PROJECT: usize = 20;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_EXPIRED_HISTORY: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreConfig {
    pub ttl: Duration,
    pub max_results_per_project: usize,
    pub max_total_bytes: u64,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_RESULT_TTL,
            max_results_per_project: DEFAULT_MAX_RESULTS_PER_PROJECT,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    InvalidArgument(String),
    #[error("query result was not found")]
    NotFound,
    #[error("query result has expired")]
    Expired,
    #[error("{0}")]
    Internal(String),
}

impl StoreError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidArgument(_) => "invalid_argument",
            Self::NotFound => "result_not_found",
            Self::Expired => "result_expired",
            Self::Internal(_) => "internal_error",
        }
    }

    #[must_use]
    pub fn to_run_error(&self) -> RunError {
        RunError {
            code: self.code().to_owned(),
            message: self.to_string(),
            position: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ResultKey {
    project_id: Uuid,
    run_id: Uuid,
}

enum EntryState {
    Writing,
    Ready { finished_at: Instant },
}

struct ResultEntry {
    path: PathBuf,
    state: EntryState,
    bytes: u64,
    ready_rows: u64,
    header_end: Option<u64>,
    /// Byte offsets marking row boundaries: row `i` is `row_offsets[i]..row_offsets[i + 1]`.
    row_offsets: Vec<u64>,
    active_readers: usize,
    evicted: bool,
}

struct DeferredDelete {
    path: PathBuf,
    active_readers: usize,
}

struct StoreInner {
    root: PathBuf,
    config: StoreConfig,
    entries: HashMap<ResultKey, ResultEntry>,
    /// FIFO of finished results (oldest first) for fast TTL / count / byte-cap eviction.
    finished_order: VecDeque<ResultKey>,
    finished_total_bytes: u64,
    expired_set: HashSet<ResultKey>,
    expired_order: VecDeque<ResultKey>,
    deferred_deletes: HashMap<ResultKey, DeferredDelete>,
    #[cfg(test)]
    fail_write_after_bytes: Option<u64>,
}

impl StoreInner {
    fn record_expired(&mut self, key: ResultKey) {
        if self.expired_set.insert(key) {
            self.expired_order.push_back(key);
            while self.expired_order.len() > MAX_EXPIRED_HISTORY {
                if let Some(old) = self.expired_order.pop_front() {
                    self.expired_set.remove(&old);
                }
            }
        }
    }

    fn finish_or_defer_remove(&mut self, key: ResultKey, mut entry: ResultEntry) {
        entry.evicted = true;
        if entry.active_readers == 0 {
            let _ = fs::remove_file(&entry.path);
        } else {
            self.deferred_deletes.insert(
                key,
                DeferredDelete {
                    path: entry.path,
                    active_readers: entry.active_readers,
                },
            );
        }
    }

    fn evict_key(&mut self, key: ResultKey, mark_expired: bool) -> bool {
        let Some(entry) = self.entries.remove(&key) else {
            return false;
        };
        if matches!(entry.state, EntryState::Ready { .. }) {
            self.finished_total_bytes = self.finished_total_bytes.saturating_sub(entry.bytes);
        }
        if mark_expired {
            self.record_expired(key);
        }
        self.finish_or_defer_remove(key, entry);
        true
    }

    fn cleanup(&mut self, now: Instant) -> usize {
        let mut evicted_count = 0;

        // 1. Expire finished results older than TTL.
        while let Some(&front_key) = self.finished_order.front() {
            match self.entries.get(&front_key) {
                Some(entry) => match entry.state {
                    EntryState::Ready { finished_at } => {
                        if now.saturating_duration_since(finished_at) >= self.config.ttl {
                            self.finished_order.pop_front();
                            if self.evict_key(front_key, true) {
                                evicted_count += 1;
                            }
                        } else {
                            break;
                        }
                    }
                    EntryState::Writing => {
                        self.finished_order.pop_front();
                    }
                },
                None => {
                    self.finished_order.pop_front();
                }
            }
        }

        // 2. Enforce max finished results per project (oldest first).
        let mut per_project: HashMap<Uuid, usize> = HashMap::new();
        for &key in &self.finished_order {
            if let Some(entry) = self.entries.get(&key)
                && matches!(entry.state, EntryState::Ready { .. })
            {
                *per_project.entry(key.project_id).or_default() += 1;
            }
        }

        let mut remaining_order = VecDeque::with_capacity(self.finished_order.len());
        while let Some(key) = self.finished_order.pop_front() {
            let Some(count) = per_project.get_mut(&key.project_id) else {
                continue;
            };
            if *count > self.config.max_results_per_project {
                *count -= 1;
                if self.evict_key(key, true) {
                    evicted_count += 1;
                }
            } else {
                remaining_order.push_back(key);
            }
        }
        self.finished_order = remaining_order;

        // 3. Enforce max total bytes across finished results on the runner (oldest first).
        while self.finished_total_bytes > self.config.max_total_bytes {
            let Some(key) = self.finished_order.pop_front() else {
                break;
            };
            if self.evict_key(key, true) {
                evicted_count += 1;
            }
        }

        evicted_count
    }
}

/// Manages runner-only result NDJSON files under `<state>/results`.
#[derive(Clone)]
pub struct ResultStore {
    inner: Arc<Mutex<StoreInner>>,
}

impl ResultStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        Self::with_config(root, StoreConfig::default())
    }

    pub fn with_config(root: impl Into<PathBuf>, config: StoreConfig) -> Result<Self, StoreError> {
        let root = root.into();
        ensure_private_dir(&root)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(StoreInner {
                root,
                config,
                entries: HashMap::new(),
                finished_order: VecDeque::new(),
                finished_total_bytes: 0,
                expired_set: HashSet::new(),
                expired_order: VecDeque::new(),
                deferred_deletes: HashMap::new(),
                #[cfg(test)]
                fail_write_after_bytes: None,
            })),
        })
    }

    #[must_use]
    pub fn root(&self) -> PathBuf {
        self.inner
            .lock()
            .expect("result store mutex poisoned")
            .root
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn set_fail_write_after(&self, bytes: Option<u64>) {
        self.inner
            .lock()
            .expect("result store mutex poisoned")
            .fail_write_after_bytes = bytes;
    }

    /// Scans the results directory on runner startup, deleting incomplete `.part` files,
    /// indexing finished `.ndjson` files, and applying TTL and retention caps.
    pub fn recover(&self) -> Result<(), StoreError> {
        let (root, ttl) = {
            let inner = self.inner.lock().expect("result store mutex poisoned");
            (inner.root.clone(), inner.config.ttl)
        };
        ensure_private_dir(&root)?;

        let system_now = SystemTime::now();
        let now = Instant::now();
        let mut recovered: Vec<(SystemTime, ResultKey, ResultEntry)> = Vec::new();
        let mut expired_keys: Vec<ResultKey> = Vec::new();

        let project_dirs = fs::read_dir(&root)
            .map_err(|e| StoreError::Internal(format!("cannot read results directory: {e}")))?;

        for dir_entry in project_dirs {
            let dir_entry = match dir_entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = dir_entry.path();
            if !dir_entry.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = fs::remove_file(&path);
                continue;
            }
            let Some(project_id) = dir_entry
                .file_name()
                .to_str()
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                let _ = fs::remove_dir_all(&path);
                continue;
            };
            let _ = fs::set_permissions(&path, Permissions::from_mode(0o700));

            let Ok(files) = fs::read_dir(&path) else {
                continue;
            };
            for file_entry in files {
                let Ok(file_entry) = file_entry else {
                    continue;
                };
                let file_path = file_entry.path();
                let Some(file_name) = file_entry.file_name().to_str().map(str::to_owned) else {
                    let _ = fs::remove_file(&file_path);
                    continue;
                };
                if file_name.ends_with(".part") {
                    let _ = fs::remove_file(&file_path);
                    continue;
                }
                let Some(stem) = file_name.strip_suffix(".ndjson") else {
                    let _ = fs::remove_file(&file_path);
                    continue;
                };
                let Ok(run_id) = Uuid::parse_str(stem) else {
                    let _ = fs::remove_file(&file_path);
                    continue;
                };

                let Ok(meta) = fs::metadata(&file_path) else {
                    continue;
                };
                let mtime = meta.modified().unwrap_or(system_now);
                let age = system_now.duration_since(mtime).unwrap_or_default();
                let key = ResultKey { project_id, run_id };
                if age >= ttl {
                    let _ = fs::remove_file(&file_path);
                    expired_keys.push(key);
                    continue;
                }

                let Ok(indexed) = index_finished_file(&file_path, meta.len()) else {
                    let _ = fs::remove_file(&file_path);
                    continue;
                };
                let _ = fs::set_permissions(&file_path, Permissions::from_mode(0o600));
                let finished_at = now.checked_sub(age).unwrap_or(now);
                recovered.push((
                    mtime,
                    key,
                    ResultEntry {
                        path: file_path,
                        state: EntryState::Ready { finished_at },
                        bytes: meta.len(),
                        ready_rows: indexed.ready_rows,
                        header_end: Some(indexed.header_end),
                        row_offsets: indexed.row_offsets,
                        active_readers: 0,
                        evicted: false,
                    },
                ));
            }
        }

        recovered.sort_by_key(|(mtime, _, _)| *mtime);

        let mut inner = self.inner.lock().expect("result store mutex poisoned");
        for key in expired_keys {
            inner.record_expired(key);
        }
        for (_, key, entry) in recovered {
            if inner.entries.contains_key(&key) {
                continue;
            }
            inner.finished_total_bytes = inner.finished_total_bytes.saturating_add(entry.bytes);
            inner.finished_order.push_back(key);
            inner.entries.insert(key, entry);
        }
        inner.cleanup(now);
        Ok(())
    }

    /// Creates a new `.part` result writer for `(project_id, run_id)`.
    pub fn create(&self, project_id: Uuid, run_id: Uuid) -> Result<ResultWriter, StoreError> {
        let root = {
            let inner = self.inner.lock().expect("result store mutex poisoned");
            inner.root.clone()
        };
        let project_dir = root.join(project_id.to_string());
        ensure_private_dir(&project_dir)?;

        let final_path = project_dir.join(format!("{run_id}.ndjson"));
        let part_path = project_dir.join(format!("{run_id}.ndjson.part"));

        // Ensure stale orphaned .part cannot block a fresh attempt unless active.
        let key = ResultKey { project_id, run_id };
        {
            let mut inner = self.inner.lock().expect("result store mutex poisoned");
            if inner.entries.contains_key(&key) {
                return Err(StoreError::Internal(
                    "duplicate result writer for run".to_owned(),
                ));
            }
            inner.expired_set.remove(&key);
        }

        let _ = fs::remove_file(&part_path);
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&part_path)
            .map_err(|e| StoreError::Internal(format!("cannot create result file: {e}")))?;
        fs::set_permissions(&part_path, Permissions::from_mode(0o600))
            .map_err(|e| StoreError::Internal(format!("cannot secure result file: {e}")))?;

        let fail_after = {
            let mut inner = self.inner.lock().expect("result store mutex poisoned");
            inner.entries.insert(
                key,
                ResultEntry {
                    path: part_path.clone(),
                    state: EntryState::Writing,
                    bytes: 0,
                    ready_rows: 0,
                    header_end: None,
                    row_offsets: Vec::new(),
                    active_readers: 0,
                    evicted: false,
                },
            );
            #[cfg(test)]
            let fail = inner.fail_write_after_bytes;
            #[cfg(not(test))]
            let fail = None;
            fail
        };

        Ok(ResultWriter {
            store: Arc::clone(&self.inner),
            key,
            part_path,
            final_path,
            file: Some(file),
            written_bytes: 0,
            finished: false,
            fail_after_bytes: fail_after,
        })
    }

    /// Opens one bounded page of rows from `(project_id, run_id)`.
    ///
    /// Keeps an open file descriptor and reader lease on the entry so concurrent expiry or
    /// retention eviction never cuts off the active read.
    pub fn open_page(
        &self,
        project_id: Uuid,
        run_id: Uuid,
        offset: u64,
        limit: u32,
    ) -> Result<OpenedPage, StoreError> {
        if limit == 0 || limit > MAX_PAGE_ROWS {
            return Err(StoreError::InvalidArgument(format!(
                "page limit must be between 1 and {MAX_PAGE_ROWS}"
            )));
        }

        let key = ResultKey { project_id, run_id };
        let now = Instant::now();
        let mut inner = self.inner.lock().expect("result store mutex poisoned");
        inner.cleanup(now);

        if inner.expired_set.contains(&key) {
            return Err(StoreError::Expired);
        }

        let Some(entry) = inner.entries.get_mut(&key) else {
            return Err(StoreError::NotFound);
        };

        let complete = matches!(entry.state, EntryState::Ready { .. });
        let ready = entry.ready_rows;
        let avail = ready.saturating_sub(offset);
        let max_rows = avail.min(u64::from(limit));

        let mut count: u32 = 0;
        let mut page_bytes: usize = 0;
        let start_idx = offset as usize;

        if max_rows > 0 {
            for idx in start_idx..(start_idx + max_rows as usize) {
                let row_start = entry.row_offsets[idx];
                let row_end = entry.row_offsets[idx + 1];
                let row_len = (row_end - row_start) as usize;
                if count > 0 && page_bytes.saturating_add(row_len) > MAX_PAGE_BYTES {
                    break;
                }
                page_bytes = page_bytes.saturating_add(row_len);
                count += 1;
            }
        }

        let end_offset = offset.saturating_add(u64::from(count));
        let next_offset = if !complete || end_offset < ready {
            Some(end_offset)
        } else {
            None
        };

        let header_end = entry.header_end;
        let rows_range = if count > 0 {
            let start = entry.row_offsets[start_idx];
            let end = entry.row_offsets[start_idx + count as usize];
            Some((start, end - start))
        } else {
            None
        };

        let mut file = File::open(&entry.path).map_err(|e| {
            StoreError::Internal(format!("cannot open query result for reading: {e}"))
        })?;
        entry.active_readers += 1;
        drop(inner);

        let guard = ReadGuard {
            store: Arc::clone(&self.inner),
            key,
        };

        let header = match header_end {
            Some(end) => {
                let mut buf = vec![0u8; end as usize];
                if let Err(e) = file
                    .seek(SeekFrom::Start(0))
                    .and_then(|_| file.read_exact(&mut buf))
                {
                    return Err(StoreError::Internal(format!(
                        "cannot read query result header: {e}"
                    )));
                }
                buf
            }
            None => b"{\"columns\":[]}\n".to_vec(),
        };

        let remaining_row_bytes = match rows_range {
            Some((start, len)) => {
                if let Err(e) = file.seek(SeekFrom::Start(start)) {
                    return Err(StoreError::Internal(format!(
                        "cannot seek query result rows: {e}"
                    )));
                }
                len
            }
            None => 0,
        };

        Ok(OpenedPage {
            page: RowsPage {
                count,
                next_offset,
                ready,
                complete,
            },
            header,
            header_pos: 0,
            file: if remaining_row_bytes > 0 {
                Some(file)
            } else {
                None
            },
            remaining_row_bytes,
            _guard: guard,
        })
    }

    pub fn cleanup(&self) -> usize {
        self.inner
            .lock()
            .expect("result store mutex poisoned")
            .cleanup(Instant::now())
    }

    /// Deletes any unfinished `.part` entry for `(project_id, run_id)` without affecting
    /// already committed finished results.
    pub fn abort_writing(&self, project_id: Uuid, run_id: Uuid) {
        let key = ResultKey { project_id, run_id };
        let mut inner = self.inner.lock().expect("result store mutex poisoned");
        if matches!(
            inner.entries.get(&key),
            Some(entry) if matches!(entry.state, EntryState::Writing)
        ) {
            inner.evict_key(key, false);
        }
    }

    #[must_use]
    pub fn contains_ready(&self, project_id: Uuid, run_id: Uuid) -> bool {
        let key = ResultKey { project_id, run_id };
        let inner = self.inner.lock().expect("result store mutex poisoned");
        matches!(
            inner.entries.get(&key),
            Some(entry) if matches!(entry.state, EntryState::Ready { .. })
        )
    }

    #[must_use]
    pub fn result_path(&self, project_id: Uuid, run_id: Uuid) -> PathBuf {
        self.root()
            .join(project_id.to_string())
            .join(format!("{run_id}.ndjson"))
    }
}

/// Active writer to `<state>/results/<project_id>/<run_id>.ndjson.part`.
///
/// Dropping without [`Self::finish`] deletes the `.part` file so crashes, cancellations,
/// errors, and full-disk failures leave nothing behind that counts as a result.
pub struct ResultWriter {
    store: Arc<Mutex<StoreInner>>,
    key: ResultKey,
    part_path: PathBuf,
    final_path: PathBuf,
    file: Option<File>,
    written_bytes: u64,
    finished: bool,
    fail_after_bytes: Option<u64>,
}

impl ResultWriter {
    pub fn write_header(&mut self, columns: &[QueryColumn]) -> Result<(), StoreError> {
        let mut line = serde_json::to_vec(&ResultHeader {
            columns: columns.to_vec(),
        })
        .map_err(|e| StoreError::Internal(format!("cannot encode result header: {e}")))?;
        line.push(b'\n');

        if let Err(err) = self.write_all_checked(&line) {
            self.cleanup_failed_write();
            return Err(err);
        }

        let end = line.len() as u64;
        let mut inner = self.store.lock().expect("result store mutex poisoned");
        if let Some(entry) = inner.entries.get_mut(&self.key) {
            entry.header_end = Some(end);
            entry.bytes = end;
            entry.row_offsets.clear();
            entry.row_offsets.push(end);
        }
        Ok(())
    }

    pub fn write_row_line(&mut self, json_line: &[u8]) -> Result<(), StoreError> {
        if let Err(err) = self.write_all_checked(json_line) {
            self.cleanup_failed_write();
            return Err(err);
        }

        let len = json_line.len() as u64;
        let mut inner = self.store.lock().expect("result store mutex poisoned");
        if let Some(entry) = inner.entries.get_mut(&self.key) {
            if entry.header_end.is_none() {
                // Defensive default if a row arrives before header.
                entry.header_end = Some(0);
                entry.row_offsets.push(0);
            }
            let next_offset = entry.bytes.saturating_add(len);
            entry.bytes = next_offset;
            entry.ready_rows += 1;
            entry.row_offsets.push(next_offset);
        }
        Ok(())
    }

    /// Commits `.part` to `.ndjson` and applies retention caps.
    pub fn finish(mut self) -> Result<PathBuf, StoreError> {
        let ready_rows = {
            let inner = self.store.lock().expect("result store mutex poisoned");
            inner
                .entries
                .get(&self.key)
                .map_or(0, |entry| entry.ready_rows)
        };
        let footer = serde_json::to_vec(&ResultFooter { rows: ready_rows })
            .map_err(|e| StoreError::Internal(format!("cannot encode result footer: {e}")))?;
        let mut footer_line = footer;
        footer_line.push(b'\n');
        if let Err(err) = self.write_all_checked(&footer_line) {
            self.cleanup_failed_write();
            return Err(err);
        }

        let Some(mut file) = self.file.take() else {
            return Err(StoreError::Internal(
                "result writer already closed".to_owned(),
            ));
        };
        if let Err(err) = file.flush().and_then(|()| file.sync_all()) {
            drop(file);
            self.cleanup_failed_write();
            return Err(StoreError::Internal(format!(
                "failed to sync query result: {err}"
            )));
        }
        drop(file);

        let now = Instant::now();
        let mut inner = self.store.lock().expect("result store mutex poisoned");
        if let Err(err) = fs::rename(&self.part_path, &self.final_path) {
            inner.evict_key(self.key, false);
            return Err(StoreError::Internal(format!(
                "failed to finalize query result: {err}"
            )));
        }
        let _ = fs::set_permissions(&self.final_path, Permissions::from_mode(0o600));

        let mut finished_bytes = None;
        if let Some(entry) = inner.entries.get_mut(&self.key) {
            entry.bytes = entry.bytes.saturating_add(footer_line.len() as u64);
            entry.path = self.final_path.clone();
            entry.state = EntryState::Ready { finished_at: now };
            finished_bytes = Some(entry.bytes);
        }
        if let Some(entry_bytes) = finished_bytes {
            inner.finished_total_bytes = inner.finished_total_bytes.saturating_add(entry_bytes);
            inner.finished_order.push_back(self.key);
        }
        inner.cleanup(now);
        self.finished = true;
        Ok(self.final_path.clone())
    }

    pub fn abort(mut self) {
        self.cleanup_failed_write();
    }

    fn write_all_checked(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        if let Some(limit) = self.fail_after_bytes
            && self.written_bytes.saturating_add(bytes.len() as u64) > limit
        {
            return Err(StoreError::Internal(
                "failed to write query result: simulated storage full".to_owned(),
            ));
        }

        let Some(file) = self.file.as_mut() else {
            return Err(StoreError::Internal("result writer is closed".to_owned()));
        };
        file.write_all(bytes).map_err(|err| {
            let reason = if err.kind() == ErrorKind::StorageFull {
                "no space left on device"
            } else {
                "write failed"
            };
            StoreError::Internal(format!("failed to write query result: {reason}"))
        })?;
        self.written_bytes = self.written_bytes.saturating_add(bytes.len() as u64);
        Ok(())
    }

    fn cleanup_failed_write(&mut self) {
        self.finished = true;
        self.file.take();
        let mut inner = self.store.lock().expect("result store mutex poisoned");
        inner.evict_key(self.key, false);
        let _ = fs::remove_file(&self.part_path);
    }
}

impl Drop for ResultWriter {
    fn drop(&mut self) {
        if !self.finished {
            self.cleanup_failed_write();
        }
    }
}

struct ReadGuard {
    store: Arc<Mutex<StoreInner>>,
    key: ResultKey,
}

impl Drop for ReadGuard {
    fn drop(&mut self) {
        let mut inner = self.store.lock().expect("result store mutex poisoned");
        if let Some(entry) = inner.entries.get_mut(&self.key) {
            entry.active_readers = entry.active_readers.saturating_sub(1);
            return;
        }
        if let Some(deferred) = inner.deferred_deletes.get_mut(&self.key) {
            deferred.active_readers = deferred.active_readers.saturating_sub(1);
            if deferred.active_readers == 0 {
                let path = deferred.path.clone();
                inner.deferred_deletes.remove(&self.key);
                drop(inner);
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// An opened result page keeping an active read lease so concurrent eviction cannot truncate or
/// delete its data before reading finishes.
pub struct OpenedPage {
    pub page: RowsPage,
    header: Vec<u8>,
    header_pos: usize,
    file: Option<File>,
    remaining_row_bytes: u64,
    _guard: ReadGuard,
}

impl OpenedPage {
    /// Reads the next chunk (up to `max_bytes`), starting with line 1 ([`ResultHeader`]) followed
    /// by the row lines in `[offset .. offset + count)`.
    pub fn next_chunk(&mut self, max_bytes: usize) -> Result<Option<Vec<u8>>, StoreError> {
        if max_bytes == 0 {
            return Err(StoreError::InvalidArgument(
                "chunk size must be positive".to_owned(),
            ));
        }

        let header_left = self.header.len().saturating_sub(self.header_pos);
        if header_left == 0 && self.remaining_row_bytes == 0 {
            return Ok(None);
        }

        let mut out = Vec::with_capacity(
            max_bytes.min(header_left.saturating_add(self.remaining_row_bytes as usize)),
        );

        if header_left > 0 {
            let take = header_left.min(max_bytes);
            out.extend_from_slice(&self.header[self.header_pos..self.header_pos + take]);
            self.header_pos += take;
        }

        while out.len() < max_bytes && self.remaining_row_bytes > 0 {
            let Some(file) = self.file.as_mut() else {
                break;
            };
            let room = max_bytes - out.len();
            let want = (room as u64).min(self.remaining_row_bytes) as usize;
            let start = out.len();
            out.resize(start + want, 0);
            let read = file.read(&mut out[start..]).map_err(|e| {
                StoreError::Internal(format!("cannot read query result chunk: {e}"))
            })?;
            out.truncate(start + read);
            if read == 0 {
                return Err(StoreError::Internal(
                    "unexpected end of query result file".to_owned(),
                ));
            }
            self.remaining_row_bytes -= read as u64;
        }

        Ok(Some(out))
    }

    pub fn read_all_bytes(mut self) -> Result<Vec<u8>, StoreError> {
        let mut all = Vec::new();
        while let Some(chunk) = self.next_chunk(256 * 1024)? {
            all.extend_from_slice(&chunk);
        }
        Ok(all)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultFooter {
    rows: u64,
}

struct IndexedFile {
    ready_rows: u64,
    header_end: u64,
    row_offsets: Vec<u64>,
}

fn index_finished_file(path: &Path, total_len: u64) -> Result<IndexedFile, StoreError> {
    if total_len == 0 {
        return Err(StoreError::Internal("empty result file".to_owned()));
    }
    let file = File::open(path)
        .map_err(|e| StoreError::Internal(format!("cannot open recovered result: {e}")))?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);

    let mut pos: u64 = 0;
    let mut last_byte: u8 = 0;
    let mut line_ends: Vec<u64> = Vec::new();

    loop {
        let buf = reader
            .fill_buf()
            .map_err(|e| StoreError::Internal(format!("cannot scan recovered result: {e}")))?;
        if buf.is_empty() {
            break;
        }
        let chunk_len = buf.len();
        last_byte = buf[chunk_len - 1];
        for (i, &byte) in buf.iter().enumerate() {
            if byte == b'\n' {
                line_ends.push(pos + (i as u64) + 1);
            }
        }
        pos += chunk_len as u64;
        reader.consume(chunk_len);
    }

    if pos != total_len || last_byte != b'\n' {
        return Err(StoreError::Internal(
            "incomplete or truncated result file".to_owned(),
        ));
    }
    if line_ends.len() < 2 {
        return Err(StoreError::Internal(
            "corrupted result file without header or end marker".to_owned(),
        ));
    }

    let footer_start = line_ends[line_ends.len() - 2];
    let footer_end = line_ends[line_ends.len() - 1];
    let footer_len = footer_end.saturating_sub(footer_start);
    if footer_len == 0 || footer_len > 128 {
        return Err(StoreError::Internal(
            "corrupted result end marker".to_owned(),
        ));
    }

    let mut file = reader.into_inner();
    file.seek(SeekFrom::Start(footer_start))
        .map_err(|e| StoreError::Internal(format!("cannot seek result end marker: {e}")))?;
    let mut footer_buf = vec![0u8; footer_len as usize];
    file.read_exact(&mut footer_buf)
        .map_err(|e| StoreError::Internal(format!("cannot read result end marker: {e}")))?;
    let footer: ResultFooter = serde_json::from_slice(&footer_buf)
        .map_err(|_| StoreError::Internal("invalid result end marker".to_owned()))?;

    let actual_rows = (line_ends.len() - 2) as u64;
    if footer.rows != actual_rows {
        return Err(StoreError::Internal(
            "result row count does not match end marker".to_owned(),
        ));
    }

    let header_end = line_ends[0];
    line_ends.pop(); // Exclude the end-marker line from readable row offsets.
    Ok(IndexedFile {
        ready_rows: actual_rows,
        header_end,
        row_offsets: line_ends,
    })
}

fn ensure_private_dir(path: &Path) -> Result<(), StoreError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| StoreError::Internal(format!("cannot create results directory: {e}")))?;
    fs::set_permissions(path, Permissions::from_mode(0o700))
        .map_err(|e| StoreError::Internal(format!("cannot secure results directory: {e}")))?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::MetadataExt;

    use data2dash_protocol::sources::CanonicalType;

    use super::*;

    pub(crate) struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        pub(crate) fn new() -> Self {
            let path = std::env::temp_dir().join(format!("d2d-query-test-{}", Uuid::now_v7()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn tempdir() -> Result<TestDir, std::io::Error> {
        Ok(TestDir::new())
    }

    fn test_columns() -> Vec<QueryColumn> {
        vec![
            QueryColumn {
                name: "id".to_owned(),
                data_type: "integer".to_owned(),
                canonical_type: CanonicalType::Int64,
                precision: None,
                scale: None,
            },
            QueryColumn {
                name: "name".to_owned(),
                data_type: "text".to_owned(),
                canonical_type: CanonicalType::Text,
                precision: None,
                scale: None,
            },
        ]
    }

    fn write_sample_result(
        store: &ResultStore,
        project_id: Uuid,
        run_id: Uuid,
        rows: &[&str],
    ) -> PathBuf {
        let mut writer = store.create(project_id, run_id).unwrap();
        writer.write_header(&test_columns()).unwrap();
        for row in rows {
            writer.write_row_line(row.as_bytes()).unwrap();
        }
        writer.finish().unwrap()
    }

    #[test]
    fn result_dirs_and_files_are_owner_only() {
        let tmp = tempdir().unwrap();
        let results_root = tmp.path().join("state").join("results");
        let store = ResultStore::open(&results_root).unwrap();
        let project_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();

        let mut writer = store.create(project_id, run_id).unwrap();
        writer.write_header(&test_columns()).unwrap();
        writer.write_row_line(b"[1,\"alice\"]\n").unwrap();

        let part_path = results_root
            .join(project_id.to_string())
            .join(format!("{run_id}.ndjson.part"));
        assert_eq!(fs::metadata(&results_root).unwrap().mode() & 0o777, 0o700);
        assert_eq!(
            fs::metadata(results_root.join(project_id.to_string()))
                .unwrap()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(fs::metadata(&part_path).unwrap().mode() & 0o777, 0o600);

        let final_path = writer.finish().unwrap();
        assert!(!part_path.exists());
        assert_eq!(fs::metadata(&final_path).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn page_reads_work_while_file_grows_and_respect_caps() {
        let tmp = tempdir().unwrap();
        let store = ResultStore::open(tmp.path().join("results")).unwrap();
        let project_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();

        let mut writer = store.create(project_id, run_id).unwrap();
        writer.write_header(&test_columns()).unwrap();

        let p0 = store.open_page(project_id, run_id, 0, 10).unwrap();
        assert_eq!(p0.page.count, 0);
        assert_eq!(p0.page.ready, 0);
        assert!(!p0.page.complete);
        assert_eq!(p0.page.next_offset, Some(0));

        writer.write_row_line(b"[1,\"a\"]\n").unwrap();
        writer.write_row_line(b"[2,\"b\"]\n").unwrap();

        let p1 = store.open_page(project_id, run_id, 0, 1).unwrap();
        assert_eq!(p1.page.count, 1);
        assert_eq!(p1.page.ready, 2);
        assert!(!p1.page.complete);
        assert_eq!(p1.page.next_offset, Some(1));
        let bytes = p1.read_all_bytes().unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.ends_with("\n[1,\"a\"]\n"));

        writer.write_row_line(b"[3,\"c\"]\n").unwrap();
        writer.finish().unwrap();

        let p2 = store.open_page(project_id, run_id, 1, 10).unwrap();
        assert_eq!(p2.page.count, 2);
        assert_eq!(p2.page.ready, 3);
        assert!(p2.page.complete);
        assert_eq!(p2.page.next_offset, None);
    }

    #[test]
    fn oversized_row_past_one_mib_still_returns_one_row_page() {
        let tmp = tempdir().unwrap();
        let store = ResultStore::open(tmp.path().join("results")).unwrap();
        let project_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();

        let big_payload = "x".repeat(MAX_PAGE_BYTES + 128 * 1024);
        let big_row = format!("[1,\"{big_payload}\"]\n");

        let mut writer = store.create(project_id, run_id).unwrap();
        writer.write_header(&test_columns()).unwrap();
        writer.write_row_line(big_row.as_bytes()).unwrap();
        writer.write_row_line(b"[2,\"small\"]\n").unwrap();
        writer.finish().unwrap();

        let p1 = store.open_page(project_id, run_id, 0, 10).unwrap();
        assert_eq!(p1.page.count, 1);
        assert_eq!(p1.page.next_offset, Some(1));
        let content = p1.read_all_bytes().unwrap();
        assert!(content.len() > MAX_PAGE_BYTES);

        // Smaller rows stay bounded under MAX_PAGE_BYTES (>= 1 row).
        let p2 = store.open_page(project_id, run_id, 1, 10).unwrap();
        assert_eq!(p2.page.count, 1);
        assert_eq!(p2.page.next_offset, None);
    }

    #[test]
    fn restart_recover_deletes_part_files_and_keeps_finished_files() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("results");
        let project_id = Uuid::now_v7();
        let finished_id = Uuid::now_v7();
        let crashed_id = Uuid::now_v7();

        let store1 = ResultStore::open(&root).unwrap();
        write_sample_result(&store1, project_id, finished_id, &["[1,\"done\"]\n"]);
        let mut crashed_writer = store1.create(project_id, crashed_id).unwrap();
        crashed_writer.write_header(&test_columns()).unwrap();
        crashed_writer.write_row_line(b"[9,\"half\"]\n").unwrap();
        // Simulate SIGKILL / crash leaving .part on disk without running Drop.
        let part_path = crashed_writer.part_path.clone();
        std::mem::forget(crashed_writer);
        assert!(part_path.exists());

        let store2 = ResultStore::open(&root).unwrap();
        store2.recover().unwrap();
        assert!(!part_path.exists());
        assert!(store2.contains_ready(project_id, finished_id));

        let page = store2.open_page(project_id, finished_id, 0, 10).unwrap();
        assert_eq!(page.page.count, 1);
        assert!(page.page.complete);

        let missing = store2.open_page(project_id, crashed_id, 0, 10);
        assert!(matches!(missing, Err(StoreError::NotFound)));
    }

    #[tokio::test(start_paused = true)]
    async fn expired_and_evicted_results_return_expired_without_cutting_active_reader() {
        let tmp = tempdir().unwrap();
        let store = ResultStore::with_config(
            tmp.path().join("results"),
            StoreConfig {
                ttl: Duration::from_secs(60),
                max_results_per_project: 20,
                max_total_bytes: 1024 * 1024,
            },
        )
        .unwrap();
        let project_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();
        let path = write_sample_result(&store, project_id, run_id, &["[1,\"a\"]\n", "[2,\"b\"]\n"]);

        // Open a reader before expiry.
        let mut active_page = store.open_page(project_id, run_id, 0, 10).unwrap();
        // Read just the first chunk (partial read).
        let first_chunk = active_page.next_chunk(16).unwrap().unwrap();
        assert!(!first_chunk.is_empty());

        // Advance past TTL and run cleanup.
        tokio::time::advance(Duration::from_secs(61)).await;
        assert_eq!(store.cleanup(), 1);

        // New reads see result_expired.
        let new_read = store.open_page(project_id, run_id, 0, 10);
        assert!(matches!(new_read, Err(StoreError::Expired)));

        // Active reader continues to completion uninterrupted!
        let mut rest = first_chunk;
        while let Some(chunk) = active_page.next_chunk(64).unwrap() {
            rest.extend_from_slice(&chunk);
        }
        let body = String::from_utf8(rest).unwrap();
        assert!(body.contains("[1,\"a\"]\n[2,\"b\"]\n"));
        assert!(path.exists());
        drop(active_page);
        assert!(!path.exists());
    }

    #[test]
    fn retention_evicts_past_20_per_project_and_runner_byte_cap_oldest_first() {
        let tmp = tempdir().unwrap();
        let store = ResultStore::open(tmp.path().join("results")).unwrap();
        let p1 = Uuid::now_v7();
        let mut ids = Vec::new();
        for i in 0..21 {
            let run_id = Uuid::now_v7();
            ids.push(run_id);
            write_sample_result(&store, p1, run_id, &[&format!("[{i},\"row\"]\n")]);
        }
        assert!(matches!(
            store.open_page(p1, ids[0], 0, 10),
            Err(StoreError::Expired)
        ));
        assert!(store.contains_ready(p1, ids[1]));
        assert!(store.contains_ready(p1, ids[20]));

        // Byte-cap eviction across projects.
        let tmp2 = tempdir().unwrap();
        let small_store = ResultStore::with_config(
            tmp2.path().join("results"),
            StoreConfig {
                ttl: Duration::from_secs(3600),
                max_results_per_project: 20,
                max_total_bytes: 500,
            },
        )
        .unwrap();
        let p2 = Uuid::now_v7();
        let r1 = Uuid::now_v7();
        let r2 = Uuid::now_v7();
        let r3 = Uuid::now_v7();
        let payload = format!("[1,\"{}\"]\n", "a".repeat(120));
        write_sample_result(&small_store, p1, r1, &[&payload]);
        write_sample_result(&small_store, p2, r2, &[&payload]);
        write_sample_result(&small_store, p2, r3, &[&payload]);

        assert!(matches!(
            small_store.open_page(p1, r1, 0, 10),
            Err(StoreError::Expired)
        ));
        assert!(small_store.contains_ready(p2, r3));
    }

    #[test]
    fn write_failure_full_disk_returns_internal_error_and_removes_part() {
        let tmp = tempdir().unwrap();
        let store = ResultStore::open(tmp.path().join("results")).unwrap();
        let project_id = Uuid::now_v7();

        // Failure while writing header removes .part.
        let run1 = Uuid::now_v7();
        store.set_fail_write_after(Some(10));
        let mut writer1 = store.create(project_id, run1).unwrap();
        let err1 = writer1.write_header(&test_columns()).unwrap_err();
        assert_eq!(err1.code(), "internal_error");
        let part1 = tmp
            .path()
            .join("results")
            .join(project_id.to_string())
            .join(format!("{run1}.ndjson.part"));
        assert!(!part1.exists());
        assert!(!store.result_path(project_id, run1).exists());

        // Failure mid-stream after header + first row removes .part and leaves nothing readable.
        let run2 = Uuid::now_v7();
        store.set_fail_write_after(Some(260));
        let mut writer2 = store.create(project_id, run2).unwrap();
        writer2.write_header(&test_columns()).unwrap();
        writer2.write_row_line(b"[1,\"ok\"]\n").unwrap();
        let err2 = writer2
            .write_row_line(format!("[2,\"{}\"]\n", "a".repeat(200)).as_bytes())
            .unwrap_err();
        assert_eq!(err2.code(), "internal_error");

        let part2 = tmp
            .path()
            .join("results")
            .join(project_id.to_string())
            .join(format!("{run2}.ndjson.part"));
        assert!(!part2.exists());
        assert!(!store.result_path(project_id, run2).exists());
        assert!(matches!(
            store.open_page(project_id, run2, 0, 10),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn truncated_or_unterminated_finished_file_is_never_served_after_recover() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("results");
        let project_id = Uuid::now_v7();
        let ok_id = Uuid::now_v7();
        let cut_mid_id = Uuid::now_v7();
        let cut_line_id = Uuid::now_v7();

        let rows: Vec<String> = (0..1000).map(|i| format!("[{i},\"row-{i}\"]\n")).collect();
        let row_refs: Vec<&str> = rows.iter().map(String::as_str).collect();

        let store1 = ResultStore::open(&root).unwrap();
        let ok_path = write_sample_result(&store1, project_id, ok_id, &row_refs);
        let cut_mid_path = write_sample_result(&store1, project_id, cut_mid_id, &row_refs);
        let cut_line_path = write_sample_result(&store1, project_id, cut_line_id, &row_refs);

        // Cut mid-line.
        let mid_len = fs::metadata(&cut_mid_path).unwrap().len() / 2;
        fs::OpenOptions::new()
            .write(true)
            .open(&cut_mid_path)
            .unwrap()
            .set_len(mid_len)
            .unwrap();

        // Cut right on a line boundary before the {"rows":1000} end marker.
        let line_content = fs::read_to_string(&cut_line_path).unwrap();
        let boundary_bytes = line_content
            .lines()
            .take(501) // header + 500 rows
            .map(|l| l.len() + 1)
            .sum::<usize>() as u64;
        fs::OpenOptions::new()
            .write(true)
            .open(&cut_line_path)
            .unwrap()
            .set_len(boundary_bytes)
            .unwrap();

        let store2 = ResultStore::open(&root).unwrap();
        store2.recover().unwrap();

        assert!(ok_path.exists());
        assert!(!cut_mid_path.exists());
        assert!(!cut_line_path.exists());
        assert!(store2.contains_ready(project_id, ok_id));
        assert!(!store2.contains_ready(project_id, cut_mid_id));
        assert!(!store2.contains_ready(project_id, cut_line_id));

        assert!(matches!(
            store2.open_page(project_id, cut_mid_id, 0, 10),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store2.open_page(project_id, cut_line_id, 0, 10),
            Err(StoreError::NotFound)
        ));

        let page1 = store2.open_page(project_id, ok_id, 0, 500).unwrap();
        assert_eq!(page1.page.count, 500);
        assert_eq!(page1.page.ready, 1000);
        assert!(page1.page.complete);

        let page2 = store2.open_page(project_id, ok_id, 500, 500).unwrap();
        assert_eq!(page2.page.count, 500);
        assert_eq!(page2.page.ready, 1000);
        assert!(page2.page.complete);
        let body = String::from_utf8(page2.read_all_bytes().unwrap()).unwrap();
        assert!(!body.contains("\"rows\":1000"));
        assert!(body.ends_with("[999,\"row-999\"]\n"));
    }
}
