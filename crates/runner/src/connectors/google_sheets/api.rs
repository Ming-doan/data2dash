//! Google Drive & Sheets API client and server-assisted OAuth token refresh.

use std::{fmt, time::Duration};

use data2dash_protocol::oauth::{RefreshOAuthToken, RefreshOAuthTokenAnswer};
use futures_util::future::BoxFuture;
use reqwest::{Client, StatusCode, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::Status;

const DEFAULT_DRIVE_BASE: &str = "https://www.googleapis.com/drive/v3";
const DEFAULT_SHEETS_BASE: &str = "https://sheets.googleapis.com/v4";
const SPREADSHEET_MIME: &str = "application/vnd.google-apps.spreadsheet";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_META_BYTES: usize = 1024 * 1024;
const MAX_VALUES_BYTES: usize = 64 * 1024 * 1024;
const MAX_SHEETS: usize = 50;
const MAX_ROWS: usize = 10_000_000;
const MAX_CELLS: usize = 5_000_000;
const MAX_COLUMNS: usize = 1_000;
const BATCH_RANGES: usize = 10;

/// Stored inside `SourceSecrets` under key `"oauth_token"`.
#[derive(Clone, Serialize, Deserialize)]
pub struct OAuthToken {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub refresh_binding: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

impl fmt::Debug for OAuthToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthToken")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "refresh_binding",
                &self.refresh_binding.as_ref().map(|_| "[REDACTED]"),
            )
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshError {
    Revoked,
    Unavailable,
    Failed,
}

pub trait OAuthRefresher: Send + Sync {
    fn refresh<'a>(
        &'a self,
        source_id: Uuid,
        provider: &'a str,
        refresh_token: &'a str,
        binding: &'a str,
    ) -> BoxFuture<'a, Result<RefreshOAuthTokenAnswer, RefreshError>>;
}

/// Refreshes OAuth tokens by asking the connected server over `/ws/runner`.
pub struct PeerOAuthRefresher {
    status: watch::Receiver<Status>,
}

impl PeerOAuthRefresher {
    #[must_use]
    pub fn new(status: watch::Receiver<Status>) -> Self {
        Self { status }
    }
}

impl OAuthRefresher for PeerOAuthRefresher {
    fn refresh<'a>(
        &'a self,
        source_id: Uuid,
        provider: &'a str,
        refresh_token: &'a str,
        binding: &'a str,
    ) -> BoxFuture<'a, Result<RefreshOAuthTokenAnswer, RefreshError>> {
        Box::pin(async move {
            let peer = match &*self.status.borrow() {
                Status::Online(peer) => peer.clone(),
                _ => return Err(RefreshError::Unavailable),
            };
            let request = RefreshOAuthToken {
                source_id,
                provider: provider.to_owned(),
                refresh_token: refresh_token.to_owned(),
                binding: binding.to_owned(),
            };
            let call = peer
                .call(request, Duration::from_secs(15))
                .await
                .map_err(|_| RefreshError::Unavailable)?;
            match call.answer().await {
                Ok(answer) => Ok(answer),
                Err(data2dash_protocol::CallError::Failed(failure))
                    if failure.code == "oauth_revoked" =>
                {
                    Err(RefreshError::Revoked)
                }
                Err(_) => Err(RefreshError::Failed),
            }
        })
    }
}

/// Refresher used in tests or contexts without a server connection.
pub struct NoopOAuthRefresher;

impl OAuthRefresher for NoopOAuthRefresher {
    fn refresh<'a>(
        &'a self,
        _source_id: Uuid,
        _provider: &'a str,
        _refresh_token: &'a str,
        _binding: &'a str,
    ) -> BoxFuture<'a, Result<RefreshOAuthTokenAnswer, RefreshError>> {
        Box::pin(async { Err(RefreshError::Unavailable) })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveFileMeta {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub modified_time: Option<String>,
    pub version: Option<String>,
}

impl DriveFileMeta {
    #[must_use]
    pub fn is_spreadsheet(&self) -> bool {
        self.mime_type == SPREADSHEET_MIME
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SheetValues {
    pub name: String,
    pub rows: Vec<Vec<Option<String>>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DownloadedWorkbook {
    pub sheets: Vec<SheetValues>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleApiError {
    Unauthorized,
    PermissionDenied,
    NotFound,
    TooManySheets,
    TooManyRows,
    TooManyColumns,
    TooLarge,
    Timeout,
    Cancelled,
    Network,
    InvalidResponse,
}

#[derive(Clone)]
pub struct GoogleApiClient {
    http: Client,
    drive_base: String,
    sheets_base: String,
}

impl GoogleApiClient {
    pub fn system() -> Result<Self, reqwest::Error> {
        let http = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .user_agent("data2dash-runner")
            .build()?;
        Ok(Self {
            http,
            drive_base: DEFAULT_DRIVE_BASE.to_owned(),
            sheets_base: DEFAULT_SHEETS_BASE.to_owned(),
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(drive_base: impl Into<String>, sheets_base: impl Into<String>) -> Self {
        let http = Client::builder()
            .redirect(Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .user_agent("data2dash-runner-test")
            .build()
            .expect("test reqwest client builds");
        Self {
            http,
            drive_base: drive_base.into().trim_end_matches('/').to_owned(),
            sheets_base: sheets_base.into().trim_end_matches('/').to_owned(),
        }
    }

    pub async fn get_file_metadata(
        &self,
        access_token: &str,
        file_id: &str,
        cancel: &CancellationToken,
    ) -> Result<DriveFileMeta, GoogleApiError> {
        let url = format!("{}/files/{file_id}", self.drive_base);
        let bytes = self
            .get_json_bytes(
                &url,
                &[
                    ("fields", "id,name,mimeType,modifiedTime,version"),
                    ("supportsAllDrives", "true"),
                ],
                access_token,
                MAX_META_BYTES,
                cancel,
            )
            .await?;

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawMeta {
            id: Option<String>,
            name: Option<String>,
            mime_type: Option<String>,
            modified_time: Option<String>,
            version: Option<String>,
        }

        let raw: RawMeta =
            serde_json::from_slice(&bytes).map_err(|_| GoogleApiError::InvalidResponse)?;
        Ok(DriveFileMeta {
            id: raw.id.unwrap_or_else(|| file_id.to_owned()),
            name: raw.name.unwrap_or_else(|| "Google Sheet".to_owned()),
            mime_type: raw.mime_type.unwrap_or_default(),
            modified_time: raw.modified_time,
            version: raw.version,
        })
    }

    pub async fn list_grid_sheets(
        &self,
        access_token: &str,
        spreadsheet_id: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, GoogleApiError> {
        let url = format!("{}/spreadsheets/{spreadsheet_id}", self.sheets_base);
        let bytes = self
            .get_json_bytes(
                &url,
                &[(
                    "fields",
                    "properties.title,sheets.properties(title,sheetType)",
                )],
                access_token,
                MAX_META_BYTES,
                cancel,
            )
            .await?;

        #[derive(Deserialize)]
        struct RawSpreadsheet {
            #[serde(default)]
            sheets: Vec<RawSheet>,
        }
        #[derive(Deserialize)]
        struct RawSheet {
            properties: RawSheetProperties,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawSheetProperties {
            title: String,
            #[serde(default)]
            sheet_type: Option<String>,
        }

        let parsed: RawSpreadsheet =
            serde_json::from_slice(&bytes).map_err(|_| GoogleApiError::InvalidResponse)?;
        let titles: Vec<String> = parsed
            .sheets
            .into_iter()
            .filter(|sheet| {
                sheet
                    .properties
                    .sheet_type
                    .as_deref()
                    .is_none_or(|kind| kind == "GRID")
            })
            .map(|sheet| sheet.properties.title)
            .collect();
        if titles.len() > MAX_SHEETS {
            return Err(GoogleApiError::TooManySheets);
        }
        Ok(titles)
    }

    pub async fn download_workbook(
        &self,
        access_token: &str,
        spreadsheet_id: &str,
        cancel: &CancellationToken,
    ) -> Result<DownloadedWorkbook, GoogleApiError> {
        self.download_workbook_with_limits(
            access_token,
            spreadsheet_id,
            MAX_VALUES_BYTES,
            MAX_CELLS,
            cancel,
        )
        .await
    }

    pub(crate) async fn download_workbook_with_limits(
        &self,
        access_token: &str,
        spreadsheet_id: &str,
        max_values_bytes: usize,
        max_cells: usize,
        cancel: &CancellationToken,
    ) -> Result<DownloadedWorkbook, GoogleApiError> {
        let titles = self
            .list_grid_sheets(access_token, spreadsheet_id, cancel)
            .await?;
        let mut sheets = Vec::with_capacity(titles.len());
        let mut total_cells = 0usize;
        let mut remaining_bytes = max_values_bytes;

        for chunk in titles.chunks(BATCH_RANGES) {
            let mut query: Vec<(&str, String)> = vec![
                ("majorDimension", "ROWS".to_owned()),
                ("valueRenderOption", "UNFORMATTED_VALUE".to_owned()),
                ("dateTimeRenderOption", "FORMATTED_STRING".to_owned()),
            ];
            for title in chunk {
                query.push(("ranges", format!("'{}'", title.replace('\'', "''"))));
            }
            let url = format!(
                "{}/spreadsheets/{spreadsheet_id}/values:batchGet",
                self.sheets_base
            );
            let query_refs: Vec<(&str, &str)> =
                query.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let bytes = self
                .get_json_bytes(&url, &query_refs, access_token, remaining_bytes, cancel)
                .await?;
            remaining_bytes = remaining_bytes.saturating_sub(bytes.len());

            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct BatchResponse {
                #[serde(default)]
                value_ranges: Vec<ValueRange>,
            }
            #[derive(Deserialize)]
            struct ValueRange {
                #[serde(default)]
                values: Vec<Vec<Value>>,
            }

            let parsed: BatchResponse =
                serde_json::from_slice(&bytes).map_err(|_| GoogleApiError::InvalidResponse)?;
            if parsed.value_ranges.len() != chunk.len() {
                return Err(GoogleApiError::InvalidResponse);
            }

            for (title, range) in chunk.iter().zip(parsed.value_ranges) {
                if range.values.len() > MAX_ROWS {
                    return Err(GoogleApiError::TooManyRows);
                }
                let mut rows = Vec::with_capacity(range.values.len());
                for raw_row in range.values {
                    if raw_row.len() > MAX_COLUMNS {
                        return Err(GoogleApiError::TooManyColumns);
                    }
                    let mut row = Vec::with_capacity(raw_row.len());
                    for cell in raw_row {
                        total_cells += 1;
                        if total_cells > max_cells {
                            return Err(GoogleApiError::TooManyRows);
                        }
                        row.push(cell_to_text(cell));
                    }
                    rows.push(row);
                }
                sheets.push(SheetValues {
                    name: title.clone(),
                    rows,
                });
            }
        }

        Ok(DownloadedWorkbook { sheets })
    }

    async fn get_json_bytes(
        &self,
        url: &str,
        query: &[(&str, &str)],
        access_token: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, GoogleApiError> {
        let send = self
            .http
            .get(url)
            .query(query)
            .bearer_auth(access_token)
            .send();
        let mut response = tokio::select! {
            () = cancel.cancelled() => return Err(GoogleApiError::Cancelled),
            res = send => res.map_err(classify_reqwest_error)?,
        };

        let status = response.status();
        match status {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED => return Err(GoogleApiError::Unauthorized),
            StatusCode::FORBIDDEN => return Err(GoogleApiError::PermissionDenied),
            StatusCode::NOT_FOUND => return Err(GoogleApiError::NotFound),
            _ => return Err(GoogleApiError::Network),
        }

        if let Some(len) = response.content_length()
            && len > max_bytes as u64
        {
            return Err(GoogleApiError::TooLarge);
        }

        let mut body = Vec::new();
        loop {
            let next = tokio::select! {
                () = cancel.cancelled() => return Err(GoogleApiError::Cancelled),
                chunk = response.chunk() => chunk.map_err(classify_reqwest_error)?,
            };
            let Some(chunk) = next else {
                return Ok(body);
            };
            if body.len().saturating_add(chunk.len()) > max_bytes {
                return Err(GoogleApiError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
    }
}

fn cell_to_text(value: Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Bool(truth) => Some(truth.to_string()),
        Value::Number(num) => Some(num.to_string()),
        Value::String(text) => (!text.trim().is_empty()).then_some(text),
        Value::Array(_) | Value::Object(_) => None,
    }
}

fn classify_reqwest_error(err: reqwest::Error) -> GoogleApiError {
    if err.is_timeout() {
        GoogleApiError::Timeout
    } else {
        GoogleApiError::Network
    }
}
