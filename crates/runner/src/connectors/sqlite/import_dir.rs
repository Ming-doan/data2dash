//! Safe listing and path resolution for SQLite files inside `/data/import`.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read},
    os::linux::fs::MetadataExt as _,
    path::{Component, Path, PathBuf},
};

use data2dash_protocol::sources::{ConnectorErrorCode, ImportFileEntry, ListImportFilesAnswer};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, openat, statat};

use crate::connectors::ConnectorError;

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const MIN_SQLITE_BYTES: u64 = 100;
const MAX_SCAN_DEPTH: usize = 16;
const MAX_SCAN_ENTRIES: usize = 10_000;
const MAX_PATH_BYTES: usize = 1024;

/// Lists regular files with a SQLite header under `import_dir`, never following symlinks out and
/// never blocking on non-regular files such as FIFOs.
pub fn list_import_files(import_dir: &Path) -> Result<ListImportFilesAnswer, ConnectorError> {
    let root_meta = match fs::metadata(import_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(ListImportFilesAnswer {
                folder_missing: true,
                message_key: Some("connectors.sqlite.import_folder_missing".to_owned()),
                files: Vec::new(),
            });
        }
        Err(_) => {
            return Err(ConnectorError::new(
                ConnectorErrorCode::PathNotAllowed,
                "cannot read the /data/import folder",
            ));
        }
    };
    if !root_meta.is_dir() {
        return Err(ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "/data/import is not a folder",
        ));
    }

    let canonical_root = fs::canonicalize(import_dir).map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "cannot resolve the /data/import folder",
        )
    })?;

    let root_fd = openat(
        rustix::fs::CWD,
        &canonical_root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "cannot open the /data/import folder",
        )
    })?;

    let mut files = Vec::new();
    let mut visited_dirs: HashSet<(u64, u64)> = HashSet::new();
    let mut scanned = 0usize;
    let mut queue = vec![(root_fd, canonical_root, String::new(), 0usize)];

    while let Some((dir_fd, dir_path, rel_prefix, depth)) = queue.pop() {
        let Ok(dir_stat) = rustix::fs::fstat(&dir_fd) else {
            continue;
        };
        if !visited_dirs.insert((dir_stat.st_dev, dir_stat.st_ino)) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir_path) else {
            continue;
        };

        for entry in entries {
            if scanned >= MAX_SCAN_ENTRIES {
                break;
            }
            scanned += 1;

            let Ok(entry) = entry else {
                continue;
            };
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            if name.is_empty()
                || name == "."
                || name == ".."
                || name.contains('\0')
                || name.chars().any(char::is_control)
            {
                continue;
            }

            let Ok(st) = statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };

            let rel_path = if rel_prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{rel_prefix}/{name}")
            };

            match FileType::from_raw_mode(st.st_mode) {
                FileType::Directory => {
                    if depth < MAX_SCAN_DEPTH
                        && let Ok(sub_fd) = openat(
                            &dir_fd,
                            name,
                            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                            Mode::empty(),
                        )
                    {
                        queue.push((sub_fd, dir_path.join(name), rel_path, depth + 1));
                    }
                }
                FileType::RegularFile => {
                    if let Some(size) = inspect_sqlite_header(&dir_fd, name, &st) {
                        files.push(ImportFileEntry {
                            path: rel_path,
                            size,
                        });
                    }
                }
                _ => {
                    // Symlinks, FIFOs, sockets, and devices are never listed.
                }
            }
        }
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(ListImportFilesAnswer {
        folder_missing: false,
        message_key: None,
        files,
    })
}

fn inspect_sqlite_header(dir_fd: &rustix::fd::OwnedFd, name: &str, st: &Stat) -> Option<u64> {
    let size = u64::try_from(st.st_size).ok()?;
    if size < MIN_SQLITE_BYTES {
        return None;
    }
    let fd = openat(
        dir_fd,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let fstat = rustix::fs::fstat(&fd).ok()?;
    if FileType::from_raw_mode(fstat.st_mode) != FileType::RegularFile {
        return None;
    }
    let mut file = File::from(fd);
    let mut header = [0u8; 16];
    read_exact_retry(&mut file, &mut header).ok()?;
    (&header == SQLITE_MAGIC).then_some(size)
}

fn read_exact_retry(file: &mut File, buf: &mut [u8]) -> io::Result<()> {
    let mut offset = 0;
    while offset < buf.len() {
        match file.read(&mut buf[offset..]) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(n) => offset += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// Validates the relative path syntax without doing filesystem I/O.
pub fn validate_relative_path(raw: &str) -> Result<(), ConnectorError> {
    if raw.is_empty()
        || raw.len() > MAX_PATH_BYTES
        || raw.contains('\0')
        || raw.contains('\\')
        || raw.starts_with('/')
        || raw.ends_with('/')
        || raw.chars().any(char::is_control)
    {
        return Err(ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "SQLite path must be a relative path inside /data/import",
        ));
    }

    let mut has_normal = false;
    for component in Path::new(raw).components() {
        match component {
            Component::Normal(seg) if !seg.is_empty() => has_normal = true,
            _ => {
                return Err(ConnectorError::new(
                    ConnectorErrorCode::PathNotAllowed,
                    "SQLite path must not contain '..', '.' or root prefixes",
                ));
            }
        }
    }
    if !has_normal {
        return Err(ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "SQLite path must not be empty",
        ));
    }
    Ok(())
}

/// Resolves `raw_path` fresh inside `import_dir`, refusing symlinks that escape `import_dir`
/// (in either the target or any parent folder) and verifying the opened regular file matches the
/// resolved target without a check-vs-open gap.
pub fn resolve_import_path(
    import_dir: &Path,
    raw_path: &str,
) -> Result<(PathBuf, Vec<PathBuf>), ConnectorError> {
    validate_relative_path(raw_path)?;

    let canonical_root = fs::canonicalize(import_dir).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            ConnectorError::new(
                ConnectorErrorCode::PathNotAllowed,
                "the /data/import folder does not exist on this runner",
            )
        } else {
            ConnectorError::new(
                ConnectorErrorCode::PathNotAllowed,
                "cannot resolve the /data/import folder",
            )
        }
    })?;

    // Check every user-supplied component before canonicalize too, plus canonicalize to catch
    // symlinks leaving `canonical_root` in either a parent folder or the file itself.
    let candidate = canonical_root.join(raw_path);
    let resolved = fs::canonicalize(&candidate).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            ConnectorError::new(
                ConnectorErrorCode::PathNotAllowed,
                "the requested SQLite file was not found in /data/import",
            )
        } else {
            ConnectorError::new(
                ConnectorErrorCode::PathNotAllowed,
                "cannot resolve the requested SQLite path",
            )
        }
    })?;

    if !resolved.starts_with(&canonical_root) || resolved == canonical_root {
        return Err(ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "symbolic links leaving /data/import are not allowed",
        ));
    }

    let rel_resolved = resolved.strip_prefix(&canonical_root).map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "path escapes /data/import",
        )
    })?;

    // Re-open component-by-component with O_NOFOLLOW from `canonical_root` so a concurrent symlink
    // swap between canonicalize and open cannot escape.
    verify_no_symlink_race(&canonical_root, rel_resolved, &resolved)?;

    let mut sidecars = Vec::new();
    let wal = sidecar_path(&resolved, "-wal");
    let shm = sidecar_path(&resolved, "-shm");
    if is_regular_non_symlink_in(&wal, &canonical_root)
        && is_regular_non_symlink_in(&shm, &canonical_root)
    {
        sidecars.push(wal);
        sidecars.push(shm);
    }

    Ok((resolved, sidecars))
}

fn verify_no_symlink_race(
    canonical_root: &Path,
    rel_resolved: &Path,
    resolved: &Path,
) -> Result<(), ConnectorError> {
    let resolved_meta = fs::symlink_metadata(resolved).map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "cannot inspect the resolved SQLite file",
        )
    })?;
    if !resolved_meta.file_type().is_file() {
        return Err(ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "the SQLite path must refer to a regular file",
        ));
    }

    let mut cur_fd = openat(
        rustix::fs::CWD,
        canonical_root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "cannot open the /data/import folder",
        )
    })?;

    let parts: Vec<_> = rel_resolved.components().collect();
    if parts.is_empty() {
        return Err(ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "SQLite path must refer to a file",
        ));
    }

    for part in &parts[..parts.len() - 1] {
        let Component::Normal(seg) = part else {
            return Err(ConnectorError::new(
                ConnectorErrorCode::PathNotAllowed,
                "invalid path component",
            ));
        };
        cur_fd = openat(
            &cur_fd,
            *seg,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| {
            ConnectorError::new(
                ConnectorErrorCode::PathNotAllowed,
                "symbolic links or missing folders in SQLite path are not allowed",
            )
        })?;
    }

    let Component::Normal(leaf) = parts[parts.len() - 1] else {
        return Err(ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "invalid file name",
        ));
    };
    let leaf_fd = openat(
        &cur_fd,
        leaf,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "cannot open the SQLite file without following symbolic links",
        )
    })?;

    let fstat = rustix::fs::fstat(&leaf_fd).map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "cannot stat the SQLite file",
        )
    })?;
    if FileType::from_raw_mode(fstat.st_mode) != FileType::RegularFile {
        return Err(ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "the SQLite path must refer to a regular file",
        ));
    }
    if fstat.st_dev != resolved_meta.st_dev() || fstat.st_ino != resolved_meta.st_ino() {
        return Err(ConnectorError::new(
            ConnectorErrorCode::PathNotAllowed,
            "the SQLite file changed while opening",
        ));
    }

    Ok(())
}

fn sidecar_path(db: &Path, suffix: &str) -> PathBuf {
    let mut os = db.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn is_regular_non_symlink_in(path: &Path, canonical_root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() {
        return false;
    }
    fs::canonicalize(path).is_ok_and(|canon| canon.starts_with(canonical_root))
}
