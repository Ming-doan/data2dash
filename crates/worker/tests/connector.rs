//! The file connectors of the runner with the real worker: from the upload to a query, and what
//! stays when a file is read again or replaced.
//!
//! Needs `data2dash-exec` and the worker to be built, as `cargo test --workspace` does.

mod support;

use std::{sync::Arc, time::Duration};

use data2dash_protocol::{
    files::{
        ColumnChoice, ColumnType, FileErrorCode, FileState, FileStatus, ReadOptions, TableChoice,
    },
    sources::ConnectorErrorCode,
};
use data2dash_runner::{
    connectors::{
        CollectSink, Connector, ConnectorContext, DEFAULT_QUERY_TIMEOUT, PageCursor,
        PreviewRequest, QueryParam, QueryRequest, ResultLimits, SecretMap, TableRef,
        conformance::{
            ConformanceFixture, assert_query_error_never_leaks_row_value, json_rows,
            run_conformance_suite,
        },
        file,
    },
    files::{Files, Kind},
    layout::DataLayout,
    projects::{ProjectDir, ProjectRegistry},
};
use rust_xlsxwriter::Workbook;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::Folder;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct Runner {
    _folder: Folder,
    projects: Arc<ProjectRegistry>,
    files: Arc<Files>,
}

impl Runner {
    fn new() -> Self {
        let folder = Folder::new();
        let layout = DataLayout::init(&folder.path().join("runner"), None).unwrap();
        let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
        let files = Files::for_tests(&layout, &projects);
        Self {
            _folder: folder,
            projects,
            files,
        }
    }

    fn connector(&self, kind: &str) -> Arc<dyn Connector> {
        file::connectors(&self.files)
            .find(|connector| connector.descriptor().kind == kind)
            .unwrap()
    }

    fn upload(&self, project_id: Uuid, name: &str, bytes: &[u8]) -> Uuid {
        let file = self
            .files
            .create(project_id, name, bytes.len() as u64)
            .unwrap()
            .file_id;
        let sha256: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.files
            .put_piece(project_id, file, 0, &sha256, bytes)
            .unwrap();
        file
    }

    async fn read(
        &self,
        kind: Kind,
        project_id: Uuid,
        file_id: Uuid,
        options: ReadOptions,
        replaces: Option<Uuid>,
    ) -> FileState {
        self.files
            .start(kind, project_id, file_id, options, replaces)
            .unwrap();
        tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                let state = self.files.get(project_id, file_id).unwrap().0;
                if !matches!(state.status, FileStatus::Previewing | FileStatus::Importing) {
                    return state;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap()
    }

    /// Uploads and imports a file, and returns its ID.
    async fn imported(&self, project_id: Uuid, name: &str, bytes: &[u8]) -> Uuid {
        let file = self.upload(project_id, name, bytes);
        let state = self
            .read(Kind::Import, project_id, file, ReadOptions::default(), None)
            .await;
        assert_eq!(state.status, FileStatus::Ready, "{:?}", state.error);
        file
    }

    fn dir(&self, project_id: Uuid) -> ProjectDir {
        self.projects.get(project_id).unwrap().unwrap()
    }
}

const ORDERS: &[u8] = b"id,customer,amount\n1,An,10\n2,Binh,20\n3,Chi,30\n4,Dung,40\n5,Em,50\n";

fn table(name: &str) -> TableRef {
    TableRef {
        database_name: String::new(),
        schema_name: String::new(),
        name: name.to_owned(),
    }
}

fn workbook() -> Vec<u8> {
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("orders").unwrap();
    for (row, line) in (0..).zip(std::str::from_utf8(ORDERS).unwrap().lines()) {
        for (column, value) in (0..).zip(line.split(',')) {
            match value.parse::<u32>() {
                Ok(number) => sheet.write(row, column, number).unwrap(),
                Err(_) => sheet.write(row, column, value).unwrap(),
            };
        }
    }
    workbook.save_to_buffer().unwrap()
}

fn parquet() -> Vec<u8> {
    let folder = Folder::new();
    let path = folder.path().join("orders.parquet");
    duckdb::Connection::open_in_memory()
        .unwrap()
        .execute_batch(&format!(
            "COPY (SELECT * FROM (VALUES (1::BIGINT, 'An', 10), (2, 'Binh', 20), (3, 'Chi', 30),
                   (4, 'Dung', 40), (5, 'Em', 50)) AS t(id, customer, amount))
             TO '{}' (FORMAT parquet)",
            path.display()
        ))
        .unwrap();
    std::fs::read(path).unwrap()
}

#[tokio::test]
async fn file_connectors_pass_the_shared_suite() {
    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    for (kind, name, bytes) in [
        ("csv", "orders.csv", ORDERS.to_vec()),
        ("excel", "orders.xlsx", workbook()),
        ("parquet", "orders.parquet", parquet()),
    ] {
        let file = runner.imported(project_id, name, &bytes).await;
        let fixture = ConformanceFixture {
            project_id,
            project_dir: Some(runner.dir(project_id)),
            valid_config: json!({ "file_id": file }),
            valid_secrets: SecretMap::empty(),
            bad_credentials: None,
            expected_schema: String::new(),
            expected_table: table("orders"),
            expected_columns: ["id", "customer", "amount"].map(str::to_owned).to_vec(),
            large_table: None,
            readonly_select_sql: "SELECT * FROM orders ORDER BY id".to_owned(),
            parameterized_sql: "SELECT customer FROM orders WHERE amount > ?".to_owned(),
            parameterized_params: vec![QueryParam::Int64(25)],
            expected_parameterized_min_rows: 3,
            write_attempt_sql: "DELETE FROM orders".to_owned(),
            slow_query_sql: "SELECT sum(a.range * b.range) FROM range(1000000) a, \
                             range(1000000) b"
                .to_owned(),
        };
        run_conformance_suite(runner.connector(kind).as_ref(), &fixture).await;
    }

    let bad_csv = b"note\nSECRET-VALUE-123\n";
    let secret_file = runner.imported(project_id, "secret.csv", bad_csv).await;
    let secret_cfg = json!({ "file_id": secret_file });
    let secret_secrets = SecretMap::empty();
    let project = runner.dir(project_id);
    assert_query_error_never_leaks_row_value(
        runner.connector("csv").as_ref(),
        &context(&secret_cfg, &secret_secrets, &project),
        "SELECT CAST(note AS BIGINT) FROM secret",
        ConnectorErrorCode::ValueError,
        "SECRET-VALUE-123",
    )
    .await;
}

fn context<'a>(
    config: &'a Value,
    secrets: &'a SecretMap,
    project: &'a ProjectDir,
) -> ConnectorContext<'a> {
    ConnectorContext {
        project_id: project.project_id,
        source_id: None,
        config,
        secrets,
        project_dir: Some(project),
        cancel: CancellationToken::new(),
    }
}

async fn first_column(runner: &Runner, project_id: Uuid, file: Uuid) -> Vec<Value> {
    let project = runner.dir(project_id);
    let (config, secrets) = (json!({ "file_id": file }), SecretMap::empty());
    let request = PreviewRequest {
        table: table("orders"),
        page_size: 100,
        cursor: None,
        sort: Vec::new(),
    };
    let page = runner
        .connector("csv")
        .preview_page(&context(&config, &secrets, &project), &request)
        .await
        .unwrap();
    json_rows(&page.rows)
        .into_iter()
        .map(|row| row[0].clone())
        .collect()
}

/// The choice of the first column of the orders.
fn id_as(column_type: ColumnType) -> ReadOptions {
    ReadOptions {
        delimiter: None,
        encoding: None,
        tables: vec![TableChoice {
            name: "orders".to_owned(),
            sheet: None,
            range: data2dash_protocol::files::CellRange {
                first_row: 1,
                last_row: 6,
                first_column: 1,
                last_column: 3,
            },
            header_row: Some(1),
            columns: vec![ColumnChoice {
                column: 1,
                column_type,
            }],
        }],
    }
}

#[tokio::test]
async fn an_import_that_fails_leaves_the_old_data() {
    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    let file = runner.imported(project_id, "orders.csv", ORDERS).await;

    let boolean = id_as(ColumnType::Boolean);
    let state = runner
        .read(Kind::Import, project_id, file, boolean, None)
        .await;
    assert_eq!(state.status, FileStatus::Failed);
    let error = state.error.unwrap();
    assert_eq!(error.code, FileErrorCode::ValuesDoNotFit);
    // Only the id 1 reads as a truth value.
    assert_eq!(error.count, Some(4));
    assert_eq!(first_column(&runner, project_id, file).await.len(), 5);
}

#[tokio::test]
async fn a_replacement_keeps_names_and_chosen_types_and_waits_until_it_is_ready() {
    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    let old = runner.upload(project_id, "orders.csv", ORDERS);
    let text = id_as(ColumnType::Text);
    let state = runner.read(Kind::Import, project_id, old, text, None).await;
    assert_eq!(state.status, FileStatus::Ready);
    let connector = runner.connector("csv");
    let project = runner.dir(project_id);

    // The columns moved, and there is one more.
    let new = runner.upload(
        project_id,
        "orders 2027.csv",
        b"day,id,amount,customer\n2027-01-02,7,70,Giang\n2027-01-03,8,80,Hoa\n",
    );
    let config = json!({ "file_id": new });
    assert!(
        connector
            .check_project(&config, Some(&project), None)
            .is_err()
    );

    let state = runner
        .read(
            Kind::Import,
            project_id,
            new,
            ReadOptions::default(),
            Some(old),
        )
        .await;
    assert_eq!(state.status, FileStatus::Ready, "{:?}", state.error);
    connector
        .check_project(&config, Some(&project), None)
        .unwrap();
    let request = PreviewRequest {
        table: table("orders"),
        page_size: 10,
        cursor: None,
        sort: Vec::new(),
    };
    let secrets = SecretMap::empty();
    let page = connector
        .preview_page(&context(&config, &secrets, &project), &request)
        .await
        .unwrap();
    let id = page.columns.iter().find(|column| column.name == "id");
    assert_eq!(id.unwrap().data_type, "VARCHAR");
}

#[tokio::test]
async fn only_a_ready_file_of_the_project_and_of_the_right_kind_makes_a_source() {
    let runner = Runner::new();
    let (project_id, other_id) = (Uuid::now_v7(), Uuid::now_v7());
    let file = runner.imported(project_id, "orders.csv", ORDERS).await;
    runner.imported(other_id, "orders.csv", ORDERS).await;
    let project = runner.dir(project_id);
    let config = json!({ "file_id": file });
    let csv = runner.connector("csv");

    csv.check_project(&config, Some(&project), None).unwrap();
    let elsewhere = runner.dir(other_id);
    assert!(csv.check_project(&config, Some(&elsewhere), None).is_err());
    assert!(csv.check_project(&config, None, None).is_err());
    let excel = runner.connector("excel");
    assert!(excel.check_project(&config, Some(&project), None).is_err());
    let path = json!({ "file_id": "../../etc/passwd" });
    assert!(csv.validate_config(&path).is_err());

    // A saved source keeps its file, also when nothing reads its tables again.
    let source_id = Uuid::now_v7();
    csv.check_project(&config, Some(&project), Some(source_id))
        .unwrap();
    runner.files.clean_up(u64::MAX);
    csv.check_project(&config, Some(&project), None).unwrap();
}

#[tokio::test]
async fn duckdb_types_follow_exact_json_table() {
    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    let file = runner.imported(project_id, "orders.csv", ORDERS).await;
    let project = runner.dir(project_id);
    let config = json!({ "file_id": file });
    let secrets = SecretMap::empty();
    let csv = runner.connector("csv");
    let ctx = context(&config, &secrets, &project);

    let mut sink = CollectSink::new(ResultLimits::default());
    csv.query(
        &ctx,
        &QueryRequest::raw(
            "SELECT
                TIMESTAMPTZ '2026-01-31 13:05:00+07' AS tz,
                'infinity'::DATE AS inf_d,
                '-infinity'::DATE AS ninf_d,
                '290000-01-01'::DATE AS far_d,
                '24:00:00'::TIME AS t24,
                '\\xDE\\xAD'::BLOB AS raw_b,
                [1, 2, NULL] AS arr_int,
                ['a, b', 'c'] AS arr_txt,
                {'a': 1, 'b': 'x\"y'} AS st,
                TIMESTAMP '2026-01-31 13:05:00.5' AS ts_half,
                '12:00:00+05:30'::TIMETZ AS ttz,
                '10101'::BIT AS bits,
                CAST('NaN' AS DOUBLE) AS nan_v,
                0.1::FLOAT AS flt4
            FROM orders LIMIT 1"
                .to_owned(),
            Vec::new(),
            DEFAULT_QUERY_TIMEOUT,
        ),
        &mut sink,
    )
    .await
    .unwrap();

    assert_eq!(sink.rows.len(), 1);
    let col_names: Vec<&str> = sink.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        col_names,
        vec![
            "tz", "inf_d", "ninf_d", "far_d", "t24", "raw_b", "arr_int", "arr_txt", "st",
            "ts_half", "ttz", "bits", "nan_v", "flt4",
        ],
        "every column must keep its real name when another column is cast"
    );
    let json_cells = sink.row_json_values(0);
    assert_eq!(json_cells[0], json!("2026-01-31T06:05:00Z"), "TIMESTAMPTZ");
    assert_eq!(json_cells[1], json!("infinity"), "infinity DATE");
    assert_eq!(json_cells[2], json!("-infinity"), "-infinity DATE");
    assert_eq!(json_cells[3], json!("290000-01-01"), "year 290000 DATE");
    assert_eq!(json_cells[4], json!("24:00:00"), "24:00:00 TIME");
    assert_eq!(json_cells[5], json!("3q0="), "BLOB base64");
    assert_eq!(json_cells[6], json!(["1", "2", null]), "list int with null");
    assert_eq!(json_cells[7], json!(["a, b", "c"]), "list text with comma");
    let parsed_struct: Value = serde_json::from_str(json_cells[8].as_str().unwrap()).unwrap();
    assert_eq!(parsed_struct, json!({ "a": 1, "b": "x\"y" }), "STRUCT json");
    assert_eq!(
        json_cells[9],
        json!("2026-01-31T13:05:00.5"),
        "TIMESTAMP no trailing zeros"
    );
    assert_eq!(
        json_cells[10],
        json!("12:00:00+05:30"),
        "TIMETZ preserves zone"
    );
    assert_eq!(json_cells[11], json!("10101"), "BIT as text");
    assert_eq!(json_cells[12], json!("NaN"), "NaN float");
    assert_eq!(json_cells[13], json!(0.1), "FLOAT4 0.1");
}

#[tokio::test]
async fn duckdb_query_preserves_duplicate_quoted_and_empty_column_names() {
    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    let shifts = b"name,start,stop\nAn,2026-01-31 08:00:00,2026-01-31 16:30:00\n";
    let file = runner.imported(project_id, "shifts.csv", shifts).await;
    let project = runner.dir(project_id);
    let config = json!({ "file_id": file });
    let secrets = SecretMap::empty();
    let csv = runner.connector("csv");
    let ctx = context(&config, &secrets, &project);

    let cases: &[(&str, Vec<QueryParam>, Vec<&str>)] = &[
        (
            "SELECT name, stop - start AS duration FROM shifts",
            Vec::new(),
            vec!["name", "duration"],
        ),
        (
            "SELECT name AS dup, name AS dup, stop - start AS duration FROM shifts",
            Vec::new(),
            vec!["dup", "dup", "duration"],
        ),
        (
            "SELECT name AS dup, name AS dup, stop - start AS duration FROM shifts WHERE name = ?",
            vec![QueryParam::Text("An".to_owned())],
            vec!["dup", "dup", "duration"],
        ),
        (
            "SELECT name AS \"a\"\"b\", stop - start AS \"c\"\"d\" FROM shifts",
            Vec::new(),
            vec!["a\"b", "c\"d"],
        ),
        (
            "SELECT name AS \"a'b\", stop - start AS \" \" FROM shifts",
            Vec::new(),
            vec!["a'b", " "],
        ),
        (
            "WITH s AS (SELECT name, stop - start AS duration FROM shifts) SELECT name, name, duration FROM s",
            Vec::new(),
            vec!["name", "name", "duration"],
        ),
    ];

    for (sql, params, expected_names) in cases {
        let mut sink = CollectSink::new(ResultLimits::default());
        csv.query(
            &ctx,
            &QueryRequest::raw((*sql).to_owned(), params.clone(), DEFAULT_QUERY_TIMEOUT),
            &mut sink,
        )
        .await
        .unwrap_or_else(|err| panic!("query failed for `{sql}`: {err:?}"));
        let got: Vec<&str> = sink.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(got, *expected_names, "column names mismatch for `{sql}`");
        assert_eq!(sink.rows.len(), 1, "row count mismatch for `{sql}`");
    }
}

#[tokio::test]
async fn parquet_preview_and_query_use_one_exact_type_path() {
    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    let folder = Folder::new();
    let pq_path = folder.path().join("types.parquet");
    duckdb::Connection::open_in_memory()
        .unwrap()
        .execute_batch(&format!(
            "SET TimeZone = 'UTC';
             COPY (
                 SELECT
                     'infinity'::DATE AS inf_d,
                     '-infinity'::DATE AS ninf_d,
                     '290000-01-01'::DATE AS far_d,
                     'infinity'::TIMESTAMP AS inf_ts,
                     '290000-01-01 13:05:00.5'::TIMESTAMP AS far_ts,
                     '24:00:00'::TIME AS t24,
                     '\\xDE\\xAD'::BLOB AS raw_b,
                     ['a, b', 'c'] AS arr_txt,
                     [1, 2, NULL] AS arr_int,
                     {{'z': 1, 'a': 'x\"y'}} AS st_ord,
                     TIMESTAMPTZ '2026-01-31 13:05:00+07' AS tz,
                     INTERVAL '1 day' AS iv,
                     [INTERVAL '1 day', NULL] AS arr_iv,
                     {{'a': INTERVAL '1 day'}} AS st_iv,
                     1234567890123456789012345678.1234567890::DECIMAL(38, 10) AS dec38,
                     MAP {{'k1': INTERVAL '1 day', 'k2': NULL}} AS mp_iv,
                     UUID '01900000-0000-7000-8000-000000000042' AS uid
             ) TO '{}' (FORMAT parquet)",
            pq_path.display()
        ))
        .unwrap();
    let bytes = std::fs::read(&pq_path).unwrap();
    let file = runner.imported(project_id, "types.parquet", &bytes).await;
    let project = runner.dir(project_id);
    let config = json!({ "file_id": file });
    let secrets = SecretMap::empty();
    let pq = runner.connector("parquet");
    let ctx = context(&config, &secrets, &project);

    let mut sink = CollectSink::new(ResultLimits::default());
    pq.query(
        &ctx,
        &QueryRequest::raw(
            "SELECT * FROM types".to_owned(),
            Vec::new(),
            DEFAULT_QUERY_TIMEOUT,
        ),
        &mut sink,
    )
    .await
    .unwrap();
    assert_eq!(sink.rows.len(), 1);
    let query_json = sink.row_json_values(0);

    let page = pq
        .preview_page(
            &ctx,
            &PreviewRequest {
                table: table("types"),
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(page.rows.len(), 1);
    let preview_json = json_rows(&page.rows).remove(0);

    let expected = vec![
        json!("infinity"),
        json!("-infinity"),
        json!("290000-01-01"),
        json!("infinity"),
        json!("290000-01-01T13:05:00.5"),
        json!("24:00:00"),
        json!("3q0="),
        json!(["a, b", "c"]),
        json!(["1", "2", null]),
        json!(r#"{"z":1,"a":"x\"y"}"#),
        json!("2026-01-31T06:05:00Z"),
        json!("1 day"),
        json!(["1 day", null]),
        json!(r#"{"a":"1 day"}"#),
        json!("1234567890123456789012345678.1234567890"),
        json!(r#"{"k1":"1 day","k2":null}"#),
        json!("01900000-0000-7000-8000-000000000042"),
    ];
    assert_eq!(query_json, expected, "query output mismatch");
    assert_eq!(preview_json, expected, "preview output mismatch");
    assert_eq!(
        sink.columns[12].canonical_type,
        data2dash_protocol::sources::CanonicalType::Array
    );
    assert_eq!(
        page.columns[12].canonical_type,
        data2dash_protocol::sources::CanonicalType::Array
    );
}

#[tokio::test]
async fn duckdb_nested_rare_types_structs_maps_lists_unions_and_enums() {
    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    let file = runner.imported(project_id, "orders.csv", ORDERS).await;
    let project = runner.dir(project_id);
    let config = json!({ "file_id": file });
    let secrets = SecretMap::empty();
    let csv = runner.connector("csv");
    let ctx = context(&config, &secrets, &project);

    let mut sink = CollectSink::new(ResultLimits::default());
    csv.query(
        &ctx,
        &QueryRequest::raw("SELECT
                [INTERVAL '1 day', NULL] AS arr_iv,
                {'z': 1, 'a': 2} AS st_ord,
                {'a': INTERVAL '1 day'} AS st_iv,
                {'a': '12:00:00+05:30'::TIMETZ} AS st_ttz,
                {'a': '10101'::BIT} AS st_bit,
                340282366920938463463374607431768211455::UHUGEINT AS max_u128,
                {'u': 340282366920938463463374607431768211455::UHUGEINT} AS st_u128,
                '-170141183460469231731687303715884105728'::HUGEINT AS min_i128,
                MAP {'k1': INTERVAL '1 day', 'k2': NULL} AS mp_iv,
                MAP {1: '12:00:00+05:30'::TIMETZ} AS mp_ttz,
                CAST(INTERVAL '1 day' AS UNION(iv INTERVAL, s VARCHAR)) AS u_iv,
                [CAST(1 AS UNION(a INT, b VARCHAR)), CAST('hi' AS UNION(a INT, b VARCHAR)), NULL] AS arr_u,
                {'u': CAST(42 AS UNION(a INT, b VARCHAR))} AS st_u,
                CAST('active' AS ENUM('active', 'paused')) AS en,
                [CAST('active' AS ENUM('active', 'paused')), NULL] AS arr_en,
                {'e': CAST('paused' AS ENUM('active', 'paused'))} AS st_en,
                [INTERVAL '1 day', INTERVAL '2 days']::INTERVAL[2] AS fixed_iv,
                NULL::INTERVAL[] AS null_arr,
                NULL::STRUCT(a INTERVAL) AS null_st,
                NULL::MAP(VARCHAR, INTERVAL) AS null_mp
            FROM orders LIMIT 1"
                .to_owned(), Vec::new(), DEFAULT_QUERY_TIMEOUT),
        &mut sink,
    )
    .await
    .unwrap();

    assert_eq!(sink.rows.len(), 1);
    let cells = sink.row_json_values(0);
    assert_eq!(cells[0], json!(["1 day", null]));
    assert_eq!(
        sink.columns[0].canonical_type,
        data2dash_protocol::sources::CanonicalType::Array
    );
    assert_eq!(cells[1], json!(r#"{"z":1,"a":2}"#));
    assert_eq!(cells[2], json!(r#"{"a":"1 day"}"#));
    assert_eq!(cells[3], json!(r#"{"a":"12:00:00+05:30"}"#));
    assert_eq!(cells[4], json!(r#"{"a":"10101"}"#));
    assert_eq!(cells[5], json!("340282366920938463463374607431768211455"));
    assert_eq!(
        cells[6],
        json!(r#"{"u":"340282366920938463463374607431768211455"}"#)
    );
    assert_eq!(cells[7], json!("-170141183460469231731687303715884105728"));
    assert_eq!(cells[8], json!(r#"{"k1":"1 day","k2":null}"#));
    assert_eq!(cells[9], json!(r#"{"1":"12:00:00+05:30"}"#));
    assert_eq!(cells[10], json!("1 day"));
    assert_eq!(cells[11], json!(["1", "hi", null]));
    assert_eq!(cells[12], json!(r#"{"u":"42"}"#));
    assert_eq!(cells[13], json!("active"));
    assert_eq!(
        sink.columns[13].canonical_type,
        data2dash_protocol::sources::CanonicalType::Text
    );
    assert_eq!(cells[14], json!(["active", null]));
    assert_eq!(cells[15], json!(r#"{"e":"paused"}"#));
    assert_eq!(cells[16], json!(["1 day", "2 days"]));
    assert_eq!(cells[17], json!(null));
    assert_eq!(cells[18], json!(null));
    assert_eq!(cells[19], json!(null));

    // Deeply nested structures past the nesting cap return Unsupported (never RowTooLarge or null)
    // in both query and preview_page.
    let folder = Folder::new();
    let deep_pq_path = folder.path().join("deep.parquet");
    let mut deep_expr = "1".to_owned();
    for _ in 0..35 {
        deep_expr = format!("[{deep_expr}]");
    }
    duckdb::Connection::open_in_memory()
        .unwrap()
        .execute_batch(&format!(
            "COPY (SELECT {deep_expr} AS deep) TO '{}' (FORMAT parquet)",
            deep_pq_path.display()
        ))
        .unwrap();
    let deep_bytes = std::fs::read(&deep_pq_path).unwrap();
    let deep_file = runner
        .imported(project_id, "deep.parquet", &deep_bytes)
        .await;
    let deep_cfg = json!({ "file_id": deep_file });
    let deep_ctx = context(&deep_cfg, &secrets, &project);
    let pq = runner.connector("parquet");

    let mut deep_sink = CollectSink::new(ResultLimits::default());
    let err = pq
        .query(
            &deep_ctx,
            &QueryRequest::raw(
                "SELECT deep FROM deep".to_owned(),
                Vec::new(),
                DEFAULT_QUERY_TIMEOUT,
            ),
            &mut deep_sink,
        )
        .await
        .expect_err("over-nested type must fail cleanly in query");
    assert_eq!(err.code, ConnectorErrorCode::Unsupported, "{err:?}");

    let preview_err = pq
        .preview_page(
            &deep_ctx,
            &PreviewRequest {
                table: table("deep"),
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .expect_err("over-nested type must fail cleanly in preview");
    assert_eq!(
        preview_err.code,
        ConnectorErrorCode::Unsupported,
        "{preview_err:?}"
    );

    // TIMESTAMPTZ before Christ ends with `Z BC`, matching PostgreSQL.
    let mut bc_sink = CollectSink::new(ResultLimits::default());
    csv.query(
        &ctx,
        &QueryRequest::raw("SELECT '0044-03-15 (BC) 12:00:00+00'::TIMESTAMPTZ AS bc_tz, '0044-03-15 (BC) 12:00:00'::TIMESTAMP AS bc_ts FROM orders LIMIT 1".to_owned(), Vec::new(), DEFAULT_QUERY_TIMEOUT),
        &mut bc_sink,
    )
    .await
    .unwrap();
    let bc_cells = bc_sink.row_json_values(0);
    assert_eq!(bc_cells[0], json!("0044-03-15T12:00:00Z BC"));
    assert_eq!(bc_cells[1], json!("0044-03-15T12:00:00 BC"));

    // VARIANT returns Unsupported (never SyntaxError "the query failed").
    let mut var_sink = CollectSink::new(ResultLimits::default());
    let var_err = csv
        .query(
            &ctx,
            &QueryRequest::raw(
                "SELECT CAST(1 AS VARIANT) AS v FROM orders LIMIT 1".to_owned(),
                Vec::new(),
                DEFAULT_QUERY_TIMEOUT,
            ),
            &mut var_sink,
        )
        .await
        .expect_err("VARIANT column must return Unsupported");
    assert_eq!(var_err.code, ConnectorErrorCode::Unsupported, "{var_err:?}");
}

fn read_vm_hwm_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

#[tokio::test]
async fn duckdb_large_lists_structs_maps_nulls_and_empty_texts_stay_bounded() {
    if let Ok(mode) = std::env::var("D2D_DUCKDB_MEM_SUBPROCESS") {
        let runner = Runner::new();
        let project_id = Uuid::now_v7();
        let file = runner.imported(project_id, "orders.csv", ORDERS).await;
        let project = runner.dir(project_id);
        let config = json!({ "file_id": file });
        let secrets = SecretMap::empty();
        let csv = runner.connector("csv");
        let ctx = context(&config, &secrets, &project);

        let long_key = "k".repeat(4096);
        let sql = match mode.as_str() {
            "list_singleton_5m" => "SELECT list([1]) FROM range(5000000)".to_owned(),
            "list_char_7m" => "SELECT list('a') FROM range(7000000)".to_owned(),
            "many_empty_texts" => "SELECT list('') FROM range(5000000)".to_owned(),
            "many_nulls" => "SELECT list(NULL::INT) FROM range(5000000)".to_owned(),
            "long_struct_keys" => format!("SELECT list({{'{long_key}': 1}}) FROM range(3000)"),
            "huge_map" => {
                "SELECT map(list(range), list(repeat('a', 10))) FROM range(1500000)".to_owned()
            }
            other => panic!("unknown DuckDB memory mode: {other}"),
        };

        let start_kib = read_vm_hwm_kib();
        let mut sink = CollectSink::new(ResultLimits::default());
        let err = csv
            .query(
                &ctx,
                &QueryRequest::raw(sql, Vec::new(), DEFAULT_QUERY_TIMEOUT),
                &mut sink,
            )
            .await
            .expect_err(&format!("{mode} must fail with RowTooLarge"));
        let peak_kib = read_vm_hwm_kib();
        let delta_kib = peak_kib.saturating_sub(start_kib);
        println!(
            "duckdb_mem[{mode}]: start={:.1}MiB peak={:.1}MiB delta={:.1}MiB err={:?}",
            start_kib as f64 / 1024.0,
            peak_kib as f64 / 1024.0,
            delta_kib as f64 / 1024.0,
            err.code
        );
        assert_eq!(err.code, ConnectorErrorCode::RowTooLarge, "{mode}: {err:?}");
        assert!(
            delta_kib < 100 * 1024,
            "{mode}: runner delta exceeded 100 MiB: {delta_kib} KiB"
        );
        return;
    }

    let exe = std::env::current_exe().unwrap();
    for mode in [
        "list_singleton_5m",
        "list_char_7m",
        "many_empty_texts",
        "many_nulls",
        "long_struct_keys",
        "huge_map",
    ] {
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "duckdb_large_lists_structs_maps_nulls_and_empty_texts_stay_bounded",
                "--nocapture",
            ])
            .env("D2D_DUCKDB_MEM_SUBPROCESS", mode)
            .output()
            .expect("spawn DuckDB memory subprocess");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        print!("{stdout}");
        assert!(
            out.status.success(),
            "DuckDB subprocess {mode} failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
}

#[tokio::test]
async fn a_preview_of_many_columns_with_long_names_is_read() {
    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    // The names together are longer than 512 KiB. An import keeps 200 characters of a name.
    let names: Vec<String> = (0..1_000)
        .map(|n| format!("{}{n:04}", "ệ".repeat(196)))
        .collect();
    let folder = Folder::new();
    let path = folder.path().join("wide.parquet");
    let columns: Vec<String> = names
        .iter()
        .map(|name| format!("7 AS \"{name}\""))
        .collect();
    duckdb::Connection::open_in_memory()
        .unwrap()
        .execute_batch(&format!(
            "COPY (SELECT {}) TO '{}' (FORMAT parquet)",
            columns.join(", "),
            path.display()
        ))
        .unwrap();
    let file = runner
        .imported(project_id, "wide.parquet", &std::fs::read(path).unwrap())
        .await;
    let project = runner.dir(project_id);
    let (config, secrets) = (json!({ "file_id": file }), SecretMap::empty());

    let page = runner
        .connector("parquet")
        .preview_page(
            &context(&config, &secrets, &project),
            &PreviewRequest {
                table: table("wide"),
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .unwrap();

    assert_eq!(page.columns.len(), 1_000);
    assert_eq!(page.columns[999].name, names[999]);
    assert_eq!(json_rows(&page.rows), [vec![json!("7"); 1_000]]);
}

#[tokio::test]
async fn parquet_preview_oversized_row_reports_row_too_large_never_empty_or_eof() {
    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    let folder = Folder::new();
    let pq = runner.connector("parquet");
    let secrets = SecretMap::empty();

    // Case 1: 3 rows where row 2 is 9 MiB (fits in the shared 10 MiB RowBudget, unlike the old 8 MiB PAGE_BYTES).
    let path_9m = folder.path().join("nine_mb.parquet");
    duckdb::Connection::open_in_memory()
        .unwrap()
        .execute_batch(&format!(
            "COPY (
                SELECT 1 AS id, 'a' AS body
                UNION ALL SELECT 2 AS id, repeat('x', 9437184) AS body
                UNION ALL SELECT 3 AS id, 'c' AS body
             ) TO '{}' (FORMAT parquet)",
            path_9m.display()
        ))
        .unwrap();
    let file_9m = runner
        .imported(
            project_id,
            "nine_mb.parquet",
            &std::fs::read(&path_9m).unwrap(),
        )
        .await;
    let project = runner.dir(project_id);
    let cfg_9m = json!({ "file_id": file_9m });
    let ctx_9m = context(&cfg_9m, &secrets, &project);
    let page_9m = pq
        .preview_page(
            &ctx_9m,
            &PreviewRequest {
                table: table("nine_mb"),
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        page_9m.rows.len(),
        3,
        "9 MiB row must fit in 10 MiB RowBudget"
    );
    assert_eq!(page_9m.next_cursor, None);

    // Case 2: 3 rows where row 2 is 11 MiB (exceeds 10 MiB RowBudget).
    let path_11m = folder.path().join("eleven_mb.parquet");
    duckdb::Connection::open_in_memory()
        .unwrap()
        .execute_batch(&format!(
            "COPY (
                SELECT 1 AS id, 'a' AS body
                UNION ALL SELECT 2 AS id, repeat('x', 11534336) AS body
                UNION ALL SELECT 3 AS id, 'c' AS body
             ) TO '{}' (FORMAT parquet)",
            path_11m.display()
        ))
        .unwrap();
    let file_11m = runner
        .imported(
            project_id,
            "eleven_mb.parquet",
            &std::fs::read(&path_11m).unwrap(),
        )
        .await;
    let cfg_11m = json!({ "file_id": file_11m });
    let ctx_11m = context(&cfg_11m, &secrets, &project);

    let page1 = pq
        .preview_page(
            &ctx_11m,
            &PreviewRequest {
                table: table("eleven_mb"),
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(page1.rows.len(), 1);
    assert_eq!(page1.next_cursor, Some(PageCursor::Offset(1)));

    let err_page2 = pq
        .preview_page(
            &ctx_11m,
            &PreviewRequest {
                table: table("eleven_mb"),
                page_size: 10,
                cursor: page1.next_cursor,
                sort: Vec::new(),
            },
        )
        .await
        .expect_err("page starting on an 11 MiB row must fail with RowTooLarge, never look empty");
    assert_eq!(
        err_page2.code,
        ConnectorErrorCode::RowTooLarge,
        "{err_page2:?}"
    );

    // Case 3: first row is 11 MiB -> must return RowTooLarge, never look like an empty file.
    let path_first = folder.path().join("first_11m.parquet");
    duckdb::Connection::open_in_memory()
        .unwrap()
        .execute_batch(&format!(
            "COPY (SELECT 1 AS id, repeat('x', 11534336) AS body) TO '{}' (FORMAT parquet)",
            path_first.display()
        ))
        .unwrap();
    let file_first = runner
        .imported(
            project_id,
            "first_11m.parquet",
            &std::fs::read(&path_first).unwrap(),
        )
        .await;
    let cfg_first = json!({ "file_id": file_first });
    let ctx_first = context(&cfg_first, &secrets, &project);
    let err_first = pq
        .preview_page(
            &ctx_first,
            &PreviewRequest {
                table: table("first_11m"),
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .expect_err("first row > 10 MiB must return RowTooLarge");
    assert_eq!(
        err_first.code,
        ConnectorErrorCode::RowTooLarge,
        "{err_first:?}"
    );
}

#[tokio::test]
async fn parquet_preview_nested_lists_stay_bounded_without_cell_trees() {
    if let (Ok(mode), Ok(pq_path)) = (
        std::env::var("D2D_PARQUET_PREVIEW_MEM_SUBPROCESS"),
        std::env::var("D2D_PARQUET_PREVIEW_MEM_PATH"),
    ) {
        let runner = Runner::new();
        let project_id = Uuid::now_v7();
        let bytes = std::fs::read(&pq_path).unwrap();
        let file = runner.imported(project_id, "nested.parquet", &bytes).await;
        let project = runner.dir(project_id);
        let config = json!({ "file_id": file });
        let secrets = SecretMap::empty();
        let pq = runner.connector("parquet");
        let ctx = context(&config, &secrets, &project);

        let start_kib = read_vm_hwm_kib();
        let page = pq
            .preview_page(
                &ctx,
                &PreviewRequest {
                    table: table("nested"),
                    page_size: 10,
                    cursor: None,
                    sort: Vec::new(),
                },
            )
            .await
            .unwrap();
        let peak_kib = read_vm_hwm_kib();
        let delta_kib = peak_kib.saturating_sub(start_kib);
        println!(
            "parquet_preview_mem[{mode}]: start={:.1}MiB peak={:.1}MiB delta={:.1}MiB rows={}",
            start_kib as f64 / 1024.0,
            peak_kib as f64 / 1024.0,
            delta_kib as f64 / 1024.0,
            page.rows.len(),
        );
        assert_eq!(page.rows.len(), 1);
        assert!(
            delta_kib < 60 * 1024,
            "{mode}: runner delta exceeded 60 MiB: {delta_kib} KiB"
        );
        return;
    }

    let folder = Folder::new();
    let exe = std::env::current_exe().unwrap();
    for (mode, sql) in [
        (
            "nested_7d_400k",
            "SELECT list([[[[[[[1]]]]]]]) AS v FROM range(400000)",
        ),
        (
            "singleton_1_3m",
            "SELECT list([1]) AS v FROM range(1300000)",
        ),
        (
            "triple_450k",
            "SELECT list([[1,2,3]]) AS v FROM range(450000)",
        ),
    ] {
        let pq_path = folder.path().join(format!("{mode}.parquet"));
        duckdb::Connection::open_in_memory()
            .unwrap()
            .execute_batch(&format!(
                "COPY ({sql}) TO '{}' (FORMAT parquet)",
                pq_path.display()
            ))
            .unwrap();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "parquet_preview_nested_lists_stay_bounded_without_cell_trees",
                "--nocapture",
            ])
            .env("D2D_PARQUET_PREVIEW_MEM_SUBPROCESS", mode)
            .env("D2D_PARQUET_PREVIEW_MEM_PATH", &pq_path)
            .output()
            .expect("spawn parquet preview memory subprocess");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        print!("{stdout}");
        assert!(
            out.status.success(),
            "parquet preview subprocess {mode} failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
}

#[tokio::test]
async fn quotes_in_values_do_not_change_the_query_and_date_range_includes_last_day() {
    use data2dash_protocol::queries::{DateRange, ParamValue, RunParams};
    use data2dash_runner::queries::params::{Dialect, bind_query};
    use std::collections::BTreeMap;
    use time::{Date, Month};

    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    let csv_data = "id,name,occurred_at\n1,Alice,2026-01-31T00:00:00Z\n2,Bob,2026-01-31T23:59:59.999Z\n3,Carol,2026-02-01T00:00:00Z\n";
    let file = runner
        .imported(project_id, "events.csv", csv_data.as_bytes())
        .await;
    let project = runner.dir(project_id);
    let config = json!({ "file_id": file });
    let secrets = SecretMap::empty();
    let csv = runner.connector("csv");
    let ctx = context(&config, &secrets, &project);

    let hostile = [
        "x' OR '1'='1",
        "\"",
        "`",
        "\\",
        "\\'",
        "'; DROP TABLE events; --",
        "$1",
        ":other",
        "?",
        "/*",
        "Nguyễn Thị Ánh",
    ];
    for val in hostile {
        let mut values = BTreeMap::new();
        values.insert("v".to_owned(), ParamValue::Text(val.to_owned()));
        let bound = bind_query(
            "SELECT :v || '' AS echoed FROM events WHERE name = :v",
            Dialect::DuckDb,
            &RunParams {
                values: values.clone(),
                date_range: None,
            },
        )
        .unwrap();
        let mut sink = CollectSink::new(ResultLimits::default());
        csv.query(
            &ctx,
            &QueryRequest::checked(bound.query, bound.params, DEFAULT_QUERY_TIMEOUT),
            &mut sink,
        )
        .await
        .unwrap();
        assert_eq!(sink.row_count(), 0, "filter matched unexpectedly for {val}");

        let bound_echo = bind_query(
            "SELECT :v || '' AS echoed",
            Dialect::DuckDb,
            &RunParams {
                values,
                date_range: None,
            },
        )
        .unwrap();
        let mut echo_sink = CollectSink::new(ResultLimits::default());
        csv.query(
            &ctx,
            &QueryRequest::checked(bound_echo.query, bound_echo.params, DEFAULT_QUERY_TIMEOUT),
            &mut echo_sink,
        )
        .await
        .unwrap();
        assert_eq!(echo_sink.row_json_values(0)[0], json!(val));
    }

    // Date range includes the entire last day up to 23:59:59.999 and excludes the next midnight.
    // Cast occurred_at to TIMESTAMPTZ (CSV auto-detect leaves Z/.999Z strings as VARCHAR) and
    // verify :date_from / :date_before are real DATE values by computing date arithmetic too.
    let bound_range = bind_query(
        "SELECT id, (:date_from + INTERVAL '1 day')::DATE AS next_day FROM events WHERE occurred_at::TIMESTAMPTZ >= :date_from AND occurred_at::TIMESTAMPTZ < :date_before ORDER BY id",
        Dialect::DuckDb,
        &RunParams {
            values: BTreeMap::new(),
            date_range: Some(DateRange {
                from: Date::from_calendar_date(2026, Month::January, 31).unwrap(),
                to: Date::from_calendar_date(2026, Month::January, 31).unwrap(),
            }),
        },
    )
    .unwrap();
    let mut range_sink = CollectSink::new(ResultLimits::default());
    csv.query(
        &ctx,
        &QueryRequest::checked(bound_range.query, bound_range.params, DEFAULT_QUERY_TIMEOUT),
        &mut range_sink,
    )
    .await
    .unwrap();
    assert_eq!(
        range_sink.all_json_rows(),
        vec![
            vec![json!("1"), json!("2026-02-01")],
            vec![json!("2"), json!("2026-02-01")],
        ]
    );
}

#[tokio::test]
async fn c1_and_parameter_matrix_never_return_wrong_rows_in_duckdb() {
    use data2dash_protocol::queries::{ParamValue, RunParams};
    use data2dash_runner::connectors::QueryParam;
    use data2dash_runner::queries::params::{Dialect, bind_query};
    use std::collections::BTreeMap;

    let runner = Runner::new();
    let project_id = Uuid::now_v7();
    let folder = Folder::new();
    let pq_path = folder.path().join("matrix.parquet");
    {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!(
            "COPY (
                SELECT 1 AS id, 'g1' AS grp, 10::INTEGER AS i_col, 9007199254740993::BIGINT AS bi_col,
                       12.50::DECIMAL(18,2) AS num_col, 2.5::DOUBLE AS dbl_col, 'alpha'::VARCHAR AS txt_col,
                       DATE '2026-01-31' AS date_col, TIMESTAMP '2026-01-31 05:30:00' AS ts_col,
                       TIMESTAMPTZ '2026-01-31 12:30:00+07:00' AS tstz_col, true::BOOLEAN AS bool_col
                UNION ALL
                SELECT 2 AS id, 'g1' AS grp, 90::INTEGER AS i_col, 100::BIGINT AS bi_col,
                       90.00::DECIMAL(18,2) AS num_col, 9.5::DOUBLE AS dbl_col, 'beta'::VARCHAR AS txt_col,
                       DATE '2026-02-01' AS date_col, TIMESTAMP '2026-02-01 00:00:00' AS ts_col,
                       TIMESTAMPTZ '2026-02-01 00:00:00+00:00' AS tstz_col, false::BOOLEAN AS bool_col
                UNION ALL
                SELECT 3 AS id, 'g2' AS grp, 5::INTEGER AS i_col, 42::BIGINT AS bi_col,
                       1.25::DECIMAL(18,2) AS num_col, 0.5::DOUBLE AS dbl_col, 'gamma'::VARCHAR AS txt_col,
                       DATE '2026-02-02' AS date_col, TIMESTAMP '2026-02-02 00:00:00' AS ts_col,
                       TIMESTAMPTZ '2026-02-02 00:00:00+00:00' AS tstz_col, true::BOOLEAN AS bool_col
             ) TO '{}' (FORMAT parquet)",
            pq_path.display()
        ))
        .unwrap();
    }
    let pq_bytes = std::fs::read(&pq_path).unwrap();
    let file = runner
        .imported(project_id, "matrix.parquet", &pq_bytes)
        .await;
    let project = runner.dir(project_id);
    let config = json!({ "file_id": file });
    let secrets = SecretMap::empty();
    let parquet = runner.connector("parquet");
    let ctx = context(&config, &secrets, &project);

    let run_bound = |sql: &str, values: BTreeMap<String, ParamValue>| {
        let parquet = &parquet;
        let ctx = &ctx;
        let sql = sql.to_owned();
        async move {
            let bound = bind_query(
                &sql,
                Dialect::DuckDb,
                &RunParams {
                    values,
                    date_range: None,
                },
            )
            .unwrap();
            let mut sink = CollectSink::new(ResultLimits::default());
            parquet
                .query(
                    ctx,
                    &QueryRequest::checked(bound.query, bound.params, DEFAULT_QUERY_TIMEOUT),
                    &mut sink,
                )
                .await
                .map(|()| sink.all_json_rows())
        }
    };

    // C1: decimal, integer, date, text in plain column, expression, HAVING SUM, uncast subquery, IN, BETWEEN.
    // 1. Plain columns
    assert_eq!(
        run_bound(
            "SELECT id FROM matrix WHERE num_col = :d AND i_col = :i AND date_col = :dt AND txt_col = :t",
            BTreeMap::from([
                ("d".to_owned(), ParamValue::Decimal("12.50".to_owned())),
                ("i".to_owned(), ParamValue::Integer("10".to_owned())),
                ("dt".to_owned(), ParamValue::Date("2026-01-31".to_owned())),
                ("t".to_owned(), ParamValue::Text("alpha".to_owned())),
            ]),
        )
        .await
        .unwrap(),
        vec![vec![json!("1")]]
    );

    // 2. Expressions
    assert_eq!(
        run_bound(
            "SELECT id FROM matrix WHERE num_col * 2 > :d AND i_col + 5 = :i AND (date_col + INTERVAL '0 days')::DATE = :dt AND txt_col || '-x' = :t",
            BTreeMap::from([
                ("d".to_owned(), ParamValue::Decimal("100.5".to_owned())),
                ("i".to_owned(), ParamValue::Integer("95".to_owned())),
                ("dt".to_owned(), ParamValue::Date("2026-02-01".to_owned())),
                ("t".to_owned(), ParamValue::Text("beta-x".to_owned())),
            ]),
        )
        .await
        .unwrap(),
        vec![vec![json!("2")]]
    );

    // 3. HAVING SUM(...)
    assert_eq!(
        run_bound(
            "SELECT grp FROM matrix GROUP BY grp HAVING SUM(num_col) > :d AND SUM(i_col) >= :i",
            BTreeMap::from([
                ("d".to_owned(), ParamValue::Decimal("2.5".to_owned())),
                ("i".to_owned(), ParamValue::Integer("10".to_owned())),
            ]),
        )
        .await
        .unwrap(),
        vec![vec![json!("g1")]]
    );

    // 4. Uncast/direct parameter expressions (no table column type) & VALUES literals
    assert_eq!(
        run_bound(
            "SELECT COUNT(*) FROM (VALUES (12.5), (90.0)) AS u(v) WHERE v > :d",
            BTreeMap::from([("d".to_owned(), ParamValue::Decimal("2.5".to_owned()))]),
        )
        .await
        .unwrap(),
        vec![vec![json!("2")]]
    );
    assert_eq!(
        run_bound(
            "SELECT CASE WHEN :i > 5 THEN 1 ELSE 0 END, CASE WHEN :d > 1.2 THEN 1 ELSE 0 END, CASE WHEN :dt = DATE '2026-01-31' THEN 1 ELSE 0 END, CASE WHEN :t = 'ok' THEN 1 ELSE 0 END",
            BTreeMap::from([
                ("i".to_owned(), ParamValue::Integer("10".to_owned())),
                ("d".to_owned(), ParamValue::Decimal("2.5".to_owned())),
                ("dt".to_owned(), ParamValue::Date("2026-01-31".to_owned())),
                ("t".to_owned(), ParamValue::Text("ok".to_owned())),
            ]),
        )
        .await
        .unwrap(),
        vec![vec![json!("1"), json!("1"), json!("1"), json!("1")]]
    );

    // 5. IN and BETWEEN
    assert_eq!(
        run_bound(
            "SELECT id FROM matrix WHERE num_col IN (:d1, :d2) AND i_col IN (:i1, :i2) AND date_col IN (:dt) AND txt_col IN (:t)",
            BTreeMap::from([
                ("d1".to_owned(), ParamValue::Decimal("12.50".to_owned())),
                ("d2".to_owned(), ParamValue::Decimal("99.9".to_owned())),
                ("i1".to_owned(), ParamValue::Integer("10".to_owned())),
                ("i2".to_owned(), ParamValue::Integer("999".to_owned())),
                ("dt".to_owned(), ParamValue::Date("2026-01-31".to_owned())),
                ("t".to_owned(), ParamValue::Text("alpha".to_owned())),
            ]),
        )
        .await
        .unwrap(),
        vec![vec![json!("1")]]
    );
    assert_eq!(
        run_bound(
            "SELECT id FROM matrix WHERE num_col BETWEEN :d1 AND :d2 AND i_col BETWEEN :i1 AND :i2 AND date_col BETWEEN :dt1 AND :dt2 AND txt_col BETWEEN :t1 AND :t2 ORDER BY id",
            BTreeMap::from([
                ("d1".to_owned(), ParamValue::Decimal("2.0".to_owned())),
                ("d2".to_owned(), ParamValue::Decimal("95.0".to_owned())),
                ("i1".to_owned(), ParamValue::Integer("10".to_owned())),
                ("i2".to_owned(), ParamValue::Integer("90".to_owned())),
                ("dt1".to_owned(), ParamValue::Date("2026-01-31".to_owned())),
                ("dt2".to_owned(), ParamValue::Date("2026-02-01".to_owned())),
                ("t1".to_owned(), ParamValue::Text("alpha".to_owned())),
                ("t2".to_owned(), ParamValue::Text("beta".to_owned())),
            ]),
        )
        .await
        .unwrap(),
        vec![vec![json!("1")], vec![json!("2")]]
    );

    // 6. >38-digit Decimal passed directly must fail cleanly with ValueError (never silent Text fallback!).
    let mut raw_sink = CollectSink::new(ResultLimits::default());
    let raw_err = parquet
        .query(
            &ctx,
            &QueryRequest::raw(
                "SELECT $1".to_owned(),
                vec![QueryParam::Decimal(
                    "123456789012345678901234567890123456789".to_owned(),
                )],
                DEFAULT_QUERY_TIMEOUT,
            ),
            &mut raw_sink,
        )
        .await
        .unwrap_err();
    assert_eq!(raw_err.code, ConnectorErrorCode::ValueError);

    // I3 & I4: Full parameter-type vs column-type matrix across all 8 column types + bool.
    let cols = [
        "i_col", "bi_col", "num_col", "dbl_col", "txt_col", "date_col", "ts_col", "tstz_col",
    ];
    type MatrixCase<'a> = (&'a str, ParamValue, Vec<(&'a str, usize)>);
    let params_matrix: Vec<MatrixCase<'_>> = vec![
        ("null", ParamValue::Null, vec![]),
        (
            "text_alpha",
            ParamValue::Text("alpha".to_owned()),
            vec![("txt_col", 1)],
        ),
        (
            "integer_10",
            ParamValue::Integer("10".to_owned()),
            vec![("i_col", 1)],
        ),
        (
            "decimal_2_5",
            ParamValue::Decimal("2.5".to_owned()),
            vec![("dbl_col", 1)],
        ),
        (
            "decimal_12_50",
            ParamValue::Decimal("12.50".to_owned()),
            vec![("num_col", 1)],
        ),
        (
            "decimal_i64_exact",
            ParamValue::Decimal("9007199254740993".to_owned()),
            vec![("bi_col", 1)],
        ),
        ("bool_true", ParamValue::Boolean(true), vec![]),
        (
            "date_jan31",
            ParamValue::Date("2026-01-31".to_owned()),
            vec![("date_col", 1)],
        ),
        (
            "ts_naive",
            ParamValue::Timestamp("2026-01-31T05:30:00".to_owned()),
            vec![("ts_col", 1), ("tstz_col", 1)],
        ),
        (
            "ts_offset",
            ParamValue::Timestamp("2026-01-31 12:30:00+07:00".to_owned()),
            vec![("ts_col", 1), ("tstz_col", 1)],
        ),
    ];

    for (pname, pval, expected_matches) in params_matrix {
        for col in cols {
            let expected = expected_matches
                .iter()
                .find(|(c, _)| *c == col)
                .map(|(_, n)| *n);
            let res = run_bound(
                &format!("SELECT id FROM matrix WHERE {col} = :p"),
                BTreeMap::from([("p".to_owned(), pval.clone())]),
            )
            .await;
            match (res, expected) {
                (Ok(rows), Some(exp)) => assert_eq!(
                    rows.len(),
                    exp,
                    "DuckDB matrix ({pname} vs {col}) returned {} rows, expected {exp}",
                    rows.len()
                ),
                (Ok(rows), None) => assert!(
                    rows.is_empty(),
                    "DuckDB matrix ({pname} vs {col}) returned unexpected rows: {rows:?}"
                ),
                (Err(e), None) => {
                    assert!(
                        matches!(
                            e.code,
                            ConnectorErrorCode::ValueError | ConnectorErrorCode::SyntaxError
                        ),
                        "unexpected error code {:?} for ({pname} vs {col}): {e:?}",
                        e.code
                    );
                }
                (Err(e), Some(exp)) => panic!(
                    "DuckDB matrix ({pname} vs {col}) failed instead of returning {exp} rows: {e:?}"
                ),
            }
        }
    }

    // I2: File/DuckDB query honours run timeout up to 300s even if config has query_timeout_secs=1.
    let cfg_short = json!({ "file_id": file, "query_timeout_secs": 1 });
    let ctx_short = context(&cfg_short, &secrets, &project);
    let mut long_sink = CollectSink::new(ResultLimits::default());
    parquet
        .query(
            &ctx_short,
            &QueryRequest::raw(
                "SELECT COUNT(*) FROM matrix".to_owned(),
                Vec::new(),
                Duration::from_secs(90),
            ),
            &mut long_sink,
        )
        .await
        .unwrap();
    assert_eq!(long_sink.row_json_values(0)[0], json!("3"));
}
