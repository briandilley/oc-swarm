//! Encrypts the secrets people save. The key stays outside the database, so a copy
//! of the database alone reveals none of them.

use std::{fs, path::Path};

use anyhow::{Context, anyhow, bail};
use aws_lc_rs::aead::{AES_256_GCM_SIV, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    next_model, prompt_files,
    redact::Keys,
};

/// In case we ever encrypt differently.
const VERSION: u8 = 1;
/// By how many bytes something gets longer when it is encrypted.
pub const LONGER: usize = 1 + NONCE_LEN + 16;
const CHECK: &str = "OpenCode Swarm";
const HOW_TO_MAKE: &str = "Make one with: openssl rand -hex 32";

/// Something nobody but its owner may learn. Has no `Debug`, so it can't end up in
/// a log by accident.
#[derive(serde::Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: &str) -> Self {
        Self(text.to_owned())
    }

    /// Only pass this to the service it belongs to.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

pub struct Vault {
    key: RandomizedNonceKey,
    number: String,
}

impl Vault {
    pub fn open(path: Option<&Path>) -> anyhow::Result<Self> {
        let Some(path) = path else {
            bail!(
                "set SWARM_ENCRYPTION_KEY_FILE to a file with the key that protects saved \
                 secrets. {HOW_TO_MAKE}. Keep a backup of it, apart from the database"
            );
        };
        let text = fs::read_to_string(path)
            .with_context(|| format!("can't read SWARM_ENCRYPTION_KEY_FILE {}", path.display()))?;
        let key = from_hex(text.trim()).with_context(|| {
            let path = path.display();
            format!(
                "SWARM_ENCRYPTION_KEY_FILE {path} must contain 64 hexadecimal digits. {HOW_TO_MAKE}"
            )
        })?;
        let number = Sha256::digest([b"OpenCode Swarm key number\0".as_slice(), &key].concat());
        let number = number[..4].iter().map(|byte| format!("{byte:02x}"));
        let key = RandomizedNonceKey::new(&AES_256_GCM_SIV, &key);
        Ok(Self {
            number: number.collect(),
            key: key.map_err(|_| anyhow!("can't use the encryption key"))?,
        })
    }

    /// Tells people which key they need, and says nothing about the key itself.
    pub fn number(&self) -> &str {
        &self.number
    }

    /// `of` says what the secret belongs to. It only decrypts for the same one, so
    /// nobody can use someone's secret by moving it within the database.
    pub fn encrypt(&self, secret: &Secret, of: &str) -> anyhow::Result<Vec<u8>> {
        self.encrypt_bytes(secret.0.as_bytes(), of)
    }

    /// The same for something that isn't text.
    pub fn encrypt_bytes(&self, secret: &[u8], of: &str) -> anyhow::Result<Vec<u8>> {
        let mut bytes = secret.to_vec();
        let nonce = self.key.seal_in_place_append_tag(Aad::from(of), &mut bytes);
        let nonce = nonce.map_err(|_| anyhow!("can't encrypt"))?;
        Ok([&[VERSION], nonce.as_ref().as_slice(), &bytes].concat())
    }

    pub fn decrypt(&self, encrypted: &[u8], of: &str) -> anyhow::Result<Secret> {
        let text = String::from_utf8(self.decrypt_bytes(encrypted, of)?);
        // The error would contain the secret.
        Ok(Secret(text.ok().context("a saved secret isn't text")?))
    }

    pub fn decrypt_bytes(&self, encrypted: &[u8], of: &str) -> anyhow::Result<Vec<u8>> {
        let open = || {
            let (nonce, rest) = encrypted
                .strip_prefix(&[VERSION])?
                .split_at_checked(NONCE_LEN)?;
            let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
            let mut bytes = rest.to_vec();
            let length = self
                .key
                .open_in_place(nonce, Aad::from(of), &mut bytes)
                .ok()?
                .len();
            bytes.truncate(length);
            Some(bytes)
        };
        open().context("a saved secret doesn't match the encryption key")
    }

    /// Whether this is the key that the database's secrets need. The first key it
    /// ever sees becomes that key.
    pub async fn fits(&self, pool: &PgPool) -> anyhow::Result<bool> {
        let new = self.encrypt(&Secret::new(CHECK), CHECK)?;
        let check: Vec<u8> = sqlx::query_scalar(
            "UPDATE installation SET vault_check = coalesce(vault_check, $1) RETURNING vault_check",
        )
        .bind(new)
        .fetch_one(pool)
        .await?;
        Ok(self.decrypt(&check, CHECK).is_ok())
    }

    /// Accepts this key in place of a lost one, and deletes everything that needed it.
    pub async fn start_over(&self, pool: &PgPool) -> anyhow::Result<()> {
        let mut change = pool.begin().await?;
        sqlx::query("UPDATE installation SET vault_check = $1")
            .bind(self.encrypt(&Secret::new(CHECK), CHECK)?)
            .execute(&mut *change)
            .await?;
        // Prompts that waited for one of them must not go to the one from before.
        let chosen: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT c.id FROM ai_connections c JOIN next_models ON ai_connection_id = c.id
             WHERE api_key IS NOT NULL",
        )
        .fetch_all(&mut *change)
        .await?;
        for connection in chosen {
            next_model::forget(&mut change, connection, None, &Keys::default()).await?;
        }
        // Reading any that stayed would fail, and with it all of that person's agents.
        for query in [
            "DELETE FROM ai_connections WHERE api_key IS NOT NULL",
            "DELETE FROM ended_ai_keys",
            "DELETE FROM git_connections",
            // Nobody can end these at their Git hosts any more, except their owners.
            "DELETE FROM ended_git_connections",
            "UPDATE model_servers SET api_key = NULL",
            "UPDATE sign_in_provider SET client_secret = NULL",
            "UPDATE slack_bot SET app_token = NULL, bot_token = NULL",
            "UPDATE slack_github SET private_key = NULL",
            "DELETE FROM provider_questions",
            // Phones bring new ones by themselves.
            "DELETE FROM phone_notifications",
            // Otherwise someone could still give up their password for one that lets nobody in now.
            "DELETE FROM found_accounts",
            // The server makes another one, which people have to install.
            "DELETE FROM phone_certificate",
        ] {
            sqlx::query(query).execute(&mut *change).await?;
        }
        prompt_files::lose_all(&mut change).await?;
        Entry::new(Action::EncryptionKeyReplaced)
            .detail(
                "All saved AI and Git connections, the keys of model servers, the client \
                 secret of the sign-in provider, and the tokens and GitHub key of the Slack \
                 bot were deleted, and prompts that waited with files were dropped",
            )
            .record(&mut *change)
            .await?;
        Ok(change.commit().await?)
    }
}

pub fn from_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0; 32];
    for (n, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * n..2 * n + 2], 16).ok()?;
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(digit: &str) -> Vault {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), digit.repeat(64) + "\n").unwrap();
        Vault::open(Some(file.path())).unwrap()
    }

    #[test]
    fn secrets_only_open_with_the_same_key_and_owner() {
        let ours = vault("a");
        let encrypted = ours.encrypt(&Secret::new("sk-secret"), "riley").unwrap();
        let again = ours.encrypt(&Secret::new("sk-secret"), "riley").unwrap();
        assert_ne!(encrypted, again);
        assert_eq!(encrypted.len(), "sk-secret".len() + LONGER);
        assert_eq!(
            ours.decrypt(&encrypted, "riley").unwrap().reveal(),
            "sk-secret"
        );
        assert!(ours.decrypt(&encrypted, "alex").is_err());
        assert!(vault("b").decrypt(&encrypted, "riley").is_err());
        for n in 0..encrypted.len() {
            let mut damaged = encrypted.clone();
            damaged[n] ^= 1;
            assert!(ours.decrypt(&damaged, "riley").is_err());
            assert!(ours.decrypt(&encrypted[..n], "riley").is_err());
        }
    }
}
