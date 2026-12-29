//! Upload, import and replace a file through the API, with a real runner and worker.
//!
//! Needs `data2dash-exec` and the worker to be built, as `cargo test --workspace` does.

mod file_support;
mod runner_support;
mod support;

use axum::http::{Method, StatusCode};
use file_support::{PIECE, Setup, sha256};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// A little more than two pieces.
fn orders() -> Vec<u8> {
    let mut csv = format!("{:<23},{:<30},{:<8}\n", "code", "note", "amount").into_bytes();
    for number in 0..270_000 {
        let line = format!("{number:023},{:<30},{:08}\n", "đơn hàng", number % 100);
        csv.extend_from_slice(line.as_bytes());
    }
    csv
}

fn columns(preview: &Value) -> Vec<(String, String)> {
    preview["tables"][0]["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|column| {
            let text = |key: &str| column[key].as_str().unwrap().to_owned();
            (text("name"), text("data_type"))
        })
        .collect()
}

#[sqlx::test]
async fn an_upload_that_was_cut_continues_and_becomes_a_source(db: PgPool) {
    let setup = Setup::new(db).await;
    let csv = orders();
    let pieces: Vec<&[u8]> = csv.chunks(PIECE).collect();
    assert_eq!(pieces.len(), 3);

    let file = setup.create_file("orders.csv", csv.len()).await;
    let file_id = file["file_id"].as_str().unwrap().to_owned();
    let (status, body) = setup.put(&file_id, 0, pieces[0]).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    // The connection is cut in the middle of the second piece.
    let (status, body) = setup.put_cut(&file_id, 1, pieces[1]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    // A damaged piece.
    let (status, body) = setup
        .put_with(&file_id, 1, pieces[1].to_vec().into(), &sha256(b"other"))
        .await;
    assert_eq!(body["code"], "piece_checksum_mismatch", "{status} {body}");

    let again = setup.create_file("orders.csv", csv.len()).await;
    assert_eq!(again["file_id"], file_id.as_str());
    assert_eq!(again["status"], "uploading");
    assert_eq!(again["pieces"].as_array().unwrap().len(), 1);
    assert_eq!(again["pieces"][0]["sha256"], sha256(pieces[0]));

    for index in [1, 2] {
        let (status, body) = setup.put(&file_id, index, pieces[index]).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    assert_eq!(setup.file(&file_id).await["status"], "uploaded");

    let preview = setup.read(&file_id, "preview", json!({})).await;
    assert_eq!(preview["status"], "previewed", "{preview}");
    let expected = [
        ("code", "VARCHAR"),
        ("note", "VARCHAR"),
        ("amount", "VARCHAR"),
    ]
    .map(|(name, data_type)| (name.to_owned(), data_type.to_owned()));
    // Both numbers have leading zeros.
    assert_eq!(columns(&preview["preview"]), expected);
    assert_eq!(preview["preview"]["tables"][0]["row_count"], 270_000);

    let imported = setup.read(&file_id, "import", json!({})).await;
    assert_eq!(imported["status"], "ready", "{imported}");
}

#[sqlx::test]
async fn replacing_the_file_keeps_descriptions_and_a_failure_keeps_the_old_data(db: PgPool) {
    let setup = Setup::new(db).await;
    let old = setup
        .imported("orders.csv", b"id,amount\n1,10\n2,20\n")
        .await;
    let source = setup.create_source("csv", &old).await;
    let amount = setup.column(source, "amount").await;
    setup.describe(source, amount, "Amount in dong").await;
    let (status, body) = setup
        .request(Method::DELETE, &setup.files_path(&old), None)
        .await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!("file_in_use"))
    );

    // A file that cannot be read never replaces the old one.
    let broken = setup.upload("orders.parquet", b"not a parquet file").await;
    let failed = setup
        .read(&broken, "import", json!({ "replaces": old }))
        .await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"]["code"], "file_corrupted", "{failed}");
    let (status, body) = setup.use_file(source, &broken).await;
    assert_eq!(body["code"], "source_config_invalid", "{status} {body}");
    assert_eq!(
        setup.source(source).await["config"]["file_id"],
        old.as_str()
    );
    assert_eq!(setup.column(source, "amount").await, amount);

    let new = setup
        .upload(
            "march.csv",
            b"amount,id,city\n30,3,Hue\n40,4,Da Nang\n50,5,Hue\n",
        )
        .await;
    let ready = setup.read(&new, "import", json!({ "replaces": old })).await;
    assert_eq!(ready["status"], "ready", "{ready}");
    let (status, body) = setup.use_file(source, &new).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    setup.refresh(source).await;

    // The table kept its name, and the column its description.
    let table = setup.table(source).await;
    assert_eq!(table["name"], "orders");
    assert_eq!(table["row_estimate"], 3);
    let description = setup.description(source, "amount").await;
    assert_eq!(description, "Amount in dong");
    assert_eq!(setup.description(source, "city").await, Value::Null);
    // The replaced file is gone.
    let (status, _) = setup
        .request(Method::GET, &setup.files_path(&old), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The new file goes with its source.
    setup.delete_source(source).await;
    setup.until_gone(&new).await;
}

#[sqlx::test]
async fn only_the_owner_reaches_the_files_of_a_project(db: PgPool) {
    let setup = Setup::new(db).await;
    let file = setup.upload("orders.csv", b"a\n1\n").await;
    let stranger = setup.stranger().await;
    let path = setup.files_path(&file);
    for (method, path, body) in [
        (Method::GET, path.clone(), None),
        (Method::DELETE, path.clone(), None),
        (Method::POST, format!("{path}/preview"), Some(json!({}))),
        (Method::POST, format!("{path}/import"), Some(json!({}))),
        (
            Method::POST,
            path.trim_end_matches(&format!("/{file}")).to_owned(),
            Some(json!({ "name": "a.csv", "size": 4 })),
        ),
    ] {
        let (status, body) = stranger.request(method.clone(), &path, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {body}");
    }
    let other_project = setup.other_project().await;
    let elsewhere = format!("/api/v1/projects/{other_project}/files/{file}");
    let (status, _) = setup.request(Method::GET, &elsewhere, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let unknown = setup.files_path(&Uuid::now_v7().to_string());
    let (status, _) = setup.request(Method::GET, &unknown, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
