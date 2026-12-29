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

/// The values of a marker that was made for exactly this order.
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
    (same_order && marker.values.len() == order.len()).then_some(marker.values)
}

/// One stretch of the rows after a marker, which an index gives in one piece.
#[derive(Debug, PartialEq, Eq)]
pub struct Range {
    pub condition: String,
    /// The term whose value each placeholder takes, in the order of the text.
    pub terms: Vec<usize>,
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

impl Condition<'_> {
    /// The rows after the marker, as stretches of the order. A connector reads them one after
    /// another, each in the whole order, until the page is full. `placeholder` gets the term of a
    /// value and the place of the value among those of its range.
    pub fn ranges(&self, mut placeholder: impl FnMut(usize, usize) -> String) -> Vec<Range> {
        let order = self.order;
        let plain =
            order.iter().all(|term| !term.nullable) && !self.values.contains(&KeyValue::Null);
        let same_direction = order.windows(2).all(|w| w[0].descending == w[1].descending);
        let row_value = self.seek == Seek::RowValues && same_direction && order.len() > 1 && plain;
        if !row_value && !(plain && self.seek == Seek::Ranges) {
            return vec![self.branches(&mut placeholder)];
        }
        let columns = self.columns;
        let compare = |index: usize| if order[index].descending { "<" } else { ">" };
        if row_value {
            let values: Vec<String> = (0..order.len()).map(|i| placeholder(i, i)).collect();
            return vec![Range {
                condition: format!(
                    "({}) {} ({})",
                    columns.join(", "),
                    compare(0),
                    values.join(", ")
                ),
                terms: (0..order.len()).collect(),
            }];
        }
        // The rows that share most with the marker come first.
        (0..order.len())
            .rev()
            .map(|last| {
                let parts: Vec<String> = (0..=last)
                    .map(|index| {
                        let operator = if index == last { compare(index) } else { "=" };
                        format!(
                            "{} {operator} {}",
                            columns[index],
                            placeholder(index, index)
                        )
                    })
                    .collect();
                Range {
                    condition: parts.join(" AND "),
                    terms: (0..=last).collect(),
                }
            })
            .collect()
    }

    /// One condition for an order with NULLs.
    fn branches(&self, placeholder: &mut impl FnMut(usize, usize) -> String) -> Range {
        let mut terms = Vec::new();
        let mut bind = |index: usize| {
            let text = placeholder(index, terms.len());
            terms.push(index);
            text
        };
        let columns = self.columns;
        let order = self.order;
        // A bound on the first column alone lets the database start in the middle of its index.
        let mut bound = None;
        if let Some(first) = order.first()
            && order.len() > 1
            && self.values[0] != KeyValue::Null
            && !(first.nullable && self.nulls_last(first))
        {
            let compare = if first.descending { "<=" } else { ">=" };
            bound = Some(format!("{} {compare} {}", columns[0], bind(0)));
        }

        let mut branches = Vec::new();
        for (index, term) in order.iter().enumerate() {
            let is_null = self.values[index] == KeyValue::Null;
            // Nothing sorts after NULL where NULL comes last.
            if is_null && self.nulls_last(term) {
                continue;
            }
            let mut parts: Vec<String> = (0..index)
                .map(|before| match self.values[before] {
                    KeyValue::Null => format!("{} IS NULL", columns[before]),
                    _ => format!("{} = {}", columns[before], bind(before)),
                })
                .collect();
            let column = &columns[index];
            parts.push(if is_null {
                format!("{column} IS NOT NULL")
            } else {
                let compare = if term.descending { "<" } else { ">" };
                let after = format!("{column} {compare} {}", bind(index));
                if term.nullable && self.nulls_last(term) {
                    format!("({after} OR {column} IS NULL)")
                } else {
                    after
                }
            });
            branches.push(format!("({})", parts.join(" AND ")));
        }

        let condition = if branches.is_empty() {
            "1 = 0".to_owned()
        } else {
            let any = branches.join(" OR ");
            match bound {
                Some(bound) => format!("{bound} AND ({any})"),
                None => format!("({any})"),
            }
        };
        Range { condition, terms }
    }

    fn nulls_last(&self, term: &OrderTerm) -> bool {
        match self.nulls {
            NullOrder::Last => !term.descending,
            NullOrder::First => term.descending,
        }
    }
}
