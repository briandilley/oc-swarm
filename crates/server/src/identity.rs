//! Who people are and how they sign in.

use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::time::{Duration, sleep};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    password::Password,
    token::Token,
};

pub const HAS_ADMINISTRATOR: &str =
    "SELECT EXISTS (SELECT 1 FROM users WHERE administrator AND password_hash IS NOT NULL)";

const CHECK_SIGN_IN_EVERY: Duration = Duration::from_secs(10);

/// Returns the username in its stored form, or nothing if it breaks the rules.
pub fn parse_username(text: &str) -> Option<String> {
    let name = text.trim().to_ascii_lowercase();
    let valid = name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    valid.then_some(name)
}

#[derive(Clone)]
pub struct Identity {
    pool: PgPool,
}

/// The person behind a request, and the browser they signed in with.
#[derive(sqlx::FromRow)]
pub struct SignedIn {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub administrator: bool,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInSummary {
    pub id: Uuid,
    pub user_agent: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_used_at: OffsetDateTime,
}

/// Who a private link is for.
pub enum Invited {
    FirstAdministrator,
    Person(String),
}

pub enum SetUp {
    Done(Token),
    LinkInvalid,
    UsernameTaken,
}

pub enum Attempt {
    Done(Token),
    Wrong,
    TooManyAttempts,
}

impl Identity {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn is_set_up(&self) -> sqlx::Result<bool> {
        sqlx::query_scalar(HAS_ADMINISTRATOR)
            .fetch_one(&self.pool)
            .await
    }

    /// Creates a link for the first administrator, replacing any earlier one.
    /// Returns nothing if an administrator can already sign in.
    pub async fn offer_setup(&self) -> sqlx::Result<Option<Token>> {
        let mut change = self.pool.begin().await?;
        lock_administrators(&mut change).await?;
        sqlx::query("DELETE FROM setup_links WHERE user_id IS NULL")
            .execute(&mut *change)
            .await?;
        let set_up: bool = sqlx::query_scalar(HAS_ADMINISTRATOR)
            .fetch_one(&mut *change)
            .await?;
        let token = (!set_up).then(Token::new);
        if let Some(token) = &token {
            sqlx::query("INSERT INTO setup_links (token_hash, expires_at) VALUES ($1, now() + interval '1 hour')")
                .bind(token.hash())
                .execute(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(token)
    }

    /// Returns nothing if the link is wrong, used or expired.
    pub async fn invited(&self, link: &Token) -> sqlx::Result<Option<Invited>> {
        let username: Option<Option<String>> = sqlx::query_scalar(
            "SELECT u.username FROM setup_links l LEFT JOIN users u ON u.id = l.user_id
             WHERE token_hash = $1 AND expires_at > now()",
        )
        .bind(link.hash())
        .fetch_optional(&self.pool)
        .await?;
        Ok(username.map(|username| username.map_or(Invited::FirstAdministrator, Invited::Person)))
    }

    /// Uses up a person's link, sets their password and signs them in. Their
    /// earlier sign-ins end. Returns nothing if the link no longer works.
    pub async fn choose_password(
        &self,
        link: &Token,
        password: Password,
        user_agent: &str,
    ) -> anyhow::Result<Option<Token>> {
        let password_hash = password.hash().await?;
        let mut change = self.pool.begin().await?;
        // Every change holds the person's row first, so that none wait for each other.
        let user: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT u.id, username FROM users u JOIN setup_links l ON l.user_id = u.id
             WHERE token_hash = $1 FOR UPDATE OF u",
        )
        .bind(link.hash())
        .fetch_optional(&mut *change)
        .await?;
        let Some((id, username)) = user else {
            return Ok(None);
        };
        let used =
            sqlx::query("DELETE FROM setup_links WHERE token_hash = $1 AND expires_at > now()")
                .bind(link.hash())
                .execute(&mut *change)
                .await?;
        if used.rows_affected() == 0 {
            return Ok(None);
        }
        sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
            .bind(id)
            .bind(password_hash)
            .execute(&mut *change)
            .await?;
        sqlx::query("DELETE FROM sign_ins WHERE user_id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        sqlx::query("DELETE FROM sign_in_attempts WHERE username = $1")
            .bind(&username)
            .execute(&mut *change)
            .await?;
        Entry::new(Action::PasswordChosen)
            .by(&username)
            .record(&mut *change)
            .await?;
        let token = start_sign_in(&mut change, id, &username, user_agent).await?;
        change.commit().await?;
        Ok(Some(token))
    }

    /// Uses up the link, creates the first administrator and signs them in.
    pub async fn set_up(
        &self,
        link: &Token,
        username: &str,
        password: Password,
        user_agent: &str,
    ) -> anyhow::Result<SetUp> {
        let password_hash = password.hash().await?;

        let mut change = self.pool.begin().await?;
        lock_administrators(&mut change).await?;
        let used =
            sqlx::query("DELETE FROM setup_links WHERE token_hash = $1 AND expires_at > now() AND user_id IS NULL")
                .bind(link.hash())
                .execute(&mut *change)
                .await?;
        if used.rows_affected() == 0 {
            return Ok(SetUp::LinkInvalid);
        }
        let user_id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO users (username, administrator, password_hash) VALUES ($1, true, $2)
             ON CONFLICT (username) DO NOTHING RETURNING id",
        )
        .bind(username)
        .bind(password_hash)
        .fetch_optional(&mut *change)
        .await?;
        let Some(user_id) = user_id else {
            // Rolls back, so the link still works.
            return Ok(SetUp::UsernameTaken);
        };
        Entry::new(Action::InstallationSetUp)
            .by(username)
            .record(&mut *change)
            .await?;
        let token = start_sign_in(&mut change, user_id, username, user_agent).await?;
        change.commit().await?;
        Ok(SetUp::Done(token))
    }

    pub async fn sign_in(
        &self,
        username: &str,
        password: Password,
        user_agent: &str,
    ) -> anyhow::Result<Attempt> {
        if !self.may_attempt(username).await? {
            self.record_failure(username, true).await?;
            return Ok(Attempt::TooManyAttempts);
        }
        let user: Option<(Uuid, Option<String>)> =
            sqlx::query_as("SELECT id, password_hash FROM users WHERE username = $1")
                .bind(username)
                .fetch_optional(&self.pool)
                .await?;
        let (user_id, password_hash) = user.unzip();
        let password_hash = password_hash.flatten();
        let matches = password.matches(password_hash.clone()).await?;

        let Some(user_id) = user_id.filter(|_| matches) else {
            self.record_failure(username, false).await?;
            return Ok(Attempt::Wrong);
        };
        let mut change = self.pool.begin().await?;
        // A new password ends all sign-ins, so the old one can't start another.
        let current: Option<Option<String>> =
            sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1 FOR SHARE")
                .bind(user_id)
                .fetch_optional(&mut *change)
                .await?;
        if current.flatten() != password_hash {
            return Ok(Attempt::Wrong);
        }
        sqlx::query("DELETE FROM sign_in_attempts WHERE username = $1")
            .bind(username)
            .execute(&mut *change)
            .await?;
        let token = start_sign_in(&mut change, user_id, username, user_agent).await?;
        change.commit().await?;
        Ok(Attempt::Done(token))
    }

    /// An unknown username may be a mistyped password, so it is left out.
    pub async fn record_failure(&self, username: &str, had_to_wait: bool) -> sqlx::Result<()> {
        let known: Option<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE username = $1")
                .bind(username)
                .fetch_optional(&self.pool)
                .await?;
        let entry = Entry::new(Action::SignInFailed);
        match known {
            // Checking a password is slow, and there are only so many tries.
            Some(name) if !had_to_wait => entry.about(&name).record(&self.pool).await,
            Some(name) => {
                let entry = entry.about(&name).detail("Too many attempts");
                entry.record_occasionally(&self.pool).await
            }
            None => {
                let entry = entry.detail("Unknown username");
                entry.record_occasionally(&self.pool).await
            }
        }
    }

    /// Counts an attempt before checking it, so simultaneous guesses can't slip
    /// through. The fifth and later attempts in a day each start a longer wait,
    /// up to a minute.
    async fn may_attempt(&self, username: &str) -> sqlx::Result<bool> {
        sqlx::query("DELETE FROM sign_in_attempts WHERE last_at < now() - interval '1 day'")
            .execute(&self.pool)
            .await?;
        let counted = sqlx::query(
            "INSERT INTO sign_in_attempts AS a VALUES ($1, 1, now(), now())
             ON CONFLICT (username) DO UPDATE SET
                 attempts = a.attempts + 1,
                 last_at = now(),
                 retry_at = now() + CASE WHEN a.attempts < 4 THEN interval '0'
                     ELSE least(interval '1 minute', interval '8 seconds' * 2 ^ least(a.attempts - 4, 3))
                 END
             WHERE a.retry_at <= now()",
        )
        .bind(username)
        .execute(&self.pool)
        .await?;
        Ok(counted.rows_affected() == 1)
    }

    /// Finds who sent a request.
    pub async fn signed_in(&self, token: &Token) -> sqlx::Result<Option<SignedIn>> {
        let signed_in: Option<SignedIn> = sqlx::query_as(
            "SELECT s.id, s.user_id, u.username, u.administrator
             FROM current_sign_ins s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1",
        )
        .bind(token.hash())
        .fetch_optional(&self.pool)
        .await?;
        if let Some(signed_in) = &signed_in {
            sqlx::query(
                "UPDATE sign_ins SET last_used_at = now()
                 WHERE id = $1 AND last_used_at < now() - interval '1 minute'",
            )
            .bind(signed_in.id)
            .execute(&self.pool)
            .await?;
        }
        Ok(signed_in)
    }

    /// Returns once a sign-in has ended, for answers that go on for long.
    pub async fn ended(&self, sign_in: Uuid) {
        loop {
            sleep(CHECK_SIGN_IN_EVERY).await;
            let found = sqlx::query("SELECT 1 FROM current_sign_ins WHERE id = $1")
                .bind(sign_in)
                .fetch_optional(&self.pool)
                .await;
            // The page connects again if it was only the database.
            if !matches!(found, Ok(Some(_))) {
                return;
            }
        }
    }

    /// Where the person is signed in, most recently used first.
    pub async fn sign_ins(&self, of: &SignedIn) -> sqlx::Result<Vec<SignInSummary>> {
        sqlx::query_as(
            "SELECT id, user_agent, created_at, last_used_at FROM current_sign_ins
             WHERE user_id = $1
             ORDER BY last_used_at DESC, created_at DESC",
        )
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Ends one of the person's own sign-ins. Any other ID does nothing.
    pub async fn end_sign_in(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let ended = sqlx::query("DELETE FROM sign_ins WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        if ended.rows_affected() == 1 {
            let action = if id == by.id {
                Action::SignedOut
            } else {
                Action::SignInEnded
            };
            Entry::new(action)
                .by(&by.username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await
    }
}

/// Changes to who is an administrator take turns, so that the last one stays.
pub async fn lock_administrators(change: &mut sqlx::PgConnection) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(7305)")
        .execute(change)
        .await?;
    Ok(())
}

async fn start_sign_in(
    change: &mut sqlx::PgConnection,
    user_id: Uuid,
    username: &str,
    user_agent: &str,
) -> sqlx::Result<Token> {
    sqlx::query("DELETE FROM sign_ins WHERE id NOT IN (SELECT id FROM current_sign_ins)")
        .execute(&mut *change)
        .await?;
    let token = Token::new();
    sqlx::query("INSERT INTO sign_ins (token_hash, user_id, user_agent) VALUES ($1, $2, $3)")
        .bind(token.hash())
        .bind(user_id)
        .bind(user_agent)
        .execute(&mut *change)
        .await?;
    Entry::new(Action::SignedIn)
        .by(username)
        .record(&mut *change)
        .await?;
    Ok(token)
}
