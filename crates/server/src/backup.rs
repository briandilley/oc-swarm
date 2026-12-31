//! What the scripts in `deploy` ask the server, mostly for backups, because only it knows its key
//! and its database. They do the rest with PostgreSQL's own programs.

use std::{collections::HashMap, fs, path::Path, sync::Arc};

use anyhow::{Context, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use sqlx::{PgExecutor, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    ai::AiConnections,
    audit::{Action, Entry},
    database::{Database, newest_schema},
    delegations, direct,
    hosts::{Hosts, lock_host},
    identity::SignedIn,
    redact::Keys,
    sessions::{drop_unsent, stop_in},
    stops::{Because, stop_all_on},
    vault::{Secret, Vault, from_hex},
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
    /// Print a link for someone who can't sign in any more, such as the only administrator. It
    /// works once, for one hour, and replaces everything that they sign in with
    SignInLink { username: String },
    /// Say what is wrong with the name for previews, if anything. `deploy/start` runs this before
    /// it stops the server that runs now
    #[command(hide = true)]
    CheckSettings,
    /// Say which OpenCode the container for phones has, or fail if it doesn't answer. `deploy/start`
    /// runs this next to the server
    #[command(hide = true)]
    CheckPhones,
    /// Describe this installation for a backup. `deploy/backup` runs this by itself
    #[command(hide = true)]
    DescribeBackup,
    /// Read the checksums of a backup, and print a seal for them
    #[command(hide = true)]
    SealBackup,
    /// Read such a description, and print the certificate's key if this server can restore it
    #[command(hide = true)]
    CheckBackup {
        /// The checksums of all its parts
        #[arg(long)]
        checksums: String,
        /// What `seal-backup` said about them
        #[arg(long)]
        seal: String,
        /// The key is lost, so any other one will do
        #[arg(long)]
        without_key: bool,
    },
    /// Bring a restored database up to date before a server uses it
    #[command(hide = true)]
    FinishRestore {
        /// When the backup was made
        #[arg(long)]
        made: String,
        /// Delete what needs the lost key
        #[arg(long)]
        without_key: bool,
    },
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
            "The file encryption-key isn't the key that protects this server's saved \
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

/// Says why this server can't restore a backup with that description, or returns the key of
/// its certificate, if it has one. The checksums have to fit the backup already.
pub fn check(
    description: &str,
    checksums: &str,
    seal: &str,
    vault: &Vault,
    without_key: bool,
) -> anyhow::Result<Option<Secret>> {
    let lines = description.lines().filter_map(|line| line.split_once('='));
    let about: HashMap<_, _> = lines.collect();
    let number = |name: &str| about.get(name).and_then(|value| value.parse::<i64>().ok());
    let (Some(format), Some(schema)) = (number("format"), number("schema")) else {
        bail!("this isn't a backup of OpenCode Swarm, or it is damaged");
    };
    if format > FORMAT || schema > newest_schema() {
        bail!(
            "this backup is from a newer version of the server. Get that version of the source, \
             and try again"
        );
    }
    if without_key {
        return Ok(None);
    }
    let (needed, given) = (about.get("encryption-key"), vault.number());
    if needed != Some(&given) {
        let needed = needed.copied().unwrap_or("another one");
        bail!("that is the encryption key with the number {given}, but this backup needs {needed}");
    }
    let sealed = BASE64_STANDARD.decode(seal.trim()).unwrap_or_default();
    let sealed = vault.decrypt(&sealed, CHECKSUMS).ok();
    if sealed.is_none_or(|sealed| sealed.reveal() != checksums.trim()) {
        bail!(
            "this backup was changed after it was made, so don't trust it. Use another one, and \
             find out who can write to the place where it was kept"
        );
    }
    let Some(sealed) = about.get("certificate-key") else {
        return Ok(None);
    };
    let sealed = BASE64_STANDARD.decode(sealed).unwrap_or_default();
    let key = vault.decrypt(&sealed, CERTIFICATE_KEY).ok();
    let key = key.filter(|key| from_hex(key.reveal()).is_some());
    Ok(Some(key.context(
        "the certificate's key in this backup is damaged",
    )?))
}

/// What people read when something has to wait for [`open`].
pub const CLOSED: &str = "This server was restored from a backup, and is closed until an \
    administrator opens it.";
const NOT_READ: &str = "The server was restored from a backup before the agent read this. Send it \
    again, and add its files again if it had any.";
const NOT_CLONED: &str = "The server was restored from a backup before the repository was copied.";

/// Ends whatever could let someone in who was signed out after the backup was made. Browsers and
/// devices sign in again. Hosts have keys of their own, and stay.
///
/// Also stops everything, and closes the server until an administrator opens it. What was removed
/// since the backup is back, so someone has to look through it first. Prompts that wait for a
/// place keep it, because no agent has started on them. Only those with files don't, because a
/// backup has no files.
pub async fn finish(pool: &PgPool, vault: Arc<Vault>, made: &str) -> anyhow::Result<()> {
    let waiting: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id, owner_id FROM sessions s
         -- Without the key, nobody has an AI connection any more.
         WHERE (waits_since IS NULL OR ai_connection_id IS NULL
                 -- Its plan ends below.
                 OR id IN (SELECT session_id FROM running_tasks)
                 -- Backups from before version 0087 of the database still have their files.
                 OR EXISTS (SELECT 1 FROM session_prompts p JOIN prompt_files f ON f.prompt_id = p.id
                     WHERE p.session_id = s.id AND f.saved_as IS NULL AND f.bytes > 0
                         AND NOT EXISTS (SELECT 1 FROM prompt_file_parts WHERE file_id = f.id)))
             AND (waits_since IS NOT NULL OR clone = 'waiting'
                 OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id))",
    )
    .fetch_all(pool)
    .await?;
    let ai = AiConnections::new(pool.clone(), vault)?;
    let mut secrets = HashMap::new();
    for (_, owner) in &waiting {
        let mut keys = Keys::default();
        keys.add(ai.keys(*owner).await?);
        secrets.insert(*owner, keys);
    }
    let mut change = pool.begin().await?;
    let hosts: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM hosts")
        .fetch_all(&mut *change)
        .await?;
    for host in hosts {
        stop_all_on(&mut change, host, Because::Restored).await?;
        if let Some(name) = lock_host(&mut change, host).await? {
            let why = "The server was restored from a backup, and may be on another computer now";
            direct::turn_off(&mut change, host, &name, None, why).await?;
        }
    }
    for (session, owner) in waiting {
        let keys = &secrets[&owner];
        drop_unsent(&mut change, session, keys, NOT_READ).await?;
        stop_in(&mut change, session, NOT_CLONED, keys).await?;
        sqlx::query("UPDATE sessions SET stopped_because = $2 WHERE id = $1")
            .bind(session)
            .bind(Because::Restored)
            .execute(&mut *change)
            .await?;
    }
    delegations::end_all(&mut change).await?;
    for query in [
        "DELETE FROM device_requests",
        "DELETE FROM passkey_questions",
        "DELETE FROM provider_questions",
        "DELETE FROM found_accounts",
        // Someone may have got an answer since the backup.
        "DELETE FROM bot_messages",
        "DELETE FROM bot_merges",
        "DELETE FROM bot_written",
        // Someone may have used or ended these since.
        "DELETE FROM bot_codes",
        "DELETE FROM bot_app_steps",
        // Bots would answer everything since the backup once more.
        "UPDATE bots SET got_to = NULL",
        // Nobody knows what they heard since, or whether anyone wrote there.
        "UPDATE bot_threads SET status = NULL, note = NULL, warned_at = NULL, used_at = now(),
             quiet = session_id IS NOT NULL",
        // They may have heard all of today's warnings.
        "INSERT INTO bot_spent (bot, channel, day, warned)
             SELECT bot, channel, day, 100 FROM bot_today
             ON CONFLICT (bot, channel, day) DO UPDATE SET warned = excluded.warned",
        // Also ends what people allowed for the tools of a device, which they may have taken back.
        "DELETE FROM sign_ins",
        "DELETE FROM setup_links",
        "DELETE FROM host_codes",
        // Their owners may have stopped sharing them since.
        "DELETE FROM shared_previews",
        // Their pages are gone, and nobody can add them to a prompt any more.
        "DELETE FROM prompt_files WHERE prompt_id IS NULL",
        // The server may have used up these logins since. Using one again could end the current one.
        "UPDATE git_connections SET access_token = NULL, access_ends_at = NULL,
             renewal_token = NULL, renewed_at = NULL",
        "DELETE FROM git_given",
        "UPDATE agents SET outlived_restore = true, logins_unchecked = true,
             after_restore = 'sessions'",
        // An administrator may have changed these since.
        "UPDATE sandboxes SET network_unknown = true",
        // Agents may have heard something else about it since, so they hear it once more.
        "UPDATE sessions SET told_internet = NULL",
        // Nobody waits for these any more. Otherwise the page wouldn't say who isn't signed in.
        "UPDATE plan_logins SET signing_in_until = NULL, awake_until = NULL",
    ] {
        sqlx::query(query).execute(&mut *change).await?;
    }
    sqlx::query(
        "UPDATE installation SET closed_for_backup =
             to_timestamp($1, 'YYYYMMDD-HH24MISS')::timestamp AT TIME ZONE 'UTC'",
    )
    .bind(made)
    .execute(&mut *change)
    .await?;
    let detail = format!("Made at {made} UTC. Everyone was signed out");
    Entry::new(Action::Restored)
        .detail(&detail)
        .record(&mut *change)
        .await?;
    change.commit().await?;
    Ok(())
}

/// When the backup was made, if the server was restored and nobody has opened it yet.
pub async fn closed_for(from: impl PgExecutor<'_>) -> sqlx::Result<Option<OffsetDateTime>> {
    sqlx::query_scalar("SELECT closed_for_backup FROM installation")
        .fetch_one(from)
        .await
}

/// Lets everyone in again, and has hosts delete what is gone here. Only prompts that wait for a
/// place start by themselves. Does nothing if the server is open.
pub async fn open(pool: &PgPool, hosts: &Hosts, by: &SignedIn) -> sqlx::Result<()> {
    let mut change = pool.begin().await?;
    let opened = sqlx::query(
        "UPDATE installation SET closed_for_backup = NULL WHERE closed_for_backup IS NOT NULL",
    )
    .execute(&mut *change)
    .await?;
    if opened.rows_affected() == 0 {
        return Ok(());
    }
    // Their daemons couldn't say anything about them until now.
    for query in [
        "UPDATE deleted_sessions SET waits_since = now()",
        "UPDATE agents SET missing_since = now()",
    ] {
        sqlx::query(query).execute(&mut *change).await?;
    }
    Entry::new(Action::Opened)
        .by(&by.username)
        .record(&mut *change)
        .await?;
    change.commit().await?;
    hosts.sync_all();
    Ok(())
}
