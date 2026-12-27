use std::sync::LazyLock;

use anyhow::anyhow;
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use tokio::{sync::Semaphore, task::spawn_blocking};

pub const MIN_CHARACTERS: usize = 12;
const MAX_BYTES: usize = 1024;

/// Each hash needs about 19 MiB, so a flood of sign-ins must wait in line.
static SLOTS: Semaphore = Semaphore::const_new(4);

/// Stands in for an unknown user's hash, so that checking takes just as long.
static NOBODY: LazyLock<String> =
    LazyLock::new(|| hash_now(b"nobody").expect("default settings are valid"));

/// Has no `Debug`, so it can't end up in a log by accident.
#[derive(serde::Deserialize)]
#[serde(transparent)]
pub struct Password(String);

impl Password {
    /// Returns what is wrong with a new password.
    pub fn problem(&self) -> Option<String> {
        if self.0.chars().count() < MIN_CHARACTERS {
            Some(format!("Use at least {MIN_CHARACTERS} characters."))
        } else if self.0.len() > MAX_BYTES {
            Some("That password is too long.".into())
        } else {
            None
        }
    }

    pub fn is_same(&self, other: &Self) -> bool {
        self.0 == other.0
    }

    pub async fn hash(self) -> anyhow::Result<String> {
        // The slot moves along, because hashing continues if the browser leaves.
        let slot = SLOTS.acquire().await?;
        spawn_blocking(move || {
            let _slot = slot;
            hash_now(self.0.as_bytes())
        })
        .await?
    }

    /// Takes the same time whether or not there is a hash to match.
    pub async fn matches(self, hash: Option<String>) -> anyhow::Result<bool> {
        if self.0.len() > MAX_BYTES {
            return Ok(false);
        }
        let slot = SLOTS.acquire().await?;
        spawn_blocking(move || {
            let _slot = slot;
            let expected = hash.as_deref().unwrap_or(&NOBODY);
            let expected = PasswordHash::new(expected)
                .map_err(|error| anyhow!("stored password hash is damaged: {error}"))?;
            let matches = Argon2::default()
                .verify_password(self.0.as_bytes(), &expected)
                .is_ok();
            Ok(matches && hash.is_some())
        })
        .await?
    }
}

fn hash_now(password: &[u8]) -> anyhow::Result<String> {
    Argon2::default()
        .hash_password(password)
        .map(|hash| hash.to_string())
        .map_err(|error| anyhow!("can't hash the password: {error}"))
}
