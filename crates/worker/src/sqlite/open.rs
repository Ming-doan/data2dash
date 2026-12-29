//! Safe inspection and hardened read-only opening of untrusted SQLite files.

use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt as _, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use data2dash_protocol::worker::{SqliteError, SqliteErrorKind};
use rusqlite::{
    Connection, OpenFlags,
    config::DbConfig,
    hooks::{AuthAction, AuthContext, Authorization},
    limits::Limit,
};

use super::{SqliteResult, sqlite_error};

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const HEADER_INSPECT_BYTES: usize = 4096;
const JOURNAL_HEADER_INSPECT_BYTES: usize = 28;
const MIN_HEAP_LIMIT_BYTES: u64 = 32 * 1024 * 1024;
/// The most that SQLite holds. The runner gives the whole process twice as much.
const MAX_HEAP_LIMIT_BYTES: u64 = 256 * 1024 * 1024;
const QUERY_MAX_LENGTH_BYTES: i32 = 16 * 1024 * 1024;
const PREVIEW_DISCOVER_MAX_LENGTH_BYTES: i32 = 128 * 1024 * 1024;
const PROGRESS_STEP_INTERVAL: i32 = 10_000;

/// Built-in SQLite functions audited and allowed for read-only queries, views, and defaults.
pub(crate) const ALLOWED_SQLITE_FUNCTIONS: &[&str] = &[
    "->",
    "->>",
    "abs",
    "avg",
    "char",
    "coalesce",
    "concat",
    "concat_ws",
    "count",
    "cume_dist",
    "current_date",
    "current_time",
    "current_timestamp",
    "date",
    "datetime",
    "dense_rank",
    "first_value",
    "format",
    "glob",
    "group_concat",
    "hex",
    "if",
    "ifnull",
    "iif",
    "instr",
    "json",
    "json_array",
    "json_array_insert",
    "json_array_length",
    "json_error_position",
    "json_extract",
    "json_group_array",
    "json_group_object",
    "json_insert",
    "json_object",
    "json_patch",
    "json_pretty",
    "json_quote",
    "json_remove",
    "json_replace",
    "json_set",
    "json_type",
    "json_valid",
    "jsonb",
    "jsonb_array",
    "jsonb_array_insert",
    "jsonb_extract",
    "jsonb_group_array",
    "jsonb_group_object",
    "jsonb_insert",
    "jsonb_object",
    "jsonb_patch",
    "jsonb_remove",
    "jsonb_replace",
    "jsonb_set",
    "julianday",
    "lag",
    "last_value",
    "lead",
    "length",
    "like",
    "likelihood",
    "likely",
    "lower",
    "ltrim",
    "max",
    "min",
    "nth_value",
    "ntile",
    "nullif",
    "octet_length",
    "percent_rank",
    "printf",
    "quote",
    "random",
    "randomblob",
    "rank",
    "replace",
    "round",
    "row_number",
    "rtrim",
    "sign",
    "soundex",
    "strftime",
    "string_agg",
    "substr",
    "substring",
    "subtype",
    "sum",
    "time",
    "timediff",
    "total",
    "trim",
    "typeof",
    "unhex",
    "unicode",
    "unistr",
    "unistr_quote",
    "unixepoch",
    "unlikely",
    "upper",
    "zeroblob",
];

/// Built-in SQLite functions explicitly audited and refused in sandboxed connections.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const DENIED_SQLITE_FUNCTIONS: &[&str] = &[
    "changes",
    "last_insert_rowid",
    "load_extension",
    "sqlite_compileoption_get",
    "sqlite_compileoption_used",
    "sqlite_log",
    "sqlite_source_id",
    "sqlite_version",
    "total_changes",
];

/// Eponymous table-valued built-ins not listed in `pragma_function_list`.
const ALLOWED_EPONYMOUS_TVF: &[&str] = &["json_each", "json_tree"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    Test,
    Discover,
    Query,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WalOpenKind {
    Normal,
    Immutable,
    ReadonlyShm,
}

pub struct InterruptGuard {
    state: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut done) = lock.lock() {
            *done = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

pub struct OpenedSqlite {
    pub conn: Connection,
    pub wal_without_sidecars: bool,
    pub file_len: u64,
    deadline: Instant,
    _interrupt_guard: InterruptGuard,
}

impl OpenedSqlite {
    /// Whether the time is over. A statement can fail then as if a rule had refused it, so ask
    /// this before taking a failure for anything else.
    pub fn timed_out(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

/// Opens the file and does `work` on it. Once the time is over the answer is the time limit,
/// whatever `work` returns: a failure is not a refusal then, and a list can lack what failed.
pub fn with_opened<T>(
    path: &Path,
    expected_id: Option<(u64, u64)>,
    memory_bytes: u64,
    timeout: Duration,
    mode: OpenMode,
    work: impl FnOnce(&OpenedSqlite) -> SqliteResult<T>,
) -> SqliteResult<T> {
    let opened = inspect_and_open(path, expected_id, memory_bytes, timeout, mode)?;
    let result = work(&opened);
    if opened.timed_out() {
        return Err(sqlite_error(
            SqliteErrorKind::Timeout,
            "the query took too long",
        ));
    }
    result
}

fn inspect_and_open(
    path: &Path,
    expected_id: Option<(u64, u64)>,
    memory_bytes: u64,
    timeout: Duration,
    mode: OpenMode,
) -> Result<OpenedSqlite, SqliteError> {
    let inspected = inspect_file(path, expected_id)?;

    let mut conn = match inspected.wal_kind {
        WalOpenKind::Normal => Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ),
        WalOpenKind::Immutable => {
            let uri = sqlite_file_uri(path, "immutable=1")?;
            Connection::open_with_flags(
                uri,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_URI,
            )
        }
        WalOpenKind::ReadonlyShm => {
            let uri = sqlite_file_uri(path, "readonly_shm=1")?;
            Connection::open_with_flags(
                uri,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_URI,
            )
        }
    }
    .map_err(|err| super::types::map_sqlite_error(&err, super::types::ErrorStage::Open))?;

    let deadline = Instant::now() + timeout;
    let interrupt_guard = harden_connection(&mut conn, memory_bytes, deadline, mode)?;

    Ok(OpenedSqlite {
        conn,
        wal_without_sidecars: inspected.wal_without_sidecars,
        file_len: inspected.file_len,
        deadline,
        _interrupt_guard: interrupt_guard,
    })
}

struct InspectedHeader {
    wal_kind: WalOpenKind,
    wal_without_sidecars: bool,
    file_len: u64,
}

fn inspect_file(
    path: &Path,
    expected_id: Option<(u64, u64)>,
) -> Result<InspectedHeader, SqliteError> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let custom = i32::try_from(flags.bits())
        .map_err(|_| sqlite_error(SqliteErrorKind::PathNotAllowed, "invalid open flags"))?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(custom)
        .open(path)
        .map_err(map_io_open_error)?;

    let metadata = file.metadata().map_err(|_| {
        sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "cannot inspect SQLite file",
        )
    })?;
    if !metadata.is_file() {
        return Err(sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "the target is not a regular file",
        ));
    }
    if let Some((exp_dev, exp_ino)) = expected_id
        && (metadata.dev() != exp_dev || metadata.ino() != exp_ino)
    {
        return Err(sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "the SQLite file changed while opening",
        ));
    }

    let file_len = metadata.len();
    if file_len == 0 {
        return Err(sqlite_error(
            SqliteErrorKind::NotSqlite,
            "the file is empty and not a SQLite database",
        ));
    }

    let to_read =
        usize::try_from(file_len.min(HEADER_INSPECT_BYTES as u64)).unwrap_or(HEADER_INSPECT_BYTES);
    let mut buf = vec![0u8; to_read];
    read_prefix(&mut file, &mut buf)?;

    if buf.len() < SQLITE_MAGIC.len() || &buf[..16] != SQLITE_MAGIC {
        if looks_encrypted(file_len, &buf) {
            return Err(sqlite_error(
                SqliteErrorKind::Encrypted,
                "encrypted SQLite databases are not supported",
            ));
        }
        return Err(sqlite_error(
            SqliteErrorKind::NotSqlite,
            "the file is not a SQLite database",
        ));
    }

    if file_len < 100 || buf.len() < 100 {
        return Err(sqlite_error(
            SqliteErrorKind::Truncated,
            "the SQLite file is truncated or incomplete",
        ));
    }

    let raw_page_size = u16::from_be_bytes([buf[16], buf[17]]);
    let page_size = if raw_page_size == 1 {
        65_536u64
    } else {
        u64::from(raw_page_size)
    };
    if !(512..=65_536).contains(&page_size) || !page_size.is_power_of_two() {
        return Err(sqlite_error(
            SqliteErrorKind::Damaged,
            "the SQLite file header is damaged (invalid page size)",
        ));
    }

    let encoding = u32::from_be_bytes([buf[56], buf[57], buf[58], buf[59]]);
    if encoding > 3 {
        return Err(sqlite_error(
            SqliteErrorKind::Damaged,
            "the SQLite file header is damaged (invalid text encoding)",
        ));
    }

    let declared_pages = u64::from(u32::from_be_bytes([buf[28], buf[29], buf[30], buf[31]]));
    if file_len < page_size
        || file_len % page_size != 0
        || (declared_pages > 0 && file_len < declared_pages * page_size)
    {
        return Err(sqlite_error(
            SqliteErrorKind::Truncated,
            "the SQLite file is truncated or incomplete",
        ));
    }

    if has_active_journal(path)? {
        return Err(sqlite_error(
            SqliteErrorKind::Busy,
            "the SQLite file has an active journal from another program; close it first",
        ));
    }

    let is_wal = buf[18] == 2 || buf[19] == 2;
    if !is_wal {
        return Ok(InspectedHeader {
            wal_kind: WalOpenKind::Normal,
            wal_without_sidecars: false,
            file_len,
        });
    }

    let has_wal = sidecar_exists(path, "-wal");
    let has_shm = sidecar_exists(path, "-shm");

    if has_wal && !has_shm {
        return Err(sqlite_error(
            SqliteErrorKind::WalMissingSidecar,
            "the SQLite file has a -wal file without a -shm index; checkpoint it before opening read-only",
        ));
    }

    if !has_wal && !has_shm {
        return Ok(InspectedHeader {
            wal_kind: WalOpenKind::Immutable,
            wal_without_sidecars: true,
            file_len,
        });
    }

    Ok(InspectedHeader {
        wal_kind: WalOpenKind::ReadonlyShm,
        wal_without_sidecars: false,
        file_len,
    })
}

fn read_prefix(file: &mut File, buf: &mut [u8]) -> Result<(), SqliteError> {
    let mut offset = 0;
    while offset < buf.len() {
        match file.read(&mut buf[offset..]) {
            Ok(0) => break,
            Ok(n) => offset += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(sqlite_error(
                    SqliteErrorKind::Damaged,
                    "cannot read the SQLite file header",
                ));
            }
        }
    }
    Ok(())
}

fn map_io_open_error(err: io::Error) -> SqliteError {
    if err.raw_os_error() == Some(libc::ELOOP) {
        return sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "symbolic links are not allowed",
        );
    }
    match err.kind() {
        io::ErrorKind::NotFound => sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "the SQLite file was not found",
        ),
        io::ErrorKind::PermissionDenied => sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "permission denied reading the SQLite file",
        ),
        _ => sqlite_error(SqliteErrorKind::Damaged, "cannot open the SQLite file"),
    }
}

fn sidecar_path(db: &Path, suffix: &str) -> PathBuf {
    let mut os = db.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn sidecar_exists(db: &Path, suffix: &str) -> bool {
    let path = sidecar_path(db, suffix);
    fs::symlink_metadata(path).is_ok()
}

/// Checks whether a `-journal` file represents an active/hot rollback journal requiring recovery.
/// Leftover journals from `journal_mode=TRUNCATE` (0 bytes) or `journal_mode=PERSIST` (zeroed
/// header) are not active journals and never require writing beside the user's file.
fn has_active_journal(db: &Path) -> Result<bool, SqliteError> {
    let path = sidecar_path(db, "-journal");
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let custom = i32::try_from(flags.bits())
        .map_err(|_| sqlite_error(SqliteErrorKind::PathNotAllowed, "invalid open flags"))?;
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(custom)
        .open(&path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(map_io_open_error(err)),
    };
    let meta = file.metadata().map_err(|_| {
        sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "cannot inspect SQLite journal sidecar",
        )
    })?;
    if !meta.is_file() {
        return Err(sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "SQLite journal sidecar is not a regular file",
        ));
    }
    let len = meta.len();
    if len == 0 {
        return Ok(false);
    }
    let to_read = usize::try_from(len.min(JOURNAL_HEADER_INSPECT_BYTES as u64))
        .unwrap_or(JOURNAL_HEADER_INSPECT_BYTES);
    let mut header = vec![0u8; to_read];
    read_prefix(&mut file, &mut header)?;
    Ok(header.iter().any(|&b| b != 0))
}

/// Distinguishes high-entropy page-aligned encrypted SQLite databases (such as SQLCipher)
/// from ordinary non-SQLite files (text, images, archives, etc.).
fn looks_encrypted(file_len: u64, prefix: &[u8]) -> bool {
    if file_len < 1024 || file_len % 512 != 0 || prefix.len() < 1024 {
        return false;
    }
    const KNOWN_SIGNATURES: &[&[u8]] = &[
        b"%PDF-",
        b"\x89PNG\r\n\x1a\n",
        b"\xff\xd8\xff",
        b"GIF8",
        b"PK\x03\x04",
        b"\x1f\x8b",
        b"PAR1",
        b"\x7fELF",
        b"MZ",
        b"\xef\xbb\xbf",
        b"\xff\xfe",
        b"\xfe\xff",
    ];
    if KNOWN_SIGNATURES.iter().any(|sig| prefix.starts_with(sig)) {
        return false;
    }
    if std::str::from_utf8(prefix).is_ok() {
        return false;
    }
    let mut counts = [0u32; 256];
    for &b in prefix {
        counts[usize::from(b)] += 1;
    }
    let distinct = counts.iter().filter(|&&c| c > 0).count();
    let len = prefix.len() as f64;
    let entropy: f64 = counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = f64::from(c) / len;
            -p * p.log2()
        })
        .sum();
    distinct >= 180 && entropy >= 6.8
}

fn sqlite_file_uri(path: &Path, query: &str) -> Result<String, SqliteError> {
    let raw = path.to_str().ok_or_else(|| {
        sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "the SQLite path is not valid UTF-8",
        )
    })?;
    if !raw.starts_with('/') {
        return Err(sqlite_error(
            SqliteErrorKind::PathNotAllowed,
            "the SQLite path must be absolute",
        ));
    }
    let mut encoded = String::with_capacity(raw.len() + 16);
    encoded.push_str("file://");
    for byte in raw.bytes() {
        match byte {
            b'%' | b'?' | b'#' | b'&' | b';' | b'=' | b' ' => {
                use std::fmt::Write as _;
                let _ = write!(encoded, "%{byte:02X}");
            }
            _ => encoded.push(byte as char),
        }
    }
    encoded.push('?');
    encoded.push_str(query);
    Ok(encoded)
}

fn harden_connection(
    conn: &mut Connection,
    memory_bytes: u64,
    deadline: Instant,
    mode: OpenMode,
) -> Result<InterruptGuard, SqliteError> {
    let internal = |_| {
        sqlite_error(
            SqliteErrorKind::Damaged,
            "failed to configure read-only SQLite connection",
        )
    };

    conn.load_extension_disable().map_err(internal)?;
    conn.busy_timeout(Duration::ZERO).map_err(internal)?;

    for (cfg, value) in [
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_CREATE, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_WRITE, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER, false),
        (DbConfig::SQLITE_DBCONFIG_DQS_DML, false),
        (DbConfig::SQLITE_DBCONFIG_DQS_DDL, false),
    ] {
        conn.set_db_config(cfg, value).map_err(internal)?;
    }

    let hard_heap = memory_bytes.clamp(MIN_HEAP_LIMIT_BYTES, MAX_HEAP_LIMIT_BYTES);
    let soft_heap = (hard_heap * 3) / 4;
    conn.execute_batch(&format!(
        "PRAGMA query_only = ON;
         PRAGMA hard_heap_limit = {hard_heap};
         PRAGMA soft_heap_limit = {soft_heap};
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -16384;"
    ))
    .map_err(|err| super::types::map_sqlite_error(&err, super::types::ErrorStage::Open))?;

    let max_len = match mode {
        OpenMode::Discover => PREVIEW_DISCOVER_MAX_LENGTH_BYTES,
        OpenMode::Test | OpenMode::Query => QUERY_MAX_LENGTH_BYTES,
    };

    for (limit, value) in [
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
        (Limit::SQLITE_LIMIT_TRIGGER_DEPTH, 0),
        (Limit::SQLITE_LIMIT_WORKER_THREADS, 0),
        (Limit::SQLITE_LIMIT_LENGTH, max_len),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, 1_048_576),
        (Limit::SQLITE_LIMIT_COLUMN, 2_000),
        (Limit::SQLITE_LIMIT_EXPR_DEPTH, 200),
        (Limit::SQLITE_LIMIT_COMPOUND_SELECT, 100),
        (Limit::SQLITE_LIMIT_FUNCTION_ARG, 127),
        (Limit::SQLITE_LIMIT_LIKE_PATTERN_LENGTH, 10_000),
        (Limit::SQLITE_LIMIT_VARIABLE_NUMBER, 1_000),
    ] {
        conn.set_limit(limit, value).map_err(internal)?;
    }

    // Read before the time limit is on, which would fail it as a damaged file, and before the
    // authorizer, which refuses this pragma.
    let registered = registered_functions(conn).map_err(internal)?;

    conn.progress_handler(
        PROGRESS_STEP_INTERVAL,
        Some(move || Instant::now() >= deadline),
    )
    .map_err(internal)?;

    // Also interrupt prepare() and single long C calls via sqlite3_interrupt at the deadline.
    let interrupt = conn.get_interrupt_handle();
    let state = Arc::new((Mutex::new(false), Condvar::new()));
    let state_bg = Arc::clone(&state);
    let thread = thread::spawn(move || {
        let (lock, cvar) = &*state_bg;
        if let Ok(mut done) = lock.lock() {
            while !*done {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    interrupt.interrupt();
                    break;
                }
                done = match cvar.wait_timeout(done, remaining) {
                    Ok((guard, _)) => guard,
                    Err(_) => break,
                };
            }
        }
    });

    conn.authorizer(Some(move |ctx: AuthContext<'_>| {
        // Refusing is the only way to stop a prepare from here. `with_opened` tells it apart.
        if Instant::now() >= deadline {
            return Authorization::Deny;
        }
        authorize(ctx, mode, &registered)
    }))
    .map_err(internal)?;

    Ok(InterruptGuard {
        state,
        thread: Some(thread),
    })
}

fn registered_functions(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    conn.prepare("SELECT lower(name) FROM pragma_function_list")?
        .query_map([], |row| row.get(0))?
        .collect()
}

fn authorize(ctx: AuthContext<'_>, mode: OpenMode, registered: &HashSet<String>) -> Authorization {
    match ctx.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
        AuthAction::Function { function_name } => {
            let name = function_name.to_ascii_lowercase();
            // A function that this SQLite does not have cannot run. SQLite still asks about it
            // when it only reads a column whose default calls a function of the application
            // that wrote the file.
            let missing = !registered.contains(&name) && !name.starts_with("sqlite_");
            if missing || is_allowed_sqlite_function(&name) {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        AuthAction::Pragma {
            pragma_name,
            pragma_value,
        } => {
            if ctx.accessor.is_some() {
                return Authorization::Deny;
            }
            let name = pragma_name.to_ascii_lowercase();
            // Internal read-only counter pragma used by FTS5 cursors during queries/previews.
            if name == "data_version" && pragma_value.is_none() {
                return Authorization::Allow;
            }
            match mode {
                OpenMode::Query => Authorization::Deny,
                OpenMode::Test => {
                    if (name == "quick_check" && pragma_value.is_some())
                        || (name == "table_list" && pragma_value.is_none())
                    {
                        Authorization::Allow
                    } else {
                        Authorization::Deny
                    }
                }
                OpenMode::Discover => {
                    if (name == "table_list" && pragma_value.is_none())
                        || name == "quick_check"
                        || matches!(
                            name.as_str(),
                            "table_info"
                                | "table_xinfo"
                                | "index_list"
                                | "index_info"
                                | "foreign_key_list"
                        )
                    {
                        Authorization::Allow
                    } else {
                        Authorization::Deny
                    }
                }
            }
        }
        _ => Authorization::Deny,
    }
}

fn is_allowed_sqlite_function(name: &str) -> bool {
    ALLOWED_SQLITE_FUNCTIONS.binary_search(&name).is_ok() || ALLOWED_EPONYMOUS_TVF.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn all_builtin_sqlite_functions_are_explicitly_decided() {
        for slice in [ALLOWED_SQLITE_FUNCTIONS, DENIED_SQLITE_FUNCTIONS] {
            for pair in slice.windows(2) {
                assert!(pair[0] < pair[1], "unsorted or duplicate: {pair:?}");
            }
        }
        let allowed: BTreeSet<&str> = ALLOWED_SQLITE_FUNCTIONS.iter().copied().collect();
        let denied: BTreeSet<&str> = DENIED_SQLITE_FUNCTIONS.iter().copied().collect();
        let overlap: Vec<&str> = allowed.intersection(&denied).copied().collect();
        assert!(overlap.is_empty(), "functions in both lists: {overlap:?}");

        let conn = Connection::open_in_memory().unwrap();
        let mut stmt = conn
            .prepare("SELECT DISTINCT lower(name) FROM pragma_function_list WHERE builtin != 0 ORDER BY 1")
            .unwrap();
        let builtins: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();

        let undecided: Vec<&str> = builtins
            .iter()
            .map(String::as_str)
            .filter(|name| !allowed.contains(name) && !denied.contains(name))
            .collect();
        assert!(
            undecided.is_empty(),
            "new or undecided built-in SQLite functions in {}: {undecided:?}",
            rusqlite::version()
        );
    }
}
