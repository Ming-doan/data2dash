use std::{future::Future, io::ErrorKind, time::Duration};

use data2dash_protocol::sources::{ConnectorErrorCode, ErrorPosition};
use mysql_async::{
    Conn, DriverError, Error as MysqlError, IoError, Opts, ServerError, prelude::Queryable,
};
use tokio_util::sync::CancellationToken;

use crate::connectors::ConnectorError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DISCONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const KILL_TIMEOUT: Duration = Duration::from_secs(2);

/// Modes that change how the server reads SQL text. The guard reads it with the default rules, so
/// the session must do the same. The combination modes switch the others on again.
const DIALECT_SQL_MODES: [&str; 13] = [
    "ANSI",
    "ANSI_QUOTES",
    "DB2",
    "HIGH_NOT_PRECEDENCE",
    "IGNORE_SPACE",
    "MAXDB",
    "MSSQL",
    "MYSQL323",
    "MYSQL40",
    "NO_BACKSLASH_ESCAPES",
    "ORACLE",
    "PIPES_AS_CONCAT",
    "POSTGRESQL",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerKind {
    MySql,
    MariaDb,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub version: String,
    pub kind: ServerKind,
    pub connection_id: u32,
}

pub async fn open_readonly_session(
    opts: Opts,
    query_timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(Conn, SessionInfo), ConnectorError> {
    let deadline = tokio::time::Instant::now() + query_timeout;
    open_readonly_session_until(opts, query_timeout, deadline, cancel).await
}

pub async fn open_readonly_session_until(
    opts: Opts,
    query_timeout: Duration,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
) -> Result<(Conn, SessionInfo), ConnectorError> {
    if cancel.is_cancelled() {
        return Err(ConnectorError::cancelled());
    }

    let connect_deadline = (tokio::time::Instant::now() + CONNECT_TIMEOUT).min(deadline);
    let mut conn = tokio::select! {
        res = tokio::time::timeout_at(connect_deadline, Conn::new(opts)) => {
            match res {
                Ok(Ok(conn)) => conn,
                Ok(Err(err)) => return Err(map_driver_error(err, cancel.is_cancelled())),
                Err(_) => {
                    return Err(ConnectorError::new(
                        ConnectorErrorCode::NetworkUnreachable,
                        "connection to MySQL server timed out",
                    ));
                }
            }
        }
        () = cancel.cancelled() => {
            return Err(ConnectorError::cancelled());
        }
    };

    let info = configure_conn_settings(&mut conn, query_timeout, deadline, cancel).await?;
    Ok((conn, info))
}

async fn configure_conn_settings(
    conn: &mut Conn,
    query_timeout: Duration,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
) -> Result<SessionInfo, ConnectorError> {
    let run = async {
        conn.query_drop("SET NAMES utf8mb4")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;
        conn.query_drop("SET time_zone = '+00:00'")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;
        conn.query_drop("SET SESSION TRANSACTION READ ONLY")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

        let meta: Option<(String, u32, String)> = conn
            .query_first("SELECT VERSION(), CONNECTION_ID(), @@SESSION.sql_mode")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;
        let (version, connection_id, sql_mode) = meta.ok_or_else(|| {
            ConnectorError::new(
                ConnectorErrorCode::Internal,
                "server did not return session metadata",
            )
        })?;

        let kind = if version.to_ascii_lowercase().contains("mariadb") {
            ServerKind::MariaDb
        } else {
            ServerKind::MySql
        };

        if let Some(cleaned) = without_dialect_modes(&sql_mode) {
            conn.exec_drop("SET SESSION sql_mode = ?", (cleaned,))
                .await
                .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;
        }

        match kind {
            ServerKind::MySql => {
                let ms = u64::try_from(query_timeout.as_millis())
                    .unwrap_or(u64::MAX)
                    .clamp(1, 3_600_000);
                conn.query_drop(format!("SET SESSION max_execution_time = {ms}"))
                    .await
                    .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;
            }
            ServerKind::MariaDb => {
                let secs = query_timeout.as_secs_f64().max(0.001);
                conn.query_drop(format!("SET SESSION max_statement_time = {secs:.3}"))
                    .await
                    .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;
            }
        }

        Ok(SessionInfo {
            version,
            kind,
            connection_id,
        })
    };

    tokio::select! {
        res = run => res,
        () = cancel.cancelled() => Err(ConnectorError::cancelled()),
        () = tokio::time::sleep_until(deadline) => Err(ConnectorError::new(
            ConnectorErrorCode::QueryTimeout,
            "MySQL session setup exceeded timeout",
        )),
    }
}

pub async fn disconnect_clean(conn: Conn) {
    let _ = tokio::time::timeout(DISCONNECT_TIMEOUT, conn.disconnect()).await;
}

/// `None` when the mode already reads SQL the way the guard does.
pub(super) fn without_dialect_modes(sql_mode: &str) -> Option<String> {
    let (dialect, kept): (Vec<&str>, Vec<&str>) =
        sql_mode.split(',').map(str::trim).partition(|mode| {
            DIALECT_SQL_MODES
                .iter()
                .any(|dialect| mode.eq_ignore_ascii_case(dialect))
        });
    (!dialect.is_empty()).then(|| kept.join(","))
}

/// Sends `KILL QUERY <connection_id>` in its own task on a dedicated second connection so the
/// target query stops within [`KILL_TIMEOUT`] even if the caller future is dropped mid-cancel.
pub fn spawn_kill_query(opts: Opts, connection_id: u32) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let _ = tokio::time::timeout(KILL_TIMEOUT, async {
            if let Ok(mut kill_conn) = Conn::new(opts).await {
                let _ = kill_conn
                    .query_drop(format!("KILL QUERY {connection_id}"))
                    .await;
                let _ = kill_conn.disconnect().await;
            }
        })
        .await;
    })
}

/// Sends `KILL QUERY <connection_id>` on a dedicated second connection and waits for the kill
/// task to finish.
pub async fn kill_query(opts: Opts, connection_id: u32) {
    let _ = spawn_kill_query(opts, connection_id).await;
}

struct KillOnDrop {
    opts: Option<Opts>,
    connection_id: u32,
}

impl KillOnDrop {
    fn new(opts: Opts, connection_id: u32) -> Self {
        Self {
            opts: Some(opts),
            connection_id,
        }
    }

    fn disarm(&mut self) {
        self.opts = None;
    }

    fn trigger(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        self.opts
            .take()
            .map(|opts| spawn_kill_query(opts, self.connection_id))
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(opts) = self.opts.take() {
            let id = self.connection_id;
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = tokio::time::timeout(KILL_TIMEOUT, async {
                        if let Ok(mut kill_conn) = Conn::new(opts).await {
                            let _ = kill_conn.query_drop(format!("KILL QUERY {id}")).await;
                            let _ = kill_conn.disconnect().await;
                        }
                    })
                    .await;
                });
            }
        }
    }
}

/// The connection of a query that can still send rows. Unless [`Self::finish`] takes it back, it
/// sends `KILL QUERY` and only then drops the connection.
///
/// A dropped `Conn` reads the rest of its result in a task of its own. With many rows on the way,
/// that task can keep the kill from connecting in time, and the query then runs until its last row.
pub(super) struct RunningQuery {
    conn: Option<Conn>,
    kill_opts: Opts,
    connection_id: u32,
}

impl RunningQuery {
    pub(super) fn new(conn: Conn, kill_opts: Opts, connection_id: u32) -> Self {
        Self {
            conn: Some(conn),
            kill_opts,
            connection_id,
        }
    }

    pub(super) fn conn(&mut self) -> &mut Conn {
        self.conn
            .as_mut()
            .expect("the connection is held until the query is finished or killed")
    }

    /// Gives the connection back after the server has sent the whole result.
    pub(super) fn finish(mut self) -> Option<Conn> {
        self.conn.take()
    }

    pub(super) async fn kill(mut self) {
        if let Some(handle) = self.spawn_kill() {
            let _ = handle.await;
        }
    }

    fn spawn_kill(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        let conn = self.conn.take()?;
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let opts = self.kill_opts.clone();
        let connection_id = self.connection_id;
        Some(runtime.spawn(async move {
            let _ = spawn_kill_query(opts, connection_id).await;
            drop(conn);
        }))
    }
}

impl Drop for RunningQuery {
    fn drop(&mut self) {
        self.spawn_kill();
    }
}

/// Runs `fut` while watching `cancel` and `deadline`. On cancellation or timeout, issues
/// `KILL QUERY <connection_id>` on a second connection in an independent task.
pub async fn run_with_cancel<T>(
    kill_opts: Opts,
    connection_id: u32,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
    timeout_msg: &'static str,
    fut: impl Future<Output = Result<T, ConnectorError>>,
) -> Result<T, ConnectorError> {
    let mut guard = KillOnDrop::new(kill_opts, connection_id);
    tokio::select! {
        res = fut => {
            if cancel.is_cancelled() {
                if let Some(handle) = guard.trigger() {
                    let _ = handle.await;
                }
                Err(ConnectorError::cancelled())
            } else {
                guard.disarm();
                res
            }
        }
        () = cancel.cancelled() => {
            if let Some(handle) = guard.trigger() {
                let _ = handle.await;
            }
            Err(ConnectorError::cancelled())
        }
        () = tokio::time::sleep_until(deadline) => {
            if let Some(handle) = guard.trigger() {
                let _ = handle.await;
            }
            Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                timeout_msg,
            ))
        }
    }
}

pub fn map_driver_error(err: MysqlError, cancelled: bool) -> ConnectorError {
    map_mysql_error(err, None, cancelled)
}

/// Maps a MySQL/MariaDB query execution error, locating the error position in `sql` when the
/// server reports a line or unique identifier while never copying row values into the message.
pub fn map_query_error(err: MysqlError, sql: &str, cancelled: bool) -> ConnectorError {
    map_mysql_error(err, Some(sql), cancelled)
}

fn map_mysql_error(err: MysqlError, sql: Option<&str>, cancelled: bool) -> ConnectorError {
    if cancelled {
        return ConnectorError::cancelled();
    }

    match err {
        MysqlError::Server(server) => map_server_error(&server, sql, cancelled),
        MysqlError::Io(io_err) => map_io_error(&io_err),
        MysqlError::Driver(driver_err) => map_inner_driver_error(&driver_err),
        MysqlError::Url(_) => ConnectorError::invalid_config("invalid MySQL connection settings"),
        MysqlError::Other(other) => {
            let msg = other.to_string();
            let lower = msg.to_ascii_lowercase();
            if lower.contains("tls")
                || lower.contains("ssl")
                || lower.contains("certificate")
                || lower.contains("webpki")
            {
                ConnectorError::new(
                    ConnectorErrorCode::TlsError,
                    "TLS verification failed for MySQL connection",
                )
            } else {
                ConnectorError::new(
                    ConnectorErrorCode::Internal,
                    "MySQL driver operation failed",
                )
            }
        }
    }
}

/// The text of a server error can contain values from rows, such as the key of a duplicate entry.
/// So only the error number is passed on, never the text.
fn map_server_error(err: &ServerError, sql: Option<&str>, cancelled: bool) -> ConnectorError {
    let position = sql.and_then(|text| extract_mysql_error_position(err, text));
    let mut mapped = match err.code {
        1045 | 1698 | 1251 | 1820 => {
            ConnectorError::authentication_failed("authentication failed for MySQL server")
        }
        1044 | 1142 | 1143 | 1227 | 1370 => ConnectorError::new(
            ConnectorErrorCode::PermissionDenied,
            format!(
                "the MySQL user is missing a required permission (MySQL error {})",
                err.code
            ),
        ),
        1049 => ConnectorError::new(
            ConnectorErrorCode::DatabaseNotFound,
            "the specified MySQL database was not found",
        ),
        1146 | 1109 => ConnectorError::new(
            ConnectorErrorCode::TableNotFound,
            "the requested table was not found",
        ),
        1792 | 1290 => ConnectorError::read_only_violation(
            "write operations are blocked in a read-only MySQL session",
        ),
        3024 | 1969 => ConnectorError::new(
            ConnectorErrorCode::QueryTimeout,
            "query exceeded execution time limit",
        ),
        1317 => {
            if cancelled {
                ConnectorError::cancelled()
            } else {
                ConnectorError::new(
                    ConnectorErrorCode::QueryTimeout,
                    "query execution was interrupted",
                )
            }
        }
        1064 | 1149 => syntax_error(err.code, "the SQL syntax is not valid"),
        1054 => syntax_error(err.code, "the query uses an unknown column"),
        1052 => syntax_error(err.code, "a column name in the query is ambiguous"),
        1140 => syntax_error(
            err.code,
            "the query mixes aggregated and plain columns without GROUP BY",
        ),
        1241 => syntax_error(err.code, "an operand has the wrong number of columns"),
        1305 => syntax_error(err.code, "the query uses an unknown function"),
        1582 => syntax_error(err.code, "a function has the wrong number of parameters"),
        1040 | 1203 => ConnectorError::new(
            ConnectorErrorCode::NetworkUnreachable,
            "MySQL server rejected the connection due to connection limits",
        ),
        _ => {
            if err.state.starts_with("22")
                || matches!(
                    err.code,
                    1264 | 1265
                        | 1292
                        | 1366
                        | 1411
                        | 1441
                        | 1690
                        | 3140
                        | 3141
                        | 3156
                        | 4037
                        | 4038
                )
            {
                ConnectorError::new(
                    ConnectorErrorCode::ValueError,
                    format!(
                        "a value is not valid for this operation (MySQL error {})",
                        err.code
                    ),
                )
            } else if err.state.starts_with("42") {
                syntax_error(err.code, "the MySQL server refused the query")
            } else if err.state == "28000" {
                ConnectorError::authentication_failed("authentication failed for MySQL server")
            } else {
                ConnectorError::new(
                    ConnectorErrorCode::Internal,
                    format!("the MySQL server returned error {}", err.code),
                )
            }
        }
    };
    if let Some(pos) = position {
        mapped = mapped.with_position(pos);
    }
    mapped
}

fn extract_mysql_error_position(err: &ServerError, sql: &str) -> Option<ErrorPosition> {
    if let Some((before_line, line_str)) = err.message.rsplit_once(" at line ")
        && let Ok(line) = line_str.trim().parse::<u32>()
        && line > 0
    {
        let line_text = sql.split('\n').nth((line - 1) as usize).unwrap_or("");
        let piece = before_line
            .rsplit_once("near '")
            .and_then(|(_, rest)| rest.strip_suffix('\''))
            .unwrap_or("");
        let column = if !piece.is_empty() {
            let mut matches = line_text.match_indices(piece);
            if let Some((byte_idx, _)) = matches.next()
                && matches.next().is_none()
            {
                u32::try_from(line_text[..byte_idx].chars().count() + 1).unwrap_or(1)
            } else {
                1
            }
        } else {
            1
        };
        return Some(ErrorPosition { line, column });
    }

    if matches!(err.code, 1054 | 1146 | 1052 | 1305)
        && let Some(start) = err.message.find('\'')
        && let Some(end_rel) = err.message[start + 1..].find('\'')
    {
        let raw_token = &err.message[start + 1..start + 1 + end_rel];
        let candidates = [
            Some(raw_token),
            raw_token
                .rsplit_once('.')
                .map(|(_, unqualified)| unqualified),
        ];
        for candidate in candidates.into_iter().flatten() {
            if candidate.is_empty() {
                continue;
            }
            let mut matches = sql.match_indices(candidate);
            if let Some((byte_idx, _)) = matches.next()
                && matches.next().is_none()
            {
                return Some(ErrorPosition::from_byte_offset(sql, byte_idx));
            }
        }
    }

    None
}

fn syntax_error(code: u16, reason: &str) -> ConnectorError {
    ConnectorError::new(
        ConnectorErrorCode::SyntaxError,
        format!("{reason} (MySQL error {code})"),
    )
}

fn map_io_error(err: &IoError) -> ConnectorError {
    match err {
        IoError::Tls(_) => ConnectorError::new(
            ConnectorErrorCode::TlsError,
            "TLS handshake or certificate verification failed",
        ),
        IoError::Io(io_err) => {
            let msg = io_err.to_string();
            let lower = msg.to_ascii_lowercase();
            if lower.contains("packet is larger than max_allowed_packet") {
                return ConnectorError::new(
                    ConnectorErrorCode::RowTooLarge,
                    "MySQL row exceeds the 32 MiB packet limit",
                );
            }
            if lower.contains("tls")
                || lower.contains("ssl")
                || lower.contains("certificate")
                || lower.contains("invalid dns")
                || lower.contains("handshake")
            {
                return ConnectorError::new(
                    ConnectorErrorCode::TlsError,
                    "TLS handshake or certificate verification failed",
                );
            }
            if lower.contains("failed to lookup")
                || lower.contains("name or service not known")
                || lower.contains("no such host")
                || lower.contains("temporary failure in name resolution")
                || lower.contains("nodename nor servname")
            {
                return ConnectorError::new(
                    ConnectorErrorCode::DnsFailed,
                    "could not resolve MySQL host name",
                );
            }
            match io_err.kind() {
                ErrorKind::AddrNotAvailable => ConnectorError::new(
                    ConnectorErrorCode::DnsFailed,
                    "could not resolve MySQL host address",
                ),
                ErrorKind::TimedOut => ConnectorError::new(
                    ConnectorErrorCode::NetworkUnreachable,
                    "connection to MySQL server timed out",
                ),
                _ => ConnectorError::new(
                    ConnectorErrorCode::NetworkUnreachable,
                    "could not connect to MySQL server",
                ),
            }
        }
    }
}

fn map_inner_driver_error(err: &DriverError) -> ConnectorError {
    match err {
        DriverError::NoClientSslFlagFromServer => ConnectorError::new(
            ConnectorErrorCode::TlsError,
            "MySQL server does not support TLS",
        ),
        DriverError::LocalInfile(_) => ConnectorError::new(
            ConnectorErrorCode::PermissionDenied,
            "LOCAL INFILE requests from the server are refused",
        ),
        DriverError::UnknownAuthPlugin { .. }
        | DriverError::MysqlOldPasswordDisabled
        | DriverError::CleartextPluginDisabled => ConnectorError::authentication_failed(
            "MySQL authentication method is not supported or failed",
        ),
        DriverError::StmtParamsMismatch { required, supplied } => ConnectorError::invalid_config(
            format!("statement expects {required} parameter(s) but {supplied} supplied"),
        ),
        DriverError::StmtParamsNumberExceedsLimit { .. }
        | DriverError::MixedParams
        | DriverError::Params(_) => ConnectorError::invalid_config("invalid query parameters"),
        DriverError::ReadOnlyTransNotSupported => ConnectorError::new(
            ConnectorErrorCode::Unsupported,
            "server does not support read-only transactions",
        ),
        DriverError::PacketTooLarge => ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "MySQL row exceeds the 32 MiB packet limit",
        ),
        DriverError::ConnectionClosed | DriverError::PoolDisconnected => ConnectorError::new(
            ConnectorErrorCode::NetworkUnreachable,
            "MySQL connection was closed",
        ),
        _ => ConnectorError::new(ConnectorErrorCode::Internal, "MySQL driver error occurred"),
    }
}
