use std::{net::IpAddr, str::FromStr};

use data2dash_protocol::sources::{
    FieldGroup, FieldKind, FieldSpec, FieldValidation, SelectOption, SourceWarning, WarningCode,
    WarningSeverity,
};
use mysql_async::{Opts, OptsBuilder, SslOpts};
use percent_encoding::percent_decode_str;
use rustls::pki_types::{CertificateDer, ServerName, pem};
use serde_json::{Value, json};
use url::{Host, Url};

use crate::connectors::ConnectorError;

pub const DEFAULT_PORT: u16 = 3306;
pub const DEFAULT_QUERY_TIMEOUT_SECS: u64 = 30;
pub const MAX_QUERY_TIMEOUT_SECS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsMode {
    Require,
    Disable,
}

impl TlsMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Require => "require",
            Self::Disable => "disable",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedMysqlUrl {
    pub host: String,
    pub port: u16,
    pub database: Option<String>,
    pub username: Option<String>,
    pub has_password: bool,
    pub tls_mode: Option<TlsMode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MysqlConfig {
    pub host: String,
    pub port: u16,
    pub database: Option<String>,
    pub username: String,
    pub tls_mode: TlsMode,
    pub ca_cert: Option<String>,
    pub tls_server_name: Option<String>,
    pub query_timeout_secs: u64,
}

pub fn descriptor_fields() -> Vec<FieldSpec> {
    vec![
        field(
            "host",
            FieldKind::Text,
            FieldGroup::Connection,
            false,
            false,
            true,
            None,
            Some("db.example.com"),
            None,
            Some(FieldValidation {
                min: None,
                max: None,
                max_length: Some(255),
                pattern: None,
            }),
            Vec::new(),
        ),
        field(
            "port",
            FieldKind::Number,
            FieldGroup::Connection,
            false,
            false,
            true,
            Some(json!(DEFAULT_PORT)),
            Some("3306"),
            None,
            Some(FieldValidation {
                min: Some(1),
                max: Some(65_535),
                max_length: None,
                pattern: None,
            }),
            Vec::new(),
        ),
        field(
            "database",
            FieldKind::Text,
            FieldGroup::Connection,
            false,
            false,
            true,
            None,
            Some("analytics"),
            Some("connectors.mysql.fields.database_help"),
            Some(FieldValidation {
                min: None,
                max: None,
                max_length: Some(128),
                pattern: None,
            }),
            Vec::new(),
        ),
        field(
            "connection_url",
            FieldKind::Text,
            FieldGroup::Connection,
            false,
            false,
            true,
            None,
            Some("mysql://data2dash_ro@db.example.com:3306/analytics"),
            Some("connectors.mysql.fields.connection_url_help"),
            Some(FieldValidation {
                min: None,
                max: None,
                max_length: Some(1024),
                pattern: None,
            }),
            Vec::new(),
        ),
        field(
            "username",
            FieldKind::Text,
            FieldGroup::Authentication,
            false,
            false,
            false,
            None,
            Some("data2dash_ro"),
            Some("connectors.mysql.fields.username_help"),
            Some(FieldValidation {
                min: None,
                max: None,
                max_length: Some(128),
                pattern: None,
            }),
            Vec::new(),
        ),
        field(
            "password",
            FieldKind::Password,
            FieldGroup::Authentication,
            false,
            true,
            false,
            None,
            None,
            None,
            Some(FieldValidation {
                min: None,
                max: None,
                max_length: Some(512),
                pattern: None,
            }),
            Vec::new(),
        ),
        field(
            "tls_mode",
            FieldKind::Select,
            FieldGroup::Tls,
            true,
            false,
            true,
            Some(json!("require")),
            None,
            Some("connectors.mysql.fields.tls_mode_help"),
            None,
            vec![
                SelectOption {
                    value: "require".to_owned(),
                    label_key: "connectors.tls.require".to_owned(),
                },
                SelectOption {
                    value: "verify_full".to_owned(),
                    label_key: "connectors.tls.verify_full".to_owned(),
                },
                SelectOption {
                    value: "disable".to_owned(),
                    label_key: "connectors.tls.disable".to_owned(),
                },
            ],
        ),
        field(
            "ca_cert",
            FieldKind::Textarea,
            FieldGroup::Tls,
            false,
            false,
            true,
            None,
            Some("-----BEGIN CERTIFICATE-----\n..."),
            Some("connectors.mysql.fields.ca_cert_help"),
            Some(FieldValidation {
                min: None,
                max: None,
                max_length: Some(65_536),
                pattern: None,
            }),
            Vec::new(),
        ),
        field(
            "tls_server_name",
            FieldKind::Text,
            FieldGroup::Tls,
            false,
            false,
            true,
            None,
            Some("db.example.com"),
            Some("connectors.mysql.fields.tls_server_name_help"),
            Some(FieldValidation {
                min: None,
                max: None,
                max_length: Some(255),
                pattern: None,
            }),
            Vec::new(),
        ),
        field(
            "query_timeout_secs",
            FieldKind::Number,
            FieldGroup::Advanced,
            false,
            false,
            false,
            Some(json!(DEFAULT_QUERY_TIMEOUT_SECS)),
            Some("30"),
            Some("connectors.mysql.fields.query_timeout_help"),
            Some(FieldValidation {
                min: Some(1),
                max: Some(MAX_QUERY_TIMEOUT_SECS as i64),
                max_length: None,
                pattern: None,
            }),
            Vec::new(),
        ),
    ]
}

#[allow(clippy::too_many_arguments)]
fn field(
    key: &str,
    kind: FieldKind,
    group: FieldGroup,
    required: bool,
    secret: bool,
    destination: bool,
    default_value: Option<Value>,
    placeholder: Option<&str>,
    help_key: Option<&str>,
    validation: Option<FieldValidation>,
    options: Vec<SelectOption>,
) -> FieldSpec {
    FieldSpec {
        key: key.to_owned(),
        label_key: format!("connectors.fields.{key}"),
        help_key: help_key.map(ToOwned::to_owned),
        placeholder: placeholder.map(ToOwned::to_owned),
        kind,
        group,
        required,
        secret,
        destination,
        default_value,
        validation,
        options,
    }
}

/// Parses a `mysql://` or `mariadb://` URL for form fill or connection settings without ever
/// exposing embedded credentials in error messages.
pub fn parse_mysql_url(raw: &str) -> Result<ParsedMysqlUrl, ConnectorError> {
    let trimmed = raw.trim();
    let url = Url::parse(trimmed).map_err(|_| {
        ConnectorError::invalid_config("connection URL is not a valid MySQL or MariaDB URL")
    })?;
    if !matches!(url.scheme(), "mysql" | "mariadb") {
        return Err(ConnectorError::invalid_config(
            "connection URL scheme must be mysql:// or mariadb://",
        ));
    }
    let host = match url.host() {
        Some(Host::Domain(domain)) if !domain.is_empty() => domain.to_owned(),
        Some(Host::Ipv4(addr)) => addr.to_string(),
        Some(Host::Ipv6(addr)) => addr.to_string(),
        _ => {
            return Err(ConnectorError::invalid_config(
                "connection URL must include a host",
            ));
        }
    };
    let port = url.port().unwrap_or(DEFAULT_PORT);
    let username = (!url.username().is_empty()).then(|| {
        percent_decode_str(url.username())
            .decode_utf8_lossy()
            .into_owned()
    });
    let has_password = url.password().is_some();
    let database = url
        .path_segments()
        .and_then(|mut segments| {
            let first = segments.next()?;
            let extra = segments.next();
            Some((first, extra))
        })
        .map(|(first, extra)| {
            if extra.is_some() {
                return Err(ConnectorError::invalid_config(
                    "connection URL path must contain only a database name",
                ));
            }
            let decoded = percent_decode_str(first).decode_utf8_lossy().into_owned();
            Ok(decoded)
        })
        .transpose()?
        .filter(|db| !db.is_empty());

    let mut tls_mode = None;
    for (k, v) in url.query_pairs() {
        match k.to_ascii_lowercase().as_str() {
            "tls_mode" | "ssl_mode" | "ssl-mode" | "sslmode" => {
                tls_mode = Some(parse_tls_mode_str(&v)?);
            }
            "require_ssl" => match v.to_ascii_lowercase().as_str() {
                "true" | "1" => tls_mode = Some(TlsMode::Require),
                "false" | "0" => tls_mode = Some(TlsMode::Disable),
                _ => {
                    return Err(ConnectorError::invalid_config(
                        "invalid require_ssl parameter in connection URL",
                    ));
                }
            },
            _ => {
                return Err(ConnectorError::invalid_config(
                    "unsupported query parameter in connection URL",
                ));
            }
        }
    }

    Ok(ParsedMysqlUrl {
        host,
        port,
        database,
        username,
        has_password,
        tls_mode,
    })
}

fn parse_tls_mode_str(raw: &str) -> Result<TlsMode, ConnectorError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "require" | "verify_full" | "verify-full" | "verify_identity" => Ok(TlsMode::Require),
        "disable" | "disabled" => Ok(TlsMode::Disable),
        _ => Err(ConnectorError::invalid_config(
            "tls_mode must be 'require', 'verify_full', or 'disable'",
        )),
    }
}

#[must_use]
pub fn is_local_host(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match IpAddr::from_str(trimmed) {
        Ok(IpAddr::V4(v4)) => v4.is_loopback(),
        Ok(IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        Err(_) => false,
    }
}

fn validate_ca_pem(pem_text: &str) -> Result<(), ConnectorError> {
    let mut count = 0usize;
    for item in pem::SliceIter::<CertificateDer<'_>>::new(pem_text.as_bytes()) {
        item.map_err(|_| {
            ConnectorError::invalid_config("ca_cert must contain valid PEM-encoded certificates")
        })?;
        count += 1;
    }
    if count == 0 {
        return Err(ConnectorError::invalid_config(
            "ca_cert does not contain any PEM certificate blocks",
        ));
    }
    Ok(())
}

fn opt_string<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, ConnectorError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(ConnectorError::invalid_config(format!(
            "field '{key}' must be a string"
        ))),
    }
}

fn opt_u64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u64>, ConnectorError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or_else(|| {
            ConnectorError::invalid_config(format!("field '{key}' must be a positive integer"))
        }),
        Some(_) => Err(ConnectorError::invalid_config(format!(
            "field '{key}' must be a number"
        ))),
    }
}

impl MysqlConfig {
    pub fn parse(config: &Value) -> Result<Self, ConnectorError> {
        let Some(obj) = config.as_object() else {
            return Err(ConnectorError::invalid_config(
                "source config must be a JSON object",
            ));
        };

        let url_parsed = opt_string(obj, "connection_url")?
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|raw| {
                let parsed = parse_mysql_url(raw)?;
                if parsed.has_password {
                    return Err(ConnectorError::invalid_config(
                        "connection_url must not contain a password; enter the password in the secret field",
                    ));
                }
                Ok(parsed)
            })
            .transpose()?;

        let host = opt_string(obj, "host")?
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| url_parsed.as_ref().map(|u| u.host.clone()))
            .ok_or_else(|| ConnectorError::invalid_config("host is required"))?;
        if host.contains('\0') || host.chars().any(char::is_whitespace) {
            return Err(ConnectorError::invalid_config("host is not valid"));
        }

        let port_num = opt_u64(obj, "port")?
            .or_else(|| url_parsed.as_ref().map(|u| u64::from(u.port)))
            .unwrap_or(u64::from(DEFAULT_PORT));
        let port = u16::try_from(port_num)
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| ConnectorError::invalid_config("port must be between 1 and 65535"))?;

        let database = opt_string(obj, "database")?
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| url_parsed.as_ref().and_then(|u| u.database.clone()));
        if database.as_deref().is_some_and(|db| db.contains('\0')) {
            return Err(ConnectorError::invalid_config("database name is not valid"));
        }

        let username = opt_string(obj, "username")?
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| url_parsed.as_ref().and_then(|u| u.username.clone()))
            .ok_or_else(|| ConnectorError::invalid_config("username is required"))?;
        if username.contains('\0') {
            return Err(ConnectorError::invalid_config("username is not valid"));
        }

        let tls_mode = match opt_string(obj, "tls_mode")? {
            Some(raw) if !raw.trim().is_empty() => parse_tls_mode_str(raw)?,
            _ => url_parsed
                .as_ref()
                .and_then(|u| u.tls_mode)
                .unwrap_or(TlsMode::Require),
        };

        if tls_mode == TlsMode::Disable && !is_local_host(&host) {
            return Err(ConnectorError::invalid_config(
                "TLS is required for non-local hosts",
            ));
        }

        let ca_cert = opt_string(obj, "ca_cert")?
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(ref pem_text) = ca_cert {
            validate_ca_pem(pem_text)?;
        }

        let tls_server_name = opt_string(obj, "tls_server_name")?
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|name| {
                let clean = name.trim_start_matches('[').trim_end_matches(']');
                ServerName::try_from(clean).map_err(|_| {
                    ConnectorError::invalid_config(
                        "tls_server_name must be a valid DNS host name or IP address",
                    )
                })?;
                Ok::<_, ConnectorError>(clean.to_owned())
            })
            .transpose()?;

        let query_timeout_secs =
            opt_u64(obj, "query_timeout_secs")?.unwrap_or(DEFAULT_QUERY_TIMEOUT_SECS);
        if !(1..=MAX_QUERY_TIMEOUT_SECS).contains(&query_timeout_secs) {
            return Err(ConnectorError::invalid_config(
                "query_timeout_secs must be between 1 and 300",
            ));
        }

        Ok(Self {
            host,
            port,
            database,
            username,
            tls_mode,
            ca_cert,
            tls_server_name,
            query_timeout_secs,
        })
    }

    pub fn static_warnings(&self) -> Vec<SourceWarning> {
        if self.tls_mode == TlsMode::Disable {
            vec![SourceWarning {
                code: WarningCode::TlsDisabled,
                severity: WarningSeverity::Warning,
                message_key: "warnings.tls_disabled".to_owned(),
                details: None,
            }]
        } else {
            Vec::new()
        }
    }

    pub fn build_opts(&self, password: &str) -> Result<Opts, ConnectorError> {
        let host = self.host.trim_start_matches('[').trim_end_matches(']');
        let mut builder = OptsBuilder::default()
            .ip_or_hostname(host)
            .tcp_port(self.port)
            .user(Some(self.username.clone()))
            .pass(Some(password.to_owned()))
            .db_name(self.database.clone())
            .prefer_socket(false)
            .tcp_nodelay(true)
            .stmt_cache_size(Some(0));

        match self.tls_mode {
            TlsMode::Disable => {
                builder = builder.ssl_opts(None::<SslOpts>);
            }
            TlsMode::Require => {
                static RUSTLS_PROVIDER: std::sync::Once = std::sync::Once::new();
                RUSTLS_PROVIDER.call_once(|| {
                    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
                });

                let mut ssl = SslOpts::default()
                    .with_danger_accept_invalid_certs(false)
                    .with_danger_skip_domain_validation(false);

                if let Some(ref pem_text) = self.ca_cert {
                    ssl = ssl
                        .with_root_certs(vec![pem_text.as_bytes().to_vec().into()])
                        .with_disable_built_in_roots(true);
                } else {
                    let native = rustls_native_certs::load_native_certs();
                    let extra_roots: Vec<_> = native
                        .certs
                        .into_iter()
                        .map(|cert| cert.to_vec().into())
                        .collect();
                    if !extra_roots.is_empty() {
                        ssl = ssl.with_root_certs(extra_roots);
                    }
                    ssl = ssl.with_disable_built_in_roots(false);
                }

                if let Some(ref server_name) = self.tls_server_name {
                    ssl = ssl.with_danger_tls_hostname_override(Some(server_name.clone()));
                }

                builder = builder.ssl_opts(Some(ssl));
            }
        }

        Ok(Opts::from(builder))
    }
}
