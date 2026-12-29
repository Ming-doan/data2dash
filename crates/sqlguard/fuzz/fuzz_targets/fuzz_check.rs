#![no_main]

use std::collections::HashSet;

use arbitrary::Arbitrary;
use data2dash_sqlguard::{Dialect, check, check_with_params};
use libfuzzer_sys::fuzz_target;

#[derive(Debug, Arbitrary)]
struct FuzzInput {
    dialect_selector: u8,
    sql: String,
}

fn pick_dialect(selector: u8) -> Dialect {
    match selector % 4 {
        0 => Dialect::PostgreSql,
        1 => Dialect::MySql,
        2 => Dialect::Sqlite,
        _ => Dialect::DuckDb,
    }
}

/// The text that would be sent is one that `check` accepts as it is, and every
/// position in it leads back into the text of the user.
fn check_parameters(sql: &str, dialect: Dialect) {
    match check_with_params(sql, dialect) {
        Ok(query) => {
            let checked = check(query.checked().sql(), dialect)
                .expect("the text of check_with_params() must pass check()");
            assert_eq!(&checked, query.checked());
            for name in query.placeholders() {
                assert!(sql.contains(&format!(":{name}")), "unknown name: {name}");
            }
            for (line, text) in checked.sql().split('\n').enumerate() {
                for column in 1..=text.chars().count() + 1 {
                    let (user_line, user_column) =
                        query.user_position(line as u64 + 1, column as u64);
                    assert_eq!(user_line, line as u64 + 1);
                    assert!(user_column >= 1);
                }
            }
        }
        Err(err) => {
            assert!(err.line >= 1, "error line must be 1-based");
            assert!(err.column >= 1, "error column must be 1-based");
        }
    }
}

fuzz_target!(|input: FuzzInput| {
    let dialect = pick_dialect(input.dialect_selector);
    check_parameters(&input.sql, dialect);
    match check(&input.sql, dialect) {
        Ok(checked) => {
            assert_eq!(checked.dialect(), dialect);
            assert!(
                !checked.sql().trim().is_empty(),
                "cleaned SQL must never be empty"
            );

            let mut seen = HashSet::new();
            for table in checked.tables() {
                assert!(!table.is_empty(), "table name must never be empty");
                assert!(
                    seen.insert(table),
                    "table list must be deduplicated: {table}"
                );
            }

            // Cleaned SQL must be idempotent under `check`.
            let rechecked = check(checked.sql(), dialect)
                .expect("cleaned SQL returned by check() must always re-check cleanly");
            assert_eq!(rechecked, checked);
        }
        Err(err) => {
            assert!(err.line >= 1, "error line must be 1-based");
            assert!(err.column >= 1, "error column must be 1-based");
            assert!(!err.message_key.is_empty(), "message_key must be non-empty");
        }
    }
});
