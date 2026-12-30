//! Runner data-volume directory layout and permission enforcement.

use std::{
    fs::{self, DirBuilder, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};

/// The file that marks a data folder as ours. The image has it too, so Docker copies it into
/// each new volume.
pub const MARKER: &str = ".data2dash-runner";
/// Canonical text written inside [`MARKER`].
pub const MARKER_TEXT: &str =
    "This folder belongs to a Data2Dash runner. Do not delete this file.\n";

/// Errors initializing or repairing the data folder layout.
#[derive(Debug, thiserror::Error)]
pub enum LayoutError {
    #[error(
        "{} has files that do not belong to a Data2Dash runner. Nothing was changed. Use a new \
         or empty folder",
        .0.display()
    )]
    Foreign(PathBuf),
    #[error("cannot prepare directory {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("layout helper {} failed: {message}", helper.display())]
    Helper { helper: PathBuf, message: String },
}

/// Checks that `root` is new, empty or marked, before anything in it is changed.
pub fn check_owned(root: &Path) -> Result<(), LayoutError> {
    if fs::symlink_metadata(root.join(MARKER)).is_ok_and(|file| file.is_file()) {
        return Ok(());
    }
    let failed = |source| LayoutError::Io {
        path: root.to_owned(),
        source,
    };
    match fs::read_dir(root) {
        Ok(mut entries) => match entries.next() {
            None => Ok(()),
            Some(Ok(_)) => Err(LayoutError::Foreign(root.to_owned())),
            Some(Err(source)) => Err(failed(source)),
        },
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(failed(source)),
    }
}

/// Marks `root` as ours, after [`check_owned`].
pub fn mark(root: &Path) -> Result<(), LayoutError> {
    let path = root.join(MARKER);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => return Ok(()),
        Ok(_) => return Err(LayoutError::Foreign(root.to_owned())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(LayoutError::Io { path, source }),
    }
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    match opts.open(&path) {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(MARKER_TEXT.as_bytes())
                .map_err(|source| LayoutError::Io { path, source })
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
                Ok(())
            } else {
                Err(LayoutError::Foreign(root.to_owned()))
            }
        }
        Err(source) => Err(LayoutError::Io { path, source }),
    }
}

/// Canonical folder layout under `D2D_DATA_DIR`.
#[derive(Clone, Debug)]
pub struct DataLayout {
    root: PathBuf,
}

impl DataLayout {
    /// Creates or repairs the directory layout under `root`, which must be new, empty or marked.
    ///
    /// When `helper` is `Some`, delegates ownership and permission setup to `data2dash-exec
    /// init-layout` so `agent/` and `agent/empty/` get their separated UID/GID ownership.
    pub fn init(root: &Path, helper: Option<&Path>) -> Result<Self, LayoutError> {
        if let Some(helper_path) = helper {
            let output = Command::new(helper_path)
                .arg("init-layout")
                .arg(root)
                .output()
                .map_err(|source| LayoutError::Io {
                    path: helper_path.to_owned(),
                    source,
                })?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                let message = if stderr.is_empty() {
                    format!("exit status {}", output.status)
                } else {
                    stderr
                };
                return Err(LayoutError::Helper {
                    helper: helper_path.to_owned(),
                    message,
                });
            }
            return Ok(Self {
                root: root.to_owned(),
            });
        }

        let layout = Self {
            root: root.to_owned(),
        };
        check_owned(root)?;
        ensure_dir(layout.root(), 0o711)?;
        mark(root)?;
        ensure_dir(&layout.secrets_dir(), 0o700)?;
        ensure_dir(&layout.state_dir(), 0o700)?;
        ensure_dir(&layout.projects_dir(), 0o711)?;
        ensure_dir(&layout.agent_dir(), 0o750)?;
        ensure_dir(&layout.agent_bin_dir(), 0o700)?;
        ensure_dir(&layout.agent_home_dir(), 0o700)?;
        ensure_dir(&layout.agent_tmp_dir(), 0o700)?;
        ensure_dir(&layout.agent_mcp_dir(), 0o750)?;
        ensure_dir(&layout.agent_empty_dir(), 0o550)?;
        Ok(layout)
    }

    #[must_use]
    pub fn from_root(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn secrets_dir(&self) -> PathBuf {
        self.root.join("secrets")
    }

    #[must_use]
    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    #[must_use]
    pub fn results_dir(&self) -> PathBuf {
        self.state_dir().join("results")
    }

    #[must_use]
    pub fn projects_dir(&self) -> PathBuf {
        self.root.join("projects")
    }

    #[must_use]
    pub fn agent_dir(&self) -> PathBuf {
        self.root.join("agent")
    }

    #[must_use]
    pub fn agent_bin_dir(&self) -> PathBuf {
        self.agent_dir().join("bin")
    }

    #[must_use]
    pub fn agent_home_dir(&self) -> PathBuf {
        self.agent_dir().join("home")
    }

    #[must_use]
    pub fn agent_tmp_dir(&self) -> PathBuf {
        self.agent_dir().join("tmp")
    }

    #[must_use]
    pub fn agent_mcp_dir(&self) -> PathBuf {
        self.agent_dir().join("mcp")
    }

    #[must_use]
    pub fn agent_empty_dir(&self) -> PathBuf {
        self.agent_dir().join("empty")
    }
}

fn ensure_dir(path: &Path, mode: u32) -> Result<(), LayoutError> {
    DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(path)
        .map_err(|source| LayoutError::Io {
            path: path.to_owned(),
            source,
        })?;
    let current = fs::metadata(path)
        .map_err(|source| LayoutError::Io {
            path: path.to_owned(),
            source,
        })?
        .permissions()
        .mode()
        & 0o7777;
    if current != mode {
        fs::set_permissions(path, Permissions::from_mode(mode)).map_err(|source| {
            LayoutError::Io {
                path: path.to_owned(),
                source,
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use uuid::Uuid;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("d2d-layout-test-{}", Uuid::now_v7())))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // Restore write bits on agent/empty before recursive removal.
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
    fn a_folder_with_other_files_is_refused_and_stays_as_it_is() {
        let dir = TempDir::new();
        let file = dir.0.join("projects/thesis.txt");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "text").unwrap();
        fs::set_permissions(&dir.0, Permissions::from_mode(0o755)).unwrap();
        let projects = mode(file.parent().unwrap());

        let refused = DataLayout::init(&dir.0, None);

        assert!(matches!(refused, Err(LayoutError::Foreign(_))));
        assert_eq!(mode(&dir.0), 0o755);
        assert_eq!(mode(file.parent().unwrap()), projects);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn a_marked_folder_may_have_other_files() {
        let dir = TempDir::new();
        DataLayout::init(&dir.0, None).unwrap();
        fs::write(dir.0.join("photo.jpg"), "photo").unwrap();

        DataLayout::init(&dir.0, None).unwrap();

        assert!(dir.0.join("photo.jpg").is_file());
    }

    #[test]
    fn creates_expected_tree_and_repairs_broad_modes() {
        let dir = TempDir::new();
        let layout = DataLayout::init(&dir.0, None).unwrap();

        assert_eq!(mode(layout.root()), 0o711);
        assert_eq!(mode(&layout.secrets_dir()), 0o700);
        assert_eq!(mode(&layout.state_dir()), 0o700);
        assert_eq!(mode(&layout.projects_dir()), 0o711);
        assert_eq!(mode(&layout.agent_dir()), 0o750);
        assert_eq!(mode(&layout.agent_bin_dir()), 0o700);
        assert_eq!(mode(&layout.agent_home_dir()), 0o700);
        assert_eq!(mode(&layout.agent_tmp_dir()), 0o700);
        assert_eq!(mode(&layout.agent_mcp_dir()), 0o750);
        assert_eq!(mode(&layout.agent_empty_dir()), 0o550);

        fs::set_permissions(layout.root(), Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(layout.secrets_dir(), Permissions::from_mode(0o755)).unwrap();

        let repaired = DataLayout::init(&dir.0, None).unwrap();
        assert_eq!(mode(repaired.root()), 0o711);
        assert_eq!(mode(&repaired.secrets_dir()), 0o700);
    }
}
