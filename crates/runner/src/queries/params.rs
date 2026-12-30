//! Validation and binding of named `:name` parameters and `date_range`.

use std::collections::{HashMap, HashSet};

use data2dash_protocol::{
    queries::{
        MAX_PARAM_COUNT, MAX_PARAM_NAME_BYTES, MAX_PARAM_VALUE_BYTES, MAX_QUERY_SQL_BYTES,
        ParamValue, ParameterInfo, RunError, RunParams,
    },
    sources::ErrorPosition,
};
pub use data2dash_sqlguard::{CheckedQuery, Dialect};
use data2dash_sqlguard::{ErrorCode as GuardErrorCode, GuardError};
use time::{
    Date, OffsetDateTime, PrimitiveDateTime,
    format_description::well_known::{Iso8601, Rfc3339},
    macros::format_description,
};

use crate::connectors::QueryParam;

const DATE_FMT: &[time::format_description::FormatItem<'static>] =
    format_description!("[year]-[month]-[day]");

pub struct BoundQuery {
    pub query: CheckedQuery,
    pub params: Vec<QueryParam>,
    pub info: Vec<ParameterInfo>,
}

fn run_error(code: &str, message: impl Into<String>) -> RunError {
    RunError {
        code: code.to_owned(),
        message: message.into(),
        position: None,
    }
}

fn invalid_param(message: impl Into<String>) -> RunError {
    run_error("invalid_parameter", message)
}

fn is_valid_param_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_PARAM_NAME_BYTES {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn value_byte_size(val: &ParamValue) -> usize {
    match val {
        ParamValue::Null => 0,
        ParamValue::Boolean(_) => 1,
        ParamValue::Text(s)
        | ParamValue::Integer(s)
        | ParamValue::Decimal(s)
        | ParamValue::Date(s)
        | ParamValue::Timestamp(s) => s.len(),
    }
}

fn parse_param_value(name: &str, val: &ParamValue) -> Result<(QueryParam, &'static str), RunError> {
    match val {
        ParamValue::Null => Ok((QueryParam::Null, "null")),
        ParamValue::Boolean(b) => Ok((QueryParam::Boolean(*b), "boolean")),
        ParamValue::Text(s) => {
            if s.contains('\0') {
                return Err(invalid_param(format!(
                    "parameter '{name}' must not contain NUL bytes"
                )));
            }
            Ok((QueryParam::Text(s.clone()), "text"))
        }
        ParamValue::Integer(s) => {
            if s.contains('\0') {
                return Err(invalid_param(format!(
                    "parameter '{name}' must not contain NUL bytes"
                )));
            }
            let parsed = s.parse::<i64>().map_err(|_| {
                invalid_param(format!("parameter '{name}' must be a valid 64-bit integer"))
            })?;
            Ok((QueryParam::Int64(parsed), "integer"))
        }
        ParamValue::Decimal(s) => {
            if !is_valid_decimal(s) {
                return Err(invalid_param(format!(
                    "parameter '{name}' must be a valid decimal number"
                )));
            }
            Ok((QueryParam::Decimal(s.clone()), "decimal"))
        }
        ParamValue::Date(s) => {
            if s.contains('\0') {
                return Err(invalid_param(format!(
                    "parameter '{name}' must not contain NUL bytes"
                )));
            }
            let date = Date::parse(s, DATE_FMT).map_err(|_| {
                invalid_param(format!("parameter '{name}' must be a YYYY-MM-DD date"))
            })?;
            Ok((QueryParam::Date(date), "date"))
        }
        ParamValue::Timestamp(s) => {
            if !is_valid_timestamp(s) {
                return Err(invalid_param(format!(
                    "parameter '{name}' must be an ISO-8601 timestamp"
                )));
            }
            Ok((QueryParam::Timestamp(s.clone()), "timestamp"))
        }
    }
}

fn is_valid_decimal(s: &str) -> bool {
    if s.is_empty() || s.contains('\0') {
        return false;
    }
    let unsigned = s
        .strip_prefix('-')
        .or_else(|| s.strip_prefix('+'))
        .unwrap_or(s);
    if unsigned.is_empty() {
        return false;
    }
    match unsigned.split_once('.') {
        Some((int_part, frac_part)) => {
            !int_part.is_empty()
                && !frac_part.is_empty()
                && int_part.bytes().all(|b| b.is_ascii_digit())
                && frac_part.bytes().all(|b| b.is_ascii_digit())
        }
        None => unsigned.bytes().all(|b| b.is_ascii_digit()),
    }
}

fn is_valid_timestamp(s: &str) -> bool {
    if s.is_empty() || s.contains('\0') {
        return false;
    }
    let normalized = if let Some((date_part, time_part)) = s.split_once(' ') {
        format!("{date_part}T{time_part}")
    } else {
        s.to_owned()
    };
    let has_offset = normalized
        .split_once(['T', 't'])
        .is_some_and(|(_, time_part)| time_part.contains(['Z', 'z', '+', '-']));
    if has_offset {
        OffsetDateTime::parse(&normalized, &Rfc3339).is_ok()
    } else {
        PrimitiveDateTime::parse(&normalized, &Iso8601::DATE_TIME).is_ok()
    }
}

fn check_decimal_for_dialect(name: &str, s: &str, dialect: Dialect) -> Result<(), RunError> {
    let trimmed = s.trim();
    let (neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r)
    } else {
        (false, trimmed)
    };
    let (int_raw, frac_raw) = rest.split_once('.').unwrap_or((rest, ""));
    let int_trimmed = int_raw.trim_start_matches('0');
    let frac_trimmed = frac_raw.trim_end_matches('0');

    match dialect {
        Dialect::Sqlite => {
            if int_trimmed.is_empty() && frac_trimmed.is_empty() {
                return Ok(());
            }
            if frac_trimmed.is_empty() {
                let signed = if neg {
                    format!("-{int_trimmed}")
                } else {
                    int_trimmed.to_owned()
                };
                if signed.parse::<i64>().is_ok() {
                    return Ok(());
                }
            }
            let sig_digits = if !int_trimmed.is_empty() {
                if frac_trimmed.is_empty() {
                    int_trimmed.trim_end_matches('0').len()
                } else {
                    int_trimmed.len() + frac_trimmed.len()
                }
            } else {
                frac_trimmed.trim_start_matches('0').len()
            };
            let parsed_ok = trimmed
                .parse::<f64>()
                .is_ok_and(|f| f.is_finite() && f != 0.0);
            if sig_digits > 15 || !parsed_ok {
                return Err(invalid_param(format!(
                    "parameter '{name}' exceeds SQLite numeric precision"
                )));
            }
            Ok(())
        }
        Dialect::DuckDb => {
            let digits_len = int_trimmed.len() + frac_trimmed.len();
            let width = digits_len.max(frac_trimmed.len()).max(1);
            if width > 38 {
                return Err(invalid_param(format!(
                    "parameter '{name}' exceeds DuckDB decimal precision"
                )));
            }
            Ok(())
        }
        Dialect::PostgreSql | Dialect::MySql => Ok(()),
    }
}

/// Maps a [`GuardError`] into a [`RunError`] while preserving user-text `(line, column)`.
#[must_use]
pub fn map_guard_run_error(err: GuardError) -> RunError {
    let code = match err.code {
        GuardErrorCode::PositionalParameter => "positional_parameter",
        GuardErrorCode::AmbiguousParameter => "ambiguous_parameter",
        GuardErrorCode::TooManyParameters => "too_many_parameters",
        GuardErrorCode::EmptyQuery | GuardErrorCode::TokenizeError | GuardErrorCode::ParseError => {
            "syntax_error"
        }
        _ => "read_only_violation",
    };
    let line = u32::try_from(err.line).unwrap_or(u32::MAX);
    let column = u32::try_from(err.column).unwrap_or(u32::MAX);
    RunError {
        code: code.to_owned(),
        message: err.detail,
        position: Some(ErrorPosition { line, column }),
    }
}

/// Checks SQL with `sqlguard::check_with_params`, validates `RunParams`, expands `date_range` into
/// inclusive `:date_from` and exclusive `:date_before`, and produces positional [`QueryParam`]s
/// matching `CheckedQuery::placeholders()`.
pub fn bind_query(
    sql: &str,
    dialect: Dialect,
    run_params: &RunParams,
) -> Result<BoundQuery, RunError> {
    if sql.len() > MAX_QUERY_SQL_BYTES {
        return Err(run_error(
            "sql_too_large",
            "SQL query exceeds the 64 KiB byte limit",
        ));
    }

    if run_params.values.len() > MAX_PARAM_COUNT {
        return Err(run_error(
            "too_many_parameters",
            "too many query parameters",
        ));
    }

    let mut total_bytes: usize = 0;
    let mut parsed = HashMap::with_capacity(run_params.values.len());
    for (name, val) in &run_params.values {
        if !is_valid_param_name(name) {
            return Err(invalid_param("parameter name has an invalid format"));
        }
        if name == "date_from" || name == "date_before" {
            return Err(run_error(
                "reserved_parameter",
                format!("parameter name '{name}' is reserved for date_range"),
            ));
        }
        total_bytes = total_bytes.saturating_add(value_byte_size(val));
        if total_bytes > MAX_PARAM_VALUE_BYTES {
            return Err(invalid_param(
                "query parameter values exceed the 1 MiB limit",
            ));
        }
        parsed.insert(name.as_str(), parse_param_value(name, val)?);
    }

    let date_bounds = match run_params.date_range {
        Some(range) => {
            if range.from > range.to {
                return Err(invalid_param("date_range.from must not be after to"));
            }
            let date_before = range
                .to
                .next_day()
                .ok_or_else(|| invalid_param("date_range.to exceeds maximum supported date"))?;
            Some((range.from, date_before))
        }
        None => None,
    };

    let query = data2dash_sqlguard::check_with_params(sql, dialect).map_err(map_guard_run_error)?;

    let mut bound = Vec::with_capacity(query.placeholders().len());
    let mut info = Vec::new();
    let mut seen_info = HashSet::new();

    for name in query.placeholders() {
        match name.as_str() {
            "date_from" => {
                let (from, _) = date_bounds.ok_or_else(|| {
                    run_error("missing_parameter", "missing parameter 'date_from'")
                })?;
                bound.push(QueryParam::Date(from));
                if seen_info.insert(name.clone()) {
                    info.push(ParameterInfo {
                        name: name.clone(),
                        kind: "date".to_owned(),
                    });
                }
            }
            "date_before" => {
                let (_, before) = date_bounds.ok_or_else(|| {
                    run_error("missing_parameter", "missing parameter 'date_before'")
                })?;
                bound.push(QueryParam::Date(before));
                if seen_info.insert(name.clone()) {
                    info.push(ParameterInfo {
                        name: name.clone(),
                        kind: "date".to_owned(),
                    });
                }
            }
            other => {
                let (param, kind) = parsed.get(other).ok_or_else(|| {
                    run_error("missing_parameter", format!("missing parameter '{other}'"))
                })?;
                if let QueryParam::Decimal(s) = param {
                    check_decimal_for_dialect(other, s, dialect)?;
                }
                bound.push(param.clone());
                if seen_info.insert(name.clone()) {
                    info.push(ParameterInfo {
                        name: name.clone(),
                        kind: (*kind).to_owned(),
                    });
                }
            }
        }
    }

    Ok(BoundQuery {
        query,
        params: bound,
        info,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use data2dash_protocol::queries::DateRange;
    use time::Month;

    use super::*;
    use crate::connectors::{ConnectorError, QueryRequest};

    #[test]
    fn missing_parameter_and_never_leaks_other_values() {
        let secret_val = "SECRET-PARAM-XYZ";
        let mut values = BTreeMap::new();
        values.insert(
            "present".to_owned(),
            ParamValue::Text(secret_val.to_owned()),
        );
        let params = RunParams {
            values,
            date_range: None,
        };
        let err = bind_query(
            "SELECT :present, :missing_one",
            Dialect::PostgreSql,
            &params,
        )
        .err()
        .unwrap();
        assert_eq!(err.code, "missing_parameter");
        assert!(err.message.contains("missing_one"));
        assert!(!err.message.contains(secret_val));

        let err_df = bind_query(
            "SELECT :date_from",
            Dialect::PostgreSql,
            &RunParams::default(),
        )
        .err()
        .unwrap();
        assert_eq!(err_df.code, "missing_parameter");

        let err_db = bind_query(
            "SELECT :date_before",
            Dialect::PostgreSql,
            &RunParams::default(),
        )
        .err()
        .unwrap();
        assert_eq!(err_db.code, "missing_parameter");
    }

    #[test]
    fn reserved_date_range_names_are_refused() {
        for reserved in ["date_from", "date_before"] {
            let mut values = BTreeMap::new();
            values.insert(
                reserved.to_owned(),
                ParamValue::Date("2026-01-01".to_owned()),
            );
            let params = RunParams {
                values,
                date_range: None,
            };
            let err = bind_query("SELECT 1", Dialect::PostgreSql, &params)
                .err()
                .unwrap();
            assert_eq!(err.code, "reserved_parameter");
        }
    }

    #[test]
    fn wrong_form_and_nul_bytes_are_refused_without_echoing_value() {
        let bad_cases = [
            ParamValue::Integer("12.5".to_owned()),
            ParamValue::Integer("".to_owned()),
            ParamValue::Integer(" 1".to_owned()),
            ParamValue::Integer("9223372036854775808".to_owned()),
            ParamValue::Integer("abc\0".to_owned()),
            ParamValue::Decimal("".to_owned()),
            ParamValue::Decimal("1.2.3".to_owned()),
            ParamValue::Decimal("1e5".to_owned()),
            ParamValue::Decimal("NaN".to_owned()),
            ParamValue::Decimal("1.".to_owned()),
            ParamValue::Decimal(".5".to_owned()),
            ParamValue::Decimal("1.0\0".to_owned()),
            ParamValue::Text("hello\0world".to_owned()),
            ParamValue::Date("2026-02-29".to_owned()),
            ParamValue::Date("2026-1-1".to_owned()),
            ParamValue::Date("2026-01-01\0".to_owned()),
            ParamValue::Timestamp("not-a-ts".to_owned()),
            ParamValue::Timestamp("2026-02-29T00:00:00Z".to_owned()),
            ParamValue::Timestamp("2026-01-01T00:00:00Z\0".to_owned()),
        ];

        for val in bad_cases {
            let mut values = BTreeMap::new();
            values.insert("p".to_owned(), val);
            let params = RunParams {
                values,
                date_range: None,
            };
            let err = bind_query("SELECT :p", Dialect::PostgreSql, &params)
                .err()
                .unwrap();
            assert_eq!(err.code, "invalid_parameter", "got {err:?}");
            assert!(!err.message.contains("hello"));
            assert!(!err.message.contains("not-a-ts"));
            assert!(!err.message.contains("9223372036854775808"));
        }

        // Invalid date_range order & overflow.
        let reversed = RunParams {
            values: BTreeMap::new(),
            date_range: Some(DateRange {
                from: Date::from_calendar_date(2026, Month::February, 2).unwrap(),
                to: Date::from_calendar_date(2026, Month::February, 1).unwrap(),
            }),
        };
        assert_eq!(
            bind_query("SELECT 1", Dialect::PostgreSql, &reversed)
                .err()
                .unwrap()
                .code,
            "invalid_parameter"
        );

        let max_date = RunParams {
            values: BTreeMap::new(),
            date_range: Some(DateRange {
                from: Date::MAX,
                to: Date::MAX,
            }),
        };
        assert_eq!(
            bind_query("SELECT 1", Dialect::PostgreSql, &max_date)
                .err()
                .unwrap()
                .code,
            "invalid_parameter"
        );

        // Over 1 MiB parameter values.
        let mut big = BTreeMap::new();
        big.insert(
            "big".to_owned(),
            ParamValue::Text("a".repeat(MAX_PARAM_VALUE_BYTES + 1)),
        );
        assert_eq!(
            bind_query(
                "SELECT :big",
                Dialect::PostgreSql,
                &RunParams {
                    values: big,
                    date_range: None,
                },
            )
            .err()
            .unwrap()
            .code,
            "invalid_parameter"
        );

        // Over 100 parameter entries.
        let mut too_many = BTreeMap::new();
        for i in 0..=MAX_PARAM_COUNT {
            too_many.insert(format!("p{i}"), ParamValue::Null);
        }
        assert_eq!(
            bind_query(
                "SELECT 1",
                Dialect::PostgreSql,
                &RunParams {
                    values: too_many,
                    date_range: None,
                },
            )
            .err()
            .unwrap()
            .code,
            "too_many_parameters"
        );

        // Invalid parameter name.
        let mut bad_name = BTreeMap::new();
        bad_name.insert("1bad".to_owned(), ParamValue::Null);
        assert_eq!(
            bind_query(
                "SELECT 1",
                Dialect::PostgreSql,
                &RunParams {
                    values: bad_name,
                    date_range: None,
                },
            )
            .err()
            .unwrap()
            .code,
            "invalid_parameter"
        );

        // Positional / ambiguous / oversized SQL.
        assert_eq!(
            bind_query("SELECT $1", Dialect::PostgreSql, &RunParams::default())
                .err()
                .unwrap()
                .code,
            "positional_parameter"
        );
        assert_eq!(
            bind_query(
                "SELECT a[:i] FROM t",
                Dialect::PostgreSql,
                &RunParams::default()
            )
            .err()
            .unwrap()
            .code,
            "ambiguous_parameter"
        );
        let huge_sql = format!("SELECT '{}'", "x".repeat(MAX_QUERY_SQL_BYTES));
        assert_eq!(
            bind_query(&huge_sql, Dialect::PostgreSql, &RunParams::default())
                .err()
                .unwrap()
                .code,
            "sql_too_large"
        );
    }

    #[test]
    fn integers_above_2_pow_53_stay_exact() {
        let mut values = BTreeMap::new();
        values.insert(
            "above_53".to_owned(),
            ParamValue::Integer("9007199254740993".to_owned()),
        );
        values.insert(
            "max".to_owned(),
            ParamValue::Integer("9223372036854775807".to_owned()),
        );
        values.insert(
            "min".to_owned(),
            ParamValue::Integer("-9223372036854775808".to_owned()),
        );
        let bound = bind_query(
            "SELECT :above_53, :max, :min",
            Dialect::PostgreSql,
            &RunParams {
                values,
                date_range: None,
            },
        )
        .unwrap();
        assert_eq!(
            bound.params,
            vec![
                QueryParam::Int64(9_007_199_254_740_993),
                QueryParam::Int64(i64::MAX),
                QueryParam::Int64(i64::MIN),
            ]
        );
    }

    #[test]
    fn last_day_of_month_and_year_in_date_range() {
        let cases = [
            (
                Date::from_calendar_date(2026, Month::January, 1).unwrap(),
                Date::from_calendar_date(2026, Month::January, 31).unwrap(),
                Date::from_calendar_date(2026, Month::February, 1).unwrap(),
            ),
            (
                Date::from_calendar_date(2024, Month::February, 1).unwrap(),
                Date::from_calendar_date(2024, Month::February, 29).unwrap(),
                Date::from_calendar_date(2024, Month::March, 1).unwrap(),
            ),
            (
                Date::from_calendar_date(2026, Month::December, 1).unwrap(),
                Date::from_calendar_date(2026, Month::December, 31).unwrap(),
                Date::from_calendar_date(2027, Month::January, 1).unwrap(),
            ),
        ];

        for (from, to, expected_before) in cases {
            let bound = bind_query(
                "SELECT 1 WHERE created_at >= :date_from AND created_at < :date_before",
                Dialect::PostgreSql,
                &RunParams {
                    values: BTreeMap::new(),
                    date_range: Some(DateRange { from, to }),
                },
            )
            .unwrap();
            assert_eq!(
                bound.params,
                vec![QueryParam::Date(from), QueryParam::Date(expected_before)]
            );
            assert_eq!(
                bound.info,
                vec![
                    ParameterInfo {
                        name: "date_from".to_owned(),
                        kind: "date".to_owned(),
                    },
                    ParameterInfo {
                        name: "date_before".to_owned(),
                        kind: "date".to_owned(),
                    },
                ]
            );
        }
    }

    #[test]
    fn unused_params_ignored_repeated_mysql_deduped_and_positions_mapped() {
        let mut values = BTreeMap::new();
        values.insert(
            "long_parameter_name".to_owned(),
            ParamValue::Text("ok".to_owned()),
        );
        values.insert(
            "unused_extra".to_owned(),
            ParamValue::Integer("42".to_owned()),
        );

        let bound = bind_query(
            "SELECT :long_parameter_name, bad_col, :long_parameter_name",
            Dialect::MySql,
            &RunParams {
                values,
                date_range: None,
            },
        )
        .unwrap();
        assert_eq!(bound.params.len(), 2);
        assert_eq!(
            bound.info,
            vec![ParameterInfo {
                name: "long_parameter_name".to_owned(),
                kind: "text".to_owned(),
            }]
        );

        let req = QueryRequest::checked(
            bound.query,
            bound.params,
            std::time::Duration::from_secs(30),
        );
        let req_dbg = format!("{req:?}");
        assert!(!req_dbg.contains("bad_col"));
        assert!(!req_dbg.contains("ok"));

        let resolved = req.resolve_for_dialect(Dialect::MySql).unwrap();
        assert_eq!(resolved.sql(), "SELECT ?, bad_col, ?");
        // In "SELECT ?, bad_col, ?", "bad_col" starts at column 11; in user SQL it starts at 30.
        let err = ConnectorError::new(
            data2dash_protocol::sources::ConnectorErrorCode::SyntaxError,
            "unknown column",
        )
        .with_position(ErrorPosition {
            line: 1,
            column: 11,
        });
        let mapped = resolved.map_error(err);
        assert_eq!(
            mapped.position,
            Some(ErrorPosition {
                line: 1,
                column: 30
            })
        );
    }

    #[test]
    fn sqlite_refuses_unrepresentable_decimals_and_duckdb_rejects_over_38_digits() {
        for ok in [
            "0",
            "42",
            "-9223372036854775808",
            "9007199254740993",
            "12.345",
        ] {
            let mut values = BTreeMap::new();
            values.insert("v".to_owned(), ParamValue::Decimal(ok.to_owned()));
            bind_query(
                "SELECT :v",
                Dialect::Sqlite,
                &RunParams {
                    values,
                    date_range: None,
                },
            )
            .unwrap_or_else(|e| panic!("SQLite should accept decimal {ok}: {e:?}"));
        }

        for bad in [
            "9007199254740993.5",
            "1234567890123456.1",
            "0.1234567890123456",
            "1e500",
        ] {
            let mut values = BTreeMap::new();
            values.insert("v".to_owned(), ParamValue::Decimal(bad.to_owned()));
            let err = bind_query(
                "SELECT :v",
                Dialect::Sqlite,
                &RunParams {
                    values,
                    date_range: None,
                },
            )
            .err()
            .unwrap();
            assert_eq!(err.code, "invalid_parameter", "SQLite should refuse {bad}");
        }

        let max_38 = "12345678901234567890123456789012345678";
        let too_long_39 = "123456789012345678901234567890123456789";
        let mut ok_values = BTreeMap::new();
        ok_values.insert("v".to_owned(), ParamValue::Decimal(max_38.to_owned()));
        bind_query(
            "SELECT :v",
            Dialect::DuckDb,
            &RunParams {
                values: ok_values,
                date_range: None,
            },
        )
        .unwrap();

        let mut bad_values = BTreeMap::new();
        bad_values.insert("v".to_owned(), ParamValue::Decimal(too_long_39.to_owned()));
        let err = bind_query(
            "SELECT :v",
            Dialect::DuckDb,
            &RunParams {
                values: bad_values,
                date_range: None,
            },
        )
        .err()
        .unwrap();
        assert_eq!(err.code, "invalid_parameter");
    }

    #[test]
    fn timestamps_preserve_explicit_offsets_with_t_or_space_and_reject_bad_offsets() {
        for ok in [
            "2026-01-31T12:30:00",
            "2026-01-31 12:30:00",
            "2026-01-31T12:30:00Z",
            "2026-01-31 12:30:00Z",
            "2026-01-31 12:30:00+07:00",
            "2026-01-31T12:30:00-05:30",
        ] {
            let mut values = BTreeMap::new();
            values.insert("ts".to_owned(), ParamValue::Timestamp(ok.to_owned()));
            bind_query(
                "SELECT :ts",
                Dialect::PostgreSql,
                &RunParams {
                    values,
                    date_range: None,
                },
            )
            .unwrap_or_else(|e| panic!("valid timestamp {ok} failed: {e:?}"));
        }

        for bad in [
            "2026-01-31 12:30:00+25:00",
            "2026-01-31T12:30:00-99:00",
            "2026-01-31 12:30:00+07:99",
        ] {
            let mut values = BTreeMap::new();
            values.insert("ts".to_owned(), ParamValue::Timestamp(bad.to_owned()));
            let err = bind_query(
                "SELECT :ts",
                Dialect::PostgreSql,
                &RunParams {
                    values,
                    date_range: None,
                },
            )
            .err()
            .unwrap();
            assert_eq!(
                err.code, "invalid_parameter",
                "invalid offset {bad} accepted"
            );
        }
    }
}
