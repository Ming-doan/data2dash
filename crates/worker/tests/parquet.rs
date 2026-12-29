//! Parquet files keep their own types.

mod support;

use data2dash_protocol::{
    files::{FileErrorCode, FileFormat},
    sources::CanonicalType,
    worker::{Job, Reply},
};
use duckdb::Connection;
use support::{Folder, column, source, texts};

#[test]
fn converts_and_cleans_the_names() {
    let folder = Folder::new();
    let file = folder.path().join("data/a.parquet");
    let connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch(&format!(
            "COPY (SELECT '007' AS code, 5::BIGINT AS \"code_2\", DATE '2026-03-05' AS day,
                          [1, 2] AS list) TO '{}' (FORMAT parquet)",
            file.display()
        ))
        .unwrap();

    let preview = folder.preview(source(file.clone(), FileFormat::Parquet));
    assert_eq!(preview.tables[0].row_count, 1);
    assert_eq!(preview.tables[0].columns[0].column_type, None);

    let tables = folder.import(source(file, FileFormat::Parquet));
    let types: Vec<CanonicalType> = tables[0]
        .columns
        .iter()
        .map(|column| column.canonical_type)
        .collect();
    assert_eq!(
        types,
        [
            CanonicalType::Text,
            CanonicalType::Int64,
            CanonicalType::Date,
            CanonicalType::Array
        ]
    );
    let rows = folder.rows(&tables[0]);
    assert_eq!(column(&rows, "code"), texts(&["007"]));
    assert_eq!(column(&rows, "day"), texts(&["2026-03-05"]));
}

#[test]
fn refuses_a_damaged_file() {
    let folder = Folder::new();
    let file = folder.file("a.parquet", b"PAR1 this is not a parquet file PAR1");
    let reply = folder.run(Job::Preview(source(file, FileFormat::Parquet)));
    let Reply::File(error) = reply else {
        panic!("not refused: {reply:?}");
    };
    assert_eq!(error.code, FileErrorCode::FileCorrupted);
}
