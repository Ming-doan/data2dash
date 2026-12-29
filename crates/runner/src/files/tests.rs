use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc};

use data2dash_protocol::files::{FileStatus, PIECE_BYTES};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Files, UNFINISHED_SECONDS, UNUSED_SECONDS, store};
use crate::{layout::DataLayout, projects::ProjectRegistry};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let empty = self.0.join("agent/empty");
        let _ = fs::set_permissions(empty, fs::Permissions::from_mode(0o700));
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn files() -> (Folder, Arc<Files>) {
    let folder = Folder(std::env::temp_dir().join(format!("d2d-files-test-{}", Uuid::now_v7())));
    let layout = DataLayout::init(&folder.0, None).unwrap();
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let files = Files::for_tests(&layout, &projects);
    (folder, files)
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn put(files: &Files, project: Uuid, file: Uuid, index: u32, bytes: &[u8]) -> Result<(), String> {
    files
        .put_piece(project, file, index, &sha256(bytes), bytes)
        .map_err(|failure| failure.code)
}

fn code<T: std::fmt::Debug>(result: Result<T, data2dash_protocol::Failure>) -> String {
    result.unwrap_err().code
}

#[test]
fn a_cut_upload_continues_with_the_missing_pieces() {
    let (_folder, files) = files();
    let project = Uuid::now_v7();
    let size = PIECE_BYTES + 3;
    let first = vec![b'a'; PIECE_BYTES as usize];

    let created = files.create(project, "a.csv", size).unwrap();
    put(&files, project, created.file_id, 0, &first).unwrap();

    let again = files.create(project, "a.csv", size).unwrap();
    assert_eq!(again.file_id, created.file_id);
    assert_eq!(again.status, FileStatus::Uploading);
    assert_eq!(again.pieces.len(), 1);
    assert_eq!(again.pieces[0].sha256, sha256(&first));

    put(&files, project, created.file_id, 1, b"end").unwrap();
    let (state, preview) = files.get(project, created.file_id).unwrap();
    assert_eq!(state.status, FileStatus::Uploaded);
    assert!(preview.is_none());
    let project = files.project(project).unwrap();
    let original = store::dir(&project, created.file_id).join("original.csv");
    assert_eq!(
        fs::read(original).unwrap(),
        [first, b"end".to_vec()].concat()
    );

    // Sent again, for example when the answer was lost.
    put(&files, project.project_id, created.file_id, 1, b"end").unwrap();
    assert_eq!(
        put(&files, project.project_id, created.file_id, 1, b"END"),
        Err("piece_invalid".to_owned())
    );
}

#[test]
fn a_damaged_or_misplaced_piece_is_not_stored() {
    let (_folder, files) = files();
    let project = Uuid::now_v7();
    let file = files.create(project, "a.csv", 3).unwrap().file_id;

    let damaged = files.put_piece(project, file, 0, &sha256(b"abc"), b"abd");
    assert_eq!(code(damaged), "piece_checksum_mismatch");
    for (index, bytes) in [(0, b"ab".as_slice()), (0, b"abcd"), (1, b"abc")] {
        assert_eq!(
            put(&files, project, file, index, bytes),
            Err("piece_invalid".to_owned())
        );
    }
    assert!(files.get(project, file).unwrap().0.pieces.is_empty());

    let other_project = Uuid::now_v7();
    files.create(other_project, "b.csv", 3).unwrap();
    assert_eq!(
        put(&files, other_project, file, 0, b"abc"),
        Err("file_not_found".to_owned())
    );
}

#[test]
fn refuses_names_sizes_and_too_many_uploads() {
    let (_folder, files) = files();
    let project = Uuid::now_v7();
    for (name, size, expected) in [
        ("a.xls", 1, "unsupported_format"),
        ("a.xlsm", 1, "unsupported_format"),
        ("a", 1, "unsupported_format"),
        ("", 1, "file_name_invalid"),
        ("a\n.csv", 1, "file_name_invalid"),
        ("a.csv", 0, "file_empty"),
        ("a.csv", 200 * 1024 * 1024 + 1, "file_too_large"),
    ] {
        assert_eq!(
            code(files.create(project, name, size)),
            expected,
            "{name:?}"
        );
    }
    for number in 0..10 {
        files.create(project, &format!("{number}.csv"), 3).unwrap();
    }
    assert_eq!(code(files.create(project, "11.csv", 3)), "too_many_uploads");
}

#[test]
fn a_name_from_the_browser_is_never_a_path() {
    let (folder, files) = files();
    let project = Uuid::now_v7();
    let file = files
        .create(project, "../../../escape.csv", 3)
        .unwrap()
        .file_id;
    put(&files, project, file, 0, b"abc").unwrap();
    let project = files.project(project).unwrap();
    assert!(store::dir(&project, file).join("original.csv").is_file());
    assert!(!folder.0.join("escape.csv").exists());
    assert!(!folder.0.join("projects/escape.csv").exists());
}

#[test]
fn left_over_uploads_and_unused_files_are_removed() {
    let (_folder, files) = files();
    let project = Uuid::now_v7();
    let unfinished = files.create(project, "a.csv", 3).unwrap().file_id;
    let unused = files.create(project, "b.csv", 3).unwrap().file_id;
    put(&files, project, unused, 0, b"abc").unwrap();
    let used = files.create(project, "c.csv", 3).unwrap().file_id;
    put(&files, project, used, 0, b"abc").unwrap();
    let dir = files.project(project).unwrap();
    files.claim(&dir, used, Uuid::now_v7()).unwrap();
    let exists = |file| files.get(project, file).is_ok();

    files.clean_up(store::now() + UNFINISHED_SECONDS - 60);
    assert!(exists(unfinished) && exists(unused) && exists(used));
    files.clean_up(store::now() + UNFINISHED_SECONDS + 60);
    assert!(!exists(unfinished) && exists(unused) && exists(used));
    files.clean_up(store::now() + UNUSED_SECONDS + 60);
    assert!(!exists(unused) && exists(used));
}

#[test]
fn a_new_file_of_a_source_replaces_the_old_one() {
    let (_folder, files) = files();
    let project = Uuid::now_v7();
    let upload = |name: &str| {
        let file = files.create(project, name, 3).unwrap().file_id;
        put(&files, project, file, 0, b"abc").unwrap();
        file
    };
    let (old, new) = (upload("old.csv"), upload("new.csv"));
    let dir = files.project(project).unwrap();
    let (source, other_source) = (Uuid::now_v7(), Uuid::now_v7());
    files.claim(&dir, old, source).unwrap();
    assert_eq!(code(files.delete(project, old)), "file_in_use");
    let exists = |file| files.get(project, file).is_ok();

    files.claim(&dir, new, source).unwrap();
    assert!(!exists(old) && exists(new));

    // A slow discovery with the old settings must not remove the newer file.
    let newest = upload("newest.csv");
    files.claim(&dir, newest, other_source).unwrap();
    files.claim(&dir, new, other_source).unwrap();
    assert!(exists(newest));

    files.release_source(source).unwrap();
    assert!(exists(new), "the other source uses it");
    files.release_source(other_source).unwrap();
    assert!(!exists(new) && !exists(newest));
}
