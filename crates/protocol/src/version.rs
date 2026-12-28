use serde::{Deserialize, Serialize};

/// The protocol versions that a program speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versions {
    pub min: u32,
    pub max: u32,
}

/// Raise it for a change that an older program would misunderstand. New optional fields, new
/// message types and new request kinds need no new version.
const CURRENT: u32 = 1;

impl Versions {
    /// The current version and the one before it. Version 1 is the first.
    pub const SUPPORTED: Self = Self {
        min: if CURRENT > 1 { CURRENT - 1 } else { 1 },
        max: CURRENT,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outdated {
    Runner,
    Server,
}

/// The newest version that both speak, or who has to update.
pub fn negotiate(server: Versions, runner: Versions) -> Result<u32, Outdated> {
    // A runner with an empty range is broken. A newer one may work.
    if runner.max < server.min || runner.max < runner.min {
        Err(Outdated::Runner)
    } else if server.max < runner.min {
        Err(Outdated::Server)
    } else {
        Ok(server.max.min(runner.max))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn versions(min: u32, max: u32) -> Versions {
        Versions { min, max }
    }

    #[test]
    fn the_current_and_the_previous_version_are_spoken() {
        let server = versions(4, 5);

        assert_eq!(negotiate(server, versions(4, 5)), Ok(5));
        assert_eq!(negotiate(server, versions(3, 4)), Ok(4));
        assert_eq!(negotiate(server, versions(2, 3)), Err(Outdated::Runner));
    }

    #[test]
    fn a_newer_runner_speaks_the_version_of_an_older_server() {
        let server = versions(4, 5);

        assert_eq!(negotiate(server, versions(5, 6)), Ok(5));
        assert_eq!(negotiate(server, versions(6, 7)), Err(Outdated::Server));
    }

    #[test]
    fn nonsense_from_the_other_side_is_harmless() {
        assert_eq!(
            negotiate(versions(4, 5), versions(u32::MAX, 0)),
            Err(Outdated::Runner)
        );
        assert_eq!(
            negotiate(versions(1, 2), versions(2, 1)),
            Err(Outdated::Runner)
        );
    }
}
