#![no_main]

use std::collections::HashSet;

use arbitrary::Arbitrary;
use data2dash_sqlguard::{Dialect, check};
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

fuzz_target!(|input: FuzzInput| {
    let dialect = pick_dialect(input.dialect_selector);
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
