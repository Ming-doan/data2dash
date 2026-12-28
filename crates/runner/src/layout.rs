//! Runner data-volume directory layout and permission enforcement.

use std::{
    fs::{self, DirBuilder, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};

/// Errors initializing or repairing the data folder layout.
#[derive(Debug, thiserror::Error)]
pub enum LayoutError {
    #[error("cannot prepare directory {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("layout helper {} failed: {message}", helper.display())]
    Helper { helper: PathBuf, message: String },
}

/// Canonical folder layout under `D2D_DATA_DIR`.
#[derive(Clone, Debug)]
pub struct DataLayout {
    root: PathBuf,
}

impl DataLayout {
    /// Creates or repairs the directory layout under `root`.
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
        ensure_dir(layout.root(), 0o711)?;
        ensure_dir(&layout.secrets_dir(), 0o700)?;
        ensure_dir(&layout.state_dir(), 0o700)?;
        ensure_dir(&layout.projects_dir(), 0o711)?;
        ensure_dir(&layout.agent_dir(), 0o750)?;
        ensure_dir(&layout.agent_bin_dir(), 0o700)?;
        ensure_dir(&layout.agent_home_dir(), 0o700)?;
        ensure_dir(&layout.agent_tmp_dir(), 0o700)?;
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
        assert_eq!(mode(&layout.agent_empty_dir()), 0o550);

        fs::set_permissions(layout.root(), Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(layout.secrets_dir(), Permissions::from_mode(0o755)).unwrap();

        let repaired = DataLayout::init(&dir.0, None).unwrap();
        assert_eq!(mode(repaired.root()), 0o711);
        assert_eq!(mode(&repaired.secrets_dir()), 0o700);
    }
}
