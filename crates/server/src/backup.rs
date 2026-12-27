//! What `deploy/backup` and `deploy/upgrade` ask the server, because only it
//! knows its key and its database. Those scripts do the rest with PostgreSQL's own programs.

use std::{fs, path::Path};

use anyhow::{Context, bail};
use base64::{Engine, prelude::BASE64_STANDARD};

use crate::{
    database::Database,
    vault::{Secret, Vault},
};

/// Raise it when an older server would get a description wrong.
const FORMAT: i64 = 1;
/// What the vault knows the certificate's key by.
const CERTIFICATE_KEY: &str = "certificate key";
/// And the checksums of a backup.
const CHECKSUMS: &str = "checksums of a backup";

#[derive(clap::Subcommand)]
pub enum Task {
    /// Bring the database up to date, and stop
    Migrate,
    /// Describe this installation for a backup. `deploy/backup` runs this by itself
    #[command(hide = true)]
    DescribeBackup,
    /// Read the checksums of a backup, and print a seal for them
    #[command(hide = true)]
    SealBackup,
}

/// One `name=value` in each line, so that scripts can read it. Nothing in it is a secret: the
/// certificate's key is encrypted, because whoever has it can pretend to be this server.
///
/// The database may be from any older version, because the first upgrade makes a backup too. So
/// this only uses what has been there since migration 11.
pub async fn describe(
    database: &Database,
    vault: &Vault,
    certificate_key: Option<&Path>,
) -> anyhow::Result<String> {
    let schema: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&database.pool)
        .await
        .context("can't read the database. Start the server once before you back it up")?;
    if !vault.fits(&database.pool).await? {
        bail!(
            "deploy/secrets/encryption-key isn't the key that protects this server's saved \
             secrets, so a backup would be worth less than it seems. Put the original key back"
        );
    }
    let installation: String = sqlx::query_scalar("SELECT id::text FROM installation")
        .fetch_one(&database.pool)
        .await?;
    let mut lines = vec![
        format!("format={FORMAT}"),
        format!("installation={installation}"),
        format!("schema={schema}"),
        format!("encryption-key={}", vault.number()),
    ];
    if let Some(path) = certificate_key {
        let key = fs::read_to_string(path)
            .with_context(|| format!("can't read SWARM_CERTIFICATE_KEY_FILE {}", path.display()))?;
        let sealed = vault.encrypt(&Secret::new(key.trim()), CERTIFICATE_KEY)?;
        lines.push(format!(
            "certificate-key={}",
            BASE64_STANDARD.encode(sealed)
        ));
    }
    Ok(lines.join("\n"))
}

/// Proves later that whoever made a backup with these checksums had the encryption key. Whoever
/// can write to the place where backups are kept could change one otherwise, for example to
/// become an administrator.
pub fn seal(checksums: &str, vault: &Vault) -> anyhow::Result<String> {
    let sealed = vault.encrypt(&Secret::new(checksums.trim()), CHECKSUMS)?;
    Ok(BASE64_STANDARD.encode(sealed))
}
