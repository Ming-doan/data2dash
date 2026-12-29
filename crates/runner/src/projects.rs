//! Persistent per-project Linux GID allocation and directory preparation.

use std::{
    fs::{self, DirBuilder, OpenOptions, Permissions},
    io,
    ops::RangeInclusive,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use crate::{
    launcher::ids::{
        IdError, PROJECT_GID_MAX, PROJECT_GID_MIN, ResolvedIds, is_gid_used, read_host_used_gids,
    },
    layout::DataLayout,
};

const DB_FILE: &str = "projects.db";
const FILE_MODE: u32 = 0o600;

/// Prepared project directories and assigned Linux GID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectDir {
    pub project_id: Uuid,
    pub gid: u32,
    pub root: PathBuf,
    pub data: PathBuf,
    pub work: PathBuf,
}

/// Errors from [`ProjectRegistry`].
#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error("cannot access {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("project registry database operation failed")]
    Database,
    #[error("project GID pool ({min}..={max}) is exhausted")]
    GidPoolExhausted { min: u32, max: u32 },
    #[error("cannot resolve host identities: {0}")]
    Identity(#[from] IdError),
    #[error("project directory helper {} failed: {message}", helper.display())]
    Helper { helper: PathBuf, message: String },
}

/// Maps project UUIDs to persistent Linux GIDs in `$D2D_DATA_DIR/state/projects.db`.
pub struct ProjectRegistry {
    layout: DataLayout,
    helper: Option<PathBuf>,
    gid_min: u32,
    gid_max: u32,
    check_host_gids: bool,
    conn: Mutex<Connection>,
}

impl ProjectRegistry {
    /// Opens or initializes `projects.db` inside `layout.state_dir()`.
    pub fn open(layout: &DataLayout, helper: Option<PathBuf>) -> Result<Self, ProjectError> {
        let (gid_min, gid_max, check_host_gids) = if helper.is_some() {
            let ids = ResolvedIds::resolve()?;
            (ids.project_gid_min, ids.project_gid_max, true)
        } else {
            (PROJECT_GID_MIN, PROJECT_GID_MAX, false)
        };

        let state_dir = layout.state_dir();
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&state_dir)
            .map_err(|source| io_err(&state_dir, source))?;

        let db_path = state_dir.join(DB_FILE);
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(FILE_MODE)
            .open(&db_path)
            .map_err(|source| io_err(&db_path, source))?;

        let mode = fs::metadata(&db_path)
            .map_err(|source| io_err(&db_path, source))?
            .permissions()
            .mode()
            & 0o777;
        if mode != FILE_MODE {
            if mode & 0o077 != 0 {
                tracing::warn!(path = %db_path.display(), "tightening permissions on project registry");
            }
            fs::set_permissions(&db_path, Permissions::from_mode(FILE_MODE))
                .map_err(|source| io_err(&db_path, source))?;
        }

        let mut conn = Connection::open(&db_path).map_err(|_| ProjectError::Database)?;
        conn.execute_batch(
            "
            PRAGMA busy_timeout = 5000;
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            ",
        )
        .map_err(|_| ProjectError::Database)?;
        migrate(&mut conn)?;

        Ok(Self {
            layout: layout.clone(),
            helper,
            gid_min,
            gid_max,
            check_host_gids,
            conn: Mutex::new(conn),
        })
    }

    /// Idempotently allocates a persistent GID for `project_id` and prepares `data/` + `work/`.
    pub fn ensure(&self, project_id: Uuid) -> Result<ProjectDir, ProjectError> {
        let used = if self.check_host_gids {
            read_host_used_gids()?
        } else {
            Vec::new()
        };
        let gid = self.allocate_gid(project_id, self.gid_min, self.gid_max, &used)?;
        self.prepare_dirs(project_id, gid)?;
        Ok(self.project_dir(project_id, gid))
    }

    /// Looks up an already-registered project without creating directories.
    pub fn get(&self, project_id: Uuid) -> Result<Option<ProjectDir>, ProjectError> {
        let id_str = project_id.to_string();
        let conn = self.conn.lock().map_err(|_| ProjectError::Database)?;
        let gid: Option<u32> = conn
            .query_row(
                "SELECT gid FROM projects WHERE project_id = ?1",
                params![id_str],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| ProjectError::Database)?;
        Ok(gid.map(|gid| self.project_dir(project_id, gid)))
    }

    fn project_dir(&self, project_id: Uuid, gid: u32) -> ProjectDir {
        let root = self.layout.projects_dir().join(project_id.to_string());
        ProjectDir {
            project_id,
            gid,
            data: root.join("data"),
            work: root.join("work"),
            root,
        }
    }

    fn allocate_gid(
        &self,
        project_id: Uuid,
        min_gid: u32,
        max_gid: u32,
        used_gids: &[RangeInclusive<u32>],
    ) -> Result<u32, ProjectError> {
        let id_str = project_id.to_string();
        let mut conn = self.conn.lock().map_err(|_| ProjectError::Database)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ProjectError::Database)?;

        if let Some(existing) = tx
            .query_row(
                "SELECT gid FROM projects WHERE project_id = ?1",
                params![id_str],
                |row| row.get::<_, u32>(0),
            )
            .optional()
            .map_err(|_| ProjectError::Database)?
        {
            return Ok(existing);
        }

        let max_existing: Option<u32> = tx
            .query_row("SELECT MAX(gid) FROM projects", [], |row| row.get(0))
            .map_err(|_| ProjectError::Database)?;
        let mut next = match max_existing {
            None => min_gid,
            Some(max) => max.max(min_gid.saturating_sub(1)).saturating_add(1),
        };
        while next <= max_gid && is_gid_used(next, used_gids) {
            next = next.saturating_add(1);
        }
        if next > max_gid {
            return Err(ProjectError::GidPoolExhausted {
                min: min_gid,
                max: max_gid,
            });
        }

        tx.execute(
            "INSERT INTO projects (project_id, gid) VALUES (?1, ?2)",
            params![id_str, next],
        )
        .map_err(|_| ProjectError::Database)?;
        tx.commit().map_err(|_| ProjectError::Database)?;
        Ok(next)
    }

    fn prepare_dirs(&self, project_id: Uuid, gid: u32) -> Result<(), ProjectError> {
        if let Some(helper_path) = &self.helper {
            let output = Command::new(helper_path)
                .arg("prepare-project")
                .arg(self.layout.root())
                .arg(project_id.to_string())
                .arg(gid.to_string())
                .output()
                .map_err(|source| io_err(helper_path, source))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                let message = if stderr.is_empty() {
                    format!("exit status {}", output.status)
                } else {
                    stderr
                };
                return Err(ProjectError::Helper {
                    helper: helper_path.clone(),
                    message,
                });
            }
            return Ok(());
        }

        let dir = self.project_dir(project_id, gid);
        ensure_dir(&dir.root, 0o750)?;
        ensure_dir(&dir.data, 0o2750)?;
        ensure_dir(&dir.work, 0o2770)?;
        Ok(())
    }
}

fn migrate(conn: &mut Connection) -> Result<(), ProjectError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| ProjectError::Database)?;
    let version: u32 = tx
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(|_| ProjectError::Database)?;
    if version == 0 {
        tx.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS projects (
                project_id TEXT PRIMARY KEY,
                gid INTEGER NOT NULL UNIQUE
            ) STRICT;
            PRAGMA user_version = 1;
            ",
        )
        .map_err(|_| ProjectError::Database)?;
    }
    tx.commit().map_err(|_| ProjectError::Database)
}

fn ensure_dir(path: &Path, mode: u32) -> Result<(), ProjectError> {
    DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(path)
        .map_err(|source| io_err(path, source))?;
    let current = fs::metadata(path)
        .map_err(|source| io_err(path, source))?
        .permissions()
        .mode()
        & 0o7777;
    if current != mode {
        fs::set_permissions(path, Permissions::from_mode(mode))
            .map_err(|source| io_err(path, source))?;
    }
    Ok(())
}

fn io_err(path: &Path, source: io::Error) -> ProjectError {
    ProjectError::Io {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("d2d-projects-test-{}", Uuid::now_v7())))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let empty = self.0.join("agent/empty");
            if empty.exists() {
                let _ = fs::set_permissions(&empty, Permissions::from_mode(0o700));
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn allocates_unique_persistent_gids_and_prepares_directories() {
        let dir = TempDir::new();
        let layout = DataLayout::init(&dir.0, None).unwrap();
        let registry = ProjectRegistry::open(&layout, None).unwrap();

        assert_eq!(mode(&layout.state_dir().join(DB_FILE)), 0o600);

        let p1 = Uuid::now_v7();
        let p2 = Uuid::now_v7();

        let d1 = registry.ensure(p1).unwrap();
        let d2 = registry.ensure(p2).unwrap();
        assert_eq!(d1.gid, PROJECT_GID_MIN);
        assert_eq!(d2.gid, PROJECT_GID_MIN + 1);
        assert_ne!(d1.gid, d2.gid);

        assert_eq!(mode(&d1.root), 0o750);
        assert_eq!(mode(&d1.data), 0o2750);
        assert_eq!(mode(&d1.work), 0o2770);

        // Idempotent ensure + reopen keeps exact same GIDs.
        assert_eq!(registry.ensure(p1).unwrap(), d1);
        drop(registry);

        let reopened = ProjectRegistry::open(&layout, None).unwrap();
        assert_eq!(reopened.get(p1).unwrap(), Some(d1));
        assert_eq!(reopened.get(p2).unwrap(), Some(d2));
        assert_eq!(reopened.get(Uuid::now_v7()).unwrap(), None);
    }

    #[test]
    fn returns_deterministic_error_when_gid_pool_is_exhausted() {
        let dir = TempDir::new();
        let layout = DataLayout::init(&dir.0, None).unwrap();
        let registry = ProjectRegistry::open(&layout, None).unwrap();

        let p1 = Uuid::now_v7();
        let gid = registry
            .allocate_gid(p1, PROJECT_GID_MIN, PROJECT_GID_MIN, &[])
            .unwrap();
        assert_eq!(gid, PROJECT_GID_MIN);

        let p2 = Uuid::now_v7();
        let err = registry
            .allocate_gid(p2, PROJECT_GID_MIN, PROJECT_GID_MIN, &[])
            .unwrap_err();
        assert!(matches!(err, ProjectError::GidPoolExhausted { .. }));
    }

    #[test]
    fn skips_host_used_gids_and_subgid_ranges() {
        let dir = TempDir::new();
        let layout = DataLayout::init(&dir.0, None).unwrap();
        let registry = ProjectRegistry::open(&layout, None).unwrap();

        let used = vec![65536..=65536, 65538..=65540];
        let p1 = Uuid::now_v7();
        let p2 = Uuid::now_v7();

        let g1 = registry.allocate_gid(p1, 65536, 65550, &used).unwrap();
        let g2 = registry.allocate_gid(p2, 65536, 65550, &used).unwrap();
        assert_eq!(g1, 65537);
        assert_eq!(g2, 65541);
    }
}
