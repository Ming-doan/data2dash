use data2dash_sqlguard::{Dialect, ErrorCode, check};

const ALL_DIALECTS: [Dialect; 4] = [
    Dialect::PostgreSql,
    Dialect::MySql,
    Dialect::Sqlite,
    Dialect::DuckDb,
];

fn expect_err(sql: &str, dialect: Dialect, expected: ErrorCode) -> data2dash_sqlguard::GuardError {
    let res = check(sql, dialect);
    assert!(
        res.is_err(),
        "expected {dialect:?} to reject SQL with {expected:?}:\n{sql}\nbut got: {res:?}"
    );
    let err = res.unwrap_err();
    assert_eq!(
        err.code, expected,
        "wrong error code in {dialect:?} for SQL:\n{sql}\nexpected {expected:?}, got {err:?}"
    );
    assert!(err.line >= 1, "expected 1-based line for {sql}: {err:?}");
    assert!(
        err.column >= 1,
        "expected 1-based column for {sql}: {err:?}"
    );
    assert!(!err.message_key.is_empty());
    err
}

#[test]
fn rejects_empty_and_whitespace_only() {
    for &dialect in &ALL_DIALECTS {
        for sql in [
            "",
            "   \n\t  ",
            ";",
            ";;",
            "-- just a comment",
            "/* comment */",
        ] {
            expect_err(sql, dialect, ErrorCode::EmptyQuery);
        }
    }
    expect_err(
        "# mysql hash comment only",
        Dialect::MySql,
        ErrorCode::EmptyQuery,
    );
}

#[test]
fn rejects_dml_ddl_and_utility_statements_everywhere() {
    let cases = [
        (
            "INSERT INTO orders (id) VALUES (1)",
            ErrorCode::DisallowedStatement,
        ),
        (
            "UPDATE orders SET total_cents = 0 WHERE id = 1",
            ErrorCode::DisallowedStatement,
        ),
        (
            "DELETE FROM orders WHERE id = 1",
            ErrorCode::DisallowedStatement,
        ),
        ("DROP TABLE orders", ErrorCode::DisallowedStatement),
        (
            "ALTER TABLE orders ADD COLUMN x INT",
            ErrorCode::DisallowedStatement,
        ),
        ("CREATE TABLE evil (id INT)", ErrorCode::DisallowedStatement),
        ("CREATE VIEW v AS SELECT 1", ErrorCode::DisallowedStatement),
        ("TRUNCATE TABLE orders", ErrorCode::DisallowedStatement),
        (
            "GRANT ALL ON orders TO public",
            ErrorCode::DisallowedStatement,
        ),
        (
            "REVOKE SELECT ON orders FROM public",
            ErrorCode::DisallowedStatement,
        ),
        (
            "COPY orders TO '/tmp/out.csv'",
            ErrorCode::DisallowedStatement,
        ),
        (
            "COPY orders FROM '/tmp/in.csv'",
            ErrorCode::DisallowedStatement,
        ),
        (
            "EXPLAIN SELECT * FROM orders",
            ErrorCode::DisallowedStatement,
        ),
        (
            "EXPLAIN ANALYZE SELECT * FROM orders",
            ErrorCode::DisallowedStatement,
        ),
        ("PREPARE p AS SELECT 1", ErrorCode::DisallowedStatement),
        ("EXECUTE p", ErrorCode::DisallowedStatement),
        ("CALL some_proc()", ErrorCode::DisallowedStatement),
        ("SET search_path TO public", ErrorCode::DisallowedStatement),
        ("BEGIN", ErrorCode::DisallowedStatement),
        ("COMMIT", ErrorCode::DisallowedStatement),
        ("ROLLBACK", ErrorCode::DisallowedStatement),
        ("VACUUM", ErrorCode::DisallowedStatement),
        ("ANALYZE orders", ErrorCode::DisallowedStatement),
        ("VALUES (1, 2)", ErrorCode::DisallowedSetExpr),
    ];
    for &dialect in &ALL_DIALECTS {
        for (sql, expected) in cases {
            expect_err(sql, dialect, expected);
        }
        // `TABLE orders` is parsed as `SetExpr::Table` in some dialects (or `ParseError` where unsupported);
        // in PostgreSQL/MySQL/SQLite/DuckDB sqlparser 0.64 rejects bare `TABLE` at parse time, while
        // `SELECT 1 UNION TABLE orders` exercises `SetExpr::Table`.
        expect_err("TABLE orders", dialect, ErrorCode::ParseError);
        expect_err(
            "SELECT 1 UNION TABLE orders",
            dialect,
            ErrorCode::DisallowedSetExpr,
        );
    }
}

#[test]
fn rejects_stacked_statements_everywhere() {
    let cases = [
        ("SELECT 1; SELECT 2", ErrorCode::MultipleStatements),
        (
            "SELECT * FROM orders; DROP TABLE orders",
            ErrorCode::MultipleStatements,
        ),
        (
            "SELECT * FROM orders; -- trailing\nDELETE FROM orders",
            ErrorCode::MultipleStatements,
        ),
        (
            "SELECT 1 /* ok */; UPDATE orders SET status = 'x'",
            ErrorCode::MultipleStatements,
        ),
        (
            "SELECT 1; PRAGMA table_info('orders')",
            ErrorCode::MultipleStatements,
        ),
    ];
    for &dialect in &ALL_DIALECTS {
        for (sql, expected) in cases {
            expect_err(sql, dialect, expected);
        }
    }
}

#[test]
fn rejects_nested_cte_writes_and_subquery_writes() {
    let cte_cases = [
        (
            "WITH w AS (INSERT INTO orders VALUES (1) RETURNING *) SELECT * FROM w",
            ErrorCode::DisallowedSetExpr,
        ),
        (
            "WITH w AS (UPDATE orders SET total_cents = 0 RETURNING *) SELECT * FROM w",
            ErrorCode::DisallowedSetExpr,
        ),
        (
            "WITH w AS (DELETE FROM orders RETURNING *) SELECT * FROM w",
            ErrorCode::DisallowedSetExpr,
        ),
        (
            "WITH a AS (SELECT * FROM orders), b AS (DELETE FROM orders RETURNING *) SELECT * FROM a",
            ErrorCode::DisallowedSetExpr,
        ),
        (
            "WITH w AS (MERGE INTO orders USING customers ON orders.customer_id = customers.id WHEN MATCHED THEN DELETE) SELECT * FROM w",
            ErrorCode::DisallowedSetExpr,
        ),
    ];
    for &dialect in &ALL_DIALECTS {
        for (sql, expected) in cte_cases {
            expect_err(sql, dialect, expected);
        }
        expect_err(
            "SELECT * FROM (DELETE FROM orders RETURNING *) t",
            dialect,
            ErrorCode::DisallowedSetExpr,
        );
    }
}

#[test]
fn rejects_select_into_and_into_outfile_and_dumpfile() {
    let cases = [
        (
            "SELECT * INTO new_orders FROM orders",
            ErrorCode::SelectInto,
        ),
        (
            "SELECT * INTO TEMPORARY TABLE tmp_orders FROM orders",
            ErrorCode::SelectInto,
        ),
        (
            "SELECT id, name INTO OUTFILE '/tmp/customers.csv' FROM customers",
            ErrorCode::IntoOutfile,
        ),
        (
            "SELECT id, name FROM customers INTO OUTFILE '/tmp/customers.csv'",
            ErrorCode::IntoOutfile,
        ),
        (
            "SELECT id, name INTO /* comment */ OUTFILE '/tmp/customers.csv' FROM customers",
            ErrorCode::IntoOutfile,
        ),
        (
            "SELECT id, name INTO DUMPFILE '/tmp/customers.bin' FROM customers",
            ErrorCode::IntoOutfile,
        ),
        (
            "SELECT id, name FROM customers INTO DUMPFILE '/tmp/customers.bin'",
            ErrorCode::IntoOutfile,
        ),
        (
            "SELECT * FROM (SELECT id INTO tmp_tbl FROM orders) x",
            ErrorCode::SelectInto,
        ),
    ];
    for &dialect in &ALL_DIALECTS {
        for (sql, expected) in cases {
            expect_err(sql, dialect, expected);
        }
    }
    for &dialect in &ALL_DIALECTS {
        expect_err(
            "SELECT id INTO @my_var FROM customers LIMIT 1",
            dialect,
            ErrorCode::SelectInto,
        );
    }
}

#[test]
fn rejects_row_locking_clauses() {
    let cases = [
        ("SELECT * FROM orders FOR UPDATE", ErrorCode::LockingClause),
        (
            "SELECT * FROM orders FOR UPDATE OF orders NOWAIT",
            ErrorCode::LockingClause,
        ),
        (
            "SELECT * FROM orders FOR UPDATE SKIP LOCKED",
            ErrorCode::LockingClause,
        ),
        ("SELECT * FROM orders FOR SHARE", ErrorCode::LockingClause),
        (
            "SELECT * FROM (SELECT * FROM orders FOR UPDATE) sub",
            ErrorCode::LockingClause,
        ),
        (
            "WITH cte AS (SELECT * FROM orders FOR UPDATE) SELECT * FROM cte",
            ErrorCode::LockingClause,
        ),
    ];
    for &dialect in &ALL_DIALECTS {
        for (sql, expected) in cases {
            expect_err(sql, dialect, expected);
        }
    }
}

#[test]
fn rejects_lexer_discrepancies_comments_and_control_characters() {
    // Executable comments (C6 & MySQL /*! / /*M! / /*+), unterminated comments, bare CR (C7),
    // U& Unicode escapes (C3), control chars, non-ASCII whitespace (C5), and NUL bytes.
    let all_dialect_cases = [
        (
            "SELECT /*+ MAX_EXECUTION_TIME(0) */ * FROM orders",
            ErrorCode::DisallowedComment,
        ),
        (
            "SELECT /*+ SET_VAR(foreign_key_checks=OFF) */ 1",
            ErrorCode::DisallowedComment,
        ),
        ("SELECT /*!50000 1 */", ErrorCode::DisallowedComment),
        (
            "SELECT 1 /*!50000 , SLEEP(5) */",
            ErrorCode::DisallowedComment,
        ),
        (
            "/*!50000 DROP TABLE orders */",
            ErrorCode::DisallowedComment,
        ),
        (
            "SELECT 1 /*M! , SLEEP(0.5) */",
            ErrorCode::DisallowedComment,
        ),
        (
            "SELECT 1 /*M!100000 , SLEEP(0.5) */",
            ErrorCode::DisallowedComment,
        ),
        (
            "SELECT 1 /*m! , SLEEP(0.5) */",
            ErrorCode::DisallowedComment,
        ),
        (
            "SELECT 1 /* unclosed block comment",
            ErrorCode::DisallowedComment,
        ),
        ("SEL/*comment*/ECT 1", ErrorCode::ParseError),
        // C7: bare `\r` inside single-line comment
        ("SELECT 1 --\r, getenv('X')", ErrorCode::DisallowedComment),
        (
            "SELECT content --\r FROM read_text('/etc/hostname')",
            ErrorCode::DisallowedComment,
        ),
        (
            "SELECT 1 --\r; COPY (SELECT 42) TO 'out.csv'",
            ErrorCode::DisallowedComment,
        ),
        ("SELECT 1 /* bare\r cr */", ErrorCode::DisallowedComment),
        // C3: Unicode-escaped identifiers and strings
        ("SELECT U&\"pg_\\0073leep\"(0.5)", ErrorCode::TokenizeError),
        ("SELECT u&\"pg_\\0073leep\"(0.5)", ErrorCode::TokenizeError),
        ("SELECT U&'hello\\0020world'", ErrorCode::TokenizeError),
        ("SELECT u&'hello\\0020world'", ErrorCode::TokenizeError),
        // C5: non-ASCII whitespace outside literals (U+00A0 NBSP, U+2003, U+3000, U+FEFF BOM)
        ("SELECT\u{00a0}1", ErrorCode::DisallowedCharacter),
        ("SELECT\u{2003}1", ErrorCode::DisallowedCharacter),
        ("SELECT\u{3000}1", ErrorCode::DisallowedCharacter),
        ("\u{feff}SELECT 1", ErrorCode::DisallowedCharacter),
        // Non-ASCII identifier outside quotes (I1: MariaDB ſLEEP U+017F)
        ("SELECT \u{017f}LEEP(0.5)", ErrorCode::DisallowedCharacter),
        // Control chars and NUL bytes
        ("SELECT 1\0FROM orders", ErrorCode::DisallowedCharacter),
        ("SELECT 'a\0b'", ErrorCode::DisallowedCharacter),
        (
            "SELECT 1 -- \0\nFROM orders",
            ErrorCode::DisallowedCharacter,
        ),
        ("SELECT\x0b1", ErrorCode::DisallowedCharacter),
        ("SELECT\x0c1", ErrorCode::DisallowedCharacter),
        ("SELECT\x011", ErrorCode::DisallowedCharacter),
        ("SELECT 1\\", ErrorCode::DisallowedCharacter),
        // Unterminated strings & identifiers
        ("SELECT 'unterminated", ErrorCode::TokenizeError),
        ("SELECT \"unterminated", ErrorCode::TokenizeError),
        // Hex/bit literal backslash-escape divergence
        (
            "SELECT X'41\\' , pg_sleep(5) -- '",
            ErrorCode::TokenizeError,
        ),
        (
            "SELECT B'01\\' , pg_sleep(5) -- '",
            ErrorCode::TokenizeError,
        ),
    ];
    for &dialect in &ALL_DIALECTS {
        for (sql, expected) in all_dialect_cases {
            expect_err(sql, dialect, expected);
        }
    }

    // C5 exact MariaDB/MySQL repro from review
    expect_err(
        "SELECT 1 --\u{00a0}-SLEEP(0.5)\nFROM (SELECT 1 AS `\u{00a0}`) t",
        Dialect::MySql,
        ErrorCode::DisallowedCharacter,
    );

    // MySQL `--` without ASCII whitespace, `#` bare CR, nested block comments,
    // ambiguous backslash-quote, and `$$` dollar-quote divergence.
    for (sql, expected) in [
        ("SELECT 1 --foo", ErrorCode::DisallowedComment),
        ("SELECT 1 --1", ErrorCode::DisallowedComment),
        ("SELECT 1 #\r, SLEEP(0.5)", ErrorCode::DisallowedComment),
        (
            "SELECT /* outer /* inner */ */ 1",
            ErrorCode::DisallowedComment,
        ),
        ("SELECT 'abc\\'", ErrorCode::TokenizeError),
        ("SELECT \"abc\\\"", ErrorCode::TokenizeError),
        ("SELECT `unterminated", ErrorCode::TokenizeError),
        ("SELECT $$ , SLEEP(5) -- $$", ErrorCode::TokenizeError),
        ("SELECT $a$ , SLEEP(5) -- $a$", ErrorCode::TokenizeError),
        ("SELECT E'abc'", ErrorCode::TokenizeError),
    ] {
        expect_err(sql, Dialect::MySql, expected);
    }

    // PostgreSQL lexer edge cases: `$1$` digit-tag, `\'` in plain string, backticks, unterminated `$$`
    for (sql, expected) in [
        (
            "SELECT $1$ ; DROP TABLE orders; -- $1$",
            ErrorCode::TokenizeError,
        ),
        ("SELECT $$unterminated", ErrorCode::TokenizeError),
        ("SELECT $tag$unterminated", ErrorCode::TokenizeError),
        ("SELECT $foo", ErrorCode::TokenizeError),
        ("SELECT 'abc\\'", ErrorCode::TokenizeError),
        ("SELECT `id` FROM orders", ErrorCode::DisallowedCharacter),
    ] {
        expect_err(sql, Dialect::PostgreSql, expected);
    }

    // SQLite lexer edge cases: nested block comment, `#`, `$$`, `E'...'`, unterminated `[ident`
    for (sql, expected) in [
        (
            "SELECT /* outer /* inner */ */ 1",
            ErrorCode::DisallowedComment,
        ),
        ("SELECT 1 # comment", ErrorCode::DisallowedCharacter),
        ("SELECT $$abc$$", ErrorCode::TokenizeError),
        ("SELECT $tag$abc$tag$", ErrorCode::TokenizeError),
        ("SELECT E'abc'", ErrorCode::TokenizeError),
        ("SELECT [unterminated", ErrorCode::TokenizeError),
    ] {
        expect_err(sql, Dialect::Sqlite, expected);
    }

    // DuckDB lexer edge cases: `E'...'` (sqlparser disagrees with DuckDB), `$1$`, backticks
    for (sql, expected) in [
        ("SELECT E'abc\\''", ErrorCode::TokenizeError),
        ("SELECT e'abc'", ErrorCode::TokenizeError),
        (
            "SELECT $1$ ; COPY (SELECT 1) TO 'a.csv' $1$",
            ErrorCode::TokenizeError,
        ),
        ("SELECT `id` FROM orders", ErrorCode::DisallowedCharacter),
    ] {
        expect_err(sql, Dialect::DuckDb, expected);
    }
}

#[test]
fn rejects_c2_field_style_function_calls_and_dot_methods() {
    // C2: PostgreSQL field-style function calls `(x).func`
    for (sql, expected_name) in [
        ("SELECT ('0.5'::float8).pg_sleep", "pg_sleep"),
        (
            "SELECT (a.pid).pg_terminate_backend FROM pg_stat_activity a WHERE a.pid > 0",
            "pg_terminate_backend",
        ),
        (
            "SELECT ('/etc/hostname'::text).pg_read_file",
            "pg_read_file",
        ),
        ("SELECT ('abc'::text).lower", "lower"),
    ] {
        let err = expect_err(sql, Dialect::PostgreSql, ErrorCode::DisallowedFunction);
        assert!(
            err.detail.contains(expected_name),
            "expected detail to mention '{expected_name}', got: {}",
            err.detail
        );
    }

    // DuckDB dot method chaining with non-allow-listed functions
    let err_duck1 = expect_err(
        "SELECT ('/etc/passwd').read_text()",
        Dialect::DuckDb,
        ErrorCode::DisallowedFunction,
    );
    assert!(err_duck1.detail.contains("read_text"));

    let err_duck2 = expect_err(
        "SELECT (700).sleep_ms()",
        Dialect::DuckDb,
        ErrorCode::DisallowedFunction,
    );
    assert!(err_duck2.detail.contains("sleep_ms"));
}

#[test]
fn rejects_c8_duckdb_replacement_scans_and_m3_sqlite_pragma_tables() {
    // C8: DuckDB file/URL/dotted table names
    for sql in [
        "SELECT * FROM a.csv",
        "SELECT * FROM a.json",
        "SELECT * FROM a.geojson",
        "SELECT * FROM main.csv",
        "SELECT * FROM main.orders",
        "SELECT * FROM \"a.geojson\"",
        "SELECT * FROM \"file.csv\"",
        "SELECT * FROM \"/etc/passwd\"",
        "SELECT * FROM \"https://example.com/data.parquet\"",
        "SELECT * FROM \"s3://bucket/data.parquet\"",
        "SELECT * FROM \"data*.parquet\"",
        "SELECT * FROM \"../secret\"",
        "SELECT * FROM \"~/secret\"",
        "SELECT * FROM 'file.csv'",
        "SELECT * FROM '/etc/passwd'",
        "SELECT * FROM 'https://example.com/data.parquet'",
        "SELECT * FROM 's3://bucket/*.parquet'",
        "FROM '/etc/passwd'",
        "FROM 'data.parquet' SELECT *",
        "SELECT * FROM duckdb_settings",
        "SELECT * FROM pragma_version",
    ] {
        expect_err(sql, Dialect::DuckDb, ErrorCode::DisallowedTableFactor);
    }

    // M3: SQLite bare pragma_* virtual tables
    for sql in [
        "SELECT * FROM pragma_database_list",
        "SELECT * FROM pragma_table_info",
        "SELECT * FROM PRAGMA_DATABASE_LIST",
        "SELECT * FROM main.pragma_database_list",
        "SELECT * FROM \"pragma_database_list\"",
    ] {
        expect_err(sql, Dialect::Sqlite, ErrorCode::DisallowedTableFactor);
    }
}

#[test]
fn rejects_unknown_and_schema_qualified_functions_naming_them() {
    for &dialect in &ALL_DIALECTS {
        let err = expect_err(
            "SELECT my_custom_udf(1)",
            dialect,
            ErrorCode::DisallowedFunction,
        );
        assert!(
            err.detail.contains("my_custom_udf"),
            "error must name rejected function: {}",
            err.detail
        );

        let err_tf = expect_err(
            "SELECT * FROM unknown_table_func('x')",
            dialect,
            ErrorCode::DisallowedTableFunction,
        );
        assert!(
            err_tf.detail.contains("unknown_table_func"),
            "error must name rejected table function: {}",
            err_tf.detail
        );
    }

    // Non-pg_catalog schema qualification is refused even for allow-listed function names.
    expect_err(
        "SELECT public.lower('A')",
        Dialect::PostgreSql,
        ErrorCode::DisallowedFunction,
    );
    expect_err(
        "SELECT pg_temp.lower('A')",
        Dialect::PostgreSql,
        ErrorCode::DisallowedFunction,
    );
    expect_err(
        "SELECT net.http_get('https://example.com')",
        Dialect::PostgreSql,
        ErrorCode::DisallowedFunction,
    );
    expect_err(
        "SELECT cron.schedule('* * * * *', 'SELECT 1')",
        Dialect::PostgreSql,
        ErrorCode::DisallowedFunction,
    );
    expect_err(
        "SELECT aws_s3.query_export_to_s3('SELECT 1')",
        Dialect::PostgreSql,
        ErrorCode::DisallowedFunction,
    );
    expect_err(
        "SELECT mysql.lower('A')",
        Dialect::MySql,
        ErrorCode::DisallowedFunction,
    );
    expect_err(
        "SELECT main.lower('A')",
        Dialect::Sqlite,
        ErrorCode::DisallowedFunction,
    );
    expect_err(
        "SELECT main.lower('A')",
        Dialect::DuckDb,
        ErrorCode::DisallowedFunction,
    );

    // Quoted non-ASCII function name (MariaDB `ſLEEP` inside backticks) refused by allow-list.
    let err = expect_err(
        "SELECT `\u{017f}LEEP`(0.5)",
        Dialect::MySql,
        ErrorCode::DisallowedFunction,
    );
    assert!(err.detail.contains('\u{017f}'));
}

#[test]
fn rejects_every_entry_of_old_deny_list_and_review_i1_c4_functions() {
    // PostgreSQL: every entry from the original deny list + C4 + I1 findings.
    let pg_scalar = [
        "pg_read_file('/etc/passwd')",
        "PG_READ_FILE('/etc/passwd')",
        "pg_catalog.pg_read_file('/etc/passwd')",
        "\"pg_catalog\".\"pg_read_file\"('/etc/passwd')",
        "\"pg_read_Binary_file\"('/etc/passwd')",
        "pg_stat_file('/etc/passwd')",
        "lo_import('/etc/passwd')",
        "lo_export(12345, '/tmp/out')",
        "lo_create(0)",
        "lo_open(123, 131072)",
        "lo_write(0, '\\x41')",
        "lo_unlink(12345)",
        "lo_get(12345)",
        "lowrite(0, '\\x41')",
        "loread(0, 10)",
        "dblink_exec('host=192.0.2.1', 'DELETE FROM orders')",
        "public.dblink_connect('c', 'host=192.0.2.1')",
        "query_to_xml('DELETE FROM orders RETURNING *', false, true, '')",
        "\"Query_To_Xml\"('SELECT 1', false, true, '')",
        "table_to_xml('orders', false, true, '')",
        "schema_to_xml('public', false, true, '')",
        "database_to_xml(false, true, '')",
        "cursor_to_xml('c', 10, false, true, '')",
        "currval('orders_id_seq')",
        "nextval('orders_id_seq')",
        "setval('orders_id_seq', 1)",
        "lastval()",
        "set_config('statement_timeout', '0', false)",
        "current_setting('data_directory')",
        "pg_catalog.\"set_config\"('role', 'postgres', false)",
        "pg_sleep(10)",
        "pg_sleep_for('10 seconds')",
        "pg_sleep_until(now())",
        "pg_advisory_lock(1)",
        "pg_advisory_xact_lock(1)",
        "pg_try_advisory_lock(1)",
        "pg_notify('chan', 'payload')",
        "pg_terminate_backend(1234)",
        "pg_cancel_backend(1234)",
        "pg_reload_conf()",
        "pg_rotate_logfile()",
        "pg_create_restore_point('p')",
        "pg_switch_wal()",
        "pg_switch_xlog()",
        "pg_create_physical_replication_slot('s')",
        "pg_create_logical_replication_slot('s', 'p')",
        "pg_drop_replication_slot('s')",
        "pg_logical_emit_message(true, 'p', 'm')",
        "pg_stat_clear_snapshot()",
        "pg_stat_reset()",
        "pg_log_backend_memory_contexts(1)",
        "pg_extension_update_paths('e')",
        "pg_current_xact_id()",
        "txid_current()",
        "pg_export_snapshot()",
        "postgres_fdw_get_connections()",
        "postgres_fdw_disconnect('s')",
        "postgres_fdw_disconnect_all()",
        "brin_summarize_new_values('idx')",
        "brin_summarize_range('idx', 0)",
        "brin_desummarize_range('idx', 0)",
        "gin_clean_pending_list('idx')",
        // C4: ts_rewrite & ts_stat execute arbitrary SQL
        "ts_rewrite('a'::tsquery, 'SELECT 1')",
        // I1 additions
        "pg_backup_start('lbl')",
        "pg_log_standby_snapshot()",
        "pg_clear_relation_stats('orders')",
        "pg_restore_relation_stats('orders')",
        "pg_promote()",
        "pg_wal_replay_pause()",
        "pg_logical_slot_get_changes('s', NULL, NULL)",
        "pg_replication_slot_advance('s', '0/0')",
        "binary_upgrade_set_next_pg_type_oid(1)",
        "crosstab('SELECT 1')",
        "http_get('https://example.com')",
        "net.http_get('https://example.com')",
        "cron.schedule('* * * * *', 'SELECT 1')",
        "aws_s3.query_export_to_s3('SELECT 1')",
        "sleep(1)",
        "benchmark(10, 1)",
        "load_file('/etc/passwd')",
        "load_extension('/tmp/e.so')",
        "writefile('/tmp/a', 'b')",
        "readfile('/etc/passwd')",
        "getenv('PATH')",
        "eval('1')",
        "exec('1')",
        "execute('1')",
        "execute_prepared_stmt('1')",
    ];
    for call in pg_scalar {
        let sql = format!("SELECT {call}");
        expect_err(&sql, Dialect::PostgreSql, ErrorCode::DisallowedFunction);
    }

    let pg_table_funcs = [
        "SELECT * FROM pg_ls_dir('/etc')",
        "SELECT * FROM pg_ls_logdir()",
        "SELECT * FROM pg_ls_waldir()",
        "SELECT * FROM dblink('host=192.0.2.1 dbname=x', 'SELECT 1') AS t(a int)",
        "SELECT * FROM ts_stat('SELECT to_tsvector(pg_sleep(0.5)::text)')",
        "SELECT * FROM XMLTABLE('//x' PASSING '<x/>' COLUMNS a text PATH '.')",
    ];
    for sql in pg_table_funcs {
        let expected = if sql.contains("XMLTABLE") {
            ErrorCode::DisallowedTableFactor
        } else {
            ErrorCode::DisallowedTableFunction
        };
        expect_err(sql, Dialect::PostgreSql, expected);
    }

    // MySQL / MariaDB: every entry from original deny list + I1 findings.
    let mysql_scalar = [
        "LOAD_FILE('/etc/passwd')",
        "load_file('/etc/passwd')",
        "`LOAD_FILE`('/etc/passwd')",
        "SLEEP(5)",
        "sleep(5)",
        "mysql.SLEEP(5)",
        "BENCHMARK(10000000, SHA2('abc', 256))",
        "GET_LOCK('my_lock', 10)",
        "RELEASE_LOCK('my_lock')",
        "RELEASE_ALL_LOCKS()",
        "IS_FREE_LOCK('my_lock')",
        "IS_USED_LOCK('my_lock')",
        "sys.execute_prepared_stmt('DROP TABLE orders')",
        "MASTER_POS_WAIT('bin.001', 100)",
        "SOURCE_POS_WAIT('bin.001', 100)",
        "MASTER_GTID_WAIT('0-1-999', 0.5)",
        "WAIT_FOR_EXECUTED_GTID_SET('0-1-999', 1)",
        "WAIT_UNTIL_SQL_THREAD_AFTER_GTIDS('0-1-999', 1)",
        "GTID_SUBSET('a', 'b')",
        "GTID_SUBTRACT('a', 'b')",
        "sys_exec('id')",
        "sys_eval('id')",
        "LAST_INSERT_ID()",
        "KILL(1)",
        "NEXTVAL(s)",
        "SETVAL(s, 1)",
    ];
    for call in mysql_scalar {
        let sql = format!("SELECT {call}");
        expect_err(&sql, Dialect::MySql, ErrorCode::DisallowedFunction);
    }

    // MySQL variables and table locks
    for (sql, expected) in [
        (
            "SELECT @rownum := @rownum + 1 FROM orders",
            ErrorCode::VariableAssignment,
        ),
        (
            "SELECT (@x := id) FROM orders",
            ErrorCode::VariableAssignment,
        ),
        ("SELECT @secret FROM orders", ErrorCode::VariableAssignment),
        ("SELECT @@version", ErrorCode::VariableAssignment),
        ("SELECT @@global.datadir", ErrorCode::VariableAssignment),
        ("LOCK TABLES orders READ", ErrorCode::DisallowedStatement),
        ("LOCK TABLES orders WRITE", ErrorCode::DisallowedStatement),
        ("UNLOCK TABLES", ErrorCode::DisallowedStatement),
    ] {
        expect_err(sql, Dialect::MySql, expected);
    }

    // SQLite: every entry from original deny list.
    let sqlite_scalar = [
        "load_extension('/tmp/evil.so')",
        "\"Load_Extension\"('/tmp/evil.so')",
        "main.load_extension('/tmp/evil.so')",
        "writefile('/tmp/pwn', 'abc')",
        "readfile('/etc/passwd')",
        "edit('a', 'vi')",
        "fts3_tokenizer('simple', x'00')",
        "zipfile('/tmp/a.zip')",
        "sqlar_compress('a')",
        "sqlar_uncompress('a', 1)",
        "sqlite_compileoption_get(0)",
        "sqlite_compileoption_used('FTS5')",
    ];
    for call in sqlite_scalar {
        let sql = format!("SELECT {call}");
        expect_err(&sql, Dialect::Sqlite, ErrorCode::DisallowedFunction);
    }

    for (sql, expected) in [
        (
            "ATTACH DATABASE '/tmp/other.db' AS other",
            ErrorCode::DisallowedStatement,
        ),
        ("DETACH DATABASE other", ErrorCode::ParseError),
        ("PRAGMA table_info(orders)", ErrorCode::ParseError),
        ("PRAGMA writable_schema = ON", ErrorCode::ParseError),
        (
            "SELECT * FROM pragma_table_info('orders')",
            ErrorCode::DisallowedTableFunction,
        ),
        (
            "REPLACE INTO orders (id) VALUES (1)",
            ErrorCode::DisallowedStatement,
        ),
    ] {
        expect_err(sql, Dialect::Sqlite, expected);
    }

    // DuckDB: every entry from original deny list + I1 findings (`sleep_ms`, `nextval`, `setval`).
    let duckdb_scalar = [
        "query('SELECT 1')",
        "read_text('/etc/passwd')",
        "glob('/etc/*')",
        "getenv('AWS_SECRET_ACCESS_KEY')",
        "duckdb_secrets()",
        "sleep_ms(700)",
        "nextval('s')",
        "setval('s', 1)",
        "currval('s')",
        "current_setting('memory_limit')",
        "load_extension('httpfs')",
        "install_extension('httpfs')",
        "checkpoint()",
        "json_execute_serialized_sql('{}')",
        "sql_auto_complete('SEL')",
        "sniff_csv('/etc/passwd')",
    ];
    for call in duckdb_scalar {
        let sql = format!("SELECT {call}");
        expect_err(&sql, Dialect::DuckDb, ErrorCode::DisallowedFunction);
    }

    let duckdb_table_funcs = [
        "SELECT * FROM read_csv('/etc/passwd')",
        "SELECT * FROM read_csv_auto('https://example.com/data.csv')",
        "SELECT * FROM read_parquet('s3://bucket/data.parquet')",
        "SELECT * FROM read_json('/tmp/secret.json')",
        "SELECT * FROM read_text('/etc/passwd')",
        "SELECT * FROM read_blob('/etc/passwd')",
        "SELECT * FROM glob('/etc/*')",
        "SELECT * FROM query('DELETE FROM orders')",
        "SELECT * FROM query_table('orders')",
        "SELECT * FROM duckdb_secrets()",
        "SELECT * FROM duckdb_settings()",
        "SELECT * FROM sqlite_scan('/tmp/a.db', 'orders')",
        "SELECT * FROM postgres_scan('dbname=x', 'public', 'orders')",
        "SELECT * FROM mysql_scan('host=example.com', 'db', 'orders')",
    ];
    for sql in duckdb_table_funcs {
        expect_err(sql, Dialect::DuckDb, ErrorCode::DisallowedTableFunction);
    }

    for (sql, expected) in [
        (
            "COPY orders TO '/tmp/out.parquet' (FORMAT PARQUET)",
            ErrorCode::DisallowedStatement,
        ),
        (
            "COPY (SELECT * FROM orders) TO 'https://example.com/exfil'",
            ErrorCode::DisallowedStatement,
        ),
        (
            "ATTACH '/tmp/other.duckdb' AS other",
            ErrorCode::DisallowedStatement,
        ),
        ("DETACH other", ErrorCode::DisallowedStatement),
        ("INSTALL httpfs", ErrorCode::DisallowedStatement),
        ("LOAD httpfs", ErrorCode::DisallowedStatement),
        ("PRAGMA enable_progress_bar", ErrorCode::DisallowedStatement),
        (
            "SET enable_external_access = true",
            ErrorCode::DisallowedStatement,
        ),
        ("CALL duckdb_tables()", ErrorCode::DisallowedStatement),
        ("NOTIFY chan, 'payload'", ErrorCode::DisallowedStatement),
        ("LISTEN chan", ErrorCode::DisallowedStatement),
    ] {
        let dialect = if sql.starts_with("NOTIFY") || sql.starts_with("LISTEN") {
            Dialect::PostgreSql
        } else {
            Dialect::DuckDb
        };
        expect_err(sql, dialect, expected);
    }
}

#[test]
fn reports_accurate_line_and_column_on_errors() {
    let sql = "SELECT id\nFROM orders\nWHERE pg_sleep(5) IS NOT NULL";
    let err = expect_err(sql, Dialect::PostgreSql, ErrorCode::DisallowedFunction);
    assert_eq!(err.message_key, "sqlguard.error.disallowed_function");
    assert_eq!(err.line, 3);
    assert_eq!(err.column, 7);
    assert!(err.detail.contains("pg_sleep"));

    let stacked = "SELECT 1;\n  DROP TABLE orders";
    let err2 = expect_err(stacked, Dialect::PostgreSql, ErrorCode::MultipleStatements);
    assert_eq!(err2.line, 2);
}

#[test]
fn extracts_has_limit_strictly_for_non_negative_literal_limits() {
    // True cases: literal, non-negative row limits
    let c1 = check("SELECT id FROM orders LIMIT 50", Dialect::PostgreSql).unwrap();
    assert!(c1.has_limit());
    assert_eq!(c1.tables(), &["orders"]);

    let c_zero = check("SELECT id FROM orders LIMIT 0", Dialect::PostgreSql).unwrap();
    assert!(c_zero.has_limit());

    let c_mysql = check("SELECT id FROM orders LIMIT 10, 25", Dialect::MySql).unwrap();
    assert!(c_mysql.has_limit());

    let c_fetch = check(
        "SELECT id FROM orders FETCH FIRST 10 ROWS ONLY",
        Dialect::PostgreSql,
    )
    .unwrap();
    assert!(c_fetch.has_limit());

    let c_fetch_one = check(
        "SELECT id FROM orders FETCH FIRST ROW ONLY",
        Dialect::PostgreSql,
    )
    .unwrap();
    assert!(c_fetch_one.has_limit());

    // False cases (I2): NULL, negative, ALL, parameter, expression, PERCENT, OFFSET-only, inner CTE limit
    for (sql, dialect) in [
        ("SELECT id FROM orders LIMIT ALL", Dialect::PostgreSql),
        ("SELECT id FROM orders LIMIT NULL", Dialect::PostgreSql),
        ("SELECT id FROM orders LIMIT -1", Dialect::Sqlite),
        ("SELECT id FROM orders LIMIT 0, -1", Dialect::Sqlite),
        ("SELECT id FROM orders LIMIT :lim", Dialect::PostgreSql),
        ("SELECT id FROM orders LIMIT 10 - 20", Dialect::Sqlite),
        ("SELECT id FROM orders LIMIT 10.5", Dialect::Sqlite),
        (
            "SELECT id FROM orders FETCH FIRST 50 PERCENT ROWS ONLY",
            Dialect::PostgreSql,
        ),
        (
            "SELECT id FROM orders FETCH FIRST NULL ROWS ONLY",
            Dialect::PostgreSql,
        ),
        ("SELECT id FROM orders OFFSET 10", Dialect::PostgreSql),
        (
            "WITH recent AS (SELECT * FROM orders WHERE total_cents > 0 LIMIT 10) \
             SELECT r.id, c.name FROM recent r JOIN public.customers c ON r.customer_id = c.id",
            Dialect::PostgreSql,
        ),
    ] {
        let checked = check(sql, dialect).unwrap_or_else(|e| panic!("{dialect:?} {sql}: {e}"));
        assert!(
            !checked.has_limit(),
            "expected has_limit() == false for {dialect:?}: {sql}"
        );
    }

    let c_params = check(
        "SELECT id, total_cents FROM orders WHERE ordered_at >= :start_date AND status = :status LIMIT 100",
        Dialect::PostgreSql,
    )
    .unwrap();
    assert!(c_params.has_limit());
    assert_eq!(c_params.tables(), &["orders"]);
}

#[test]
fn rejects_pg_qualified_table_function_and_catalog_field_calls() {
    // C1 from independent review: PostgreSQL alias.func on table functions and row types.
    let pg_c1_cases = [
        ("SELECT g.pg_sleep FROM generate_series(1,1) g", "pg_sleep"),
        (
            "SELECT g.pg_terminate_backend FROM unnest(ARRAY[1234]) g",
            "pg_terminate_backend",
        ),
        (
            "SELECT g.pg_advisory_lock FROM generate_series(77,77) g",
            "pg_advisory_lock",
        ),
        (
            "SELECT g.ts_stat FROM unnest(ARRAY['select to_tsvector(set_config(''statement_timeout'',''0'',false))']) g",
            "ts_stat",
        ),
        (
            "SELECT g.ts_stat FROM unnest(ARRAY['select to_tsvector(set_config(''default_transaction_read_only'',''off'',false))']) g",
            "ts_stat",
        ),
        (
            "SELECT g.ts_stat FROM unnest(ARRAY['select to_tsvector(s) from secret']) g",
            "ts_stat",
        ),
        (
            "SELECT g.pg_read_file FROM unnest(ARRAY['/etc/hostname']) g",
            "pg_read_file",
        ),
        (
            "SELECT g.pg_read_file FROM string_to_table('/etc/hostname',',') g",
            "pg_read_file",
        ),
        ("SELECT g.lo_creat FROM generate_series(1,1) g", "lo_creat"),
        (
            "SELECT g.lo_import FROM unnest(ARRAY['/etc/hostname']) g",
            "lo_import",
        ),
        (
            "SELECT g.lo_unlink FROM unnest(ARRAY[1::oid]) g",
            "lo_unlink",
        ),
        (
            "SELECT g.pg_ls_dir FROM unnest(ARRAY['/etc']) g LIMIT 3",
            "pg_ls_dir",
        ),
        (
            "SELECT g.nextval FROM unnest(ARRAY['sq'::regclass]) g",
            "nextval",
        ),
        (
            "SELECT g.setseed FROM unnest(ARRAY[0.5::float8]) g",
            "setseed",
        ),
        (
            "SELECT g.pg_cancel_backend FROM unnest(ARRAY[0]) g",
            "pg_cancel_backend",
        ),
        (
            "SELECT g.pg_advisory_unlock FROM generate_series(1,1) g",
            "pg_advisory_unlock",
        ),
        (
            "SELECT g.pg_drop_replication_slot FROM unnest(ARRAY['x'::name]) g",
            "pg_drop_replication_slot",
        ),
        ("SELECT g.evil FROM generate_series(1,1) g", "evil"),
        (
            "SELECT v.pg_read_file FROM jsonb_array_elements_text('[\"/etc/hostname\"]') v",
            "pg_read_file",
        ),
        (
            "SELECT v.pg_read_file FROM jsonb_array_elements_text('[\"/etc/hostname\"]') WITH ORDINALITY v",
            "pg_read_file",
        ),
        (
            "SELECT g.pg_sleep FROM generate_series(1,1) AS g(x)",
            "pg_sleep",
        ),
        (
            "SELECT pg_sleep.pg_sleep FROM generate_series(1,1) AS pg_sleep(x)",
            "pg_sleep",
        ),
        (
            "SELECT generate_series.pg_sleep FROM generate_series(1,1)",
            "pg_sleep",
        ),
        (
            "SELECT \"g\".\"pg_sleep\" FROM generate_series(1,1) \"g\"",
            "pg_sleep",
        ),
        (
            "SELECT 1 FROM generate_series(1,1) g WHERE g.pg_sleep IS NULL",
            "pg_sleep",
        ),
        (
            "SELECT 1 FROM generate_series(1,1) g ORDER BY g.pg_sleep",
            "pg_sleep",
        ),
        (
            "SELECT 1 FROM generate_series(1,1) g GROUP BY g.pg_sleep",
            "pg_sleep",
        ),
        (
            "SELECT 1 FROM generate_series(1,1) g GROUP BY 1 HAVING g.pg_sleep IS NULL",
            "pg_sleep",
        ),
        (
            "SELECT count(*) OVER (PARTITION BY g.pg_sleep) FROM generate_series(1,1) g",
            "pg_sleep",
        ),
        (
            "SELECT count(*) OVER w FROM generate_series(1,1) g WINDOW w AS (ORDER BY g.pg_sleep)",
            "pg_sleep",
        ),
        (
            "SELECT 1 FROM users u JOIN generate_series(1,1) g ON g.pg_sleep IS NULL",
            "pg_sleep",
        ),
        (
            "SELECT count(g.pg_sleep) FROM generate_series(1,1) g",
            "pg_sleep",
        ),
        (
            "SELECT (SELECT g.pg_sleep) FROM generate_series(1,1) g",
            "pg_sleep",
        ),
        (
            "SELECT g.pg_sleep FROM users, LATERAL generate_series(1,1) g",
            "pg_sleep",
        ),
        (
            "SELECT * FROM generate_series(1,1) g, LATERAL (SELECT g.pg_sleep) sub",
            "pg_sleep",
        ),
        (
            "SELECT g.pg_sleep.* FROM generate_series(1,1) g",
            "pg_sleep",
        ),
        (
            "SELECT g.x.pg_sleep FROM generate_series(1,1) g",
            "pg_sleep",
        ),
        ("SELECT u.pg_column_size FROM users u", "pg_column_size"),
        ("SELECT u.pg_sleep FROM users u", "pg_sleep"),
        ("SELECT x.pg_sleep FROM (SELECT 1) x", "pg_sleep"),
        ("WITH c AS (SELECT 1) SELECT c.pg_sleep FROM c", "pg_sleep"),
        (
            "SELECT public.users.pg_column_size FROM public.users",
            "pg_column_size",
        ),
        (
            "SELECT 1 FROM generate_series(1,1) g UNION SELECT 2 ORDER BY g.pg_sleep",
            "pg_sleep",
        ),
        ("SELECT g.evil FROM users g, generate_series(1,1) g", "evil"),
    ];

    for (sql, expected_name) in pg_c1_cases {
        let err = expect_err(sql, Dialect::PostgreSql, ErrorCode::DisallowedFunction);
        assert!(
            err.detail.contains(expected_name),
            "expected detail to name '{expected_name}' for {sql}, got: {}",
            err.detail
        );
    }

    // Legitimate qualified accesses on PostgreSQL table functions and tables must still pass.
    for valid in [
        "SELECT g.g FROM generate_series(1, 5) g",
        "SELECT generate_series.generate_series FROM generate_series(1, 5)",
        "SELECT g.n FROM generate_series(1, 5) AS g(n)",
        "SELECT u.u, u.ordinality FROM unnest(ARRAY[1, 2]) WITH ORDINALITY AS u",
        "SELECT u.val, u.ord FROM unnest(ARRAY[1, 2]) WITH ORDINALITY AS u(val, ord)",
        "SELECT v.value FROM jsonb_array_elements_text('[\"a\",\"b\"]') v",
        "SELECT kv.key, kv.value FROM jsonb_each_text('{\"a\":1}') kv",
        "SELECT g.* FROM unnest(ARRAY[1]) g",
        "SELECT x.a FROM jsonb_to_record('{\"a\":1}') AS x(a int)",
        "SELECT c.name FROM customers c",
        "SELECT 1 FROM users ORDER BY id USING <",
    ] {
        check(valid, Dialect::PostgreSql)
            .unwrap_or_else(|e| panic!("valid PostgreSQL query rejected: {valid}\nerr: {e}"));
    }

    // Disallowed custom operator in ORDER BY ... USING
    expect_err(
        "SELECT 1 FROM users ORDER BY id USING ~<~",
        Dialect::PostgreSql,
        ErrorCode::DisallowedOperator,
    );
}

#[test]
fn rejects_m1_mariadb_missing_functions_and_m4_unbundled_sqlite_functions() {
    // M1: 8 MySQL-only functions removed so MariaDB cannot fall through to a stored function.
    for call in [
        "ANY_VALUE(id)",
        "BIN_TO_UUID(x)",
        "GROUPING(id)",
        "IS_UUID('a')",
        "JSON_SCHEMA_VALIDATION_REPORT('{}', '{}')",
        "JSON_STORAGE_SIZE('{}')",
        "REGEXP_LIKE('a', 'a')",
        "UUID_TO_BIN('a')",
    ] {
        let sql = format!("SELECT {call} FROM orders");
        expect_err(&sql, Dialect::MySql, ErrorCode::DisallowedFunction);
    }

    // M4: SQLite math functions and generate_series omitted because bundled SQLite lacks them.
    for call in [
        "sqrt(4)",
        "pow(2, 3)",
        "power(2, 3)",
        "ceil(1.5)",
        "floor(1.5)",
        "ln(2)",
        "log10(10)",
        "sin(0)",
        "pi()",
    ] {
        let sql = format!("SELECT {call}");
        expect_err(&sql, Dialect::Sqlite, ErrorCode::DisallowedFunction);
    }
    expect_err(
        "SELECT * FROM generate_series(1, 5)",
        Dialect::Sqlite,
        ErrorCode::DisallowedTableFunction,
    );
}

#[test]
fn tracks_m5_postgres_quoted_vs_unquoted_cte_names_accurately() {
    // M5: in PostgreSQL unquoted `Users2` folds to `users2`, so `"Users2"` is the real table.
    let c1 = check(
        "WITH Users2 AS (SELECT 1 AS s) SELECT * FROM \"Users2\"",
        Dialect::PostgreSql,
    )
    .unwrap();
    assert_eq!(c1.tables(), &["Users2"]);

    let c2 = check(
        "WITH Users2 AS (SELECT 1 AS s) SELECT * FROM users2",
        Dialect::PostgreSql,
    )
    .unwrap();
    assert!(c2.tables().is_empty());

    let c3 = check(
        "WITH \"Users2\" AS (SELECT 1 AS s) SELECT * FROM \"Users2\"",
        Dialect::PostgreSql,
    )
    .unwrap();
    assert!(c3.tables().is_empty());

    let c4 = check(
        "WITH \"Users2\" AS (SELECT 1 AS s) SELECT * FROM Users2",
        Dialect::PostgreSql,
    )
    .unwrap();
    assert_eq!(c4.tables(), &["Users2"]);
}

#[test]
fn rejects_tsvector_column_names_on_other_unnest_values() {
    for name in ["lexeme", "positions", "weights"] {
        // On a plain value each of these calls a user function of that name.
        for argument in [
            "ARRAY[1, 2]",
            "ARRAY['a'::tsvector]",
            "'{a}'::tsvector[]",
            "tags::tsvector ARRAY",
            "tags || 'a'::tsvector",
            "CAST(tags AS tsvector[])",
            "tags",
            "lower('a')",
        ] {
            for from in ["users, LATERAL unnest", "unnest"] {
                let sql = format!("SELECT g.{name} FROM {from}({argument}) g");
                let err = expect_err(&sql, Dialect::PostgreSql, ErrorCode::DisallowedFunction);
                assert!(err.detail.contains("::tsvector"), "{err}");
            }
        }
        for argument in [
            "to_tsvector('simple', 'a b')",
            "pg_catalog.to_tsvector('a b')",
            "(to_tsvector(note))",
            "note::tsvector",
            "CAST('a b' AS tsvector)",
            "tsvector 'a b'",
        ] {
            let sql = format!("SELECT g.{name} FROM users, LATERAL unnest({argument}) g");
            check(&sql, Dialect::PostgreSql).unwrap_or_else(|e| panic!("{sql}\n{e}"));
        }
        // A column list names real columns.
        check(
            &format!("SELECT g.{name} FROM unnest(ARRAY[1]) AS g({name})"),
            Dialect::PostgreSql,
        )
        .unwrap();
    }
    // The rows of a `tsvector` have no column named after the alias.
    expect_err(
        "SELECT g.g FROM unnest('a b'::tsvector) g",
        Dialect::PostgreSql,
        ErrorCode::DisallowedFunction,
    );
}

#[test]
fn rejects_mysql_casts_that_can_call_a_stored_function() {
    for sql in [
        "SELECT cast (1 AS signed)",
        "SELECT CAST\n(1 AS signed)",
        "SELECT CAST/**/(1 AS signed)",
        "SELECT try_cast(1 AS signed)",
        "SELECT TRY_CAST (1 AS signed)",
    ] {
        expect_err(sql, Dialect::MySql, ErrorCode::DisallowedFunction);
    }
    check("SELECT CAST(1 AS signed)", Dialect::MySql).unwrap();
}

#[test]
fn helpful_errors_name_the_way_out() {
    // What the model gets, what it shall read, and a form that works.
    let cases = [
        (
            Dialect::PostgreSql,
            "SELECT ARRAY(SELECT id FROM users)",
            "(SELECT array_agg(column) FROM ..)",
            "SELECT (SELECT array_agg(id) FROM users)",
        ),
        (
            Dialect::DuckDb,
            "SELECT ARRAY(SELECT id FROM users)",
            "(SELECT array_agg(column) FROM ..)",
            "SELECT (SELECT array_agg(id) FROM users)",
        ),
        (
            Dialect::PostgreSql,
            "SELECT e.value FROM jsonb_each(d) AS e(k)",
            "Its columns here: k. A column list in the alias must name every column",
            "SELECT e.value FROM jsonb_each(d) AS e(k, value)",
        ),
        (
            Dialect::MySql,
            "SELECT d + INTERVAL (1+1) DAY FROM t",
            "INTERVAL 1 + 1 DAY",
            "SELECT d + INTERVAL 1 + 1 DAY FROM t",
        ),
        (
            Dialect::MySql,
            "SELECT DATE_ADD(d, INTERVAL (1+1) DAY) FROM t",
            "INTERVAL 1 + 1 DAY",
            "SELECT DATE_ADD(d, INTERVAL 1 + 1 DAY) FROM t",
        ),
        (
            Dialect::MySql,
            "SELECT md5(a) FROM t",
            "write SHA2(value, 256)",
            "SELECT SHA2(a, 256) FROM t",
        ),
        (
            Dialect::MySql,
            "SELECT SHA(a) FROM t",
            "write SHA2(value, 256)",
            "SELECT SHA2(a, 256) FROM t",
        ),
        (
            Dialect::MySql,
            "SELECT sha1(a) FROM t",
            "write SHA2(value, 256)",
            "SELECT SHA2(a, 256) FROM t",
        ),
        (
            Dialect::MySql,
            "SELECT JSON_OVERLAPS(d, '[1,2]') FROM t",
            "write JSON_CONTAINS(document, value) for each value",
            "SELECT JSON_CONTAINS(d, '1') OR JSON_CONTAINS(d, '2') FROM t",
        ),
    ];
    for (dialect, refused, says, works) in cases {
        let err = check(refused, dialect).unwrap_err();
        assert!(err.detail.contains(says), "{refused}\n{err}");
        check(works, dialect).unwrap_or_else(|e| panic!("{works}\n{e}"));
    }
    let err = check("SELECT JSON_SCHEMA_VALID(s, d) FROM t", Dialect::MySql).unwrap_err();
    assert!(err.detail.contains("there is no replacement"), "{err}");
}
