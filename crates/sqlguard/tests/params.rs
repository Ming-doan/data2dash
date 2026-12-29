mod support;

use data2dash_sqlguard::{
    CheckedQuery, Dialect, ErrorCode, MAX_PARAMETER_NAME_BYTES, MAX_PARAMETERS, check,
    check_with_params,
};

const ALL_DIALECTS: [Dialect; 4] = [
    Dialect::PostgreSql,
    Dialect::MySql,
    Dialect::Sqlite,
    Dialect::DuckDb,
];

fn accept(sql: &str, dialect: Dialect) -> CheckedQuery {
    let query = check_with_params(sql, dialect)
        .unwrap_or_else(|e| panic!("{dialect:?} refused:\n{sql}\n{e}"));
    // What is sent to a database is a text that the guard accepts as it is.
    let again = check(query.checked().sql(), dialect)
        .unwrap_or_else(|e| panic!("{dialect:?} refused its own text:\n{sql}\n{e}"));
    assert_eq!(&again, query.checked());
    query
}

fn rewritten(sql: &str, dialect: Dialect) -> (String, Vec<String>) {
    let query = accept(sql, dialect);
    (
        query.checked().sql().to_string(),
        query.placeholders().to_vec(),
    )
}

#[track_caller]
fn refuse(sql: &str, dialect: Dialect, code: ErrorCode) {
    match check_with_params(sql, dialect) {
        Ok(query) => panic!(
            "{dialect:?} accepted:\n{sql}\nas {:?}",
            query.checked().sql()
        ),
        Err(error) => assert_eq!(error.code, code, "{dialect:?}:\n{sql}\n{error}"),
    }
}

#[track_caller]
fn assert_rewrite(sql: &str, dialect: Dialect, text: &str, names: &[&str]) {
    assert_eq!(
        rewritten(sql, dialect),
        (
            text.to_string(),
            names.iter().map(ToString::to_string).collect()
        ),
        "{dialect:?}:\n{sql}"
    );
}

#[test]
fn finds_names_in_every_dialect() {
    let sql = "SELECT :a, f.x FROM f WHERE f.y = :b_2 AND f.z IN (:_c, :A) LIMIT :n";
    let names = ["a", "b_2", "_c", "A", "n"];
    let postgres = "SELECT $1, f.x FROM f WHERE f.y = $2 AND f.z IN ($3, $4) LIMIT $5";
    assert_rewrite(sql, Dialect::PostgreSql, postgres, &names);
    assert_rewrite(sql, Dialect::DuckDb, postgres, &names);
    assert_rewrite(
        sql,
        Dialect::Sqlite,
        "SELECT ?1, f.x FROM f WHERE f.y = ?2 AND f.z IN (?3, ?4) LIMIT ?5",
        &names,
    );
    assert_rewrite(
        sql,
        Dialect::MySql,
        "SELECT ?, f.x FROM f WHERE f.y = ? AND f.z IN (?, ?) LIMIT ?",
        &names,
    );
    for dialect in ALL_DIALECTS {
        assert!(!accept(sql, dialect).checked().has_limit());
    }
}

#[test]
fn the_same_name_twice() {
    let sql = "SELECT * FROM t WHERE a = :x OR b = :y OR c = :x";
    assert_rewrite(
        sql,
        Dialect::PostgreSql,
        "SELECT * FROM t WHERE a = $1 OR b = $2 OR c = $1",
        &["x", "y"],
    );
    assert_rewrite(
        sql,
        Dialect::DuckDb,
        "SELECT * FROM t WHERE a = $1 OR b = $2 OR c = $1",
        &["x", "y"],
    );
    assert_rewrite(
        sql,
        Dialect::Sqlite,
        "SELECT * FROM t WHERE a = ?1 OR b = ?2 OR c = ?1",
        &["x", "y"],
    );
    // MySQL binds by position.
    assert_rewrite(
        sql,
        Dialect::MySql,
        "SELECT * FROM t WHERE a = ? OR b = ? OR c = ?",
        &["x", "y", "x"],
    );
}

#[test]
fn placeholders_stay_apart_from_their_neighbours() {
    let sql = "SELECT a FROM t WHERE a=:x and:x<(-:x)";
    assert_rewrite(
        sql,
        Dialect::PostgreSql,
        "SELECT a FROM t WHERE a= $1 and $1 <(- $1)",
        &["x"],
    );
    assert_rewrite(
        sql,
        Dialect::MySql,
        "SELECT a FROM t WHERE a= ? and ? <(- ?)",
        &["x", "x", "x"],
    );
}

#[test]
fn leaves_casts_strings_comments_and_quoted_names_alone() {
    let everywhere = [
        "SELECT ':x', 'it''s :x', 'a'':x' FROM t",
        "SELECT \"a:x\" FROM t",
        "SELECT 1 -- :x ?",
        "SELECT /* :x ? $1 */ 1",
    ];
    for sql in everywhere {
        for dialect in ALL_DIALECTS {
            assert!(accept(sql, dialect).placeholders().is_empty(), "{sql}");
        }
    }

    let cases: &[(Dialect, &str)] = &[
        (Dialect::PostgreSql, "SELECT a::date, b :: text FROM t"),
        (
            Dialect::PostgreSql,
            "SELECT $$ :x ' ? $$, $tag$ :x $1 $tag$",
        ),
        (Dialect::PostgreSql, "SELECT E'\\' :x ' FROM t"),
        (Dialect::PostgreSql, "SELECT /* /* :x */ :y */ 1"),
        (Dialect::DuckDb, "SELECT a::date FROM t"),
        (Dialect::DuckDb, "SELECT $$ :x $$"),
        (Dialect::MySql, "SELECT `a:x`, \":x\", '\\\\ :x' FROM t"),
        (Dialect::MySql, "SELECT 1 # :x"),
        (Dialect::Sqlite, "SELECT `a:x`, [b:x], [?], [$y] FROM t"),
    ];
    for &(dialect, sql) in cases {
        assert!(accept(sql, dialect).placeholders().is_empty(), "{sql}");
    }

    // A cast of a parameter, and a parameter next to a string that looks like one.
    assert_rewrite(
        "SELECT :d::date, ':d' || :d FROM t",
        Dialect::PostgreSql,
        "SELECT $1::date, ':d' || $1 FROM t",
        &["d"],
    );
    assert_rewrite(
        "SELECT $q$ :a $q$, :a -- :b",
        Dialect::PostgreSql,
        "SELECT $q$ :a $q$, $1      ",
        &["a"],
    );
}

#[test]
fn keeps_json_operators_and_arrays() {
    let cases = [
        "SELECT d -> 'a', d ->> 'a', d #> '{a,b}', d #>> '{a}', d #- '{a}' FROM t",
        "SELECT d @> '{}', d <@ '{}', d ? 'a', d ?| ARRAY['a'], d ?& ARRAY['a'] FROM t",
        "SELECT d @? '$.a', d @@ '$.a == 1', (d -> 'a') ? 'b', d -> 'a' ? 'b' FROM t",
        "SELECT '{\"a\":1}'::jsonb, '{:a}'::text[], @x FROM t",
    ];
    for sql in cases {
        assert_eq!(rewritten(sql, Dialect::PostgreSql).0, sql);
    }
    assert_rewrite(
        "SELECT d->:k, d->>:k, d ? :k, d @> :j::jsonb FROM t WHERE id = ANY(:ids) AND @:n > 0",
        Dialect::PostgreSql,
        "SELECT d-> $1, d->> $1, d ? $1, d @> $2::jsonb FROM t WHERE id = ANY($3) AND @ $4 > 0",
        &["k", "j", "ids", "n"],
    );
    assert_rewrite(
        "SELECT JSON_EXTRACT(d, :path), d->>:path, :v MEMBER OF (d) FROM t",
        Dialect::MySql,
        "SELECT JSON_EXTRACT(d, ?), d->> ?, ? MEMBER OF (d) FROM t",
        &["path", "path", "v"],
    );
}

#[test]
fn slices_and_structs_keep_their_colon() {
    // A space after the colon keeps `sqlparser` from reading a placeholder, and
    // means the same to the database.
    let cases: &[(&str, &str, &[&str])] = &[
        ("SELECT x[1:n] FROM t", "SELECT x[1: n] FROM t", &[]),
        ("SELECT x[lo:hi] FROM t", "SELECT x[lo: hi] FROM t", &[]),
        (
            "SELECT x[:2], x[1:2] FROM t",
            "SELECT x[:2], x[1:2] FROM t",
            &[],
        ),
        ("SELECT x[1: n] FROM t", "SELECT x[1: n] FROM t", &[]),
        (
            "SELECT x[(:a):3], x[1: :b] FROM t",
            "SELECT x[($1):3], x[1: $2] FROM t",
            &["a", "b"],
        ),
        (
            "SELECT x[length(:a):n] FROM t",
            "SELECT x[length($1): n] FROM t",
            &["a"],
        ),
        (
            "SELECT ARRAY[(:a), :b, 1 + :c]",
            "SELECT ARRAY[($1), $2, 1 + $3]",
            &["a", "b", "c"],
        ),
    ];
    for &(sql, text, names) in cases {
        for dialect in [Dialect::PostgreSql, Dialect::DuckDb] {
            assert_rewrite(sql, dialect, text, names);
        }
    }
    assert_rewrite(
        "SELECT {'k':v, 'j': :w, \"q\":v}, [1, :x] FROM t",
        Dialect::DuckDb,
        "SELECT {'k': v, 'j': $1, \"q\": v}, [1, $2] FROM t",
        &["w", "x"],
    );
    // SQL/JSON separates a key and a value with a colon.
    assert_rewrite(
        "SELECT JSON_OBJECT('k':v), JSON_OBJECT('k': :v) FROM t",
        Dialect::PostgreSql,
        "SELECT JSON_OBJECT('k': v), JSON_OBJECT('k': $1) FROM t",
        &["v"],
    );
    // Brackets quote a name in SQLite.
    assert_rewrite(
        "SELECT [:a] FROM t WHERE [x[1] = :a",
        Dialect::Sqlite,
        "SELECT [:a] FROM t WHERE [x[1] = ?1",
        &["a"],
    );
}

#[test]
fn refuses_ambiguous_and_positional() {
    for dialect in [Dialect::PostgreSql, Dialect::DuckDb] {
        for sql in [
            "SELECT x[:a] FROM t",
            "SELECT x[:a:3] FROM t",
            "SELECT ARRAY[:a, :b]",
            "SELECT {:k: 1}",
            "SELECT x[CASE WHEN true THEN :a END] FROM t",
            "SELECT x[n :a] FROM t",
        ] {
            refuse(sql, dialect, ErrorCode::AmbiguousParameter);
        }
    }
    let error = check_with_params("SELECT x[:a]", Dialect::PostgreSql).unwrap_err();
    assert!(error.detail.contains("x[(:a):3]"), "{error}");
    assert_eq!(error.message_key, "sqlguard.error.ambiguous_parameter");

    let positional: &[(Dialect, &[&str])] = &[
        (
            Dialect::PostgreSql,
            &[
                "SELECT $1",
                "SELECT * FROM t WHERE a = $1 AND b = :b",
                "SELECT * FROM t WHERE a = ?",
                "SELECT * FROM t WHERE a IN (?, ?)",
                "SELECT ?",
                "SELECT a FROM t LIMIT ?",
                "SELECT 'x',\n  ?",
                "SELECT :1",
                "SELECT $name",
            ],
        ),
        (
            Dialect::MySql,
            &[
                "SELECT ?",
                "SELECT * FROM t WHERE a = ? AND b = :b",
                "SELECT a ?| b FROM t",
                "SELECT :1",
            ],
        ),
        (
            Dialect::Sqlite,
            &[
                "SELECT ?",
                "SELECT ?1, :a",
                "SELECT $1",
                "SELECT $a",
                "SELECT @a",
                "SELECT :1",
                "SELECT :1a",
            ],
        ),
        (
            Dialect::DuckDb,
            &[
                "SELECT ?",
                "SELECT ?1, :a",
                "SELECT $1",
                "SELECT $name",
                "SELECT a ?& b FROM t",
                // DuckDB reads `@` and then a placeholder.
                "SELECT a @? b FROM t",
                "SELECT :a, b @?1 FROM t",
                "SELECT :1",
            ],
        ),
    ];
    for &(dialect, cases) in positional {
        for sql in cases {
            refuse(sql, dialect, ErrorCode::PositionalParameter);
        }
    }
    // MySQL reads `@x` as one word, so the lexer sees no name after the colon,
    // but `sqlparser` reads a placeholder. The check of the new text refuses it.
    check("SELECT :@x", Dialect::MySql).unwrap();
    refuse("SELECT :@x", Dialect::MySql, ErrorCode::PositionalParameter);
    // `@name` is a variable there, and stays refused as one.
    refuse("SELECT @a", Dialect::MySql, ErrorCode::VariableAssignment);
    refuse("SELECT @a", Dialect::DuckDb, ErrorCode::VariableAssignment);
}

#[test]
fn no_placeholder_hides_in_an_operator() {
    let signs = support::signs();
    for dialect in [Dialect::MySql, Dialect::Sqlite, Dialect::DuckDb] {
        for sign in &signs {
            for sql in [
                format!("SELECT a {sign} b FROM t"),
                format!("SELECT a {sign}1 FROM t"),
                format!("SELECT :p, a {sign} b FROM t"),
            ] {
                if let Ok(query) = check_with_params(&sql, dialect) {
                    let text = query.checked().sql();
                    let markers = text.matches(['?', '$']).count();
                    assert_eq!(markers, query.placeholders().len(), "{dialect:?} {sql}");
                }
            }
        }
    }
    // The operators with `?` are PostgreSQL's alone.
    for sql in ["SELECT a @? b", "SELECT a ? b", "SELECT a ?| b"] {
        check(sql, Dialect::PostgreSql).unwrap();
        for dialect in [Dialect::MySql, Dialect::Sqlite, Dialect::DuckDb] {
            assert!(check(sql, dialect).is_err(), "{dialect:?} {sql}");
        }
    }
}

#[test]
fn the_colon_of_a_duckdb_lambda_separates() {
    assert_rewrite(
        "SELECT list_transform(l, lambda x:x + :n) FROM t",
        Dialect::DuckDb,
        "SELECT list_transform(l, lambda x: x + $1) FROM t",
        &["n"],
    );
    assert_rewrite(
        "SELECT list_reduce(l, LAMBDA x, y :x + y, :n) FROM t",
        Dialect::DuckDb,
        "SELECT list_reduce(l, LAMBDA x, y : x + y, $1) FROM t",
        &["n"],
    );
    // After `AS`, `lambda` is a name, and the colon starts a parameter.
    assert_rewrite(
        "SELECT a AS lambda LIMIT:n",
        Dialect::DuckDb,
        "SELECT a AS lambda LIMIT $1",
        &["n"],
    );
}

#[test]
fn a_parameter_stands_only_for_a_value() {
    for dialect in ALL_DIALECTS {
        for sql in [
            "SELECT * FROM :t",
            "SELECT * FROM s.:t",
            "SELECT * FROM t AS :a",
            "SELECT a AS :a FROM t",
            "SELECT :f(1)",
            "SELECT * FROM :f(1)",
            "SELECT a FROM t ORDER BY a :direction",
            "SELECT a FROM t :clause",
            "WITH :c AS (SELECT 1) SELECT 1",
        ] {
            assert!(
                check_with_params(sql, dialect).is_err(),
                "{dialect:?} accepted {sql}"
            );
        }
    }
    // A bound path reads no file: DuckDB accepts no parameter as a table.
    refuse(
        "SELECT * FROM read_csv(:path)",
        Dialect::DuckDb,
        ErrorCode::DisallowedTableFunction,
    );
}

#[test]
fn a_parameter_never_widens_what_is_allowed() {
    let cases: &[(Dialect, &str, ErrorCode)] = &[
        (
            Dialect::PostgreSql,
            "SELECT pg_sleep(:s)",
            ErrorCode::DisallowedFunction,
        ),
        (
            Dialect::PostgreSql,
            "SELECT :a.pg_sleep",
            ErrorCode::DisallowedFunction,
        ),
        (
            Dialect::PostgreSql,
            "SELECT (:a).pg_sleep",
            ErrorCode::DisallowedFunction,
        ),
        (
            Dialect::PostgreSql,
            "SELECT g.pg_sleep FROM generate_series(1, :n) g",
            ErrorCode::DisallowedFunction,
        ),
        (
            Dialect::PostgreSql,
            "SELECT :a; DROP TABLE t",
            ErrorCode::MultipleStatements,
        ),
        (
            Dialect::PostgreSql,
            "SELECT :a FROM t FOR UPDATE",
            ErrorCode::LockingClause,
        ),
        (
            Dialect::PostgreSql,
            "SELECT :a INTO copy FROM t",
            ErrorCode::SelectInto,
        ),
        // A name that starts like a string prefix takes the prefix with it, so
        // the quote after it is read on its own.
        (
            Dialect::PostgreSql,
            "SELECT :e'a\\' , pg_sleep(1) --'",
            ErrorCode::TokenizeError,
        ),
        (
            Dialect::DuckDb,
            "SELECT :e'a\\' , sleep_ms(1) --'",
            ErrorCode::ParseError,
        ),
        (
            Dialect::MySql,
            "SELECT :a INTO OUTFILE 'x'",
            ErrorCode::IntoOutfile,
        ),
        (
            Dialect::MySql,
            "SELECT SLEEP(:s)",
            ErrorCode::DisallowedFunction,
        ),
        (
            Dialect::MySql,
            "SELECT count (:a)",
            ErrorCode::DisallowedFunction,
        ),
        (
            Dialect::MySql,
            "SELECT :a /*! , SLEEP(1) */",
            ErrorCode::DisallowedComment,
        ),
        (
            Dialect::Sqlite,
            "SELECT load_extension(:a)",
            ErrorCode::DisallowedFunction,
        ),
        (
            Dialect::Sqlite,
            "SELECT :a$(') , sqlite_version() --')",
            ErrorCode::TokenizeError,
        ),
        (
            Dialect::PostgreSql,
            "SELECT :a$$ , pg_sleep(1) $$",
            ErrorCode::TokenizeError,
        ),
        (
            Dialect::PostgreSql,
            "SELECT $:a$",
            ErrorCode::PositionalParameter,
        ),
        (
            Dialect::PostgreSql,
            "SELECT :tên",
            ErrorCode::DisallowedCharacter,
        ),
    ];
    for &(dialect, sql, code) in cases {
        refuse(sql, dialect, code);
    }

    // No parameter: these stay the text of the user, and are refused or not as before.
    for dialect in ALL_DIALECTS {
        for sql in ["SELECT : a", "SELECT :/**/a", "SELECT :\na", "SELECT :'a'"] {
            assert_eq!(
                check_with_params(sql, dialect).map_err(|e| e.code),
                check(sql, dialect)
                    .map(|_| unreachable!("{sql}"))
                    .map_err(|e| e.code),
                "{dialect:?}: {sql}"
            );
        }
    }

    // Keywords as names are names: they open no `CASE` and count as no operator.
    let sql = "SELECT :case, :end, :union, :and, :select, :into, :outfile FROM t";
    for dialect in ALL_DIALECTS {
        assert_eq!(accept(sql, dialect).placeholders().len(), 7);
    }
}

#[test]
fn positions_lead_back_to_the_user_text() {
    let sql = "SELECT 'Nguyễn', :date_from, :b, x\nFROM \"bảng\" WHERE c=:date_from AND d = :e";
    for dialect in [Dialect::PostgreSql, Dialect::DuckDb] {
        let query = accept(sql, dialect);
        assert_eq!(
            query.checked().sql(),
            "SELECT 'Nguyễn', $1, $2, x\nFROM \"bảng\" WHERE c= $1 AND d = $3"
        );
        let column =
            |line: &str, part: &str| line[..line.find(part).unwrap()].chars().count() as u64 + 1;
        for (line, (new, old)) in query.checked().sql().lines().zip(sql.lines()).enumerate() {
            let line = line as u64 + 1;
            // Each placeholder, and the text after it, leads to its place.
            for (part, was) in [
                ("'Nguyễn'", "'Nguyễn'"),
                ("$1", ":date_from"),
                (", $2", ", :b"),
                ("$2", ":b"),
                (", x", ", x"),
                ("WHERE", "WHERE"),
                ("c=", "c="),
                ("AND", "AND"),
                ("$3", ":e"),
            ] {
                if new.contains(part) {
                    assert_eq!(
                        query.user_position(line, column(new, part)),
                        (line, column(old, was)),
                        "{part} in line {line}"
                    );
                }
            }
        }
        // The end of line 2 and positions on other lines.
        assert_eq!(query.user_position(3, 7), (3, 7));
        assert_eq!(query.user_position(1, 1), (1, 1));
    }

    // More than nine parameters, so the placeholders grow by one character.
    let names: Vec<String> = (1..=12).map(|n| format!(":p{n}")).collect();
    let sql = format!("SELECT {}, tail FROM t", names.join(", "));
    for dialect in ALL_DIALECTS {
        let query = accept(&sql, dialect);
        let new = query.checked().sql();
        assert_eq!(
            query.user_position(1, new.find("tail").unwrap() as u64 + 1),
            (1, sql.find("tail").unwrap() as u64 + 1),
            "{dialect:?}: {new}"
        );
    }

    // A separator adds one space.
    let query = accept("SELECT x[1:n], tail FROM t", Dialect::PostgreSql);
    assert_eq!(query.user_position(1, 13), (1, 12));
    assert_eq!(query.user_position(1, 17), (1, 16));
}

#[test]
fn line_ends_and_tabs_keep_placeholders_in_place() {
    let sql = "SELECT\t:a,\r\n\t:b,\r:a, 'x\r\ny',\r\n/* é\r\n */ :c -- :d\r\n";
    for dialect in ALL_DIALECTS {
        let placeholders = accept(sql, dialect).placeholders().len();
        assert_eq!(placeholders, if dialect == Dialect::MySql { 4 } else { 3 });
    }
}

#[test]
fn errors_give_the_position_of_the_user_text() {
    for (dialect, sql, part) in [
        (
            Dialect::PostgreSql,
            "SELECT 'Việt', :first_name, :last_name, pg_sleep(1)",
            "pg_sleep",
        ),
        (Dialect::MySql, "SELECT 'Việt', :a,:b, SLEEP(1)", "SLEEP"),
        (
            Dialect::Sqlite,
            "SELECT :a_long_name, :b,\n  :c, load_extension('x')",
            "load_extension",
        ),
        (
            Dialect::DuckDb,
            "SELECT {'k':v}, :a_long_name, getenv('x')",
            "getenv",
        ),
    ] {
        let error = check_with_params(sql, dialect).unwrap_err();
        let (line, text) = sql
            .lines()
            .enumerate()
            .find(|(_, text)| text.contains(part))
            .unwrap();
        let column = text[..text.find(part).unwrap()].chars().count() as u64 + 1;
        assert_eq!(
            (error.line, error.column),
            (line as u64 + 1, column),
            "{dialect:?}: {error}"
        );
    }
    // A placeholder that does not fit is no positional parameter of the user.
    for dialect in ALL_DIALECTS {
        refuse("SELECT f(a :b) FROM t", dialect, ErrorCode::ParseError);
    }
    // The message of the parser must not name a place in the new text.
    let error = check_with_params("SELECT :a_long_name FROM", Dialect::PostgreSql).unwrap_err();
    assert_eq!(error.code, ErrorCode::ParseError);
    assert!(!error.detail.contains("Column"), "{error}");
}

#[test]
fn limits_names_and_their_number() {
    let longest = "n".repeat(MAX_PARAMETER_NAME_BYTES);
    let names = |count: usize| {
        let list: Vec<String> = (0..count).map(|n| format!(":p{n}")).collect();
        format!("SELECT {}", list.join(", "))
    };
    for dialect in ALL_DIALECTS {
        accept(&format!("SELECT :{longest}"), dialect);
        refuse(
            &format!("SELECT :{longest}n"),
            dialect,
            ErrorCode::LimitExceeded,
        );
        assert_eq!(
            accept(&names(MAX_PARAMETERS), dialect).placeholders().len(),
            MAX_PARAMETERS
        );
        refuse(
            &names(MAX_PARAMETERS + 1),
            dialect,
            ErrorCode::TooManyParameters,
        );
        accept(&format!("SELECT {}", [":a"; 200].join(", ")), dialect);
    }
}

#[test]
fn placeholders_count_as_values_towards_the_limits() {
    let filters = [("a = :x", "a = 1"); 20];
    let join = |values: Vec<&str>| format!("SELECT * FROM t WHERE {}", values.join(" AND "));
    let named = join(filters.iter().map(|f| f.0).collect());
    let literal = join(filters.iter().map(|f| f.1).collect());
    for dialect in ALL_DIALECTS {
        check(&literal, dialect).unwrap();
        accept(&named, dialect);
    }
}

#[test]
fn queries_without_parameters_are_unchanged() {
    let corpora = [
        (Dialect::PostgreSql, include_str!("data/postgres.sql")),
        (Dialect::MySql, include_str!("data/mysql.sql")),
        (Dialect::Sqlite, include_str!("data/sqlite.sql")),
        (Dialect::DuckDb, include_str!("data/duckdb.sql")),
    ];
    for (dialect, corpus) in corpora {
        for sql in corpus
            .split("-- ===")
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            let query = accept(sql, dialect);
            assert_eq!(query.checked(), &check(sql, dialect).unwrap(), "{sql}");
            assert!(query.placeholders().is_empty(), "{sql}");
        }
    }
}
