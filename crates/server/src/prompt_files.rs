//! Files that people add to prompts. They wait here, encrypted, until their prompt can go to
//! the agent. Nothing in here ever logs a name.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use axum::body::Bytes;
use futures_util::{Stream, StreamExt};
use sqlx::{PgConnection, PgPool};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::{
    history::{drop_prompts, lock_session},
    identity::SignedIn,
    redact::Keys,
    sandboxes::Denied,
    vault::Vault,
};

/// For one prompt, together.
pub const LARGEST: i64 = 20 << 20;
pub const TOO_LARGE: &str = "The files of a prompt can have up to 20 MB together. Put larger ones \
     in the sandbox with its file explorer.";
pub const MOST_FILES: usize = 10;
/// For one person, together.
const MOST_WAITING: i64 = 100 << 20;
const MOST_AT_ONCE: usize = 3;
/// How long an upload may stand still.
const STALLED: Duration = Duration::from_secs(30);
/// Encrypted one by one, so that no file is in memory as a whole.
const PART: usize = 1 << 20;
const LOOK_EVERY: Duration = Duration::from_secs(10 * 60);

#[derive(Clone)]
pub struct PromptFiles(Arc<Inner>);

struct Inner {
    pool: PgPool,
    vault: Arc<Vault>,
    /// How many uploads each person has right now.
    busy: Mutex<HashMap<Uuid, usize>>,
}

pub struct NewFile {
    pub id: Uuid,
    pub name: String,
    pub bytes: i64,
}

/// Says what a part belongs to, so that it can't be used anywhere else.
fn part_of(file: Uuid, owner: Uuid, number: i32) -> String {
    format!("part {number} of file {file} of {owner}")
}

impl PromptFiles {
    /// Also deletes what nobody sent, as long as the server runs.
    pub fn new(pool: PgPool, vault: Arc<Vault>) -> Self {
        let cleaned = pool.clone();
        tokio::spawn(async move {
            loop {
                sleep(LOOK_EVERY).await;
                if let Err(error) = delete_unsent(&cleaned).await {
                    tracing::warn!(%error, "can't delete files that were never sent");
                }
            }
        });
        Self(Arc::new(Inner {
            pool,
            vault,
            busy: Mutex::default(),
        }))
    }

    /// Keeps a file until its prompt arrives. One that is sent again starts over.
    pub async fn receive(
        &self,
        by: &SignedIn,
        new: NewFile,
        mut parts: impl Stream<Item = Result<Bytes, axum::Error>> + Unpin,
    ) -> anyhow::Result<Result<(), Denied>> {
        let _place = match self.take_place(by.user_id) {
            Ok(place) => place,
            Err(denied) => return Ok(Err(denied)),
        };
        let attempt = match self.begin(by, &new).await? {
            Ok(attempt) => attempt,
            Err(denied) => return Ok(Err(denied)),
        };
        let mut part = Vec::new();
        let (mut number, mut total) = (0, 0);
        loop {
            let more = match timeout(STALLED, parts.next()).await {
                Ok(Some(Ok(more))) => more,
                Ok(None) => break,
                Ok(Some(Err(_))) | Err(_) => {
                    return Ok(Denied::unavailable("The upload was cut off."));
                }
            };
            total += more.len() as i64;
            if total > new.bytes {
                break;
            }
            let mut rest = &more[..];
            while part.len() + rest.len() >= PART {
                let (now, later) = rest.split_at(PART - part.len());
                part.extend(now);
                rest = later;
                if !self.keep(by, &new, attempt, number, &part).await? {
                    return Ok(Denied::unavailable("This file was sent again."));
                }
                part.clear();
                number += 1;
            }
            part.extend(rest);
        }
        if total != new.bytes {
            return Ok(Denied::unavailable("This file changed while it was sent."));
        }
        if !part.is_empty() && !self.keep(by, &new, attempt, number, &part).await? {
            return Ok(Denied::unavailable("This file was sent again."));
        }
        sqlx::query("UPDATE prompt_files SET complete = true WHERE id = $1 AND attempt = $2")
            .bind(new.id)
            .bind(attempt)
            .execute(&self.0.pool)
            .await?;
        Ok(Ok(()))
    }

    /// Makes room for a file, and forgets what arrived of it before.
    async fn begin(&self, by: &SignedIn, new: &NewFile) -> sqlx::Result<Result<Uuid, Denied>> {
        delete_unsent(&self.0.pool).await?;
        let mut change = self.0.pool.begin().await?;
        // Unlike most changes, two of the same person's have to wait for each other here, or
        // both would get the last room.
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        let waiting: i64 = sqlx::query_scalar(
            "SELECT coalesce(sum(bytes), 0) FROM prompt_files WHERE owner_id = $1 AND id <> $2",
        )
        .bind(by.user_id)
        .bind(new.id)
        .fetch_one(&mut *change)
        .await?;
        if waiting + new.bytes > MOST_WAITING {
            return Ok(Denied::unavailable(
                "Up to 100 MB of your files can wait for agents. Send this once some of them \
                 have arrived.",
            ));
        }
        let attempt = Uuid::new_v4();
        let begun = sqlx::query(
            "INSERT INTO prompt_files (id, owner_id, name, bytes, attempt)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (id) DO UPDATE SET name = $3, bytes = $4, attempt = $5, complete = false,
                 created_at = now()
             WHERE prompt_files.owner_id = $2 AND prompt_files.prompt_id IS NULL",
        )
        .bind(new.id)
        .bind(by.user_id)
        .bind(&new.name)
        .bind(new.bytes as i32)
        .bind(attempt)
        .execute(&mut *change)
        .await?;
        if begun.rows_affected() == 0 {
            return Ok(Denied::unavailable("This file was sent already."));
        }
        sqlx::query("DELETE FROM prompt_file_parts WHERE file_id = $1")
            .bind(new.id)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Ok(attempt))
    }

    /// Returns whether this is still the latest attempt.
    async fn keep(
        &self,
        by: &SignedIn,
        new: &NewFile,
        attempt: Uuid,
        number: i32,
        part: &[u8],
    ) -> anyhow::Result<bool> {
        let of = part_of(new.id, by.user_id, number);
        // The lock keeps a new attempt from starting in between.
        let kept = sqlx::query(
            "INSERT INTO prompt_file_parts (file_id, number, contents)
             SELECT id, $3, $4 FROM prompt_files WHERE id = $1 AND attempt = $2 FOR SHARE",
        )
        .bind(new.id)
        .bind(attempt)
        .bind(number)
        .bind(self.0.vault.encrypt_bytes(part, &of)?)
        .execute(&self.0.pool)
        .await?;
        Ok(kept.rows_affected() == 1)
    }

    fn take_place(&self, person: Uuid) -> Result<Place, Denied> {
        let mut busy = self.busy();
        let count = busy.entry(person).or_default();
        if *count >= MOST_AT_ONCE {
            return Err(Denied::Unavailable(format!(
                "You are sending {MOST_AT_ONCE} files already. Wait until one is done."
            )));
        }
        *count += 1;
        Ok(Place(self.clone(), person))
    }

    fn busy(&self) -> MutexGuard<'_, HashMap<Uuid, usize>> {
        self.0.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One of the uploads that a person can have at once.
struct Place(PromptFiles, Uuid);

impl Drop for Place {
    fn drop(&mut self) {
        let mut busy = self.0.busy();
        if let Some(count) = busy.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                busy.remove(&self.1);
            }
        }
    }
}

async fn delete_unsent(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM prompt_files
         WHERE prompt_id IS NULL AND created_at < now() - interval '1 hour'",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Gives files to a new prompt of the same person. Returns whether all of them are there. Roll
/// back if not.
pub async fn claim(
    change: &mut PgConnection,
    owner: Uuid,
    prompt: &str,
    files: &[Uuid],
) -> sqlx::Result<bool> {
    if files.is_empty() {
        return Ok(true);
    }
    let claimed: Vec<i32> = sqlx::query_scalar(
        "UPDATE prompt_files f SET prompt_id = $1, position = chosen.position
         FROM unnest($2::uuid[]) WITH ORDINALITY AS chosen (id, position)
         WHERE f.id = chosen.id AND owner_id = $3 AND complete AND prompt_id IS NULL
         RETURNING bytes",
    )
    .bind(prompt)
    .bind(files)
    .bind(owner)
    .fetch_all(change)
    .await?;
    let total: i64 = claimed.iter().copied().map(i64::from).sum();
    Ok(claimed.len() == files.len() && files.len() <= MOST_FILES && total <= LARGEST)
}

/// Deletes all files that wait, because nobody can read them any more. Their prompts make no
/// sense without them, so those are taken back.
pub async fn lose_all(change: &mut PgConnection) -> sqlx::Result<()> {
    let prompts: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT session_id, p.id FROM session_prompts p
             JOIN prompt_files f ON prompt_id = p.id JOIN prompt_file_parts ON file_id = f.id
         ORDER BY 1, 2",
    )
    .fetch_all(&mut *change)
    .await?;
    for (session, prompt) in prompts {
        lock_session(change, session).await?;
        // Those keys can't be read either.
        drop_prompts(change, session, &[prompt], &Keys::default()).await?;
    }
    sqlx::query("DELETE FROM prompt_files WHERE prompt_id IS NULL")
        .execute(change)
        .await?;
    Ok(())
}
