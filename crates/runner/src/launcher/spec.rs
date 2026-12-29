//! Launch specifications, resource limits, and helper wire request.

use std::{fmt, path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const EXEC_SPEC_ENV: &str = "D2D_EXEC_SPEC";

/// Execution role determining Linux UID/GID, filesystem scope, and umask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Agent,
    Sandbox { project_id: Uuid, project_gid: u32 },
    ScriptSandbox { slot: u8 },
}

/// Process resource limits enforced on child execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceLimits {
    pub wall_time: Duration,
    pub cpu_seconds: u64,
    pub memory_bytes: Option<u64>,
    pub max_processes: u64,
    pub max_open_files: u64,
    pub max_file_bytes: Option<u64>,
}

impl ResourceLimits {
    #[must_use]
    pub const fn sandbox_default() -> Self {
        Self {
            wall_time: Duration::from_secs(60),
            cpu_seconds: 60,
            memory_bytes: Some(512 * 1024 * 1024),
            max_processes: 64,
            max_open_files: 512,
            max_file_bytes: Some(256 * 1024 * 1024),
        }
    }

    #[must_use]
    pub const fn agent_default() -> Self {
        Self {
            wall_time: Duration::from_secs(600),
            cpu_seconds: 600,
            memory_bytes: Some(4 * 1024 * 1024 * 1024),
            max_processes: 128,
            max_open_files: 1024,
            max_file_bytes: Some(256 * 1024 * 1024),
        }
    }

    /// For an AI program.
    #[must_use]
    pub const fn ai_program() -> Self {
        Self {
            // It reserves far more address space than it uses.
            memory_bytes: None,
            // It counts the threads of all turns and checks together, and each program starts
            // about one for each CPU.
            max_processes: 1024,
            ..Self::agent_default()
        }
    }

    /// For a short script of our own that prepares files. Without separate users, as in tests,
    /// the limit of processes counts everything that the developer runs.
    #[must_use]
    pub const fn own_script() -> Self {
        Self {
            wall_time: Duration::from_secs(30),
            max_processes: 4096,
            ..Self::agent_default()
        }
    }

    /// For untrusted Deno scripts running under `sandbox:sandbox` with no project file access.
    #[must_use]
    pub const fn script_sandbox() -> Self {
        Self {
            wall_time: Duration::from_secs(60),
            cpu_seconds: 65,
            // V8 reserves tens of gigabytes of virtual address space; memory is bounded by
            // `--max-old-space-size=256` plus the runner's process-group RSS watchdog.
            memory_bytes: None,
            max_processes: 128,
            max_open_files: 128,
            max_file_bytes: Some(1_048_576),
        }
    }
}

/// High-level specification for launching a child process under a constrained role.
#[derive(Clone)]
pub struct LaunchSpec {
    pub role: Role,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, Zeroizing<String>)>,
    pub limits: ResourceLimits,
}

impl fmt::Debug for LaunchSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let env_keys: Vec<&str> = self.env.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("LaunchSpec")
            .field("role", &self.role)
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("env_keys", &env_keys)
            .field("limits", &self.limits)
            .finish()
    }
}

/// Kernel filesystem lock applied by `data2dash-exec` when supported by the host kernel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsLock {
    pub read_only: Vec<PathBuf>,
    #[serde(default)]
    pub require_landlock: bool,
}

/// JSON payload passed to `data2dash-exec` via `D2D_EXEC_SPEC`.
#[derive(Serialize, Deserialize)]
pub struct ExecRequest {
    pub uid: u32,
    pub gid: u32,
    pub umask: u32,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, Zeroizing<String>)>,
    pub cpu_seconds: u64,
    pub memory_bytes: Option<u64>,
    pub max_processes: u64,
    pub max_open_files: u64,
    pub max_file_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs_lock: Option<FsLock>,
}

impl fmt::Debug for ExecRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let env_keys: Vec<&str> = self.env.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("ExecRequest")
            .field("uid", &self.uid)
            .field("gid", &self.gid)
            .field("umask", &self.umask)
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("env_keys", &env_keys)
            .finish()
    }
}
