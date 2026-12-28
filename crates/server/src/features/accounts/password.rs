//! Password rules and argon2id hashing.

use std::{
    collections::HashSet,
    sync::{Arc, LazyLock},
    thread::available_parallelism,
};

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::http::StatusCode;
use icu_normalizer::ComposingNormalizerBorrowed;
use tokio::sync::Semaphore;

use super::token;
use crate::error::ApiError;

const MIN_CHARACTERS: usize = 10;
pub const MAX_CHARACTERS: usize = 256;

static COMMON: LazyLock<HashSet<&str>> =
    LazyLock::new(|| include_str!("common_passwords.txt").lines().collect());

/// One spelling for each password. Input methods differ in how they build a letter such as `ế`,
/// and both forms must give the same hash.
pub fn normalize(password: &str) -> String {
    ComposingNormalizerBorrowed::new_nfc()
        .normalize(password)
        .into_owned()
}

/// Checks a new password and returns the form to hash.
pub fn accept(password: &str) -> Result<String, ApiError> {
    let password = normalize(password);
    let refuse = |code| Err(ApiError::new(StatusCode::BAD_REQUEST, code));
    let length = password.chars().count();
    if length < MIN_CHARACTERS {
        return refuse("password_too_short");
    }
    if length > MAX_CHARACTERS {
        return refuse("password_too_long");
    }
    if COMMON.contains(password.to_lowercase().as_str()) {
        return refuse("password_too_common");
    }
    Ok(password)
}

/// Hashing takes 19 MiB and some milliseconds, so only as many run at once as there are cores.
#[derive(Clone)]
pub struct Passwords {
    running: Arc<Semaphore>,
    /// Checked when there is no account, so that the answer takes as long as with one.
    nobody: Arc<str>,
}

impl Passwords {
    pub fn new() -> Self {
        let cores = available_parallelism().map_or(1, usize::from);
        Self {
            running: Arc::new(Semaphore::new(cores)),
            nobody: hash_now(&token::generate()).into(),
        }
    }

    pub async fn hash(&self, password: String) -> Result<String, ApiError> {
        self.run(move || hash_now(&password)).await
    }

    /// Whether `password` is the one behind `hash`. Without a hash the answer is no, after the
    /// same work.
    pub async fn matches(&self, password: String, hash: Option<String>) -> Result<bool, ApiError> {
        let known = hash.is_some();
        let hash = hash.map_or_else(|| self.nobody.clone(), Arc::from);
        let matches = self
            .run(move || {
                PasswordHash::new(&hash).is_ok_and(|hash| {
                    Argon2::default()
                        .verify_password(password.as_bytes(), &hash)
                        .is_ok()
                })
            })
            .await?;
        Ok(known && matches)
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ApiError> {
        let failed = || ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR);
        let permit = self.running.clone().acquire_owned().await;
        let permit = permit.map_err(|_| failed())?;
        // The permit goes with the work, which runs on after a browser gives up.
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        })
        .await
        .map_err(|_| failed())
    }
}

fn hash_now(password: &str) -> String {
    Argon2::default()
        .hash_password(password.as_bytes())
        .expect("the default settings are valid")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_password_needs_length_and_must_not_be_common() {
        for (password, accepted) in [
            ("short-one", false),
            ("ten-chars!", true),
            // Nine characters in 14 bytes.
            ("mật khẩu!", false),
            ("1234567890", false),
            ("QwertyUiop", false),
        ] {
            assert_eq!(accept(password).is_ok(), accepted, "{password}");
        }
        assert!(accept(&"long ".repeat(52)).is_err());
    }

    #[test]
    fn composed_and_decomposed_letters_are_the_same_password() {
        let composed = "m\u{1ead}t kh\u{1ea9}u d\u{e0}i";
        let decomposed = "ma\u{323}\u{302}t kha\u{302}\u{309}u da\u{300}i";

        assert_ne!(composed, decomposed);
        assert_eq!(normalize(composed), normalize(decomposed));
    }

    #[tokio::test]
    async fn only_the_password_of_a_hash_matches_it() {
        let passwords = Passwords::new();
        let hash = passwords.hash("correct horse".into()).await.unwrap();
        let matches = |password: &str, hash: Option<&str>| {
            passwords.matches(password.into(), hash.map(String::from))
        };

        assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(matches("correct horse", Some(&hash)).await.unwrap());
        assert!(!matches("wrong horse!", Some(&hash)).await.unwrap());
        assert!(!matches("correct horse", None).await.unwrap());
    }
}
