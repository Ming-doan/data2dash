//! One page of the rows of a table, read live from the source. The rows go from the runner to the
//! browser. The server only passes them on.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use uuid::Uuid;

use crate::{
    request::{Never, Request},
    sources::CanonicalType,
};

/// Rows of one page.
pub const PAGE_ROWS: u32 = 100;
/// The longest text of one cell. A longer one is cut and marked.
pub const MAX_CELL_BYTES: usize = 4 * 1024;
/// How much of a long value a connector reads from the source: enough to see that the cell has to
/// be cut, also for bytes that become longer as base64 or hex.
pub const SOURCE_VALUE_BYTES: usize = 2 * MAX_CELL_BYTES + 2;
/// A page with more bytes of rows holds fewer rows. A single row with more is too large.
pub const MAX_PAGE_BYTES: u64 = 5 * 1024 * 1024;
/// The most that the server takes for one page: the rows, and room for the columns.
pub const MAX_PAGE_REPLY_BYTES: usize = 8 * 1024 * 1024;
/// The longest page marker that a browser may send back.
pub const MAX_CURSOR_BYTES: usize = 128 * 1024;
/// The failure of a page marker that the runner did not make for this order.
pub const CURSOR_INVALID: &str = "preview_cursor_invalid";
/// The failure of a sort that no index of the source gives.
pub const SORT_NOT_ALLOWED: &str = "sort_not_allowed";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSort {
    pub column: String,
    pub descending: bool,
}

/// Asks for one page. The answer carries the bytes of a [`Page`] as data.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewRows {
    pub project_id: Uuid,
    pub source_id: Uuid,
    pub kind: String,
    pub config: Value,
    pub database_name: String,
    pub schema_name: String,
    pub table_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<PageSort>,
    /// The `next` of the page before. It holds values of rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

impl fmt::Debug for PreviewRows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreviewRows")
            .field("source_id", &self.source_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewRowsAnswer {}

impl Request for PreviewRows {
    const KIND: &'static str = "preview.rows";
    type Event = Never;
    type Answer = PreviewRowsAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct PageColumn {
    pub name: String,
    pub data_type: String,
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    pub canonical_type: CanonicalType,
}

/// A cell that does not hold its whole value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CutCell {
    pub row: u32,
    pub column: u32,
}

#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema), schema(as = RowsPage))]
pub struct Page {
    pub columns: Vec<PageColumn>,
    /// 64-bit integers and decimals are text. Bytes are base64.
    #[cfg_attr(feature = "openapi", schema(value_type = Vec<Vec<Object>>))]
    pub rows: Vec<Vec<Box<RawValue>>>,
    pub cut: Vec<CutCell>,
    /// The marker of the next page, when there is one that can be read.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub next: Option<String>,
    /// There are more rows, but pages by offset end here.
    pub offset_limit_reached: bool,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub total_rows_estimate: Option<u64>,
}
