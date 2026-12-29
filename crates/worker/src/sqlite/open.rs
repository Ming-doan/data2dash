//! Safe inspection and hardened read-only opening of untrusted SQLite files.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use data2dash_protocol::worker::{SqliteError, SqliteErrorKind};
use rusqlite::{
    Connection, OpenFlags,
    config::DbConfig,
    hooks::{AuthAction, AuthContext, Authorization},
    limits::Limit,
};

use super::sqlite_error;

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const HEADER_INSPECT_BYTES: usize = 4096;
const MIN_HEAP_LIMIT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_HEAP_LIMIT_BYTES: u64 = 512 * 1024 * 1024;
const PROGRESS_STEP_INTERVAL: i32 = 10_000;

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

pub struct OpenedSqlite {
    pub conn: Connection,
    pub wal_without_sidecars: bool,
    pub file_len: u64,
}

pub fn inspect_and_open(
    path: &Path,
    memory_bytes: u64,
    timeout: Duration,
    mode: OpenMode,
) -> Result<OpenedSqlite, SqliteError> {
    let inspected = inspect_file(path)?;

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

    harden_connection(&mut conn, memory_bytes, timeout, mode)?;

    Ok(OpenedSqlite {
        conn,
        wal_without_sidecars: inspected.wal_without_sidecars,
        file_len: inspected.file_len,
    })
}

struct InspectedHeader {
    wal_kind: WalOpenKind,
    wal_without_sidecars: bool,
    file_len: u64,
}

fn inspect_file(path: &Path) -> Result<InspectedHeader, SqliteError> {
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

    let has_journal = sidecar_exists(path, "-journal");
    if has_journal {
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
    timeout: Duration,
    mode: OpenMode,
) -> Result<(), SqliteError> {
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

    for (limit, value) in [
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
        (Limit::SQLITE_LIMIT_TRIGGER_DEPTH, 0),
        (Limit::SQLITE_LIMIT_WORKER_THREADS, 0),
        (Limit::SQLITE_LIMIT_LENGTH, 16 * 1024 * 1024),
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

    let deadline = Instant::now() + timeout;
    conn.progress_handler(
        PROGRESS_STEP_INTERVAL,
        Some(move || Instant::now() >= deadline),
    )
    .map_err(internal)?;

    conn.authorizer(Some(move |ctx: AuthContext<'_>| authorize(ctx, mode)))
        .map_err(internal)?;

    Ok(())
}

fn authorize(ctx: AuthContext<'_>, mode: OpenMode) -> Authorization {
    match ctx.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
        AuthAction::Function { function_name } => {
            if is_allowed_sqlite_function(&function_name.to_ascii_lowercase()) {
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
            match mode {
                OpenMode::Query => Authorization::Deny,
                OpenMode::Test => {
                    if name == "quick_check" && pragma_value == Some("1") {
                        Authorization::Allow
                    } else {
                        Authorization::Deny
                    }
                }
                OpenMode::Discover => {
                    if (name == "table_list" && pragma_value.is_none())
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

/// Safe built-in SQLite scalar, aggregate, window, and JSON functions.
/// Odd or side-effect/DoS functions (`load_extension`, `fts3_tokenizer`, `fts5`, `zeroblob`,
/// `randomblob`, `sqlite_version`, `sqlite_compileoption_*`, `edit`, etc.) are denied even when
/// referenced inside a `VIEW` or `GENERATED` column.
fn is_allowed_sqlite_function(name: &str) -> bool {
    matches!(
        name,
        "count"
            | "sum"
            | "total"
            | "avg"
            | "min"
            | "max"
            | "group_concat"
            | "string_agg"
            | "json_group_array"
            | "json_group_object"
            | "jsonb_group_array"
            | "jsonb_group_object"
            | "row_number"
            | "rank"
            | "dense_rank"
            | "percent_rank"
            | "cume_dist"
            | "ntile"
            | "lag"
            | "lead"
            | "first_value"
            | "last_value"
            | "nth_value"
            | "coalesce"
            | "ifnull"
            | "nullif"
            | "iif"
            | "typeof"
            | "likely"
            | "unlikely"
            | "likelihood"
            | "abs"
            | "random"
            | "round"
            | "sign"
            | "char"
            | "concat"
            | "concat_ws"
            | "format"
            | "glob"
            | "hex"
            | "instr"
            | "length"
            | "like"
            | "lower"
            | "ltrim"
            | "octet_length"
            | "printf"
            | "quote"
            | "replace"
            | "rtrim"
            | "substr"
            | "substring"
            | "trim"
            | "unhex"
            | "unicode"
            | "unistr"
            | "unistr_quote"
            | "upper"
            | "date"
            | "time"
            | "datetime"
            | "julianday"
            | "unixepoch"
            | "strftime"
            | "timediff"
            | "json"
            | "jsonb"
            | "json_array"
            | "jsonb_array"
            | "json_array_length"
            | "json_error_position"
            | "json_extract"
            | "jsonb_extract"
            | "json_insert"
            | "jsonb_insert"
            | "json_object"
            | "jsonb_object"
            | "json_patch"
            | "jsonb_patch"
            | "json_pretty"
            | "json_quote"
            | "json_remove"
            | "jsonb_remove"
            | "json_replace"
            | "jsonb_replace"
            | "json_set"
            | "jsonb_set"
            | "json_type"
            | "json_valid"
            | "json_each"
            | "json_tree"
    )
}
