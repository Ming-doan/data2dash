//! Prompt-injection fencing and bounded formatting for tool responses returned to the model.

use data2dash_protocol::{
    agent_tools::{AgentColumnMatch, AgentDescribedTable},
    queries::{CutReason, QueryColumn, RunEnd},
    sources::CanonicalType,
};
use serde_json::Value;
use uuid::Uuid;

pub const MAX_MODEL_ROWS: usize = 50;
pub const MAX_MODEL_BYTES: usize = 20 * 1024;
pub const MAX_SUMMARY_ROWS: usize = 10_000;
const MAX_CELL_PREVIEW_CHARS: usize = 160;
const MAX_STAT_PREVIEW_CHARS: usize = 64;

/// Neutralizes any `<untrusted_data` / `</untrusted_data` tags and NUL bytes inside untrusted
/// text so database values cannot break out of `<untrusted_data>` fences.
#[must_use]
pub fn sanitize_untrusted(text: &str) -> String {
    let clean = text.replace('\0', "");
    let lower = clean.to_ascii_lowercase();
    let mut out = String::with_capacity(clean.len());
    let mut cursor = 0;

    for (idx, _) in lower.match_indices("untrusted_data") {
        if idx > cursor
            && clean.as_bytes()[idx - 1] == b'/'
            && idx >= 2
            && clean.as_bytes()[idx - 2] == b'<'
        {
            out.push_str(&clean[cursor..idx - 2]);
            out.push_str("&lt;/untrusted_data");
            cursor = idx + "untrusted_data".len();
        } else if idx > cursor && clean.as_bytes()[idx - 1] == b'<' {
            out.push_str(&clean[cursor..idx - 1]);
            out.push_str("&lt;untrusted_data");
            cursor = idx + "untrusted_data".len();
        }
    }
    out.push_str(&clean[cursor..]);
    out
}

#[must_use]
pub fn fence_untrusted(source: &str, body: &str) -> String {
    let sanitized = sanitize_untrusted(body);
    format!("<untrusted_data source=\"{source}\">\n{sanitized}\n</untrusted_data>")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut iter = text.chars();
    let prefix: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

fn bounded_push(buf: &mut String, piece: &str, limit: usize) -> bool {
    if buf.len() + piece.len() <= limit {
        buf.push_str(piece);
        true
    } else {
        false
    }
}

#[must_use]
pub fn format_search_results(matches: &[AgentColumnMatch], truncated: bool) -> String {
    if matches.is_empty() {
        return "No matching tables or columns found in this project.".to_owned();
    }

    let mut body = String::new();
    let cap = MAX_MODEL_BYTES - 512;
    let mut shown = 0usize;
    for m in matches {
        let mut line = format!(
            "- {}.{}.{}.{} (source_id: {}, source: {}, kind: {}",
            m.database_name,
            m.schema_name,
            m.table_name,
            m.column_name,
            m.source_id,
            m.source_name,
            m.table_kind
        );
        if let Some(est) = m.row_estimate {
            line.push_str(&format!(", ~{est} rows"));
        }
        line.push_str(&format!(
            ") — type: {} ({}), nullable: {}, pk: {}",
            m.data_type,
            m.canonical_type.as_str(),
            m.nullable,
            m.is_primary_key
        ));
        if let Some(desc) = &m.table_description {
            line.push_str(&format!(" | table: {}", truncate_chars(desc, 120)));
        }
        if let Some(desc) = &m.column_description {
            line.push_str(&format!(" | column: {}", truncate_chars(desc, 120)));
        }
        line.push('\n');

        if !bounded_push(&mut body, &sanitize_untrusted(&line), cap) {
            break;
        }
        shown += 1;
    }

    if truncated || shown < matches.len() {
        body.push_str(&format!(
            "... showing {shown} matches (more matches omitted; refine your search terms).\n"
        ));
    }

    format!(
        "Found {} column matches:\n{}",
        matches.len(),
        fence_untrusted("catalog_search", body.trim_end())
    )
}

#[must_use]
pub fn format_described_tables(tables: &[AgentDescribedTable]) -> String {
    if tables.is_empty() {
        return "No matching tables found in this project.".to_owned();
    }

    let mut body = String::new();
    let cap = MAX_MODEL_BYTES - 512;
    for table in tables {
        let mut section = format!(
            "Table {}.{}.{} (source_id: {}, source: {}, connector: {}, kind: {}",
            table.database_name,
            table.schema_name,
            table.table_name,
            table.source_id,
            table.source_name,
            table.source_kind,
            table.table_kind
        );
        if let Some(est) = table.row_estimate {
            section.push_str(&format!(", ~{est} rows"));
        }
        section.push_str(")\n");
        if let Some(desc) = &table.description {
            section.push_str(&format!("Description: {}\n", truncate_chars(desc, 300)));
        }
        section.push_str("Columns:\n");
        for col in &table.columns {
            section.push_str(&format!(
                "  - {}: {} ({}, {}{}{})",
                col.name,
                col.data_type,
                col.canonical_type.as_str(),
                if col.nullable { "nullable" } else { "not null" },
                if col.is_primary_key { ", pk" } else { "" },
                if col.is_indexed { ", indexed" } else { "" },
            ));
            if let Some(desc) = &col.description {
                section.push_str(&format!(" — {}", truncate_chars(desc, 160)));
            }
            section.push('\n');
        }
        if !table.foreign_keys.is_empty() {
            section.push_str("Foreign keys:\n");
            for fk in &table.foreign_keys {
                section.push_str(&format!(
                    "  - ({}) -> {}.{}.{} ({})\n",
                    fk.from_columns.join(", "),
                    fk.to_database,
                    fk.to_schema,
                    fk.to_table,
                    fk.to_columns.join(", "),
                ));
            }
        }
        section.push('\n');

        let clean = sanitize_untrusted(&section);
        if !bounded_push(&mut body, &clean, cap) {
            let remaining = cap.saturating_sub(body.len());
            if remaining > 64 {
                let cut = clean.floor_char_boundary(remaining - 32);
                body.push_str(&clean[..cut]);
                body.push_str("\n... (output truncated)\n");
            }
            break;
        }
    }

    fence_untrusted("catalog_schema", body.trim_end())
}

#[derive(Clone, PartialEq)]
enum StatValue {
    Int(i128),
    Float(f64),
    Text(String),
}

impl StatValue {
    fn from_cell(val: &Value, canonical_type: CanonicalType) -> Option<Self> {
        match val {
            Value::Null => None,
            Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(Self::Float),
            Value::String(s) => match canonical_type {
                CanonicalType::Int64 | CanonicalType::Uint64 => {
                    s.parse::<i128>().ok().map(Self::Int).or_else(|| {
                        s.parse::<f64>()
                            .ok()
                            .filter(|f| f.is_finite())
                            .map(Self::Float)
                    })
                }
                CanonicalType::Float64 | CanonicalType::Decimal => s
                    .parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .map(Self::Float),
                CanonicalType::Date
                | CanonicalType::Time
                | CanonicalType::Timestamp
                | CanonicalType::TimestampTz
                | CanonicalType::Text => Some(Self::Text(s.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    fn cmp_val(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => Some(a.cmp(b)),
            (Self::Float(a), Self::Float(b)) => a.partial_cmp(b),
            (Self::Int(a), Self::Float(b)) => (*a as f64).partial_cmp(b),
            (Self::Float(a), Self::Int(b)) => a.partial_cmp(&(*b as f64)),
            (Self::Text(a), Self::Text(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }

    fn format_short(&self) -> String {
        match self {
            Self::Int(v) => v.to_string(),
            Self::Float(v) => v.to_string(),
            Self::Text(v) => truncate_chars(v, MAX_STAT_PREVIEW_CHARS),
        }
    }
}

struct ColumnSummary {
    null_count: u64,
    non_null_count: u64,
    min: Option<StatValue>,
    max: Option<StatValue>,
}

impl ColumnSummary {
    fn new() -> Self {
        Self {
            null_count: 0,
            non_null_count: 0,
            min: None,
            max: None,
        }
    }

    fn observe(&mut self, val: &Value, canonical_type: CanonicalType) {
        if val.is_null() {
            self.null_count += 1;
            return;
        }
        self.non_null_count += 1;
        if let Some(sv) = StatValue::from_cell(val, canonical_type) {
            match &self.min {
                None => self.min = Some(sv.clone()),
                Some(cur) if sv.cmp_val(cur) == Some(std::cmp::Ordering::Less) => {
                    self.min = Some(sv.clone());
                }
                _ => {}
            }
            match &self.max {
                None => self.max = Some(sv),
                Some(cur) if sv.cmp_val(cur) == Some(std::cmp::Ordering::Greater) => {
                    self.max = Some(sv);
                }
                _ => {}
            }
        }
    }
}

fn format_cell_for_model(val: &Value) -> Value {
    match val {
        Value::String(s) => Value::String(sanitize_untrusted(&truncate_chars(
            s,
            MAX_CELL_PREVIEW_CHARS,
        ))),
        Value::Array(items) => {
            let preview = serde_json::to_string(items).unwrap_or_default();
            Value::String(sanitize_untrusted(&truncate_chars(
                &preview,
                MAX_CELL_PREVIEW_CHARS,
            )))
        }
        Value::Object(_) => {
            let preview = val.to_string();
            Value::String(sanitize_untrusted(&truncate_chars(
                &preview,
                MAX_CELL_PREVIEW_CHARS,
            )))
        }
        other => other.clone(),
    }
}

/// Formats query execution metadata, per-column summaries, and up to 50 sample rows inside
/// `<untrusted_data>` tags, strictly bounded to `<= 20 KiB` total output.
#[must_use]
pub fn format_query_result(
    run_id: Uuid,
    end: &RunEnd,
    columns: &[QueryColumn],
    scanned_rows: &[Vec<Value>],
) -> String {
    let mut stats: Vec<ColumnSummary> = (0..columns.len()).map(|_| ColumnSummary::new()).collect();
    for row in scanned_rows {
        for (idx, col) in columns.iter().enumerate() {
            if let Some(val) = row.get(idx) {
                stats[idx].observe(val, col.canonical_type);
            }
        }
    }

    let cut_note = match end.cut {
        Some(CutReason::Rows) => " (result reached row cap)",
        Some(CutReason::Bytes) => " (result reached byte cap)",
        None => "",
    };

    let header = format!(
        "run_id: {run_id}\n\
         total_rows: {}{cut_note}\n\
         elapsed_ms: {}\n\
         summarized_rows: {}\n",
        end.rows,
        end.elapsed_ms,
        scanned_rows.len(),
    );

    let open_tag = format!("<untrusted_data source=\"query_result\" run_id=\"{run_id}\">\n");
    let close_tag = "</untrusted_data>";
    let summary_budget = MAX_MODEL_BYTES / 2;

    let mut untrusted_body = String::new();
    untrusted_body.push_str("Columns:\n");
    for (idx, col) in columns.iter().enumerate() {
        let st = &stats[idx];
        let clean_name = sanitize_untrusted(&col.name);
        let mut line = format!(
            "  - {clean_name} ({}): {} non-null, {} nulls",
            col.canonical_type.as_str(),
            st.non_null_count,
            st.null_count
        );
        if let (Some(min), Some(max)) = (&st.min, &st.max) {
            line.push_str(&format!(
                ", min={}, max={}",
                sanitize_untrusted(&min.format_short()),
                sanitize_untrusted(&max.format_short())
            ));
        }
        line.push('\n');
        if untrusted_body.len() + line.len() > summary_budget {
            let omitted = columns.len().saturating_sub(idx);
            untrusted_body.push_str(&format!("  ... ({omitted} more columns omitted)\n"));
            break;
        }
        untrusted_body.push_str(&line);
    }

    untrusted_body.push_str("Sample rows (JSON arrays in column order):\n");

    let fixed_overhead = header.len() + open_tag.len() + close_tag.len() + 96;
    let mut shown_rows = 0usize;
    for row in scanned_rows.iter().take(MAX_MODEL_ROWS) {
        let formatted_cells: Vec<Value> = row.iter().map(format_cell_for_model).collect();
        let line = format!("{}\n", Value::Array(formatted_cells));
        if fixed_overhead + untrusted_body.len() + line.len() > MAX_MODEL_BYTES {
            break;
        }
        untrusted_body.push_str(&line);
        shown_rows += 1;
    }

    if (shown_rows as u64) < end.rows {
        let note = format!(
            "(showing {shown_rows} of {} rows; call show_table or show_chart with run_id {run_id} to display full data to the user)\n",
            end.rows
        );
        if fixed_overhead + untrusted_body.len() + note.len() <= MAX_MODEL_BYTES {
            untrusted_body.push_str(&note);
        }
    }

    let mut result = format!("{header}{open_tag}{untrusted_body}{close_tag}");
    if result.len() > MAX_MODEL_BYTES {
        let keep = MAX_MODEL_BYTES.saturating_sub(close_tag.len() + 1);
        let cut = result.floor_char_boundary(keep);
        result.truncate(cut);
        result.push('\n');
        result.push_str(close_tag);
    }
    result
}
