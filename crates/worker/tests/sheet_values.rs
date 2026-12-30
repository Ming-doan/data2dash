//! Sheet values JSON input (used by Google Sheets): same table detection and Parquet path as
//! Excel files.

mod support;

use data2dash_protocol::{
    files::{CellRange, FileErrorCode},
    worker::{Job, SheetValuesSource},
};
use serde_json::json;
use support::{Folder, Reply, column, texts};

#[test]
fn sheet_values_detects_custom_layout_and_writes_parquet() {
    let folder = Folder::new();
    let payload = json!({
        "sheets": [
            {
                "name": "Orders",
                "rows": [
                    ["name", "amount", "paid"],
                    ["An", "12.50", "true"],
                    ["Bình", "7.00", "false"]
                ]
            },
            {
                "name": "Custom",
                "rows": [
                    ["Quarterly summary"],
                    [],
                    ["code", "day", "note"],
                    ["001", "25/03/2026", "Vở ô ly"],
                    ["002", "26/03/2026", "Bút bi"],
                    [],
                    ["region", "total", "", "label", "count"],
                    ["North", "10", "", "alpha", "3"],
                    ["South", "20", "", "beta", "5"]
                ]
            }
        ]
    });
    let input = folder.file(
        "sheets.json",
        serde_json::to_vec(&payload).unwrap().as_slice(),
    );

    let source = SheetValuesSource {
        input: input.clone(),
        name: "Spreadsheet".to_owned(),
        options: Default::default(),
        previous: Vec::new(),
    };
    let preview = match folder.run(Job::PreviewSheetValues(source.clone())) {
        Reply::Preview(preview) => preview,
        other => panic!("expected preview, got {other:?}"),
    };
    assert_eq!(preview.tables.len(), 4);
    assert_eq!(preview.tables[0].name, "Orders");
    assert_eq!(preview.tables[1].name, "Custom");
    assert_eq!(
        preview.tables[1].range,
        CellRange {
            first_row: 3,
            last_row: 5,
            first_column: 1,
            last_column: 3,
        }
    );
    assert_eq!(preview.tables[1].header_row, Some(3));
    assert_eq!(preview.tables[2].name, "Custom (2)");
    assert_eq!(preview.tables[3].name, "Custom (3)");

    let imported = match folder.run(Job::ImportSheetValues {
        source,
        out: folder.path().join("work/out"),
    }) {
        Reply::Imported(tables) => tables,
        other => panic!("expected imported, got {other:?}"),
    };
    assert_eq!(imported.len(), 4);

    let custom1 = folder.rows(&imported[1]);
    assert_eq!(column(&custom1, "code"), texts(&["001", "002"]));
    assert_eq!(
        column(&custom1, "day"),
        texts(&["2026-03-25", "2026-03-26"])
    );
    assert_eq!(column(&custom1, "note"), texts(&["Vở ô ly", "Bút bi"]));
}

#[test]
fn empty_sheet_values_returns_file_empty() {
    let folder = Folder::new();
    let payload = json!({
        "sheets": [
            { "name": "Blank", "rows": [[null, "  "], []] }
        ]
    });
    let input = folder.file(
        "empty.json",
        serde_json::to_vec(&payload).unwrap().as_slice(),
    );
    let source = SheetValuesSource {
        input,
        name: "Empty".to_owned(),
        options: Default::default(),
        previous: Vec::new(),
    };
    match folder.run(Job::PreviewSheetValues(source)) {
        Reply::File(error) => assert_eq!(error.code, FileErrorCode::FileEmpty),
        other => panic!("expected FileEmpty, got {other:?}"),
    }
}
