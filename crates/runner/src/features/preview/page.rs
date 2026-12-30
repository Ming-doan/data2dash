//! Makes the page that the browser shows from what a connector read: bounded rows, bounded cells,
//! and a marker for the next page.

use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use data2dash_protocol::{
    preview::{
        CutCell, MAX_CELL_BYTES, MAX_CURSOR_BYTES, MAX_PAGE_BYTES, PAGE_ROWS, Page, PageColumn,
    },
    sources::ConnectorErrorCode,
};
use serde_json::value::RawValue;

use crate::connectors::{
    Connector, ConnectorContext, ConnectorError, Flow, MAX_PREVIEW_OFFSET, OverLimit, PageCursor,
    PreviewRequest, ResultLimits, RowBudget, SortSpec, TableRef,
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
        let mut budget = RowBudget::new(ResultLimits {
            max_rows: u64::from(page_size),
            max_bytes: MAX_PAGE_BYTES,
            over: OverLimit::Cut,
        });
        let mut cut = Vec::new();
        let mut rows = Vec::with_capacity(read.rows.len());
        for (row, line) in (0u32..).zip(&read.rows) {
            let (cells, long, bytes) = cut_row(line)?;
            if budget.admit(bytes)? == Flow::Stop {
                break;
            }
            cut.extend(long.into_iter().map(|column| CutCell { row, column }));
            rows.push(cells);
        }
        // The marker belongs to the last row, so a page that does not fit is read again with fewer
        // rows.
        if rows.len() < read.rows.len() {
            page_size = u32::try_from(rows.len()).unwrap_or(PAGE_ROWS);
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

/// The cells of a row, each as the JSON text that the connector wrote.
type Cells = Vec<Box<RawValue>>;

/// The cells of one line of a connector with the long ones cut, the columns of the cut ones, and
/// the bytes of the line after that.
fn cut_row(line: &[u8]) -> Result<(Cells, Vec<u32>, u64), ConnectorError> {
    let mut cells: Cells = serde_json::from_slice(line)
        .map_err(|_| ConnectorError::new(ConnectorErrorCode::Internal, "cannot read a row"))?;
    let mut long = Vec::new();
    // The brackets and the end of the line.
    let mut bytes = 3;
    for (column, cell) in (0u32..).zip(&mut cells) {
        if let Some(shorter) = cut_cell(cell) {
            *cell = shorter;
            long.push(column);
        }
        bytes += cell.get().len() as u64 + 1;
    }
    Ok((cells, long, bytes))
}

/// A shorter form of a cell that is too long for a page.
fn cut_cell(cell: &RawValue) -> Option<Box<RawValue>> {
    let json = cell.get();
    // A text is never longer than the JSON that says it.
    if json.len() <= MAX_CELL_BYTES {
        return None;
    }
    // A list is cut as the text that it is in JSON.
    let mut text = if json.starts_with('"') {
        serde_json::from_str::<String>(json).ok()?
    } else {
        json.to_owned()
    };
    if text.len() <= MAX_CELL_BYTES {
        return None;
    }
    // A multiple of four, so that shortened base64 can still be read.
    text.truncate(text.floor_char_boundary(MAX_CELL_BYTES));
    serde_json::value::to_raw_value(&text).ok()
}

#[cfg(test)]
mod tests {
    use data2dash_protocol::sources::{
        CanonicalType, ConnectorDescriptor, DiscoverSummary, SourceWarning, TestSourceAnswer,
    };
    use futures_util::future::BoxFuture;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use super::*;
    use crate::connectors::{
        CellValue, DiscoverSink, PreviewPage, QueryRequest, ResultColumn, ResultSink, SecretMap,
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
                    .map(|_| {
                        let row = vec![self.cell.to_wire_json(); self.width];
                        let mut line = serde_json::to_vec(&row).unwrap();
                        line.push(b'\n');
                        line
                    })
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
            _sink: &'a mut dyn ResultSink,
        ) -> BoxFuture<'a, Result<(), ConnectorError>> {
            unimplemented!()
        }
    }

    async fn page_of(rows: u64, cell: CellValue, offset: Option<u64>) -> Page {
        page_of_width(rows, 1, cell, offset).await
    }

    async fn page_of_width(rows: u64, width: usize, cell: CellValue, offset: Option<u64>) -> Page {
        read_table(Rows { rows, width, cell }, offset)
            .await
            .unwrap()
    }

    async fn read_table(table: Rows, offset: Option<u64>) -> Result<Page, ConnectorError> {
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
        let name = TableRef {
            database_name: String::new(),
            schema_name: String::new(),
            name: "t".to_owned(),
        };
        let cursor = offset.map(PageCursor::Offset);
        read(&table, &source, name, Vec::new(), cursor).await
    }

    fn cell(page: &Page, row: usize, column: usize) -> Value {
        serde_json::from_str(page.rows[row][column].get()).unwrap()
    }

    #[tokio::test]
    async fn a_long_cell_is_cut_at_a_character_and_marked() {
        let text = "é".repeat(MAX_CELL_BYTES);
        let page = page_of(1, CellValue::Text(text), None).await;

        let value = cell(&page, 0, 0);
        assert_eq!(value.as_str().unwrap().len(), MAX_CELL_BYTES);
        assert_eq!(page.cut.len(), 1);

        let json = CellValue::Json(json!({ "long": "x".repeat(MAX_CELL_BYTES) }));
        let page = page_of(1, json, None).await;
        assert_eq!(cell(&page, 0, 0).as_str().unwrap().len(), MAX_CELL_BYTES);
        assert_eq!(page.cut.len(), 1);

        let short = page_of(1, CellValue::Int64(i64::MAX), None).await;
        assert_eq!(cell(&short, 0, 0), json!("9223372036854775807"));
        assert!(short.cut.is_empty());
    }

    #[tokio::test]
    async fn a_page_that_is_too_large_has_fewer_rows_and_the_next_one_goes_on() {
        let wide = CellValue::Text("y".repeat(MAX_CELL_BYTES));
        let page = page_of_width(2_000, 20, wide, None).await;

        let rows = page.rows.len();
        assert!(rows > 0 && rows < PAGE_ROWS as usize, "{rows}");
        assert!((rows * 20 * MAX_CELL_BYTES) as u64 <= MAX_PAGE_BYTES);
        let next = decode_cursor(page.next.as_deref().unwrap()).unwrap();
        assert_eq!(next, PageCursor::Offset(rows as u64));
    }

    #[tokio::test]
    async fn a_row_that_does_not_fit_a_page_is_too_large() {
        let cell = CellValue::Text("y".repeat(MAX_CELL_BYTES));
        let width = 2_000;
        let table = Rows {
            rows: 1,
            width,
            cell,
        };

        let error = read_table(table, None).await.err().unwrap();
        assert_eq!(error.code, ConnectorErrorCode::RowTooLarge);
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
