//! A query in the worker reads the files of its job and nothing else: not another project, not a
//! secret, not the network.

mod support;

use std::{fs, net::TcpListener, path::Path};

use data2dash_protocol::{
    files::FileFormat,
    worker::{Job, Param, Reply, Rows, TableFile},
};
use support::{Folder, source};

fn query(folder: &Folder, tables: &[TableFile], sql: &str) -> Reply {
    folder.run(Job::Query {
        tables: tables.to_vec(),
        sql: sql.to_owned(),
        params: Vec::<Param>::new(),
        max_rows: 100,
        max_bytes: 1024 * 1024,
    })
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.display())
}

fn imported(folder: &Folder, csv: &[u8]) -> TableFile {
    let file = folder.file("a.csv", csv);
    let tables = folder.import(source(file, FileFormat::Csv));
    folder.imported(&tables[0])
}

#[test]
fn a_query_reads_its_tables_and_stops_at_its_limits() {
    let folder = Folder::new();
    let table = imported(&folder, b"n\n3\n1\n2\n");
    let reply = folder.run(Job::Query {
        tables: vec![table],
        sql: "SELECT n FROM upload WHERE n > ? ORDER BY n".to_owned(),
        params: vec![Param::Int64(0)],
        max_rows: 2,
        max_bytes: 1024,
    });
    let Reply::Rows(Rows { rows, cut, .. }) = reply else {
        panic!("no rows: {reply:?}");
    };
    assert_eq!(rows, [[Some("1".to_owned())], [Some("2".to_owned())]]);
    assert_eq!(cut, Some(data2dash_protocol::worker::Cut::Rows));
}

/// The guard of the runner would refuse most of these. The worker must hold without it.
#[test]
fn a_query_cannot_leave_its_job() {
    let folder = Folder::new();
    let table = imported(&folder, b"n\n1\n");

    let other = Folder::new();
    let other_table = imported(&other, b"secret\nabc\n");
    let secret = other.file("secrets.key", b"not-a-real-secret");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/a.csv", listener.local_addr().unwrap());
    let written = folder.path().join("work/out/leak.csv");

    let attempts = [
        format!("SELECT * FROM read_parquet({})", quoted(&other_table.path)),
        format!("SELECT * FROM {}", quoted(&other_table.path)),
        format!("SELECT * FROM read_csv({})", quoted(&secret)),
        format!("SELECT * FROM read_text({})", quoted(&secret)),
        format!("SELECT * FROM read_blob({})", quoted(&secret)),
        "SELECT * FROM read_text('/etc/passwd')".to_owned(),
        "SELECT * FROM glob('/**')".to_owned(),
        format!("SELECT * FROM read_csv('{url}')"),
        format!("SELECT * FROM read_parquet('{url}')"),
        format!("ATTACH {} AS other", quoted(&secret)),
        "INSTALL httpfs".to_owned(),
        "LOAD httpfs".to_owned(),
        "SET enable_external_access = true".to_owned(),
        "SET allowed_directories = ['/']".to_owned(),
        "RESET lock_configuration".to_owned(),
        format!(
            "COPY upload TO {}",
            quoted(&other.path().join("work/out/x.csv"))
        ),
    ];
    for sql in &attempts {
        match query(&folder, std::slice::from_ref(&table), sql) {
            Reply::Query(message) => {
                assert!(!message.contains("not-a-real-secret"), "{sql}: {message}");
            }
            // `glob` lists only what the job may see, which is nothing outside it.
            Reply::Rows(Rows { rows, .. }) if sql.contains("glob") => {
                let seen = format!("{rows:?}");
                assert!(!seen.contains("secrets.key"), "{sql}: {seen}");
                assert!(!seen.contains("/etc/passwd"), "{sql}: {seen}");
            }
            reply => panic!("{sql} was not refused: {reply:?}"),
        }
    }
    assert!(listener.accept().is_err(), "a connection was opened");
    assert!(!other.path().join("work/out/x.csv").exists());
    assert!(!written.exists());
    assert_eq!(fs::read(&secret).unwrap(), b"not-a-real-secret");
}

/// The operating system holds too, without DuckDB. The test runs itself again as the process to be
/// locked, because the lock cannot be taken back.
#[test]
fn the_locked_process_has_no_files_and_no_network() {
    const TARGET: &str = "D2D_TEST_LOCKED_FOLDER";
    if let Ok(folder) = std::env::var(TARGET) {
        let folder = Path::new(&folder);
        let allowed = folder.join("data/allowed");
        data2dash_worker::sandbox::restrict(&[&allowed], &[&folder.join("work")]).unwrap();

        assert_eq!(fs::read(&allowed).unwrap(), b"allowed");
        fs::write(folder.join("work/written"), b"x").unwrap();
        for refused in [folder.join("data/other"), "/etc/passwd".into()] {
            let error = fs::read(&refused).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        }
        assert!(fs::write(folder.join("data/new"), b"x").is_err());
        let error = TcpListener::bind("127.0.0.1:0").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(std::net::UdpSocket::bind("127.0.0.1:0").is_err());
        return;
    }
    let folder = Folder::new();
    folder.file("allowed", b"allowed");
    folder.file("other", b"other");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "the_locked_process_has_no_files_and_no_network"])
        .env(TARGET, folder.path())
        .status()
        .unwrap();
    assert!(status.success());
}
