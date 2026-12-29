//! The type of a column, from all of its values, and how DuckDB converts to it.
//!
//! A value with a leading zero, such as a code or a phone number, is never a number. Dates in two
//! forms that do not fit one order stay texts, and the user is asked.

use data2dash_protocol::files::{ColumnIssue, ColumnType, DateOrder};

use crate::engine::literal;

/// `0` or a number that does not start with `0`.
const DIGITS: &str = "(0|[1-9][0-9]*)";
const TIME: &str = r"[ T][0-9]{1,2}:[0-9]{2}(:[0-9]{2}(\.[0-9]{1,6})?)?";
const ISO_DATE: &str = r"[0-9]{4}(-[0-9]{1,2}-|/[0-9]{1,2}/)[0-9]{1,2}";
const LOCAL_DATE: &str = r"[0-9]{1,2}(/[0-9]{1,2}/|-[0-9]{1,2}-|\.[0-9]{1,2}\.)[0-9]{4}";
const TIME_FORMATS: [&str; 3] = [" %H:%M:%S", " %H:%M", " %H:%M:%S.%f"];
const ISO_FORMAT: &str = "%Y-%m-%d";
const MAX_DECIMAL_DIGITS: u64 = 38;

fn whole_pattern() -> String {
    format!("-?{DIGITS}")
}

fn fixed_pattern() -> String {
    format!(r"-?{DIGITS}(\.[0-9]+)?")
}

fn exponent_pattern() -> String {
    format!(r"-?{DIGITS}(\.[0-9]+)?[eE][+-]?[0-9]+")
}

/// A date of this shape, with or without a time of day.
fn date_pattern(date: &str, time: &str) -> String {
    format!("{date}({time}){{0,1}}")
}

fn local_format(order: DateOrder) -> &'static str {
    match order {
        DateOrder::Dmy => "%d-%m-%Y",
        DateOrder::Mdy => "%m-%d-%Y",
    }
}

/// The formats with a time of day come first.
fn with_times(dates: &[&str]) -> Vec<String> {
    let timed = dates
        .iter()
        .flat_map(|date| TIME_FORMATS.iter().map(move |time| format!("{date}{time}")));
    timed
        .chain(dates.iter().map(|&date| date.to_owned()))
        .collect()
}

/// Parses a value that has the shape of a date. Its separators are made the same first, because
/// DuckDB is slow with every format that does not fit.
fn parse(v: &str, formats: &[String]) -> String {
    format!(
        r"try_strptime(regexp_replace(replace({v}, 'T', ' '), '^([0-9]+)[/.]([0-9]+)[/.]', '\1-\2-'), {})",
        format_list(formats)
    )
}

fn format_list(formats: &[String]) -> String {
    let quoted: Vec<String> = formats.iter().map(|format| literal(format)).collect();
    format!("[{}]", quoted.join(", "))
}

/// Counts over the values of one column.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub values: u64,
    pub booleans: u64,
    /// Whole numbers that fit 64 bits.
    pub integers: u64,
    /// Numbers without an exponent.
    pub fixed: u64,
    /// Numbers with an exponent.
    pub exponents: u64,
    /// The most digits before and after the point.
    pub whole_digits: u64,
    pub scale: u64,
    /// Dates that start with the year, and those of them with a time of day.
    pub iso: u64,
    pub iso_times: u64,
    /// Dates that end with the year, how many of them fit each order, and those with a time.
    pub local: u64,
    pub day_first: u64,
    pub month_first: u64,
    pub local_times: u64,
}

impl Stats {
    pub const COUNTS: usize = 13;

    pub fn from_counts(counts: [u64; Self::COUNTS]) -> Self {
        let [
            values,
            booleans,
            integers,
            fixed,
            exponents,
            whole_digits,
            scale,
            iso,
            iso_times,
            local,
            day_first,
            month_first,
            local_times,
        ] = counts;
        Self {
            values,
            booleans,
            integers,
            fixed,
            exponents,
            whole_digits,
            scale,
            iso,
            iso_times,
            local,
            day_first,
            month_first,
            local_times,
        }
    }

    /// The aggregates that give the counts for the column `v`, in the order of `from_counts`.
    pub fn aggregates(v: &str) -> [String; Self::COUNTS] {
        let matches = |pattern: &str| format!("regexp_full_match({v}, {})", literal(pattern));
        let count = |condition: String| format!("count(*) FILTER (WHERE {condition})");
        let longest = |pattern: &str| {
            let digits = format!("regexp_extract({v}, {}, 1)", literal(pattern));
            format!("coalesce(max(length({digits})), 0)")
        };
        // Only the values of the right shape are converted: a failed conversion is slow.
        let when = |shape: String, then: String| format!("CASE WHEN {shape} THEN {then} END");
        let parsed = |shape: String, formats: &[String]| {
            when(shape, format!("{} IS NOT NULL", parse(v, formats)))
        };
        let iso = parsed(
            matches(&date_pattern(ISO_DATE, TIME)),
            &with_times(&[ISO_FORMAT]),
        );
        let local = matches(&date_pattern(LOCAL_DATE, TIME));
        let ordered = |order| parsed(local.clone(), &with_times(&[local_format(order)]));
        [
            format!("count({v})"),
            count(format!("lower({v}) IN ('true', 'false')")),
            count(when(
                matches(&whole_pattern()),
                format!("TRY_CAST({v} AS BIGINT) IS NOT NULL"),
            )),
            count(matches(&fixed_pattern())),
            count(when(
                matches(&exponent_pattern()),
                format!("isfinite(TRY_CAST({v} AS DOUBLE))"),
            )),
            longest(r"^-?([0-9]+)"),
            longest(r"\.([0-9]+)"),
            count(iso.clone()),
            count(format!("{iso} AND contains({v}, ':')")),
            count(local.clone()),
            count(ordered(DateOrder::Dmy)),
            count(ordered(DateOrder::Mdy)),
            count(format!("{local} AND contains({v}, ':')")),
        ]
    }

    /// The type that loses nothing, and why the user should look at the column.
    pub fn detect(&self) -> (ColumnType, Option<ColumnIssue>) {
        let text = (ColumnType::Text, None);
        let all = |count: u64| count == self.values;
        if self.values == 0 {
            return text;
        }
        if all(self.booleans) {
            return (ColumnType::Boolean, None);
        }
        if all(self.fixed) {
            let digits = self.whole_digits + self.scale;
            return match (self.scale, all(self.integers)) {
                (0, true) => (ColumnType::Integer, None),
                _ if digits <= MAX_DECIMAL_DIGITS => (ColumnType::Number, None),
                _ => text,
            };
        }
        if all(self.fixed + self.exponents) {
            return (ColumnType::Number, None);
        }
        self.detect_date()
    }

    fn detect_date(&self) -> (ColumnType, Option<ColumnIssue>) {
        let dates = self.iso + self.local;
        let mixed = (ColumnType::Text, Some(ColumnIssue::MixedDates));
        if dates != self.values {
            // Mostly dates: the others are probably dates in a form that we do not know.
            return if dates * 2 > self.values {
                mixed
            } else {
                (ColumnType::Text, None)
            };
        }
        let order = if self.local == 0 {
            DateOrder::Dmy
        } else if self.iso > 0 {
            return mixed;
        } else {
            match (self.day_first == self.local, self.month_first == self.local) {
                (true, false) => DateOrder::Dmy,
                (false, true) => DateOrder::Mdy,
                (true, true) => {
                    return (ColumnType::Text, Some(ColumnIssue::AmbiguousDates));
                }
                (false, false) => return mixed,
            }
        };
        let times = self.iso_times + self.local_times;
        if times == 0 {
            (ColumnType::Date { order }, None)
        } else if times == self.values {
            (ColumnType::Timestamp { order }, None)
        } else {
            mixed
        }
    }

    /// The name that DuckDB gives the type of the converted column.
    pub fn data_type(&self, column_type: ColumnType) -> String {
        match column_type {
            ColumnType::Text => "VARCHAR".to_owned(),
            ColumnType::Integer => "BIGINT".to_owned(),
            ColumnType::Number => {
                let digits = self.whole_digits + self.scale;
                if self.exponents > 0 || digits > MAX_DECIMAL_DIGITS {
                    "DOUBLE".to_owned()
                } else {
                    let precision = if digits <= 18 { 18 } else { MAX_DECIMAL_DIGITS };
                    format!("DECIMAL({precision},{})", self.scale)
                }
            }
            ColumnType::Boolean => "BOOLEAN".to_owned(),
            ColumnType::Date { .. } => "DATE".to_owned(),
            ColumnType::Timestamp { .. } => "TIMESTAMP".to_owned(),
        }
    }

    /// The SQL that converts the trimmed value `v` to the type. It gives NULL when the value does
    /// not fit. A text column keeps the value as it is in the file, so it takes `raw`.
    pub fn convert(&self, column_type: ColumnType, v: &str, raw: &str) -> String {
        let only = |pattern: &str, value: String| {
            format!(
                "CASE WHEN regexp_full_match({v}, {}) THEN {value} END",
                literal(pattern)
            )
        };
        match column_type {
            ColumnType::Text => raw.to_owned(),
            ColumnType::Integer => only(r"[+-]?[0-9]+", format!("TRY_CAST({v} AS BIGINT)")),
            ColumnType::Number => only(
                r"[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]+)?",
                format!("TRY_CAST({v} AS {})", self.data_type(column_type)),
            ),
            ColumnType::Boolean => format!(
                "CASE WHEN lower({v}) IN ('true', '1') THEN true \
                      WHEN lower({v}) IN ('false', '0') THEN false END"
            ),
            ColumnType::Date { order } => {
                let formats = [ISO_FORMAT.to_owned(), local_format(order).to_owned()];
                let pattern = format!("{ISO_DATE}|{LOCAL_DATE}");
                only(&pattern, format!("CAST({} AS DATE)", parse(v, &formats)))
            }
            ColumnType::Timestamp { order } => {
                let formats = with_times(&[ISO_FORMAT, local_format(order)]);
                let pattern = format!(
                    "{}|{}",
                    date_pattern(ISO_DATE, TIME),
                    date_pattern(LOCAL_DATE, TIME)
                );
                only(&pattern, parse(v, &formats))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dates(iso: u64, local: u64, day_first: u64, month_first: u64) -> Stats {
        Stats {
            values: iso + local,
            iso,
            local,
            day_first,
            month_first,
            ..Stats::default()
        }
    }

    #[test]
    fn mixed_and_ambiguous_dates_stay_texts_for_the_user() {
        let day_first = ColumnType::Date {
            order: DateOrder::Dmy,
        };
        assert_eq!(dates(0, 3, 3, 1).detect(), (day_first, None));
        assert_eq!(
            dates(0, 3, 3, 3).detect(),
            (ColumnType::Text, Some(ColumnIssue::AmbiguousDates))
        );
        for mixed in [dates(2, 1, 1, 1), dates(0, 3, 2, 1)] {
            assert_eq!(
                mixed.detect(),
                (ColumnType::Text, Some(ColumnIssue::MixedDates))
            );
        }
    }

    #[test]
    fn a_number_that_would_lose_digits_stays_a_text() {
        let stats = Stats {
            values: 2,
            integers: 1,
            fixed: 2,
            whole_digits: 40,
            ..Stats::default()
        };
        assert_eq!(stats.detect().0, ColumnType::Text);
    }
}
