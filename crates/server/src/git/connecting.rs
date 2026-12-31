//! Connects an account at GitHub: a person gets a short code from `gh`, and enters it in their browser.
//!
//! Anyone who has a code can enter it, also with another account. So a new account gets into no
//! sandbox before its owner has seen its name and said that it is theirs.

use serde::Serialize;
use swarm_github::{CODE_PAGE, Why};
use tokio::{sync::watch, task::AbortHandle};

use super::*;

/// GitHub's codes work for that long.
const CODE_WORKS_FOR: time::Duration = time::Duration::minutes(15);
/// How often the server asks who signed in, if GitHub has trouble just then.
const ACCOUNT_TRIES: u32 = 5;

const NO_CODE: &str = "The server can't get a code from GitHub right now. Try again shortly. If that doesn't \
    help, an administrator can look at the container \"github\" beside the server.";
const TOO_MANY_PEOPLE: &str =
    "Several others are connecting GitHub right now. Try again in some minutes.";
const NOT_FINISHED: &str = "The server couldn't finish this. GitHub may still show the login, but \
    nobody uses it. Get a new code.";

/// How far someone is with connecting an account.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Now {
    /// They have to enter this code on that page.
    Waiting {
        code: String,
        page: &'static str,
        #[serde(with = "time::serde::rfc3339")]
        until: OffsetDateTime,
    },
    Connected {
        id: Uuid,
        account: String,
        /// Whether this account was connected before, so that they don't have to say that it is theirs.
        confirmed: bool,
    },
    Failed {
        reason: &'static str,
    },
}

/// Ends the wait at GitHub when it is dropped.
pub(super) struct Connecting {
    /// Of the connection that comes out.
    id: Uuid,
    task: AbortHandle,
    now: watch::Receiver<Now>,
}

impl Drop for Connecting {
    fn drop(&mut self) {
        // If it has a login already, `gh` still holds that, and the server soon ends it there.
        self.task.abort();
    }
}

/// What came out of saving a new account.
struct Added {
    confirmed: bool,
    /// Connections with the same account, which this one has replaced.
    replaced: Vec<Uuid>,
}

/// One that was there before with the same account.
#[derive(sqlx::FromRow)]
struct Before {
    id: Uuid,
    usual: bool,
    confirmed: bool,
    personal: bool,
    author_name: String,
    author_email: String,
}

impl GitConnections {
    /// Gets a code for someone, or returns the one that they have.
    pub async fn connect(&self, by: &SignedIn) -> anyhow::Result<Result<Now, Denied>> {
        // One at a time for each person, so nobody can take the places of others.
        let _turn = self.0.turn(by.user_id).await;
        if let Some(now @ Now::Waiting { .. }) = self.connecting(by) {
            return Ok(Ok(now));
        }
        let id = Uuid::new_v4();
        let until = OffsetDateTime::now_utc() + CODE_WORKS_FOR;
        let (code, sign_in) = match self.0.keeper.sign_in(id).await {
            Ok(begun) => begun,
            Err(Why::Full) => return Ok(Denied::unavailable(TOO_MANY_PEOPLE)),
            Err(_) => return Ok(Denied::unavailable(NO_CODE)),
        };
        let now = Now::Waiting {
            code,
            page: CODE_PAGE,
            until,
        };
        let (tell, told) = watch::channel(now.clone());
        let (inner, owner) = (self.0.clone(), by.user_id);
        let mut connecting = self.0.connecting();
        let task = tokio::spawn(async move {
            let now = match sign_in.end().await {
                Ok(login) => inner.connected(id, owner, &login).await,
                Err(why) => Now::Failed {
                    reason: reason(why),
                },
            };
            tell.send_replace(now);
        });
        connecting.insert(
            owner,
            Connecting {
                id,
                task: task.abort_handle(),
                now: told,
            },
        );
        Ok(Ok(now))
    }

    /// How far the person is, or nothing if they didn't begin.
    pub fn connecting(&self, by: &SignedIn) -> Option<Now> {
        let connecting = self.0.connecting();
        let now = connecting.get(&by.user_id)?.now.borrow().clone();
        Some(now)
    }

    /// The code is worth nothing any more after this.
    pub fn stop_connecting(&self, by: &SignedIn) {
        self.0.connecting().remove(&by.user_id);
    }
}

impl Inner {
    fn connecting(&self) -> MutexGuard<'_, HashMap<Uuid, Connecting>> {
        self.connecting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether someone waits for this connection right now.
    pub(super) fn is_connecting(&self, id: Uuid) -> bool {
        let connecting = self.connecting();
        let mut all = connecting.values();
        all.any(|one| one.id == id && !one.task.is_finished())
    }

    /// Someone has entered the code. `gh` holds the login until the server says that it is saved.
    async fn connected(&self, id: Uuid, owner: Uuid, login: &Login) -> Now {
        let _turn = self.turn(id).await;
        let failed = async || {
            self.keeper.end(id, &login.renewal).await;
            Now::Failed {
                reason: NOT_FINISHED,
            }
        };
        let Some(account) = self.whose(login).await else {
            return failed().await;
        };
        for _ in 0..SAVE_TRIES {
            match self.add_account(id, owner, &account, login).await {
                Ok(Some(added)) => {
                    self.hosts.sync_all();
                    self.keeper.saved(id).await;
                    for old in added.replaced {
                        self.lists.forget(old);
                        // Otherwise the server soon tries again.
                        let _ = self.end(old).await;
                    }
                    return Now::Connected {
                        id,
                        account: account.login,
                        confirmed: added.confirmed,
                    };
                }
                // Its owner was removed in the meantime.
                Ok(None) => return failed().await,
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(error, "can't save a new connection, trying again");
                }
            }
            sleep(Duration::from_secs(1)).await;
        }
        failed().await
    }

    async fn whose(&self, login: &Login) -> Option<github::Account> {
        for _ in 0..ACCOUNT_TRIES {
            match self.github.account(&login.access).await {
                Ok(account) => return Some(account),
                Err(Failure::Refused) => return None,
                Err(Failure::Unclear) => sleep(Duration::from_secs(2)).await,
            }
        }
        None
    }

    /// Saves a new connection. If the person had one with the same account, this one takes over what
    /// they chose for it. Nothing if there is no such person any more.
    async fn add_account(
        &self,
        id: Uuid,
        owner: Uuid,
        account: &github::Account,
        login: &Login,
    ) -> anyhow::Result<Option<Added>> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, owner).await?;
        // An app never told us the number of its account.
        let before: Vec<Before> = sqlx::query_as(
            "SELECT id, usual, confirmed, personal, author_name, author_email
             FROM git_connections WHERE owner_id = $1 AND (account_id = $2
                 OR account_id IS NULL AND lower(account) = lower($3))
             ORDER BY usual DESC, created_at FOR UPDATE",
        )
        .bind(owner)
        .bind(account.id)
        .bind(&account.login)
        .fetch_all(&mut *change)
        .await?;
        let old = before.first();
        let own = |text: &str, new: String| {
            Some(text.to_owned())
                .filter(|it| !it.is_empty())
                .unwrap_or(new)
        };
        let (name, email) = (account.author_name().to_owned(), account.private_email());
        let (name, email) = match old {
            Some(old) => (own(&old.author_name, name), own(&old.author_email, email)),
            None => (name, email),
        };
        let confirmed = before.iter().any(|one| one.confirmed);
        // Its number comes later, because the old one may still have the same.
        let added = sqlx::query(
            "INSERT INTO git_connections (id, owner_id, provider, kind, name, account, access_token,
                 access_ends_at, renewal_token, renewed_at, confirmed, personal, author_name,
                 author_email)
             SELECT $1, id, $3, 'gh', 'GitHub', $4, $5, $6, $7, now(), $8, $9, $10, $11
             FROM users WHERE id = $2",
        )
        .bind(id)
        .bind(owner)
        .bind(GITHUB)
        .bind(&account.login)
        .bind(self.vault.encrypt(&login.access, &access(id, owner))?)
        .bind(login.ends_at)
        .bind(self.vault.encrypt(&login.renewal, &renewal(id, owner))?)
        .bind(confirmed)
        .bind(old.is_some_and(|old| old.personal))
        .bind(name)
        .bind(email)
        .execute(&mut *change)
        .await?;
        if added.rows_affected() == 0 {
            return Ok(None);
        }
        for old in &before {
            sqlx::query(
                "INSERT INTO git_choices (connection_id, sandbox_id, allowed)
                 SELECT $1, sandbox_id, allowed FROM git_choices WHERE connection_id = $2
                 ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(old.id)
            .execute(&mut *change)
            .await?;
            sqlx::query("UPDATE sessions SET git_connection_id = $1 WHERE git_connection_id = $2")
                .bind(id)
                .bind(old.id)
                .execute(&mut *change)
                .await?;
            leave(&mut change, owner, Some(old.id)).await?;
            sqlx::query("DELETE FROM git_connections WHERE id = $1")
                .bind(old.id)
                .execute(&mut *change)
                .await?;
        }
        sqlx::query("UPDATE git_connections SET account_id = $2 WHERE id = $1")
            .bind(id)
            .bind(account.id)
            .execute(&mut *change)
            .await?;
        if before.iter().any(|one| one.usual) {
            use_usually(&mut change, owner, id).await?;
        }
        have_usual(&mut change, owner).await?;
        change.commit().await?;
        Ok(Some(Added {
            confirmed,
            replaced: before.into_iter().map(|one| one.id).collect(),
        }))
    }
}

/// Why nothing came of a code.
fn reason(why: Why) -> &'static str {
    match why {
        Why::Denied => "You said no at GitHub, so nothing was connected.",
        Why::Expired => "Nobody entered the code within 15 minutes. Get a new one.",
        Why::NeverEnds => {
            "GitHub gave a login that never ends by itself. The swarm doesn't keep those, so the \
             server has ended it, and nothing was connected."
        }
        _ => {
            "The server lost its connection to GitHub, so this code doesn't work any more. Get a new one."
        }
    }
}
