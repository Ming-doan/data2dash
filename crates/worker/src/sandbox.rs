//! What the operating system refuses to this process, whatever DuckDB or a parser does: every
//! network socket, and every file that is not part of the job.

use std::{io, path::Path};

use data2dash_protocol::worker::{Job, JobRequest};

/// Locks the process to the files of one job. Call it while there is only one thread.
pub fn lock(request: &JobRequest) -> io::Result<()> {
    let read: Vec<&Path> = inputs(&request.job);
    restrict(&read, &[&request.work])
}

/// The files that a job reads.
pub(crate) fn inputs(job: &Job) -> Vec<&Path> {
    match job {
        Job::Preview(source) | Job::Import { source, .. } => vec![&source.input],
        Job::PreviewSheetValues(source) | Job::ImportSheetValues { source, .. } => {
            vec![&source.input]
        }
        Job::Page { table, .. } => vec![&table.path],
        Job::Query { tables, .. } => tables.iter().map(|table| table.path.as_path()).collect(),
        Job::SqliteTest { path, sidecars, .. }
        | Job::SqliteDiscover { path, sidecars, .. }
        | Job::SqlitePage { path, sidecars, .. }
        | Job::SqliteQuery { path, sidecars, .. } => {
            let mut files = Vec::with_capacity(1 + sidecars.len());
            files.push(path.as_path());
            files.extend(sidecars.iter().map(std::path::PathBuf::as_path));
            files
        }
    }
}

/// Allows to read the files in `read`, to change what is below `write`, and nothing else. No
/// socket can be opened afterwards.
#[cfg(target_os = "linux")]
pub fn restrict(read: &[&Path], write: &[&Path]) -> io::Result<()> {
    // Other processes of the sandbox user must not read the memory or the open files of this one.
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)?;
    files::restrict(read, write)?;
    syscalls::restrict()
}

/// The runner runs in a Linux container. Elsewhere nothing would hold the worker back.
#[cfg(not(target_os = "linux"))]
pub fn restrict(_read: &[&Path], _write: &[&Path]) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(target_os = "linux")]
mod files {
    use std::{io, path::Path};

    use landlock::{
        ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetError,
        path_beneath_rules,
    };

    /// DuckDB reads these when it starts, to size itself. They hold nothing of any project.
    const MACHINE: [&str; 4] = [
        "/proc/meminfo",
        "/proc/self/cgroup",
        "/sys/devices/system/cpu",
        "/sys/fs/cgroup",
    ];

    /// Best effort: an old kernel has no Landlock. Other projects and the secrets stay closed
    /// there too, by their owners and groups, and DuckDB opens only the files of the job.
    pub fn restrict(read: &[&Path], write: &[&Path]) -> io::Result<()> {
        apply(read, write).map_err(io::Error::other)
    }

    fn apply(read: &[&Path], write: &[&Path]) -> Result<(), RulesetError> {
        let abi = ABI::V5;
        Ruleset::default()
            .handle_access(AccessFs::from_all(abi))?
            .handle_access(AccessNet::from_all(abi))?
            .create()?
            .add_rules(path_beneath_rules(MACHINE, AccessFs::from_read(abi)))?
            .add_rules(path_beneath_rules(read, AccessFs::from_read(abi)))?
            .add_rules(path_beneath_rules(write, AccessFs::from_all(abi)))?
            .restrict_self()?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod syscalls {
    use std::{collections::BTreeMap, io};

    use seccompiler::{BpfProgram, SeccompAction, SeccompFilter, TargetArch, apply_filter};

    /// No new socket, no way around that through `io_uring`, and no look into other processes.
    const REFUSED: [libc::c_long; 6] = [
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_io_uring_setup,
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
    ];

    pub fn restrict() -> io::Result<()> {
        let mut rules = BTreeMap::new();
        for number in REFUSED {
            rules.insert(number, Vec::new());
            // The x32 calls of an x86-64 kernel have the same numbers with one more bit.
            #[cfg(target_arch = "x86_64")]
            rules.insert(number | 0x4000_0000, Vec::new());
        }
        let arch = TargetArch::try_from(std::env::consts::ARCH).map_err(io::Error::other)?;
        let filter = SeccompFilter::new(
            rules,
            SeccompAction::Allow,
            SeccompAction::Errno(libc::EPERM.unsigned_abs()),
            arch,
        )
        .map_err(io::Error::other)?;
        let program = BpfProgram::try_from(filter).map_err(io::Error::other)?;
        apply_filter(&program).map_err(io::Error::other)
    }
}
