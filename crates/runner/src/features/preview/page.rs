//! Makes the page that the browser shows from what a connector read: bounded rows, bounded cells,
//! and a marker for the next page.

use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use data2dash_protocol::preview::{
    CutCell, MAX_CELL_BYTES, MAX_CURSOR_BYTES, MAX_PAGE_BYTES, PAGE_ROWS, Page, PageColumn,
};
use serde_json::Value;

use crate::connectors::{
    CellValue, Connector, ConnectorContext, ConnectorError, MAX_PREVIEW_OFFSET, PageCursor,
    PreviewRequest, SortSpec, TableRef,
};

fn encode_cursor(cursor: &PageCursor) -> Option<String> {
    serde_json::to_vec(cursor)
        .ok()
        .map(|json| BASE64_URL_SAFE_NO_PAD.encode(json))
}

/// The cursor of a browser, which may hold anything.
pub fn decode_cursor(text: &str) -> Option<PageCursor> {
    if text.len() > MAX_CURSOR_BYTES {
        return None;
    }
    let json = BASE64_URL_SAFE_NO_PAD.decode(text).ok()?;
    match serde_json::from_slice(&json).ok()? {
        // A page of rows by offset is followed by one that starts after its first row, at least.
        PageCursor::Offset(offset) if offset == 0 || offset >= MAX_PREVIEW_OFFSET => None,
        cursor => Some(cursor),
    }
}

pub async fn read(
    connector: &dyn Connector,
    source: &ConnectorContext<'_>,
    table: TableRef,
    sort: Vec<SortSpec>,
    cursor: Option<PageCursor>,
) -> Result<Page, ConnectorError> {
    let mut page_size = match &cursor {
        None => PAGE_ROWS,
        // Pages by offset end at a fixed row, also after a page that held fewer rows.
        Some(PageCursor::Offset(offset)) => {
            u32::try_from(MAX_PREVIEW_OFFSET - offset).map_or(PAGE_ROWS, |left| left.min(PAGE_ROWS))
        }
        Some(PageCursor::Keyset(_)) => PAGE_ROWS,
    };
    let mut request = PreviewRequest {
        table,
        page_size,
        cursor,
        sort,
    };
    loop {
        request.page_size = page_size;
        let read = connector.browse_page(source, &request).await?;
        let mut cut = Vec::new();
        let mut rows = Vec::with_capacity(read.rows.len());
        let mut bytes = 0;
        let mut fitting = 0;
        for (row, cells) in (0u32..).zip(&read.rows) {
            let cells: Vec<Value> = (0u32..)
                .zip(cells)
                .map(|(column, cell)| {
                    let (value, was_cut) = wire_cell(cell);
                    if was_cut {
                        cut.push(CutCell { row, column });
                    }
                    value
                })
                .collect();
            bytes += cells.iter().map(wire_bytes).sum::<usize>();
            if bytes <= MAX_PAGE_BYTES {
                fitting = row + 1;
            }
            rows.push(cells);
        }
        // The marker belongs to the last row, so a page that is too large is read again with fewer
        // rows.
        if bytes > MAX_PAGE_BYTES && rows.len() > 1 {
            page_size = fitting.max(1);
            continue;
        }
        let (next, offset_limit_reached) = match read.next_cursor {
            Some(PageCursor::Offset(offset)) if offset >= MAX_PREVIEW_OFFSET => (None, true),
            next => (next.as_ref().and_then(encode_cursor), false),
        };
        return Ok(Page {
            columns: read
                .columns
                .into_iter()
                .map(|column| PageColumn {
                    name: column.name,
                    data_type: column.data_type,
                    canonical_type: column.canonical_type,
                })
                .collect(),
            rows,
            cut,
            next,
            offset_limit_reached,
            total_rows_estimate: read.total_rows_estimate,
        });
    }
}

/// A cell as it goes to the browser, and whether it was cut.
fn wire_cell(cell: &CellValue) -> (Value, bool) {
    let shorten = |mut text: String| {
        // A multiple of four, so that shortened base64 can still be read.
        text.truncate(text.floor_char_boundary(MAX_CELL_BYTES));
        (Value::String(text), true)
    };
    match cell.to_wire_json() {
        Value::String(text) if text.len() > MAX_CELL_BYTES => shorten(text),
        value @ (Value::Array(_) | Value::Object(_)) => {
            let text = value.to_string();
            if text.len() > MAX_CELL_BYTES {
                shorten(text)
            } else {
                (value, false)
            }
        }
        value => (value, false),
    }
}

/// About how many bytes a cell takes in the answer.
fn wire_bytes(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len() + 3,
        Value::Null | Value::Bool(_) | Value::Number(_) => 8,
        other => other.to_string().len(),
    }
}

#[cfg(test)]
mod tests {
    use data2dash_protocol::sources::{
        CanonicalType, ConnectorDescriptor, DiscoverSummary, SourceWarning, TestSourceAnswer,
    };
    use futures_util::future::BoxFuture;
    use serde_json::json;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use super::*;
    use crate::connectors::{
        DiscoverSink, PreviewPage, QueryChunk, QueryRequest, QuerySummary, ResultColumn, SecretMap,
    };

    /// A table of `rows` rows with `width` columns that each hold `cell`.
    struct Rows {
        rows: u64,
        width: usize,
        cell: CellValue,
    }

    impl Connector for Rows {
        fn descriptor(&self) -> ConnectorDescriptor {
            unimplemented!()
        }

        fn validate_config(&self, _config: &Value) -> Result<(), ConnectorError> {
            unimplemented!()
        }

        fn static_warnings(&self, _config: &Value) -> Vec<SourceWarning> {
            unimplemented!()
        }

        fn test_connection<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
        ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>> {
            unimplemented!()
        }

        fn discover<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
            _sink: &'a mut dyn DiscoverSink,
        ) -> BoxFuture<'a, Result<DiscoverSummary, ConnectorError>> {
            unimplemented!()
        }

        fn preview_page<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
            req: &'a PreviewRequest,
        ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
            let from = match req.cursor {
                Some(PageCursor::Offset(offset)) => offset,
                _ => 0,
            };
            let to = (from + u64::from(req.page_size)).min(self.rows);
            let page = PreviewPage {
                columns: vec![ResultColumn {
                    name: "value".to_owned(),
                    data_type: "text".to_owned(),
                    canonical_type: CanonicalType::Text,
                }],
                rows: (from..to)
                    .map(|_| vec![self.cell.clone(); self.width])
                    .collect(),
                next_cursor: (to < self.rows).then_some(PageCursor::Offset(to)),
                total_rows_estimate: Some(self.rows),
            };
            Box::pin(async move { Ok(page) })
        }

        fn query<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
            _req: &'a QueryRequest,
            _tx: mpsc::Sender<QueryChunk>,
        ) -> BoxFuture<'a, Result<QuerySummary, ConnectorError>> {
            unimplemented!()
        }
    }

    async fn page_of(rows: u64, cell: CellValue, offset: Option<u64>) -> Page {
        page_of_width(rows, 1, cell, offset).await
    }

    async fn page_of_width(rows: u64, width: usize, cell: CellValue, offset: Option<u64>) -> Page {
        let config = json!({});
        let secrets = SecretMap::empty();
        let source = ConnectorContext {
            project_id: Uuid::nil(),
            source_id: None,
            config: &config,
            secrets: &secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        };
        let table = TableRef {
            database_name: String::new(),
            schema_name: String::new(),
            name: "t".to_owned(),
        };
        let cursor = offset.map(PageCursor::Offset);
        read(
            &Rows { rows, width, cell },
            &source,
            table,
            Vec::new(),
            cursor,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_long_cell_is_cut_at_a_character_and_marked() {
        let text = "é".repeat(MAX_CELL_BYTES);
        let page = page_of(1, CellValue::Text(text), None).await;

        let value = page.rows[0][0].as_str().unwrap();
        assert_eq!(value.len(), MAX_CELL_BYTES);
        assert_eq!(page.cut.len(), 1);

        let json = CellValue::Json(json!({ "long": "x".repeat(MAX_CELL_BYTES) }));
        let page = page_of(1, json, None).await;
        assert_eq!(page.rows[0][0].as_str().unwrap().len(), MAX_CELL_BYTES);
        assert_eq!(page.cut.len(), 1);

        let short = page_of(1, CellValue::Int64(i64::MAX), None).await;
        assert_eq!(short.rows[0][0], json!("9223372036854775807"));
        assert!(short.cut.is_empty());
    }

    #[tokio::test]
    async fn a_page_that_is_too_large_has_fewer_rows_and_the_next_one_goes_on() {
        let wide = CellValue::Text("y".repeat(MAX_CELL_BYTES));
        let page = page_of_width(2_000, 20, wide, None).await;

        let rows = page.rows.len();
        assert!(rows > 0 && rows < PAGE_ROWS as usize, "{rows}");
        assert!(rows * 20 * MAX_CELL_BYTES <= MAX_PAGE_BYTES);
        let next = decode_cursor(page.next.as_deref().unwrap()).unwrap();
        assert_eq!(next, PageCursor::Offset(rows as u64));
    }

    #[tokio::test]
    async fn pages_by_offset_end_at_the_limit_and_say_so() {
        let page = page_of(20_000, CellValue::Null, Some(9_950)).await;

        assert_eq!(page.rows.len(), 50);
        assert_eq!(page.next, None);
        assert!(page.offset_limit_reached);

        let shorter = page_of(120, CellValue::Null, Some(100)).await;
        assert_eq!(shorter.rows.len(), 20);
        assert!(!shorter.offset_limit_reached);
    }

    #[test]
    fn a_cursor_of_the_browser_is_checked() {
        let good = encode_cursor(&PageCursor::Offset(100)).unwrap();
        assert_eq!(decode_cursor(&good), Some(PageCursor::Offset(100)));
        let far = encode_cursor(&PageCursor::Offset(MAX_PREVIEW_OFFSET)).unwrap();
        // No page ends before its first row.
        let start = encode_cursor(&PageCursor::Offset(0)).unwrap();
        for bad in [
            far.as_str(),
            start.as_str(),
            "",
            "1 OR 1=1",
            &"A".repeat(MAX_CURSOR_BYTES + 1),
        ] {
            assert_eq!(decode_cursor(bad), None);
        }
    }
}
