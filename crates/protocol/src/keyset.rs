//! Keyset pages of a preview: the marker holds the sort values of the last row of a page, and the
//! next page is the rows after them. A marker comes back from the browser, so it is checked, and
//! its values are only ever bound as parameters.

use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize};

/// A longer marker is not read. A database whose keys are that long cannot be paged through.
pub const MAX_MARKER_BYTES: usize = 64 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyValue {
    Null,
    Int(i64),
    Uint(u64),
    /// Text, so that infinities and every digit stay.
    Real(String),
    Text(String),
    /// Bytes as standard base64.
    Bytes(String),
    /// Text of SQLite that is not UTF-8, as standard base64.
    RawText(String),
}

impl KeyValue {
    #[must_use]
    pub fn bytes(bytes: &[u8]) -> Self {
        Self::Bytes(BASE64_STANDARD.encode(bytes))
    }

    /// Text as a database holds it, which is not always UTF-8.
    #[must_use]
    pub fn raw_text(bytes: &[u8]) -> Self {
        std::str::from_utf8(bytes).map_or_else(
            |_| Self::RawText(BASE64_STANDARD.encode(bytes)),
            |text| Self::Text(text.to_owned()),
        )
    }

    /// The bytes of [`Self::Bytes`] and [`Self::RawText`].
    #[must_use]
    pub fn decode_bytes(encoded: &str) -> Option<Vec<u8>> {
        BASE64_STANDARD.decode(encoded).ok()
    }
}

/// One column of the order of a preview. The columns of a marker tell all rows apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderTerm {
    pub column: String,
    pub descending: bool,
    pub nullable: bool,
}

/// Where the database puts NULL in an ascending order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NullOrder {
    /// PostgreSQL: after all values.
    Last,
    /// MySQL and SQLite: before all values.
    First,
}

#[derive(Serialize, Deserialize)]
struct Marker {
    order: Vec<(String, bool)>,
    values: Vec<KeyValue>,
}

/// The marker after a row with these values.
#[must_use]
pub fn encode_marker(order: &[OrderTerm], values: Vec<KeyValue>) -> String {
    let marker = Marker {
        order: order
            .iter()
            .map(|term| (term.column.clone(), term.descending))
            .collect(),
        values,
    };
    serde_json::to_string(&marker).expect("a marker is texts and numbers")
}

/// The values of a marker that was made for exactly this order, with NULL only where a column may
/// hold it. Whether a value fits the type of its column is for the connector to check.
#[must_use]
pub fn decode_marker(token: &str, order: &[OrderTerm]) -> Option<Vec<KeyValue>> {
    if token.len() > MAX_MARKER_BYTES {
        return None;
    }
    let marker: Marker = serde_json::from_str(token).ok()?;
    let same_order = marker.order.len() == order.len()
        && marker
            .order
            .iter()
            .zip(order)
            .all(|((column, descending), term)| {
                *column == term.column && *descending == term.descending
            });
    let fits = same_order
        && marker.values.len() == order.len()
        && marker
            .values
            .iter()
            .zip(order)
            .all(|(value, term)| term.nullable || *value != KeyValue::Null);
    fits.then_some(marker.values)
}

/// One stretch of the rows after a marker, which an index gives in one piece.
#[derive(Debug, PartialEq, Eq)]
pub struct Range {
    pub condition: String,
    /// The term whose value each placeholder takes, in the order of the text.
    pub terms: Vec<usize>,
    /// The terms before this one are NULL in every row of the range, so they need no ordering.
    pub order_from: usize,
}

/// How a database seeks into an index on several columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    /// `(a, b) > (x, y)`.
    RowValues,
    /// `a >= x AND (a > x OR (a = x AND b > y))`.
    Either,
    /// Only by `a = x AND b > y` and by `a > x`, each as a query of its own.
    Ranges,
}

/// What a connector needs to write the conditions.
pub struct Condition<'a> {
    /// The quoted name of each term.
    pub columns: &'a [String],
    pub order: &'a [OrderTerm],
    pub values: &'a [KeyValue],
    pub nulls: NullOrder,
    pub seek: Seek,
}

/// The placeholder of the value of the term `index`, which `terms` then holds.
fn bind(
    placeholder: &mut impl FnMut(usize, usize) -> String,
    index: usize,
    terms: &mut Vec<usize>,
) -> String {
    let text = placeholder(index, terms.len());
    terms.push(index);
    text
}

impl Condition<'_> {
    /// The rows after the marker, as stretches of the order. A connector reads them one after
    /// another, each in the whole order, until the page is full. `placeholder` gets the term of a
    /// value and the place of the value among those of its range.
    ///
    /// Only the first column of the order may hold NULL. Its NULLs are a range of their own: a
    /// condition that takes them together with the values gives an index no place to start.
    pub fn ranges(&self, mut placeholder: impl FnMut(usize, usize) -> String) -> Vec<Range> {
        let Some(first) = self.order.first() else {
            return Vec::new();
        };
        let column = &self.columns[0];
        let alone = |condition: String| Range {
            condition,
            terms: Vec::new(),
            order_from: 0,
        };
        if self.values[0] == KeyValue::Null {
            let mut ranges = self.after(1, &mut placeholder);
            for range in &mut ranges {
                range.condition = format!("{column} IS NULL AND {}", range.condition);
                range.order_from = 1;
            }
            if !self.nulls_last(first) {
                ranges.push(alone(format!("{column} IS NOT NULL")));
            }
            ranges
        } else {
            let mut ranges = self.after(0, &mut placeholder);
            if first.nullable && self.nulls_last(first) {
                ranges.push(Range {
                    order_from: 1,
                    ..alone(format!("{column} IS NULL"))
                });
            }
            ranges
        }
    }

    /// The rows after the values of the terms from `from` on. None of these values is NULL.
    fn after(
        &self,
        from: usize,
        placeholder: &mut impl FnMut(usize, usize) -> String,
    ) -> Vec<Range> {
        let order = &self.order[from..];
        if order.is_empty() {
            return Vec::new();
        }
        let columns = self.columns;
        let ends = from..self.order.len();
        if order.len() == 1 || self.seek == Seek::Ranges {
            // The rows that share most with the marker come first.
            return ends
                .rev()
                .map(|last| {
                    let mut terms = Vec::new();
                    let condition = self.step(from, last, placeholder, &mut terms);
                    Range {
                        condition,
                        terms,
                        order_from: 0,
                    }
                })
                .collect();
        }
        let mut terms = Vec::new();
        let same_direction = order.windows(2).all(|w| w[0].descending == w[1].descending);
        let condition = if self.seek == Seek::RowValues && same_direction {
            let values: Vec<String> = ends
                .map(|index| bind(placeholder, index, &mut terms))
                .collect();
            format!(
                "({}) {} ({})",
                columns[from..].join(", "),
                self.compare(from),
                values.join(", ")
            )
        } else {
            // A bound on the first column alone lets the database start in the middle of its index.
            let operator = self.compare(from);
            let value = bind(placeholder, from, &mut terms);
            let branches: Vec<String> = ends
                .map(|last| format!("({})", self.step(from, last, placeholder, &mut terms)))
                .collect();
            format!(
                "{} {operator}= {value} AND ({})",
                columns[from],
                branches.join(" OR ")
            )
        };
        vec![Range {
            condition,
            terms,
            order_from: 0,
        }]
    }

    /// `a = x AND b > y`: after the value of `last`, with those from `from` to it unchanged.
    fn step(
        &self,
        from: usize,
        last: usize,
        placeholder: &mut impl FnMut(usize, usize) -> String,
        terms: &mut Vec<usize>,
    ) -> String {
        let parts: Vec<String> = (from..=last)
            .map(|index| {
                let operator = if index == last {
                    self.compare(index)
                } else {
                    "="
                };
                let value = bind(placeholder, index, terms);
                format!("{} {operator} {value}", self.columns[index])
            })
            .collect();
        parts.join(" AND ")
    }

    fn compare(&self, index: usize) -> &'static str {
        if self.order[index].descending {
            "<"
        } else {
            ">"
        }
    }

    fn nulls_last(&self, term: &OrderTerm) -> bool {
        match self.nulls {
            NullOrder::Last => !term.descending,
            NullOrder::First => term.descending,
        }
    }
}
