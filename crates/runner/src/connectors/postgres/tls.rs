//! TLS verification, local-host enforcement, connection setup, and safe error mapping.
//!
//! # Local-host rule
//!
//! A host is considered local **only** if:
//! 1. Syntactically, after trimming whitespace, stripping optional `[...]` IPv6 brackets, and
//!    stripping a trailing `.`, it is either an IP literal where [`IpAddr::is_loopback`] is true
//!    (`127.0.0.0/8` or `::1`), or the exact case-insensitive domain `"localhost"`.
//! 2. At connection time, every IP address returned by DNS/host lookup for that host is also a
//!    loopback address (`127.0.0.0/8` or `::1`), and the TCP connection is pinned directly to the
//!    verified loopback IP address via `hostaddr`.
//!
//! Any host that does not satisfy both rules is non-local, must use TLS (`SslMode::Require`), and
//! verifies both the certificate chain and server hostname with `rustls`.

use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use data2dash_protocol::sources::{ConnectorErrorCode, ErrorPosition};
use rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs};
use rustls_pki_types::{CertificateDer, pem::PemObject};
use tokio::{net::TcpStream, task::JoinHandle};
use tokio_postgres::{
    CancelToken, Client, Config, NoTls, Transaction, config::SslMode, tls::MakeTlsConnect,
};
use tokio_postgres_rustls::MakeRustlsConnect;
use tokio_util::sync::CancellationToken;

use super::{
    PostgresConfig, TlsMode,
    frames::{FrameGuard, GuardedTlsConnect, MAX_PG_FRAME_BYTES},
};
use crate::connectors::ConnectorError;

pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(2);

/// Returns `true` only for explicit loopback IP literals (`127.0.0.0/8`, `::1`) or `"localhost"`.
#[must_use]
pub fn is_syntactically_local_host(host: &str) -> bool {
    let trimmed = host.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return ip.is_loopback();
    }
    let normalized = unbracketed.strip_suffix('.').unwrap_or(unbracketed);
    normalized.eq_ignore_ascii_case("localhost")
}

/// Parses one or more PEM X.509 certificates into a `RootCertStore`.
pub fn parse_ca_certs(pem: &str) -> Result<RootCertStore, ConnectorError> {
    let mut store = RootCertStore::empty();
    let mut count = 0usize;
    for item in CertificateDer::pem_slice_iter(pem.as_bytes()) {
        let cert = item.map_err(|_| {
            ConnectorError::invalid_config("ca_cert is not a valid PEM certificate")
        })?;
        store.add(cert).map_err(|_| {
            ConnectorError::invalid_config("ca_cert contains an unusable X.509 certificate")
        })?;
        count += 1;
    }
    if count == 0 {
        return Err(ConnectorError::invalid_config(
            "ca_cert does not contain any PEM certificates",
        ));
    }
    Ok(store)
}

fn build_client_config(ca_cert: Option<&str>) -> Result<ClientConfig, ConnectorError> {
    let roots = match ca_cert {
        Some(pem) => parse_ca_certs(pem)?,
        None => {
            let mut roots = RootCertStore::empty();
            let native = rustls_native_certs::load_native_certs();
            roots.add_parsable_certificates(native.certs);
            if roots.is_empty() {
                return Err(ConnectorError::new(
                    ConnectorErrorCode::TlsError,
                    "no trusted system CA certificates available",
                ));
            }
            roots
        }
    };

    Ok(
        ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("aws-lc supports default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

/// Resolves `host:port`, rejecting non-loopback results when `require_loopback` is true.
pub async fn resolve_host(
    host: &str,
    port: u16,
    require_loopback: bool,
) -> Result<Vec<IpAddr>, ConnectorError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        if require_loopback && !ip.is_loopback() {
            return Err(ConnectorError::new(
                ConnectorErrorCode::TlsError,
                "TLS is required for non-local hosts",
            ));
        }
        return Ok(vec![ip]);
    }

    let addrs = tokio::net::lookup_host((host, port)).await.map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::DnsFailed,
            "DNS resolution failed for database host",
        )
    })?;

    let mut ips = Vec::new();
    for addr in addrs {
        let ip = addr.ip();
        if require_loopback && !ip.is_loopback() {
            return Err(ConnectorError::new(
                ConnectorErrorCode::TlsError,
                "host resolves to a non-local address and cannot disable TLS",
            ));
        }
        if !ips.contains(&ip) {
            ips.push(ip);
        }
    }

    if ips.is_empty() {
        return Err(ConnectorError::new(
            ConnectorErrorCode::DnsFailed,
            "DNS resolution returned no addresses for database host",
        ));
    }

    Ok(ips)
}

#[derive(Clone)]
pub struct PgCancelHandle {
    token: CancelToken,
    addr: SocketAddr,
    tls: Option<(ClientConfig, String)>,
}

impl PgCancelHandle {
    pub async fn cancel(self) {
        let fut = async {
            let Ok(stream) = TcpStream::connect(self.addr).await else {
                return;
            };
            let _ = stream.set_nodelay(true);
            match self.tls {
                Some((tls_cfg, hostname)) => {
                    let mut maker = MakeRustlsConnect::new(tls_cfg);
                    let Ok(tls) =
                        <MakeRustlsConnect as MakeTlsConnect<TcpStream>>::make_tls_connect(
                            &mut maker, &hostname,
                        );
                    let _ = self.token.cancel_query_raw(stream, tls).await;
                }
                None => {
                    let _ = self.token.cancel_query_raw(stream, NoTls).await;
                }
            }
        };
        let _ = tokio::time::timeout(CANCEL_TIMEOUT, fut).await;
    }

    pub fn spawn_cancel(self) -> JoinHandle<()> {
        tokio::spawn(self.cancel())
    }
}

pub struct PostgresConnection {
    pub client: Client,
    pub cancel_handle: PgCancelHandle,
    pub rejected: Arc<AtomicUsize>,
    conn_task: JoinHandle<()>,
}

impl Drop for PostgresConnection {
    fn drop(&mut self) {
        self.conn_task.abort();
    }
}

async fn connect_tcp(ips: &[IpAddr], port: u16) -> Result<(TcpStream, SocketAddr), ConnectorError> {
    let mut last_err = None;
    for &ip in ips {
        let addr = SocketAddr::new(ip, port);
        match TcpStream::connect(addr).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok((stream, addr));
            }
            Err(err) => last_err = Some(err),
        }
    }
    let _ = last_err;
    Err(ConnectorError::new(
        ConnectorErrorCode::NetworkUnreachable,
        "could not connect to PostgreSQL server",
    ))
}

pub async fn connect(
    cfg: &PostgresConfig,
    password: &str,
    cancel: &CancellationToken,
    timeout: Duration,
) -> Result<PostgresConnection, ConnectorError> {
    if cancel.is_cancelled() {
        return Err(ConnectorError::cancelled());
    }

    let require_loopback = cfg.tls_mode == TlsMode::Disable;
    if require_loopback && !is_syntactically_local_host(&cfg.host) {
        return Err(ConnectorError::new(
            ConnectorErrorCode::TlsError,
            "TLS is required for non-local hosts",
        ));
    }

    let effective_timeout = timeout.max(Duration::from_millis(1));
    let deadline = tokio::time::Instant::now() + effective_timeout;

    let resolved_ips = tokio::select! {
        res = resolve_host(&cfg.host, cfg.port, require_loopback) => res?,
        () = cancel.cancelled() => return Err(ConnectorError::cancelled()),
        () = tokio::time::sleep_until(deadline) => {
            return Err(ConnectorError::new(
                ConnectorErrorCode::NetworkUnreachable,
                "timed out resolving PostgreSQL host",
            ));
        }
    };

    let (tcp_stream, addr) = tokio::select! {
        res = connect_tcp(&resolved_ips, cfg.port) => res?,
        () = cancel.cancelled() => return Err(ConnectorError::cancelled()),
        () = tokio::time::sleep_until(deadline) => {
            return Err(ConnectorError::new(
                ConnectorErrorCode::NetworkUnreachable,
                "timed out connecting to PostgreSQL server",
            ));
        }
    };

    let mut pg_cfg = Config::new();
    pg_cfg
        .user(&cfg.username)
        .password(password)
        .dbname(&cfg.database)
        .host(&cfg.host)
        .port(cfg.port)
        .application_name("data2dash")
        .connect_timeout(effective_timeout);

    let rejected = Arc::new(AtomicUsize::new(0));

    match cfg.tls_mode {
        TlsMode::Require => {
            pg_cfg.ssl_mode(SslMode::Require);
            let tls_cfg = build_client_config(cfg.ca_cert.as_deref())?;
            let mut maker = MakeRustlsConnect::new(tls_cfg.clone());
            let inner_tls = <MakeRustlsConnect as MakeTlsConnect<TcpStream>>::make_tls_connect(
                &mut maker, &cfg.host,
            )
            .map_err(|_| {
                ConnectorError::new(
                    ConnectorErrorCode::TlsError,
                    "TLS configuration failed for PostgreSQL host",
                )
            })?;
            let guarded_tls =
                GuardedTlsConnect::new(inner_tls, MAX_PG_FRAME_BYTES, Arc::clone(&rejected));
            let connect_fut = pg_cfg.connect_raw(tcp_stream, guarded_tls);
            let (client, connection) = tokio::select! {
                res = connect_fut => res.map_err(|err| map_connect_error(&err))?,
                () = cancel.cancelled() => return Err(ConnectorError::cancelled()),
                () = tokio::time::sleep_until(deadline) => {
                    return Err(ConnectorError::new(
                        ConnectorErrorCode::NetworkUnreachable,
                        "timed out connecting to PostgreSQL server",
                    ));
                }
            };
            let cancel_handle = PgCancelHandle {
                token: client.cancel_token(),
                addr,
                tls: Some((tls_cfg, cfg.host.clone())),
            };
            let conn_task = spawn_connection_driver(connection);
            Ok(PostgresConnection {
                client,
                cancel_handle,
                rejected,
                conn_task,
            })
        }
        TlsMode::Disable => {
            pg_cfg.ssl_mode(SslMode::Disable);
            let guarded_stream =
                FrameGuard::new(tcp_stream, MAX_PG_FRAME_BYTES, Arc::clone(&rejected));
            let connect_fut = pg_cfg.connect_raw(guarded_stream, NoTls);
            let (client, connection) = tokio::select! {
                res = connect_fut => res.map_err(|err| map_connect_error(&err))?,
                () = cancel.cancelled() => return Err(ConnectorError::cancelled()),
                () = tokio::time::sleep_until(deadline) => {
                    return Err(ConnectorError::new(
                        ConnectorErrorCode::NetworkUnreachable,
                        "timed out connecting to PostgreSQL server",
                    ));
                }
            };
            let cancel_handle = PgCancelHandle {
                token: client.cancel_token(),
                addr,
                tls: None,
            };
            let conn_task = spawn_connection_driver(connection);
            Ok(PostgresConnection {
                client,
                cancel_handle,
                rejected,
                conn_task,
            })
        }
    }
}

fn spawn_connection_driver<S, T>(mut connection: tokio_postgres::Connection<S, T>) -> JoinHandle<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let _ = futures_util::future::poll_fn(|cx| {
            while let Some(msg) = std::task::ready!(connection.poll_message(cx)) {
                if msg.is_err() {
                    return std::task::Poll::Ready(());
                }
            }
            std::task::Poll::Ready(())
        })
        .await;
    })
}

/// Starts a read-only transaction and enforces `statement_timeout`, `standard_conforming_strings`,
/// and `TimeZone = 'UTC'`. Sets `client_connection_check_interval = '1s'` before `BEGIN` when
/// supported by the server so dropped clients stop running queries promptly.
pub async fn begin_read_only_tx<'a>(
    client: &'a mut Client,
    timeout: Duration,
) -> Result<Transaction<'a>, ConnectorError> {
    let _ = client
        .batch_execute("SET client_connection_check_interval = '1s'")
        .await;
    let tx = client
        .build_transaction()
        .read_only(true)
        .start()
        .await
        .map_err(|err| map_driver_error(&err))?;

    let timeout_ms = timeout.as_millis().clamp(1, 300_000);
    let setup_sql = format!(
        "SET LOCAL statement_timeout = {timeout_ms}; \
         SET LOCAL standard_conforming_strings = on; \
         SET LOCAL TimeZone = 'UTC'; \
         SET LOCAL DateStyle = 'ISO, MDY'; \
         SET LOCAL IntervalStyle = 'postgres'; \
         SET LOCAL extra_float_digits = 1; \
         SET LOCAL bytea_output = 'hex'; \
         SET LOCAL client_min_messages = error;"
    );
    tx.batch_execute(&setup_sql)
        .await
        .map_err(|err| map_driver_error(&err))?;

    let enc_row = tx
        .query_one("SHOW client_encoding", &[])
        .await
        .map_err(|err| map_driver_error(&err))?;
    let encoding: &str = enc_row.get(0);
    if !encoding.eq_ignore_ascii_case("UTF8") && !encoding.eq_ignore_ascii_case("UNICODE") {
        return Err(ConnectorError::new(
            ConnectorErrorCode::Unsupported,
            "PostgreSQL connection must use UTF8 client encoding",
        ));
    }

    Ok(tx)
}

/// Maps connection-phase errors so socket/handshake timeouts report `NetworkUnreachable` rather
/// than `QueryTimeout`, and never exposes credentials or addresses.
pub fn map_connect_error(err: &tokio_postgres::Error) -> ConnectorError {
    if let Some(db_err) = err.as_db_error() {
        return match db_err.code().code() {
            "28P01" | "28000" => {
                ConnectorError::authentication_failed("authentication failed for PostgreSQL source")
            }
            "3D000" => ConnectorError::new(
                ConnectorErrorCode::DatabaseNotFound,
                "PostgreSQL database does not exist",
            ),
            "42501" => ConnectorError::new(
                ConnectorErrorCode::PermissionDenied,
                "permission denied by PostgreSQL",
            ),
            "53300" => ConnectorError::new(
                ConnectorErrorCode::NetworkUnreachable,
                "PostgreSQL server rejected connection due to connection limit",
            ),
            _ => ConnectorError::new(
                ConnectorErrorCode::NetworkUnreachable,
                "could not open PostgreSQL session",
            ),
        };
    }

    if has_array_too_large_source(err) {
        return ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "PostgreSQL row exceeds the 32 MiB message limit",
        );
    }

    if has_tls_source(err) || err.to_string() == "error performing TLS handshake" {
        return ConnectorError::new(
            ConnectorErrorCode::TlsError,
            "TLS handshake or certificate verification failed",
        );
    }

    if err.to_string() == "authentication error" {
        return ConnectorError::authentication_failed(
            "authentication failed for PostgreSQL source",
        );
    }

    ConnectorError::new(
        ConnectorErrorCode::NetworkUnreachable,
        "could not connect to PostgreSQL server",
    )
}

/// Shift metadata when a PostgreSQL query is wrapped in `SELECT ... FROM (<inner>) AS _d2d_q(...)`.
#[derive(Clone, Copy, Debug)]
pub struct SqlWrapperShift {
    pub prefix_chars: usize,
    pub inner_chars: usize,
    pub leading_trimmed_chars: usize,
}

/// Maps any `tokio_postgres::Error` during a session/query to a safe [`ConnectorError`].
pub fn map_driver_error(err: &tokio_postgres::Error) -> ConnectorError {
    map_error(err, None, None, false)
}

/// Maps an error of the prepare step and keeps the server's own text for class `42`. PostgreSQL
/// only analyses the statement there and reads no rows, so that text cannot contain a row value.
pub fn map_prepare_error(err: &tokio_postgres::Error, sql: &str) -> ConnectorError {
    map_error(err, Some(sql), None, true)
}

/// Like [`map_prepare_error`], adjusting wrapped-query offsets back into `sql`.
pub fn map_prepare_error_shifted(
    err: &tokio_postgres::Error,
    sql: &str,
    shift: Option<SqlWrapperShift>,
) -> ConnectorError {
    map_error(err, Some(sql), shift, true)
}

/// Maps an error raised while a statement runs. The server's text is never passed on, because it
/// can quote row values, even for class `42` (`email::regclass`).
pub fn map_execute_error(err: &tokio_postgres::Error, sql: &str) -> ConnectorError {
    map_error(err, Some(sql), None, false)
}

/// Maps an execution error while checking whether [`super::frames::FrameGuard`] closed the stream
/// after refusing an oversized wire message.
pub fn map_execute_error_with_guard(
    err: &tokio_postgres::Error,
    sql: &str,
    rejected: &AtomicUsize,
) -> ConnectorError {
    map_execute_error_with_guard_shifted(err, sql, None, rejected)
}

/// Like [`map_execute_error_with_guard`], adjusting wrapped-query offsets back into `sql`.
pub fn map_execute_error_with_guard_shifted(
    err: &tokio_postgres::Error,
    sql: &str,
    shift: Option<SqlWrapperShift>,
    rejected: &AtomicUsize,
) -> ConnectorError {
    if err.is_closed() && rejected.load(Ordering::Relaxed) > 0 {
        return ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "PostgreSQL row exceeds the 32 MiB message limit",
        );
    }
    map_error(err, Some(sql), shift, false)
}

fn map_error(
    err: &tokio_postgres::Error,
    sql: Option<&str>,
    shift: Option<SqlWrapperShift>,
    keep_server_text: bool,
) -> ConnectorError {
    if let Some(db_err) = err.as_db_error() {
        let state = db_err.code().code();
        let position = sql.and_then(|text| {
            let pos = match db_err.position() {
                Some(tokio_postgres::error::ErrorPosition::Original(char_pos)) => *char_pos,
                _ => return None,
            };
            let adjusted = adjust_char_position(pos, shift)?;
            char_offset_to_position(text, adjusted)
        });

        let query_msg = keep_server_text.then(|| sanitize_db_message(db_err.message()));
        let mut mapped = match state {
            "28P01" | "28000" => {
                ConnectorError::authentication_failed("authentication failed for PostgreSQL source")
            }
            "3D000" => ConnectorError::new(
                ConnectorErrorCode::DatabaseNotFound,
                "PostgreSQL database does not exist",
            ),
            "42P01" | "3F000" => ConnectorError::new(
                ConnectorErrorCode::TableNotFound,
                query_msg.unwrap_or_else(|| "requested schema or table does not exist".to_owned()),
            ),
            "42501" => ConnectorError::new(
                ConnectorErrorCode::PermissionDenied,
                "permission denied by PostgreSQL",
            ),
            "25006" => ConnectorError::read_only_violation(
                "PostgreSQL refused write inside read-only transaction",
            ),
            "57014" => {
                if db_err.message().contains("statement timeout") {
                    ConnectorError::new(
                        ConnectorErrorCode::QueryTimeout,
                        "PostgreSQL query exceeded statement timeout",
                    )
                } else {
                    ConnectorError::cancelled()
                }
            }
            "53300" => ConnectorError::new(
                ConnectorErrorCode::NetworkUnreachable,
                "PostgreSQL server rejected connection due to connection limit",
            ),
            s if s.starts_with("22") => {
                ConnectorError::new(ConnectorErrorCode::ValueError, data_error_text(s))
            }
            s if s.starts_with("42") => ConnectorError::new(
                ConnectorErrorCode::SyntaxError,
                query_msg.unwrap_or_else(|| "SQL error reported by PostgreSQL".to_owned()),
            ),
            s if s.starts_with("08") => ConnectorError::new(
                ConnectorErrorCode::NetworkUnreachable,
                "PostgreSQL connection error",
            ),
            _ => ConnectorError::new(ConnectorErrorCode::Internal, "PostgreSQL query failed"),
        };

        if let Some(pos) = position {
            mapped = mapped.with_position(pos);
        }
        return mapped;
    }

    if has_array_too_large_source(err) {
        return ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "PostgreSQL row exceeds the 32 MiB message limit",
        );
    }

    if has_tls_source(err) || err.to_string() == "error performing TLS handshake" {
        return ConnectorError::new(
            ConnectorErrorCode::TlsError,
            "TLS handshake or certificate verification failed",
        );
    }

    let summary = err.to_string();
    if summary == "authentication error" {
        return ConnectorError::authentication_failed(
            "authentication failed for PostgreSQL source",
        );
    }
    if summary == "timeout waiting for server" || is_timeout_io(err) {
        return ConnectorError::new(
            ConnectorErrorCode::QueryTimeout,
            "timed out communicating with PostgreSQL server",
        );
    }
    if err.is_closed()
        || summary == "error connecting to server"
        || summary == "error communicating with the server"
    {
        return ConnectorError::new(
            ConnectorErrorCode::NetworkUnreachable,
            "could not connect to PostgreSQL server",
        );
    }

    ConnectorError::new(
        ConnectorErrorCode::Internal,
        "unexpected PostgreSQL driver error",
    )
}

/// Fixed texts for class `22`, whose server messages often quote the offending value.
fn data_error_text(state: &str) -> &'static str {
    match state {
        "22012" => "division by zero",
        "22003" => "numeric value out of range",
        "22008" => "date or time value out of range",
        "22P02" | "22007" | "22018" => "invalid input value for the data type",
        _ => "a value is not valid for this operation",
    }
}

fn sanitize_db_message(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(300)
        .collect();
    if cleaned.trim().is_empty() {
        "SQL error reported by PostgreSQL".to_owned()
    } else {
        cleaned
    }
}

fn has_array_too_large_source(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = err.source();
    while let Some(cause) = current {
        if cause.is::<super::types::ArrayTooLargeError>() {
            return true;
        }
        current = cause.source();
    }
    false
}

fn has_tls_source(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = err.source();
    while let Some(cause) = current {
        if cause.is::<rustls::Error>() {
            return true;
        }
        if let Some(io_err) = cause.downcast_ref::<io::Error>()
            && io_err
                .get_ref()
                .is_some_and(|inner| inner.is::<rustls::Error>())
        {
            return true;
        }
        current = cause.source();
    }
    false
}

fn is_timeout_io(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = err.source();
    while let Some(cause) = current {
        if let Some(io_err) = cause.downcast_ref::<io::Error>()
            && io_err.kind() == io::ErrorKind::TimedOut
        {
            return true;
        }
        current = cause.source();
    }
    false
}

/// Converts a PostgreSQL 1-based character offset into 1-based `(line, column)`.
#[must_use]
pub fn char_offset_to_position(sql: &str, char_offset_1based: u32) -> Option<ErrorPosition> {
    ErrorPosition::from_char_offset_1based(sql, char_offset_1based)
}

fn adjust_char_position(char_pos_1based: u32, shift: Option<SqlWrapperShift>) -> Option<u32> {
    match shift {
        Some(s) => {
            let pos_usize = char_pos_1based as usize;
            if pos_usize <= s.prefix_chars || pos_usize > s.prefix_chars + s.inner_chars {
                return None;
            }
            u32::try_from((pos_usize - s.prefix_chars) + s.leading_trimmed_chars).ok()
        }
        None => Some(char_pos_1based),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_shift_maps_char_position_back_to_user_sql() {
        let user_sql = "\n  SELECT 'phở',\n    bad_expr FROM sortable;";
        let inner = user_sql.trim().trim_end_matches(';');
        let prefix = "SELECT c0::text, c1 FROM (";
        let wrapped = format!("{prefix}{inner}) AS _d2d_q(c0, c1)");
        let shift = SqlWrapperShift {
            prefix_chars: prefix.chars().count(),
            inner_chars: inner.chars().count(),
            leading_trimmed_chars: 3, // "\n  "
        };
        let bad_char_in_wrapped = u32::try_from(
            wrapped
                .char_indices()
                .position(|(i, _)| wrapped[i..].starts_with("bad_expr"))
                .unwrap()
                + 1,
        )
        .unwrap();
        let adjusted = adjust_char_position(bad_char_in_wrapped, Some(shift)).unwrap();
        let pos = char_offset_to_position(user_sql, adjusted).unwrap();
        assert_eq!(pos, ErrorPosition { line: 3, column: 5 });
    }

    #[tokio::test]
    async fn server_notices_never_reach_logs() {
        use std::sync::Mutex;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        use tracing_subscriber::fmt::MakeWriter;

        #[derive(Clone, Default)]
        struct SharedLogs(Arc<Mutex<Vec<u8>>>);

        impl io::Write for SharedLogs {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        impl<'a> MakeWriter<'a> for SharedLogs {
            type Writer = Self;
            fn make_writer(&'a self) -> Self::Writer {
                self.clone()
            }
        }

        fn pg_msg(tag: u8, body: &[u8]) -> Vec<u8> {
            let len = (body.len() + 4) as u32;
            let mut out = Vec::with_capacity(1 + body.len() + 4);
            out.push(tag);
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(body);
            out
        }

        let logs = SharedLogs::default();
        let _ = tracing_subscriber::fmt()
            .with_writer(logs.clone())
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .try_init();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut len_buf = [0u8; 4];
            sock.read_exact(&mut len_buf).await.unwrap();
            let len = u32::from_be_bytes(len_buf) as usize;
            let mut rest = vec![0u8; len - 4];
            sock.read_exact(&mut rest).await.unwrap();

            // AuthOk + BackendKeyData + ReadyForQuery
            sock.write_all(&pg_msg(b'R', &0i32.to_be_bytes()))
                .await
                .unwrap();
            let mut key = Vec::new();
            key.extend_from_slice(&1i32.to_be_bytes());
            key.extend_from_slice(&2i32.to_be_bytes());
            sock.write_all(&pg_msg(b'K', &key)).await.unwrap();
            sock.write_all(&pg_msg(b'Z', b"I")).await.unwrap();

            // Read first query (`Q`), respond with NoticeResponse containing secret + CommandComplete + ReadyForQuery.
            let mut tag = [0u8; 1];
            if sock.read_exact(&mut tag).await.is_ok() {
                sock.read_exact(&mut len_buf).await.unwrap();
                let qlen = u32::from_be_bytes(len_buf) as usize;
                let mut qrest = vec![0u8; qlen - 4];
                sock.read_exact(&mut qrest).await.unwrap();

                let mut notice = Vec::new();
                notice.extend_from_slice(b"SNOTICE\0");
                notice.extend_from_slice(b"C00000\0");
                notice.extend_from_slice(b"MSECRET-NOTICE-TEXT\0");
                notice.push(0);
                sock.write_all(&pg_msg(b'N', &notice)).await.unwrap();
                sock.write_all(&pg_msg(b'C', b"SELECT 0\0")).await.unwrap();
                sock.write_all(&pg_msg(b'Z', b"I")).await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        });

        let cfg = PostgresConfig {
            host: "127.0.0.1".to_owned(),
            port: addr.port(),
            database: "postgres".to_owned(),
            username: "ro".to_owned(),
            tls_mode: TlsMode::Disable,
            ca_cert: None,
        };
        let conn = connect(
            &cfg,
            "secret",
            &CancellationToken::new(),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        let _ = conn.client.batch_execute("SELECT 1").await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        drop(conn);
        let _ = server.await;

        let captured = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
        assert!(
            !captured.contains("SECRET-NOTICE-TEXT"),
            "server notice leaked into logs: {captured}"
        );
    }
}
