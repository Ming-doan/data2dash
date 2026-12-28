use std::collections::HashSet;

use super::address;
use crate::config::ConfigError;

/// Who may create an account.
#[derive(Clone)]
pub enum Signup {
    Open,
    /// Only these addresses. The list can be empty.
    Closed(HashSet<String>),
}

impl Signup {
    pub fn read(optional: impl Fn(&'static str) -> Option<String>) -> Result<Self, ConfigError> {
        match optional("D2D_SIGNUP").as_deref() {
            Some("open") => Ok(Self::Open),
            None | Some("closed") => {
                let list = optional("D2D_SIGNUP_ALLOWED_EMAILS").unwrap_or_default();
                list.split(',')
                    .filter(|entry| !entry.trim().is_empty())
                    .map(|entry| {
                        address::normalize(entry).ok_or_else(|| {
                            ConfigError::Invalid(
                                "D2D_SIGNUP_ALLOWED_EMAILS",
                                "an entry is not an email address".into(),
                            )
                        })
                    })
                    .collect::<Result<_, _>>()
                    .map(Self::Closed)
            }
            Some(_) => Err(ConfigError::Invalid(
                "D2D_SIGNUP",
                "use open or closed".into(),
            )),
        }
    }

    /// `email` is a normalized address.
    pub fn allows(&self, email: &str) -> bool {
        match self {
            Self::Open => true,
            Self::Closed(allowed) => allowed.contains(email),
        }
    }
}
