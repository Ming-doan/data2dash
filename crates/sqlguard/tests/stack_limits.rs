use data2dash_sqlguard::{
    Dialect, ErrorCode, MAX_NESTING_DEPTH, MAX_OPERATOR_CHAIN, MAX_SET_OPERATIONS, MAX_SQL_BYTES,
    MAX_TOKENS, check,
};

const ALL_DIALECTS: [Dialect; 4] = [
    Dialect::PostgreSql,
    Dialect::MySql,
    Dialect::Sqlite,
    Dialect::DuckDb,
];

const STACK_SIZE_512KB: usize = 512 * 1024;

fn run_on_small_stack(name: &str, f: impl FnOnce() + Send + 'static) {
    let handle = std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(STACK_SIZE_512KB)
        .spawn(f)
        .expect("spawn 512 KB stack test thread");
    if let Err(payload) = handle.join() {
        std::panic::resume_unwind(payload);
    }
}

#[test]
fn rejects_over_limit_inputs_without_stack_overflow_on_512kb_stack() {
    run_on_small_stack("sqlguard-over-limit", || {
        // 1. Byte length limit
        let huge = format!("SELECT '{}'", "a".repeat(MAX_SQL_BYTES));
        for dialect in ALL_DIALECTS {
            let err = check(&huge, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }

        // 2. Token count limit (comma-separated flat list, depth = 0)
        let many_tokens = format!(
            "SELECT {}",
            (0..MAX_TOKENS + 50)
                .map(|_| "1")
                .collect::<Vec<_>>()
                .join(",")
        );
        for dialect in ALL_DIALECTS {
            let err = check(&many_tokens, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }

        // 3. Long `+` chain (C1: 2,500 terms used to abort release builds)
        let plus_chain = format!("SELECT {}", vec!["1"; 2_500].join("+"));
        for dialect in ALL_DIALECTS {
            let err = check(&plus_chain, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }

        // 4. Long `AND` chain (C1: 3,000 terms)
        let and_chain = format!(
            "SELECT 1 FROM orders WHERE {}",
            vec!["a=1"; 3_000].join(" AND ")
        );
        for dialect in ALL_DIALECTS {
            let err = check(&and_chain, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }

        // 5. Long `||` chain (C1)
        let concat_chain = format!("SELECT {}", vec!["'a'"; 200].join("||"));
        for dialect in ALL_DIALECTS {
            let err = check(&concat_chain, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }

        // 6. Long `::` cast chain (C1)
        let cast_chain = format!("SELECT 1{}", "::int".repeat(100));
        for dialect in ALL_DIALECTS {
            let err = check(&cast_chain, dialect).unwrap_err();
            // SQLite has no `::`, so it is refused at the first one.
            let expected = if dialect == Dialect::Sqlite {
                ErrorCode::TokenizeError
            } else {
                ErrorCode::LimitExceeded
            };
            assert_eq!(err.code, expected, "{dialect:?}");
        }

        // 7. Long `UNION ALL` chain (C1: 5,000 branches took 6s+)
        let union_chain = vec!["SELECT 1"; 5_000].join(" UNION ALL ");
        for dialect in ALL_DIALECTS {
            let err = check(&union_chain, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }

        // 8. Just over set-op limit
        let union_over = vec!["SELECT 1"; MAX_SET_OPERATIONS + 2].join(" UNION ALL ");
        for dialect in ALL_DIALECTS {
            let err = check(&union_over, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }

        // 9. Deep parentheses nesting
        let parens = format!(
            "SELECT {}1{}",
            "(".repeat(MAX_NESTING_DEPTH + 10),
            ")".repeat(MAX_NESTING_DEPTH + 10)
        );
        for dialect in ALL_DIALECTS {
            let err = check(&parens, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }

        // 10. Deep unary NOT / minus chains
        let not_chain = format!("SELECT {}TRUE", "NOT ".repeat(MAX_OPERATOR_CHAIN + 10));
        let minus_chain = format!("SELECT {}1", "- ".repeat(MAX_OPERATOR_CHAIN + 10));
        for dialect in ALL_DIALECTS {
            assert_eq!(
                check(&not_chain, dialect).unwrap_err().code,
                ErrorCode::LimitExceeded,
                "{dialect:?} NOT chain"
            );
            assert_eq!(
                check(&minus_chain, dialect).unwrap_err().code,
                ErrorCode::LimitExceeded,
                "{dialect:?} minus chain"
            );
        }

        // 11. Deep CASE nesting
        let nested_case = format!(
            "SELECT {}1{}",
            "CASE WHEN 1=1 THEN ".repeat(MAX_NESTING_DEPTH + 5),
            " END".repeat(MAX_NESTING_DEPTH + 5)
        );
        for dialect in ALL_DIALECTS {
            let err = check(&nested_case, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }

        // 12. Combined nesting + operator chains (nesting * chain cannot multiply depth)
        let inner = vec!["1"; 15].join("+");
        let combined = format!(
            "SELECT {}",
            (0..6).fold(inner.clone(), |acc, _| format!("({acc} + {inner})"))
        );
        for dialect in ALL_DIALECTS {
            let err = check(&combined, dialect).unwrap_err();
            assert_eq!(err.code, ErrorCode::LimitExceeded, "{dialect:?}");
        }
    });
}

#[test]
fn parses_walks_and_drops_near_limit_queries_on_512kb_stack() {
    run_on_small_stack("sqlguard-near-limit", || {
        // Near-limit `+` chain (accepted, parsed, walked, and dropped on 512 KB stack)
        let plus_ok = format!("SELECT {}", vec!["1"; MAX_OPERATOR_CHAIN].join("+"));
        for dialect in ALL_DIALECTS {
            check(&plus_ok, dialect).unwrap_or_else(|e| panic!("{dialect:?} plus_ok failed: {e}"));
        }

        // Near-limit `AND` chain (each `a=1` + `AND` = 2 ops)
        let and_ok = format!(
            "SELECT 1 FROM orders WHERE {}",
            vec!["a=1"; 20].join(" AND ")
        );
        for dialect in ALL_DIALECTS {
            check(&and_ok, dialect).unwrap_or_else(|e| panic!("{dialect:?} and_ok failed: {e}"));
        }

        // Near-limit `||` chain
        let concat_ok = format!("SELECT {}", vec!["'a'"; MAX_OPERATOR_CHAIN].join("||"));
        for dialect in [Dialect::PostgreSql, Dialect::Sqlite, Dialect::DuckDb] {
            check(&concat_ok, dialect)
                .unwrap_or_else(|e| panic!("{dialect:?} concat_ok failed: {e}"));
        }

        // Near-limit `::` cast chain
        let cast_ok = format!("SELECT 1{}", "::int".repeat(MAX_OPERATOR_CHAIN - 2));
        for dialect in [Dialect::PostgreSql, Dialect::DuckDb] {
            check(&cast_ok, dialect).unwrap_or_else(|e| panic!("{dialect:?} cast_ok failed: {e}"));
        }

        // Near-limit `UNION ALL` chain
        let union_ok = vec!["SELECT 1"; MAX_SET_OPERATIONS].join(" UNION ALL ");
        for dialect in ALL_DIALECTS {
            check(&union_ok, dialect)
                .unwrap_or_else(|e| panic!("{dialect:?} union_ok failed: {e}"));
        }

        // Near-limit nested parens
        let parens_ok = format!(
            "SELECT {}1{}",
            "(".repeat(MAX_NESTING_DEPTH - 2),
            ")".repeat(MAX_NESTING_DEPTH - 2)
        );
        for dialect in ALL_DIALECTS {
            check(&parens_ok, dialect)
                .unwrap_or_else(|e| panic!("{dialect:?} parens_ok failed: {e}"));
        }

        // Near-limit nested CASE
        let case_ok = format!(
            "SELECT {}1{}",
            "CASE WHEN 1=1 THEN ".repeat(12),
            " END".repeat(12)
        );
        for dialect in ALL_DIALECTS {
            check(&case_ok, dialect).unwrap_or_else(|e| panic!("{dialect:?} case_ok failed: {e}"));
        }
    });
}
