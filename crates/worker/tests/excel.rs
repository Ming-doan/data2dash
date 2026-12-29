//! Excel: tables on a sheet, cell types, and files that are not what they say.

mod support;

use std::{io::Write, path::PathBuf};

use data2dash_protocol::{
    files::{CellRange, FileErrorCode, FileFormat},
    worker::{Job, Reply},
};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
use support::{Folder, column, source, texts};
use zip::{ZipWriter, write::SimpleFileOptions};

/// A title, an empty row, a table, an empty row and a second table, as people make them.
fn two_tables(folder: &Folder) -> PathBuf {
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Sales").unwrap();
    sheet.write(0, 0, "Sales report 2026").unwrap();
    let rows = [("item", "qty"), ("Bút bi", "3"), ("Vở ô ly", "10")];
    for (row, (item, qty)) in (2..).zip(rows) {
        sheet.write(row, 0, item).unwrap();
        match qty.parse::<u32>() {
            Ok(number) => sheet.write(row, 1, number).unwrap(),
            Err(_) => sheet.write(row, 1, qty).unwrap(),
        };
    }
    sheet.write(6, 0, "code").unwrap();
    sheet.write(6, 1, "day").unwrap();
    sheet.write(6, 2, "open").unwrap();
    let day = Format::new().set_num_format("dd/mm/yyyy");
    for (row, code, date, open) in [(7, "001", 5, true), (8, "002", 6, false)] {
        sheet.write(row, 0, code).unwrap();
        let date = ExcelDateTime::from_ymd(2026, 3, date).unwrap();
        sheet.write_with_format(row, 1, &date, &day).unwrap();
        sheet.write(row, 2, open).unwrap();
    }
    let path = folder.path().join("data/a.xlsx");
    workbook.save(&path).unwrap();
    path
}

#[test]
fn a_title_row_and_two_tables_give_two_tables() {
    let folder = Folder::new();
    let file = two_tables(&folder);
    let preview = folder.preview(source(file.clone(), FileFormat::Excel));

    let ranges: Vec<CellRange> = preview.tables.iter().map(|table| table.range).collect();
    let range = |first_row, last_row, last_column| CellRange {
        first_row,
        last_row,
        first_column: 1,
        last_column,
    };
    assert_eq!(ranges, [range(3, 5, 2), range(7, 9, 3)]);
    assert_eq!(preview.tables[0].header_row, Some(3));
    assert_eq!(preview.tables[1].header_row, Some(7));
    assert_eq!(
        preview.sheets[0].head[0][0].as_deref(),
        Some("Sales report 2026")
    );

    let tables = folder.import(source(file, FileFormat::Excel));
    let names: Vec<&str> = tables.iter().map(|table| table.name.as_str()).collect();
    assert_eq!(names, ["Sales", "Sales (2)"]);
    let first = folder.rows(&tables[0]);
    assert_eq!(column(&first, "item"), texts(&["Bút bi", "Vở ô ly"]));
    assert_eq!(column(&first, "qty"), texts(&["3", "10"]));
    let second = folder.rows(&tables[1]);
    assert_eq!(column(&second, "code"), texts(&["001", "002"]));
    assert_eq!(column(&second, "day"), texts(&["2026-03-05", "2026-03-06"]));
    assert_eq!(column(&second, "open"), texts(&["true", "false"]));
    let types: Vec<&str> = tables[1]
        .columns
        .iter()
        .map(|column| column.data_type.as_str())
        .collect();
    assert_eq!(types, ["VARCHAR", "DATE", "BOOLEAN"]);
}

fn refused(folder: &Folder, file: PathBuf) -> FileErrorCode {
    match folder.run(Job::Preview(source(file, FileFormat::Excel))) {
        Reply::File(error) => error.code,
        other => panic!("not refused: {other:?}"),
    }
}

fn archive(folder: &Folder, parts: &[(&str, u64)]) -> PathBuf {
    let path = folder.path().join("data/a.xlsx");
    let mut zip = ZipWriter::new(std::fs::File::create(&path).unwrap());
    let options = SimpleFileOptions::default();
    let zeros = vec![0; 1024 * 1024];
    for (name, mebibytes) in parts {
        zip.start_file(*name, options).unwrap();
        for _ in 0..*mebibytes {
            zip.write_all(&zeros).unwrap();
        }
    }
    zip.finish().unwrap();
    path
}

#[test]
fn refuses_a_file_that_unpacks_to_too_much() {
    let folder = Folder::new();
    let file = archive(&folder, &[("xl/worksheets/sheet1.xml", 1025)]);
    assert!(std::fs::metadata(&file).unwrap().len() < 8 * 1024 * 1024);
    assert_eq!(refused(&folder, file), FileErrorCode::UnpackedTooLarge);
}

#[test]
fn refuses_macros_and_files_that_are_no_workbook() {
    let folder = Folder::new();
    for part in ["xl/vbaProject.bin", "xl/VBAProject.bin"] {
        let file = archive(&folder, &[(part, 0)]);
        assert_eq!(refused(&folder, file), FileErrorCode::UnsupportedFormat);
    }

    let file = folder.file("b.xlsx", b"name,qty\nbolt,4\n");
    assert_eq!(refused(&folder, file), FileErrorCode::FileCorrupted);
}

#[test]
fn refuses_a_table_with_too_many_columns() {
    let folder = Folder::new();
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    for column in 0..1001 {
        sheet.write(0, column, "name").unwrap();
        sheet.write(1, column, 1).unwrap();
    }
    let file = folder.path().join("data/a.xlsx");
    workbook.save(&file).unwrap();

    assert_eq!(
        refused(&folder, file.clone()),
        FileErrorCode::TooManyColumns
    );
    let job = Job::Import {
        source: source(file, FileFormat::Excel),
        out: folder.path().join("work/out"),
    };
    match folder.run(job) {
        Reply::File(error) => assert_eq!(error.code, FileErrorCode::TooManyColumns),
        other => panic!("not refused: {other:?}"),
    }
}
