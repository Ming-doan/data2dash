use super::Provider;
use crate::config::ConfigError;

/// Our app at one provider. No `Debug`, because it holds a secret.
#[derive(Clone)]
pub struct Client {
    pub id: String,
    pub secret: String,
}

/// A provider without a client is off: no button, no login.
#[derive(Clone, Default)]
pub struct OauthClients {
    google: Option<Client>,
    github: Option<Client>,
}

impl OauthClients {
    pub fn read(optional: impl Fn(&'static str) -> Option<String>) -> Result<Self, ConfigError> {
        let client = |id_name, secret_name| match (optional(id_name), optional(secret_name)) {
            (Some(id), Some(secret)) => Ok(Some(Client { id, secret })),
            (None, None) => Ok(None),
            (None, Some(_)) => Err(ConfigError::Missing(id_name)),
            (Some(_), None) => Err(ConfigError::Missing(secret_name)),
        };
        Ok(Self {
            google: client("D2D_GOOGLE_CLIENT_ID", "D2D_GOOGLE_CLIENT_SECRET")?,
            github: client("D2D_GITHUB_CLIENT_ID", "D2D_GITHUB_CLIENT_SECRET")?,
        })
    }

    pub(crate) fn get(&self, provider: Provider) -> Option<&Client> {
        match provider {
            Provider::Google => self.google.as_ref(),
            Provider::Github => self.github.as_ref(),
        }
    }

    pub fn google(&self) -> Option<&Client> {
        self.google.as_ref()
    }

    pub(super) fn configured(&self) -> impl Iterator<Item = Provider> {
        Provider::ALL
            .into_iter()
            .filter(|provider| self.get(*provider).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_needs_its_id_and_its_secret() {
        let read = |set: &[&str]| {
            OauthClients::read(|name| set.contains(&name).then(|| "fake-value".into()))
        };

        assert_eq!(read(&[]).ok().unwrap().configured().count(), 0);
        for half in ["D2D_GOOGLE_CLIENT_ID", "D2D_GITHUB_CLIENT_SECRET"] {
            assert!(read(&[half]).is_err(), "{half}");
        }
        let both = read(&["D2D_GITHUB_CLIENT_ID", "D2D_GITHUB_CLIENT_SECRET"]);
        let on: Vec<_> = both.ok().unwrap().configured().collect();
        assert_eq!(on, [Provider::Github]);
    }
}
