//! Who people are and how they sign in.

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    audit::{self, Action},
    password::Password,
    token::Token,
};

const LOCK_SETUP: &str = "SELECT pg_advisory_xact_lock(7305)";
const HAS_ADMINISTRATOR: &str =
    "SELECT EXISTS (SELECT 1 FROM users WHERE administrator AND password_hash IS NOT NULL)";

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

/// The signed-in person behind a request.
#[derive(sqlx::FromRow)]
pub struct Session {
    pub id: Uuid,
    user_id: Uuid,
    pub username: String,
    pub administrator: bool,
}

#[derive(sqlx::FromRow)]
pub struct SessionSummary {
    pub id: Uuid,
    pub user_agent: String,
    pub created_at: OffsetDateTime,
    pub last_used_at: OffsetDateTime,
}

pub enum SetUp {
    Done(Token),
    LinkInvalid,
    UsernameTaken,
}

pub enum SignIn {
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
        sqlx::query(LOCK_SETUP).execute(&mut *change).await?;
        sqlx::query("DELETE FROM setup_links")
            .execute(&mut *change)
            .await?;
        let set_up: bool = sqlx::query_scalar(HAS_ADMINISTRATOR)
            .fetch_one(&mut *change)
            .await?;
        let token = (!set_up).then(Token::new);
        if let Some(token) = &token {
            sqlx::query("INSERT INTO setup_links VALUES ($1, now() + interval '1 hour')")
                .bind(token.hash())
                .execute(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(token)
    }

    pub async fn setup_link_works(&self, link: &Token) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM setup_links WHERE token_hash = $1 AND expires_at > now())",
        )
        .bind(link.hash())
        .fetch_one(&self.pool)
        .await
    }

    /// Uses up the link, creates the first administrator and signs them in.
    pub async fn set_up(
        &self,
        link: &Token,
        username: &str,
        password: Password,
        user_agent: &str,
    ) -> anyhow::Result<SetUp> {
        // Checked again below. This keeps strangers from making us hash passwords.
        if !self.setup_link_works(link).await? {
            return Ok(SetUp::LinkInvalid);
        }
        let password_hash = password.hash().await?;

        let mut change = self.pool.begin().await?;
        sqlx::query(LOCK_SETUP).execute(&mut *change).await?;
        let used =
            sqlx::query("DELETE FROM setup_links WHERE token_hash = $1 AND expires_at > now()")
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
        audit::record(
            &mut *change,
            Action::InstallationSetUp,
            Some(username),
            None,
        )
        .await?;
        let token = start_session(&mut change, user_id, username, user_agent).await?;
        change.commit().await?;
        Ok(SetUp::Done(token))
    }

    pub async fn sign_in(
        &self,
        username: &str,
        password: Password,
        user_agent: &str,
    ) -> anyhow::Result<SignIn> {
        if !self.may_attempt(username).await? {
            return Ok(SignIn::TooManyAttempts);
        }
        let user: Option<(Uuid, Option<String>)> =
            sqlx::query_as("SELECT id, password_hash FROM users WHERE username = $1")
                .bind(username)
                .fetch_optional(&self.pool)
                .await?;
        let (user_id, password_hash) = user.unzip();
        let matches = password.matches(password_hash.flatten()).await?;

        let Some(user_id) = user_id.filter(|_| matches) else {
            // An unknown username may be a mistyped password, so leave it out.
            let subject = user_id.map(|_| username);
            audit::record(&self.pool, Action::SignInFailed, None, subject).await?;
            return Ok(SignIn::Wrong);
        };
        let mut change = self.pool.begin().await?;
        sqlx::query("DELETE FROM sign_in_attempts WHERE username = $1")
            .bind(username)
            .execute(&mut *change)
            .await?;
        let token = start_session(&mut change, user_id, username, user_agent).await?;
        change.commit().await?;
        Ok(SignIn::Done(token))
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

    /// Finds the session for a request. Sessions end after a week unused or 30
    /// days in total.
    pub async fn session(&self, token: &Token) -> sqlx::Result<Option<Session>> {
        let session: Option<Session> = sqlx::query_as(
            "SELECT s.id, s.user_id, u.username, u.administrator
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1
                 AND s.created_at > now() - interval '30 days'
                 AND s.last_used_at > now() - interval '7 days'",
        )
        .bind(token.hash())
        .fetch_optional(&self.pool)
        .await?;
        if let Some(session) = &session {
            sqlx::query(
                "UPDATE sessions SET last_used_at = now()
                 WHERE id = $1 AND last_used_at < now() - interval '1 minute'",
            )
            .bind(session.id)
            .execute(&self.pool)
            .await?;
        }
        Ok(session)
    }

    /// The person's sessions, most recently used first.
    pub async fn sessions(&self, of: &Session) -> sqlx::Result<Vec<SessionSummary>> {
        sqlx::query_as(
            "SELECT id, user_agent, created_at, last_used_at FROM sessions
             WHERE user_id = $1
                 AND created_at > now() - interval '30 days'
                 AND last_used_at > now() - interval '7 days'
             ORDER BY last_used_at DESC, created_at DESC",
        )
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Ends one of the person's own sessions. Any other ID does nothing.
    pub async fn end_session(&self, by: &Session, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let ended = sqlx::query("DELETE FROM sessions WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        if ended.rows_affected() == 1 {
            let action = if id == by.id {
                Action::SignedOut
            } else {
                Action::SessionEnded
            };
            audit::record(&mut *change, action, Some(&by.username), None).await?;
        }
        change.commit().await
    }
}

async fn start_session(
    change: &mut sqlx::PgConnection,
    user_id: Uuid,
    username: &str,
    user_agent: &str,
) -> sqlx::Result<Token> {
    sqlx::query(
        "DELETE FROM sessions WHERE created_at <= now() - interval '30 days'
             OR last_used_at <= now() - interval '7 days'",
    )
    .execute(&mut *change)
    .await?;
    let token = Token::new();
    sqlx::query("INSERT INTO sessions (token_hash, user_id, user_agent) VALUES ($1, $2, $3)")
        .bind(token.hash())
        .bind(user_id)
        .bind(user_agent)
        .execute(&mut *change)
        .await?;
    audit::record(&mut *change, Action::SignedIn, Some(username), None).await?;
    Ok(token)
}
