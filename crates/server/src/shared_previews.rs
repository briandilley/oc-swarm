//! Ports of sandboxes that their owners show to others. Whoever is signed in and has the link can open
//! a preview of that one port, and gets nothing else of the sandbox.
//!
//! No administrator learns of it from us, so nothing here goes into the audit log.

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    access::hold_access,
    identity::SignedIn,
    lasting::{Lasting, lost},
    opened::OpenedPorts,
    people::lock_owner,
    sandboxes::{Denied, Sandboxes},
    token::Token,
};

/// For each person, over all of their sandboxes.
const MOST_SHARED: i64 = 16;
const NOT_NOW: &str =
    "This preview can't be opened right now. Ask whoever shared it whether its sandbox runs.";
const STOPPED: &str = "This preview isn't shared any more.";

#[derive(Clone)]
pub struct SharedPreviews {
    pool: PgPool,
    sandboxes: Sandboxes,
    lasting: Lasting,
    opened: OpenedPorts,
}

/// What its owner sees. Never the link, because the server doesn't know it any more.
#[derive(serde::Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Shared {
    id: Uuid,
    sandbox_id: Uuid,
    port: i32,
    #[serde(with = "time::serde::rfc3339")]
    ends_at: OffsetDateTime,
}

/// What a link leads to.
#[derive(sqlx::FromRow)]
struct Found {
    id: Uuid,
    sandbox_id: Uuid,
    port: i32,
    owner_id: Uuid,
    username: String,
    ends_at: OffsetDateTime,
}

/// What whoever has a link learns before they open it.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Invitation {
    /// Says which previews are of the same sandbox. It opens nothing.
    sandbox_id: Uuid,
    /// The username of whoever shared it.
    by: String,
    /// Whether that is the person who asks.
    own: bool,
    port: i32,
    /// Whether it can be opened now, because its sandbox runs. Nobody knows here whether the program does.
    ready: bool,
    #[serde(with = "time::serde::rfc3339")]
    ends_at: OffsetDateTime,
}

/// A port that someone may open now.
pub struct Let {
    pub sandbox: Uuid,
    pub port: u16,
    pub opened: Uuid,
}

impl Found {
    /// For questions about the sandbox. Their own sign-ins may all have ended.
    fn owner(&self) -> SignedIn {
        SignedIn {
            id: Uuid::nil(),
            user_id: self.owner_id,
            username: self.username.clone(),
            administrator: false,
            may_add_models: false,
        }
    }
}

impl SharedPreviews {
    pub fn new(pool: PgPool, sandboxes: Sandboxes, lasting: Lasting, opened: OpenedPorts) -> Self {
        Self {
            pool,
            sandboxes,
            lasting,
            opened,
        }
    }

    /// Shares a port, and returns the secret of its link. That is only known here and now.
    pub async fn share(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        port: u16,
    ) -> sqlx::Result<Result<Token, Denied>> {
        if let Err(denied) = self.opened.check(by, sandbox, port).await? {
            return Ok(Err(denied));
        }
        let link = Token::new();
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        // One after the other, so that the count is right.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 89))")
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        // `check` only looks. Whoever takes it away after that wouldn't find this one to end it.
        if !hold_access(&mut change, by.user_id, sandbox).await? {
            return Ok(Err(Denied::Missing));
        }
        let shared: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shared_previews p JOIN sandboxes s ON s.id = sandbox_id
             WHERE owner_id = $1 AND wanted <> 'deleted' AND ends_at > now()",
        )
        .bind(by.user_id)
        .fetch_one(&mut *change)
        .await?;
        if shared >= MOST_SHARED {
            return Ok(Err(Denied::Unavailable(format!(
                "You share {MOST_SHARED} previews already. Stop sharing one first, on the page of its sandbox."
            ))));
        }
        let new: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO shared_previews (sandbox_id, port, link_hash)
             SELECT s.id, $3, $4 FROM sandboxes s
             WHERE s.id = $1 AND owner_id = $2 AND wanted <> 'deleted'
             ON CONFLICT (sandbox_id, port) DO UPDATE
                 SET id = excluded.id, link_hash = excluded.link_hash, ends_at = excluded.ends_at
                 WHERE shared_previews.ends_at <= now()
             RETURNING id",
        )
        .bind(sandbox)
        .bind(by.user_id)
        .bind(i32::from(port))
        .bind(link.hash())
        .fetch_optional(&mut *change)
        .await?;
        if new.is_none() {
            return Ok(Err(Denied::Unavailable(format!(
                "Port {port} is shared already. Stop sharing it first if you need a new link."
            ))));
        }
        change.commit().await?;
        Ok(Ok(link))
    }

    /// What this person shares now.
    pub async fn of(&self, by: &SignedIn) -> sqlx::Result<Vec<Shared>> {
        sqlx::query_as(
            "SELECT p.id, sandbox_id, port, ends_at
             FROM shared_previews p JOIN sandboxes s ON s.id = sandbox_id
             WHERE owner_id = $1 AND wanted <> 'deleted' AND ends_at > now()
             ORDER BY sandbox_id, port",
        )
        .bind(by.user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Ends it, and cuts off everyone who has it open. Returns false if this person shares no such thing.
    pub async fn stop(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<bool> {
        let stopped = sqlx::query(
            "DELETE FROM shared_previews p USING sandboxes s
             WHERE p.id = $1 AND s.id = sandbox_id AND owner_id = $2",
        )
        .bind(id)
        .bind(by.user_id)
        .execute(&self.pool)
        .await?;
        let stopped = stopped.rows_affected() > 0;
        if stopped {
            self.opened.close_shared(id, STOPPED);
        }
        Ok(stopped)
    }

    async fn find(&self, link: &Token) -> sqlx::Result<Option<Found>> {
        // Also without access that was just taken away, before anyone deleted this because of it.
        sqlx::query_as(
            "SELECT p.id, sandbox_id, port, owner_id, username, ends_at
             FROM shared_previews p JOIN sandboxes s ON s.id = sandbox_id
                 JOIN users u ON u.id = owner_id
             WHERE link_hash = $1 AND wanted <> 'deleted' AND ends_at > now() AND EXISTS (
                 SELECT 1 FROM runners r
                 WHERE r.machine_id = s.machine_id AND r.user_id = owner_id)",
        )
        .bind(link.hash())
        .fetch_optional(&self.pool)
        .await
    }

    /// Nothing if the link doesn't work, for whatever reason.
    pub async fn look(&self, by: &SignedIn, link: &Token) -> sqlx::Result<Option<Invitation>> {
        let Some(found) = self.find(link).await? else {
            return Ok(None);
        };
        let ready = match u16::try_from(found.port) {
            Ok(port) => {
                let owner = found.owner();
                let host = self.opened.check(&owner, found.sandbox_id, port);
                host.await?.is_ok()
            }
            Err(_) => false,
        };
        Ok(Some(Invitation {
            sandbox_id: found.sandbox_id,
            own: found.owner_id == by.user_id,
            by: found.username,
            port: found.port,
            ready,
            ends_at: found.ends_at,
        }))
    }

    /// Opens the port for whoever has the link. It never wakes the sandbox up, nor keeps it awake.
    pub async fn open(&self, by: &SignedIn, link: &Token) -> sqlx::Result<Result<Let, Denied>> {
        let Some(found) = self.find(link).await? else {
            return Ok(Err(Denied::Missing));
        };
        let (sandbox, Ok(port)) = (found.sandbox_id, u16::try_from(found.port)) else {
            return Ok(Err(Denied::Missing));
        };
        // Their own preview, which doesn't end with those of the others.
        if found.owner_id == by.user_id {
            let opened = self.opened.open(by, sandbox, port).await?;
            return Ok(opened.map(|opened| Let {
                sandbox,
                port,
                opened,
            }));
        }
        let owner = found.owner();
        // Why it doesn't work is only for its owner to know.
        let Ok(host) = self.opened.check(&owner, sandbox, port).await? else {
            return Ok(Denied::unavailable(NOT_NOW));
        };
        // Looks again at once, because it may have ended since.
        let access = lost(self.sandboxes.hosts.changes(), {
            let (all, link, owner) = (self.clone(), link.hash(), owner.clone());
            move || {
                let (all, link, owner) = (all.clone(), link.clone(), owner.clone());
                async move { all.why_lost(&owner, sandbox, &link).await }
            }
        });
        let (lasting, visitor) = (self.lasting.clone(), by.clone());
        let lost = async move { lasting.unless_signed_out(&visitor, access).await };
        let opened =
            self.opened
                .open_shared(by, (host, owner.user_id), (sandbox, port), found.id, lost);
        Ok(opened.map(|opened| Let {
            sandbox,
            port,
            opened,
        }))
    }

    async fn why_lost(
        &self,
        owner: &SignedIn,
        sandbox: Uuid,
        link: &[u8],
    ) -> sqlx::Result<Option<String>> {
        let shared: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM shared_previews WHERE link_hash = $1 AND ends_at > now())",
        )
        .bind(link)
        .fetch_one(&self.pool)
        .await?;
        if !shared {
            return Ok(Some(STOPPED.into()));
        }
        let host = self.sandboxes.host_of_running(owner, sandbox).await?;
        Ok(host.err().map(|_| NOT_NOW.into()))
    }
}

/// Ends what people share from machines that they may not use any more, for good. Part of
/// [`crate::stops::stop_without_access`].
pub async fn end_without_access(change: &mut sqlx::PgConnection) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM shared_previews WHERE id IN (
             SELECT p.id FROM shared_previews p JOIN sandboxes s ON s.id = sandbox_id
             WHERE NOT EXISTS (
                 SELECT 1 FROM runners r
                 WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)
             ORDER BY p.id FOR UPDATE OF p)",
    )
    .execute(change)
    .await?;
    Ok(())
}
