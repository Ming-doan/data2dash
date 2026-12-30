//! Ways a database reads a text as a call that the guard could miss: qualified
//! names, quoted and spaced function names, and token forms of one dialect.

use data2dash_sqlguard::{Dialect, ErrorCode, check};

fn assert_refused(dialect: Dialect, expected: ErrorCode, queries: &[&str]) {
    for sql in queries {
        match check(sql, dialect) {
            Ok(checked) => panic!("{dialect:?} accepted {sql}: {checked:?}"),
            Err(err) => assert_eq!(err.code, expected, "{dialect:?} {sql}: {err}"),
        }
    }
}

fn assert_accepted(dialect: Dialect, queries: &[&str]) {
    for sql in queries {
        check(sql, dialect).unwrap_or_else(|e| panic!("{dialect:?} refused {sql}: {e}"));
    }
}

#[test]
fn postgres_qualified_names_refuse_every_unlisted_built_in() {
    assert_refused(
        Dialect::PostgreSql,
        ErrorCode::DisallowedFunction,
        &[
            "SELECT x.to_regclass FROM (SELECT 1) x",
            "SELECT t.pg_relation_size FROM t",
            "SELECT t.pg_get_viewdef FROM t",
            "SELECT t.current_setting FROM t",
            // A column list does not excuse a built-in: the guard may resolve wrongly.
            "SELECT g.pg_sleep FROM generate_series(1,1) AS g(pg_sleep)",
            "SELECT t.to_regdatabase FROM t",
            "SELECT t.pg_get_publication_sequences FROM t",
            "SELECT t.tid_block FROM t",
        ],
    );
    assert_accepted(
        Dialect::PostgreSql,
        &[
            "SELECT u.name, u.date, u.time, u.path, u.width, u.count, u.oid, u.uuid FROM users u",
            "SELECT t.uuid FROM t",
            "SELECT public.users.name FROM public.users",
        ],
    );
    // The column-name exception covers qualified names only.
    assert_refused(
        Dialect::PostgreSql,
        ErrorCode::DisallowedFunction,
        &[
            "SELECT name('a')",
            "SELECT uuid(1)",
            "SELECT isnan(1.0)",
            "SELECT isinf(1.0)",
        ],
    );
}

#[test]
fn postgres_table_function_names_only_reach_their_columns() {
    assert_refused(
        Dialect::PostgreSql,
        ErrorCode::DisallowedFunction,
        &[
            // ORDER BY of a parenthesized query resolves inside the parentheses.
            "(SELECT 1 FROM generate_series(1,1) AS g) ORDER BY g.my_function",
            // A join alias hides `g`, so PostgreSQL reads the outer table function.
            "SELECT (SELECT g.my_function FROM (t AS g CROSS JOIN u) AS j) \
             FROM generate_series(1,1) g",
            "SELECT g.date FROM generate_series(1,1) g",
            "SELECT g.count FROM unnest(ARRAY[1]) g",
        ],
    );
    assert_accepted(
        Dialect::PostgreSql,
        &[
            "SELECT g.g FROM generate_series(1,2) g ORDER BY g.g",
            "SELECT (SELECT max(t.id) FROM t) FROM generate_series(1,2) g",
            "SELECT x.a FROM jsonb_populate_record(NULL::my_type, '{}') x",
        ],
    );
    let long = "a".repeat(64);
    assert_refused(
        Dialect::PostgreSql,
        ErrorCode::UnsupportedSyntax,
        &[
            &format!("SELECT {long}.id FROM t AS {long}"),
            &format!("SELECT 1 FROM generate_series(1,1) AS {long}"),
        ],
    );
}

#[test]
fn postgres_value_keywords_are_not_tables() {
    assert_refused(
        Dialect::PostgreSql,
        ErrorCode::DisallowedTableFactor,
        &[
            "SELECT * FROM user",
            "SELECT * FROM current_user",
            "SELECT * FROM current_timestamp",
            "SELECT * FROM session_user s",
        ],
    );
    assert_accepted(Dialect::PostgreSql, &["SELECT * FROM \"user\""]);
}

#[test]
fn quoted_function_names_are_refused_where_they_reach_user_functions() {
    for dialect in [Dialect::PostgreSql, Dialect::MySql] {
        let quoted = if dialect == Dialect::MySql {
            ["SELECT `count`(1)", "SELECT `lower`('a')"]
        } else {
            ["SELECT \"count\"(1)", "SELECT \"coalesce\"(1)"]
        };
        assert_refused(dialect, ErrorCode::DisallowedFunction, &quoted);
    }
    assert_refused(
        Dialect::PostgreSql,
        ErrorCode::DisallowedTableFunction,
        &["SELECT * FROM \"generate_series\"(1,2)"],
    );
    assert_accepted(Dialect::Sqlite, &["SELECT \"abs\"(1)"]);
    assert_accepted(Dialect::DuckDb, &["SELECT \"abs\"(1)"]);
}

#[test]
fn mysql_function_names_must_touch_the_parenthesis() {
    assert_refused(
        Dialect::MySql,
        ErrorCode::DisallowedFunction,
        &[
            "SELECT count (1)",
            "SELECT COUNT\n(*) FROM t",
            "SELECT count/**/(1)",
            "SELECT SUBSTRING ('a', 1)",
            "SELECT substr ('a', 1)",
            "SELECT TRIM ('a')",
            "SELECT MID ('a', 1, 1)",
            "SELECT POSITION ('a' IN 'a')",
            "SELECT now ()",
        ],
    );
    assert_accepted(
        Dialect::MySql,
        &[
            "SELECT count(*) FROM t WHERE a IN (1) AND EXISTS (SELECT 1)",
            "SELECT * FROM t LEFT JOIN (SELECT 1 AS a) x ON x.a = t.a",
            "SELECT sum(a) OVER (PARTITION BY b) FROM t",
        ],
    );
}

#[test]
fn mysql_names_that_a_supported_version_lacks_are_refused() {
    // MySQL 9.7 has no `md5`, `sha` or `sha1`, and MariaDB 10.6 no
    // `json_overlaps` or `json_schema_valid`: a stored function would answer.
    assert_refused(
        Dialect::MySql,
        ErrorCode::DisallowedFunction,
        &[
            "SELECT md5('a')",
            "SELECT SHA('a')",
            "SELECT sha1('a')",
            "SELECT json_overlaps('[1]', '[1]')",
            "SELECT json_schema_valid('{}', '{}')",
        ],
    );
    assert_accepted(Dialect::MySql, &["SELECT sha2('a', 256)"]);
    assert_accepted(Dialect::PostgreSql, &["SELECT md5('a')"]);
}

#[test]
fn sqlite_variable_tokens_cannot_hide_text() {
    // SQLite reads each `$a...(...)` as one variable, so what follows the
    // parenthesis is code even where it looks quoted or commented.
    assert_refused(
        Dialect::Sqlite,
        ErrorCode::TokenizeError,
        &[
            "SELECT $a::b(') , sqlite_version() --')",
            "SELECT $a::b(/*) , sqlite_version() -- */ 1)",
            "SELECT :a::b(') , sqlite_version() --')",
            "SELECT $a(')",
            "SELECT :a(/*) , 1 -- */)",
            "SELECT @a(1)",
            "SELECT 1 WHERE 1 <@a(1)",
            "SELECT :a$(1)",
            "SELECT 1::int",
        ],
    );
}

#[test]
fn comment_openers_end_an_operator() {
    // `#-` and `//` must not swallow the start of a comment.
    for dialect in [Dialect::DuckDb, Dialect::PostgreSql] {
        assert!(check("SELECT 1 #--'\n, 2 --'", dialect).is_err());
        let checked = check("SELECT 8 //* 'x' */ 2", dialect).unwrap();
        assert_eq!(checked.sql(), "SELECT 8 /          2");
    }
    for dialect in [Dialect::MySql, Dialect::Sqlite] {
        let checked = check("SELECT 8 //* 'x' */ 2", dialect).unwrap();
        assert_eq!(checked.sql(), "SELECT 8 /          2");
    }
}

#[test]
fn tables_and_limit_are_not_overstated_or_missed() {
    // MySQL 8.4 matches CTE names case-sensitively, so `users` is the table.
    let sql = "WITH Users AS (SELECT 1) SELECT * FROM users";
    assert_eq!(check(sql, Dialect::MySql).unwrap().tables(), ["users"]);
    assert!(check(sql, Dialect::Sqlite).unwrap().tables().is_empty());

    let quoted = check("SELECT * FROM \"a.b\", a.b", Dialect::PostgreSql).unwrap();
    assert_eq!(quoted.tables(), ["\"a.b\"", "a.b"]);

    let ties = "SELECT a FROM t ORDER BY a FETCH FIRST 1 ROWS WITH TIES";
    assert!(!check(ties, Dialect::PostgreSql).unwrap().has_limit());
}

#[test]
fn clauses_that_no_check_reads_are_refused() {
    assert_refused(
        Dialect::DuckDb,
        ErrorCode::DisallowedQueryClause,
        &["SELECT listagg(a, ',' ON OVERFLOW ERROR) FROM t"],
    );
}

#[test]
fn review_settings_cases_depend_on_the_runner() {
    // I1: two strings on utf8mb4; a `gbk` connection would read a call.
    assert_accepted(Dialect::MySql, &["SELECT '€\\\\' , ' , SLEEP(0.4) -- '"]);
    // M2: a sequence only in `sql_mode=ORACLE`.
    assert_accepted(Dialect::MySql, &["SELECT sq.nextval"]);
    // M3: DuckDB loads an extension for the type unless #27 turns that off.
    assert_accepted(Dialect::DuckDb, &["SELECT '1'::INET"]);
}
