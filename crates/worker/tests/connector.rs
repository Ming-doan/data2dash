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
        Connector, ConnectorContext, PreviewRequest, QueryParam, SecretMap, TableRef,
        conformance::{
            ConformanceFixture, assert_query_error_never_leaks_row_value, run_conformance_suite,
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
    page.rows.iter().map(|row| row[0].to_wire_json()).collect()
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
