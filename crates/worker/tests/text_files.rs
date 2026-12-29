//! CSV and TSV: encodings, delimiters, types and corrections.

mod support;

use data2dash_protocol::{
    files::{
        CellRange, ColumnChoice, ColumnIssue, ColumnType, DateOrder, FileErrorCode, FileFormat,
        TableChoice, TextEncoding,
    },
    worker::{Job, Reply},
};
use support::{Folder, column, source, texts};

const VIETNAMESE: &str = "tên,thành phố\nNguyễn Thị Hằng,Đà Nẵng\nTrần Văn Đức,Huế\n";

#[test]
fn leading_zeros_stay_text_and_numbers_become_numbers() {
    let folder = Folder::new();
    let file = folder.file(
        "a.csv",
        b"code,phone,amount,price,active\n007,0900000001,5,1.50,true\n042,0900000002,-12,22,false\n",
    );
    let tables = folder.import(source(file, FileFormat::Csv));

    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].name, "upload");
    assert_eq!(tables[0].row_count, 2);
    let types: Vec<&str> = tables[0]
        .columns
        .iter()
        .map(|column| column.data_type.as_str())
        .collect();
    assert_eq!(
        types,
        ["VARCHAR", "VARCHAR", "BIGINT", "DECIMAL(18,2)", "BOOLEAN"]
    );
    let rows = folder.rows(&tables[0]);
    assert_eq!(column(&rows, "code"), texts(&["007", "042"]));
    assert_eq!(column(&rows, "phone"), texts(&["0900000001", "0900000002"]));
    assert_eq!(column(&rows, "price"), texts(&["1.50", "22.00"]));
}

/// The bytes of a text in Windows-1258. It has the vowels with their marks, and writes most tones
/// as a combining character after them.
fn windows_1258(text: &str) -> Vec<u8> {
    const TONES: [(char, &str); 8] = [
        ('ố', "ô\u{301}"),
        ('ễ', "ê\u{303}"),
        ('ị', "i\u{323}"),
        ('ằ', "ă\u{300}"),
        ('ẵ', "ă\u{303}"),
        ('ầ', "â\u{300}"),
        ('ứ', "ư\u{301}"),
        ('ế', "ê\u{301}"),
    ];
    let mut decomposed = text.to_owned();
    for (precomposed, parts) in TONES {
        decomposed = decomposed.replace(precomposed, parts);
    }
    let (bytes, _, unmappable) = encoding_rs::WINDOWS_1258.encode(&decomposed);
    assert!(!unmappable, "the test text does not fit Windows-1258");
    bytes.into_owned()
}

#[test]
fn vietnamese_text_survives_utf8_utf16_and_windows_1258() {
    let utf8 = VIETNAMESE.as_bytes().to_vec();
    let with_bom = [b"\xEF\xBB\xBF".as_slice(), &utf8].concat();
    let utf16: Vec<u8> = std::iter::once(0xFEFF)
        .chain(VIETNAMESE.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    let utf16_be: Vec<u8> = std::iter::once(0xFEFF)
        .chain(VIETNAMESE.encode_utf16())
        .flat_map(u16::to_be_bytes)
        .collect();
    for (bytes, encoding) in [
        (utf8, TextEncoding::Utf8),
        (with_bom, TextEncoding::Utf8),
        (utf16, TextEncoding::Utf16Le),
        (utf16_be, TextEncoding::Utf16Be),
        (windows_1258(VIETNAMESE), TextEncoding::Windows1258),
    ] {
        let folder = Folder::new();
        let file = folder.file("a.csv", &bytes);
        let preview = folder.preview(source(file.clone(), FileFormat::Csv));
        assert_eq!(preview.encoding, Some(encoding));
        let tables = folder.import(source(file, FileFormat::Csv));
        let rows = folder.rows(&tables[0]);
        assert_eq!(
            column(&rows, "tên"),
            texts(&["Nguyễn Thị Hằng", "Trần Văn Đức"]),
            "{encoding:?}"
        );
        assert_eq!(column(&rows, "thành phố"), texts(&["Đà Nẵng", "Huế"]));
    }
}

#[test]
fn finds_the_delimiter() {
    for (text, delimiter, format) in [
        ("a;b\n1,5;x\n", ";", FileFormat::Csv),
        ("a\tb\n1\tx\n", "\t", FileFormat::Tsv),
        ("a|b\n1|x\n", "|", FileFormat::Csv),
        ("a,b\n\"1;2;3\",x\n", ",", FileFormat::Csv),
    ] {
        let folder = Folder::new();
        let file = folder.file("a.csv", text.as_bytes());
        let preview = folder.preview(source(file, format));
        assert_eq!(preview.delimiter.as_deref(), Some(delimiter), "{text:?}");
        assert_eq!(preview.tables[0].columns.len(), 2);
    }
}

#[test]
fn shows_mixed_and_ambiguous_dates_for_correction() {
    let folder = Folder::new();
    let text = "iso,dmy,mixed,both\n\
                2026-01-31,31/01/2026,2026-01-31,01/02/2026\n\
                2026-02-01,01/02/2026,31/01/2026,03/04/2026\n";
    let file = folder.file("a.csv", text.as_bytes());
    let preview = folder.preview(source(file.clone(), FileFormat::Csv));
    let columns = &preview.tables[0].columns;
    let date = |order| Some(ColumnType::Date { order });
    assert_eq!(columns[0].column_type, date(DateOrder::Dmy));
    assert_eq!(columns[0].issue, None);
    assert_eq!(columns[1].column_type, date(DateOrder::Dmy));
    assert_eq!(columns[1].issue, None);
    assert_eq!(columns[2].column_type, Some(ColumnType::Text));
    assert_eq!(columns[2].issue, Some(ColumnIssue::MixedDates));
    assert_eq!(columns[3].column_type, Some(ColumnType::Text));
    assert_eq!(columns[3].issue, Some(ColumnIssue::AmbiguousDates));

    // Nothing is lost without a correction.
    let tables = folder.import(source(file.clone(), FileFormat::Csv));
    let rows = folder.rows(&tables[0]);
    assert_eq!(column(&rows, "mixed"), texts(&["2026-01-31", "31/01/2026"]));
    assert_eq!(column(&rows, "dmy"), texts(&["2026-01-31", "2026-02-01"]));

    // The user says that the day is first.
    let mut corrected = source(file, FileFormat::Csv);
    corrected.options.tables = vec![TableChoice {
        columns: vec![
            ColumnChoice {
                column: 3,
                column_type: ColumnType::Date {
                    order: DateOrder::Dmy,
                },
            },
            ColumnChoice {
                column: 4,
                column_type: ColumnType::Date {
                    order: DateOrder::Mdy,
                },
            },
        ],
        ..tables[0].choice.clone()
    }];
    let tables = folder.import(corrected);
    let rows = folder.rows(&tables[0]);
    assert_eq!(column(&rows, "mixed"), texts(&["2026-01-31", "2026-01-31"]));
    assert_eq!(column(&rows, "both"), texts(&["2026-01-02", "2026-03-04"]));
}

#[test]
fn reads_times_of_day_and_every_separator_of_a_date() {
    let folder = Folder::new();
    let text = "local,iso,mixed_marks\n\
                31.01.2026 10:30,2026/01/31T10:30:00,31/01-2026\n\
                1-2-2026 08:05:09,2026-02-01 08:05:09.5,01/02-2026\n";
    let file = folder.file("a.csv", text.as_bytes());
    let preview = folder.preview(source(file.clone(), FileFormat::Csv));
    let columns = &preview.tables[0].columns;
    let timestamp = Some(ColumnType::Timestamp {
        order: DateOrder::Dmy,
    });
    assert_eq!(columns[0].column_type, timestamp);
    assert_eq!(columns[1].column_type, timestamp);
    // Two different marks in one date are no date.
    assert_eq!(columns[2].column_type, Some(ColumnType::Text));

    let tables = folder.import(source(file, FileFormat::Csv));
    let rows = folder.rows(&tables[0]);
    assert_eq!(
        column(&rows, "local"),
        texts(&["2026-01-31T10:30:00", "2026-02-01T08:05:09"])
    );
    assert_eq!(
        column(&rows, "iso"),
        texts(&["2026-01-31T10:30:00", "2026-02-01T08:05:09.500"])
    );
}

#[test]
fn refuses_a_type_that_would_empty_values() {
    let folder = Folder::new();
    let file = folder.file("a.csv", b"n\n1\ntwo\n3\n");
    let mut chosen = source(file, FileFormat::Csv);
    chosen.options.tables = vec![TableChoice {
        name: "numbers".to_owned(),
        sheet: None,
        range: CellRange {
            first_row: 1,
            last_row: 4,
            first_column: 1,
            last_column: 1,
        },
        header_row: Some(1),
        columns: vec![ColumnChoice {
            column: 1,
            column_type: ColumnType::Integer,
        }],
    }];
    let preview = folder.preview(chosen.clone());
    assert_eq!(preview.tables[0].columns[0].invalid_count, 1);
    assert_eq!(preview.tables[0].columns[0].invalid_examples, ["two"]);

    let out = folder.path().join("work/out");
    let reply = folder.run(Job::Import {
        source: chosen,
        out: out.clone(),
    });
    let Reply::File(error) = reply else {
        panic!("imported anyway: {reply:?}");
    };
    assert_eq!(error.code, FileErrorCode::ValuesDoNotFit);
    assert_eq!(error.column.as_deref(), Some("n"));
    assert_eq!(error.count, Some(1));
    assert_eq!(std::fs::read_dir(out).unwrap().count(), 0);
}

#[test]
fn a_range_and_a_header_row_can_be_chosen() {
    let folder = Folder::new();
    let file = folder.file("a.csv", b"Report,\n,\nname,qty\nbolt,4\nnut,9\n");
    let mut chosen = source(file, FileFormat::Csv);
    chosen.options.tables = vec![TableChoice {
        name: "parts".to_owned(),
        sheet: None,
        range: CellRange {
            first_row: 4,
            last_row: 5,
            first_column: 1,
            last_column: 2,
        },
        header_row: None,
        columns: Vec::new(),
    }];
    let tables = folder.import(chosen);
    let rows = folder.rows(&tables[0]);
    assert_eq!(column(&rows, "column_1"), texts(&["bolt", "nut"]));
    assert_eq!(column(&rows, "column_2"), texts(&["4", "9"]));
}
