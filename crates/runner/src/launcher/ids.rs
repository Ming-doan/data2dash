//! Dynamic Linux UID/GID resolution (`/etc/passwd`, `/etc/group`, `/etc/subgid`) and env filtering.

use std::{collections::HashSet, fs, io, ops::RangeInclusive};

pub const D2D_UID: u32 = 10001;
pub const D2D_GID: u32 = 10001;

pub const AGENT_UID: u32 = 10002;
pub const AGENT_GID: u32 = 10002;

pub const SANDBOX_UID: u32 = 10003;
pub const SANDBOX_GID: u32 = 10003;

pub const SCRIPT_UID_MIN: u32 = 10100;
pub const SCRIPT_UID_MAX: u32 = 10103;
pub const SCRIPT_SLOTS: usize = (SCRIPT_UID_MAX - SCRIPT_UID_MIN + 1) as usize;

pub const PROJECT_GID_MIN: u32 = 20000;
pub const PROJECT_GID_MAX: u32 = 59999;

pub const NATIVE_PROJECT_GID_MIN: u32 = 65536;
pub const NATIVE_PROJECT_GID_MAX: u32 = 99999;

const NATIVE_NAMES: IdentityNames = IdentityNames {
    d2d: "data2dash",
    agent: "data2dash-agent",
    sandbox: "data2dash-sandbox",
    scripts: [
        "data2dash-script-0",
        "data2dash-script-1",
        "data2dash-script-2",
        "data2dash-script-3",
    ],
};

const CONTAINER_NAMES: IdentityNames = IdentityNames {
    d2d: "d2d",
    agent: "agent",
    sandbox: "sandbox",
    scripts: ["script-0", "script-1", "script-2", "script-3"],
};

struct IdentityNames {
    d2d: &'static str,
    agent: &'static str,
    sandbox: &'static str,
    scripts: [&'static str; SCRIPT_SLOTS],
}

/// Whether the runner is running with native host accounts (`data2dash*`) or container accounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityMode {
    Native,
    Container,
}

/// Resolved runner, agent, sandbox, script-slot UIDs/GIDs and project GID bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedIds {
    pub mode: IdentityMode,
    pub d2d_uid: u32,
    pub d2d_gid: u32,
    pub agent_uid: u32,
    pub agent_gid: u32,
    pub sandbox_uid: u32,
    pub sandbox_gid: u32,
    pub script_uids: [u32; SCRIPT_SLOTS],
    pub script_gids: [u32; SCRIPT_SLOTS],
    pub project_gid_min: u32,
    pub project_gid_max: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum IdError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: &'static str,
        source: io::Error,
    },
    #[error("required Data2Dash users or groups are missing or incomplete: {0}")]
    MissingOrInvalid(String),
}

impl ResolvedIds {
    /// Fixed container identities used inside the official Docker image and unit tests.
    #[must_use]
    pub const fn container_defaults() -> Self {
        Self {
            mode: IdentityMode::Container,
            d2d_uid: D2D_UID,
            d2d_gid: D2D_GID,
            agent_uid: AGENT_UID,
            agent_gid: AGENT_GID,
            sandbox_uid: SANDBOX_UID,
            sandbox_gid: SANDBOX_GID,
            script_uids: [
                SCRIPT_UID_MIN,
                SCRIPT_UID_MIN + 1,
                SCRIPT_UID_MIN + 2,
                SCRIPT_UID_MIN + 3,
            ],
            script_gids: [
                SCRIPT_UID_MIN,
                SCRIPT_UID_MIN + 1,
                SCRIPT_UID_MIN + 2,
                SCRIPT_UID_MIN + 3,
            ],
            project_gid_min: PROJECT_GID_MIN,
            project_gid_max: PROJECT_GID_MAX,
        }
    }

    /// Resolves runner identities directly from `/etc/passwd` and `/etc/group` without NSS.
    pub fn resolve() -> Result<Self, IdError> {
        let passwd = fs::read_to_string("/etc/passwd").map_err(|source| IdError::Io {
            path: "/etc/passwd",
            source,
        })?;
        let group = fs::read_to_string("/etc/group").map_err(|source| IdError::Io {
            path: "/etc/group",
            source,
        })?;
        Self::from_passwd_and_group(&passwd, &group)
    }

    /// Pure parser for `/etc/passwd` and `/etc/group`, resolving native (`data2dash*`) first
    /// and falling back to container (`d2d`/`agent`/`sandbox`/`script-0..3`) when absent.
    pub fn from_passwd_and_group(passwd: &str, group: &str) -> Result<Self, IdError> {
        let users = parse_passwd(passwd)?;
        let groups = parse_group(group)?;

        let has_any_native = [
            NATIVE_NAMES.d2d,
            NATIVE_NAMES.agent,
            NATIVE_NAMES.sandbox,
            NATIVE_NAMES.scripts[0],
            NATIVE_NAMES.scripts[1],
            NATIVE_NAMES.scripts[2],
            NATIVE_NAMES.scripts[3],
        ]
        .iter()
        .any(|name| users.iter().any(|(u, _)| u == name) || groups.iter().any(|(g, _)| g == name));

        if has_any_native {
            resolve_set(
                IdentityMode::Native,
                &NATIVE_NAMES,
                NATIVE_PROJECT_GID_MIN,
                NATIVE_PROJECT_GID_MAX,
                &users,
                &groups,
            )
        } else {
            resolve_set(
                IdentityMode::Container,
                &CONTAINER_NAMES,
                PROJECT_GID_MIN,
                PROJECT_GID_MAX,
                &users,
                &groups,
            )
        }
    }

    #[must_use]
    pub const fn script_slot(&self, slot: u8) -> Option<(u32, u32)> {
        let idx = slot as usize;
        if idx < SCRIPT_SLOTS {
            Some((self.script_uids[idx], self.script_gids[idx]))
        } else {
            None
        }
    }

    #[must_use]
    pub fn is_script_uid(&self, uid: u32) -> bool {
        self.script_uids.contains(&uid)
    }

    #[must_use]
    pub fn is_valid_script_pair(&self, uid: u32, gid: u32) -> bool {
        self.script_uids
            .iter()
            .zip(self.script_gids.iter())
            .any(|(&u, &g)| u == uid && g == gid)
    }

    #[must_use]
    pub const fn is_valid_project_gid(&self, gid: u32) -> bool {
        gid >= self.project_gid_min && gid <= self.project_gid_max
    }

    #[must_use]
    pub const fn project_gid_range(&self) -> RangeInclusive<u32> {
        self.project_gid_min..=self.project_gid_max
    }
}

type PasswdEntry = (String, (u32, u32));

fn parse_passwd(contents: &str) -> Result<Vec<PasswdEntry>, IdError> {
    let mut out = Vec::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let (Some(name), Some(_pw), Some(uid_s), Some(gid_s)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (Ok(uid), Ok(gid)) = (uid_s.parse::<u32>(), gid_s.parse::<u32>()) else {
            continue;
        };
        out.push((name.to_owned(), (uid, gid)));
    }
    Ok(out)
}

fn parse_group(contents: &str) -> Result<Vec<(String, u32)>, IdError> {
    let mut out = Vec::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let (Some(name), Some(_pw), Some(gid_s)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Ok(gid) = gid_s.parse::<u32>() else {
            continue;
        };
        out.push((name.to_owned(), gid));
    }
    Ok(out)
}

fn lookup_pair(
    name: &str,
    users: &[(String, (u32, u32))],
    groups: &[(String, u32)],
) -> Result<(u32, u32), IdError> {
    let mut matching_users = users.iter().filter(|(u, _)| u == name);
    let (_, (uid, primary_gid)) = matching_users
        .next()
        .ok_or_else(|| IdError::MissingOrInvalid(format!("missing user {name:?}")))?;
    if matching_users.next().is_some() {
        return Err(IdError::MissingOrInvalid(format!(
            "duplicate user {name:?} in /etc/passwd"
        )));
    }

    let mut matching_groups = groups.iter().filter(|(g, _)| g == name);
    let (_, group_gid) = matching_groups
        .next()
        .ok_or_else(|| IdError::MissingOrInvalid(format!("missing group {name:?}")))?;
    if matching_groups.next().is_some() {
        return Err(IdError::MissingOrInvalid(format!(
            "duplicate group {name:?} in /etc/group"
        )));
    }

    if *uid == 0 || *group_gid == 0 {
        return Err(IdError::MissingOrInvalid(format!(
            "account {name:?} must not use UID or GID 0"
        )));
    }
    if primary_gid != group_gid {
        return Err(IdError::MissingOrInvalid(format!(
            "user {name:?} primary GID {primary_gid} does not match group GID {group_gid}"
        )));
    }
    Ok((*uid, *group_gid))
}

fn resolve_set(
    mode: IdentityMode,
    names: &IdentityNames,
    project_gid_min: u32,
    project_gid_max: u32,
    users: &[(String, (u32, u32))],
    groups: &[(String, u32)],
) -> Result<ResolvedIds, IdError> {
    let (d2d_uid, d2d_gid) = lookup_pair(names.d2d, users, groups)?;
    let (agent_uid, agent_gid) = lookup_pair(names.agent, users, groups)?;
    let (sandbox_uid, sandbox_gid) = lookup_pair(names.sandbox, users, groups)?;

    let mut script_uids = [0u32; SCRIPT_SLOTS];
    let mut script_gids = [0u32; SCRIPT_SLOTS];
    for (idx, name) in names.scripts.iter().enumerate() {
        let (u, g) = lookup_pair(name, users, groups)?;
        script_uids[idx] = u;
        script_gids[idx] = g;
    }

    let all_uids = [
        d2d_uid,
        agent_uid,
        sandbox_uid,
        script_uids[0],
        script_uids[1],
        script_uids[2],
        script_uids[3],
    ];
    let unique_uids: HashSet<u32> = all_uids.into_iter().collect();
    if unique_uids.len() != all_uids.len() {
        return Err(IdError::MissingOrInvalid(
            "service accounts must have distinct UIDs".to_owned(),
        ));
    }

    let all_gids = [
        d2d_gid,
        agent_gid,
        sandbox_gid,
        script_gids[0],
        script_gids[1],
        script_gids[2],
        script_gids[3],
    ];
    let unique_gids: HashSet<u32> = all_gids.into_iter().collect();
    if unique_gids.len() != all_gids.len() {
        return Err(IdError::MissingOrInvalid(
            "service accounts must have distinct GIDs".to_owned(),
        ));
    }

    for gid in all_gids {
        if (project_gid_min..=project_gid_max).contains(&gid) {
            return Err(IdError::MissingOrInvalid(format!(
                "service GID {gid} overlaps project pool {project_gid_min}..={project_gid_max}"
            )));
        }
    }

    Ok(ResolvedIds {
        mode,
        d2d_uid,
        d2d_gid,
        agent_uid,
        agent_gid,
        sandbox_uid,
        sandbox_gid,
        script_uids,
        script_gids,
        project_gid_min,
        project_gid_max,
    })
}

/// Parses `/etc/group` and optional `/etc/subgid` into GID ranges already allocated on the host.
#[must_use]
pub fn host_used_gids(group: &str, subgid: Option<&str>) -> Vec<RangeInclusive<u32>> {
    let mut ranges = Vec::new();
    for (_, gid) in parse_group(group).unwrap_or_default() {
        ranges.push(gid..=gid);
    }
    if let Some(sub) = subgid {
        for line in sub.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split(':');
            let (Some(_name), Some(start_s), Some(count_s)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let (Ok(start), Ok(count)) = (start_s.parse::<u32>(), count_s.parse::<u32>()) else {
                continue;
            };
            if count > 0 {
                let end = start.saturating_add(count - 1);
                ranges.push(start..=end);
            }
        }
    }
    ranges
}

/// Reads `/etc/group` and optional `/etc/subgid` from the host.
pub fn read_host_used_gids() -> Result<Vec<RangeInclusive<u32>>, IdError> {
    let group = fs::read_to_string("/etc/group").map_err(|source| IdError::Io {
        path: "/etc/group",
        source,
    })?;
    let subgid = match fs::read_to_string("/etc/subgid") {
        Ok(content) => Some(content),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(IdError::Io {
                path: "/etc/subgid",
                source,
            });
        }
    };
    Ok(host_used_gids(&group, subgid.as_deref()))
}

#[must_use]
pub fn is_gid_used(gid: u32, ranges: &[RangeInclusive<u32>]) -> bool {
    ranges.iter().any(|range| range.contains(&gid))
}

/// Environment variable names and prefixes never forwarded to `agent` or `sandbox` children.
const BLOCKED_EXACT: &[&str] = &["BASH_ENV", "ENV", "IFS"];
const BLOCKED_PREFIXES: &[&str] = &["D2D_", "LD_", "DYLD_"];

/// Returns `true` if `key` is safe to pass into a child process environment.
#[must_use]
pub fn is_env_key_allowed(key: &str) -> bool {
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return false;
    }
    if BLOCKED_EXACT.contains(&key) {
        return false;
    }
    !BLOCKED_PREFIXES
        .iter()
        .any(|&prefix| key.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NATIVE_PASSWD: &str = "\
root:x:0:0:root:/root:/bin/bash
agent:x:10002:10002:unrelated host account:/home/agent:/bin/bash
data2dash:x:998:998:Data2Dash runner:/var/lib/data2dash:/usr/sbin/nologin
data2dash-agent:x:997:997:Data2Dash AI agent:/var/lib/data2dash/agent/home:/usr/sbin/nologin
data2dash-sandbox:x:996:996:Data2Dash sandbox:/nonexistent:/usr/sbin/nologin
data2dash-script-0:x:995:995:Data2Dash script 0:/dev/null/deno:/usr/sbin/nologin
data2dash-script-1:x:994:994:Data2Dash script 1:/dev/null/deno:/usr/sbin/nologin
data2dash-script-2:x:993:993:Data2Dash script 2:/dev/null/deno:/usr/sbin/nologin
data2dash-script-3:x:992:992:Data2Dash script 3:/dev/null/deno:/usr/sbin/nologin
";

    const NATIVE_GROUP: &str = "\
root:x:0:
agent:x:10002:
data2dash:x:998:
data2dash-agent:x:997:
data2dash-sandbox:x:996:
data2dash-script-0:x:995:
data2dash-script-1:x:994:
data2dash-script-2:x:993:
data2dash-script-3:x:992:
";

    const CONTAINER_PASSWD: &str = "\
root:x:0:0:root:/root:/bin/bash
d2d:x:10001:10001::/var/lib/data2dash:/usr/sbin/nologin
agent:x:10002:10002::/var/lib/data2dash/agent/home:/usr/sbin/nologin
sandbox:x:10003:10003::/nonexistent:/usr/sbin/nologin
script-0:x:10100:10100::/dev/null/deno:/usr/sbin/nologin
script-1:x:10101:10101::/dev/null/deno:/usr/sbin/nologin
script-2:x:10102:10102::/dev/null/deno:/usr/sbin/nologin
script-3:x:10103:10103::/dev/null/deno:/usr/sbin/nologin
";

    const CONTAINER_GROUP: &str = "\
root:x:0:
d2d:x:10001:
agent:x:10002:
sandbox:x:10003:
script-0:x:10100:
script-1:x:10101:
script-2:x:10102:
script-3:x:10103:
";

    #[test]
    fn resolves_native_trio_and_ignores_unrelated_agent_account() {
        let ids = ResolvedIds::from_passwd_and_group(NATIVE_PASSWD, NATIVE_GROUP).unwrap();
        assert_eq!(ids.mode, IdentityMode::Native);
        assert_eq!(ids.d2d_uid, 998);
        assert_eq!(ids.agent_uid, 997);
        assert_eq!(ids.sandbox_uid, 996);
        assert_eq!(ids.script_uids, [995, 994, 993, 992]);
        assert_eq!(ids.project_gid_min, NATIVE_PROJECT_GID_MIN);
        assert_eq!(ids.project_gid_max, NATIVE_PROJECT_GID_MAX);
    }

    #[test]
    fn falls_back_to_container_users_when_native_absent() {
        let ids = ResolvedIds::from_passwd_and_group(CONTAINER_PASSWD, CONTAINER_GROUP).unwrap();
        assert_eq!(ids, ResolvedIds::container_defaults());
    }

    #[test]
    fn rejects_partial_native_set_instead_of_falling_back_to_container() {
        let partial_passwd = format!(
            "{CONTAINER_PASSWD}data2dash:x:998:998::/var/lib/data2dash:/usr/sbin/nologin\n"
        );
        let partial_group = format!("{CONTAINER_GROUP}data2dash:x:998:\n");
        let err = ResolvedIds::from_passwd_and_group(&partial_passwd, &partial_group).unwrap_err();
        assert!(matches!(err, IdError::MissingOrInvalid(_)));
    }

    #[test]
    fn rejects_uid_zero_and_duplicate_uids() {
        let zero = NATIVE_PASSWD.replace("997:997", "0:997");
        assert!(ResolvedIds::from_passwd_and_group(&zero, NATIVE_GROUP).is_err());

        let dup = NATIVE_PASSWD.replace("996:996", "997:996");
        assert!(ResolvedIds::from_passwd_and_group(&dup, NATIVE_GROUP).is_err());
    }

    #[test]
    fn rejects_primary_gid_mismatch() {
        let mismatch = NATIVE_PASSWD.replace("997:997", "997:998");
        assert!(ResolvedIds::from_passwd_and_group(&mismatch, NATIVE_GROUP).is_err());
    }

    #[test]
    fn host_used_gids_parses_group_and_subgid() {
        let group = "ldap:x:65536:\nother:x:70000:\n";
        let subgid = "alice:100000:65536\nbob:65540:10\n";
        let ranges = host_used_gids(group, Some(subgid));
        assert!(is_gid_used(65536, &ranges));
        assert!(is_gid_used(70000, &ranges));
        assert!(is_gid_used(65540, &ranges));
        assert!(is_gid_used(65549, &ranges));
        assert!(!is_gid_used(65537, &ranges));
        assert!(!is_gid_used(65550, &ranges));
    }
}
