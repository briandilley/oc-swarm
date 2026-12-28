//! Who people are and how they sign in.

pub mod passkeys;
pub mod ways;

use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use tokio::sync::watch;
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    backup,
    lasting::lost,
    password::Password,
    token::Token,
};
use passkeys::Passkeys;

/// Also counts one whose passkeys only work at an earlier address. Otherwise the next person to
/// start the server elsewhere would set it up again.
const HAS_ADMINISTRATOR: &str = "SELECT EXISTS (SELECT 1 FROM users u WHERE administrator
    AND (password_hash IS NOT NULL OR EXISTS (SELECT 1 FROM passkeys WHERE user_id = u.id)))";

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
    /// Missing if they can't work at the server's address.
    pub passkeys: Option<Passkeys>,
    /// Says whenever sign-ins ended. Some also end because of their age, without this.
    sign_ins_changed: watch::Sender<()>,
}

/// The person behind a request, and the browser or device they signed in with.
#[derive(Clone, sqlx::FromRow)]
pub struct SignedIn {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    /// Never for a device, whoever it belongs to.
    pub administrator: bool,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInSummary {
    pub id: Uuid,
    /// What a device calls itself, or nothing for a browser.
    pub device: Option<String>,
    pub user_agent: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_used_at: OffsetDateTime,
}

/// What someone signs in with.
#[derive(Clone, Copy)]
pub enum Client<'a> {
    /// With what it says about itself.
    Browser(&'a str),
    /// With its name.
    Device(&'a str),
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

pub enum Attempt<T = Token> {
    Done(T),
    Wrong,
    /// Only administrators can sign in until one of them opens the server.
    Closed,
    TooManyAttempts,
    /// They took too long with their passkey, or it isn't the browser that was asked.
    Expired,
}

/// Whether someone knows a password.
enum Checked {
    Right(Person),
    Wrong,
    TooManyAttempts,
}

/// Someone who gave the right password.
struct Person {
    id: Uuid,
    administrator: bool,
    password_hash: Option<String>,
}

impl Identity {
    pub fn new(pool: PgPool, passkeys: Option<Passkeys>) -> Self {
        Self {
            pool,
            passkeys,
            sign_ins_changed: watch::Sender::new(()),
        }
    }

    /// Remembers what passkeys belong to from now on, so that queries can tell which ones work.
    pub async fn remember_name(&self) -> sqlx::Result<()> {
        sqlx::query("UPDATE installation SET passkey_name = $1")
            .bind(self.passkeys.as_ref().map(|passkeys| &passkeys.name))
            .execute(&self.pool)
            .await?;
        Ok(())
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
        let token = start_sign_in(&mut change, id, &username, Client::Browser(user_agent)).await?;
        change.commit().await?;
        self.check_sign_ins();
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
        let token =
            start_sign_in(&mut change, user_id, username, Client::Browser(user_agent)).await?;
        change.commit().await?;
        Ok(SetUp::Done(token))
    }

    pub async fn sign_in(
        &self,
        username: &str,
        password: Password,
        user_agent: &str,
    ) -> anyhow::Result<Attempt> {
        let person = match self.check_password(username, password).await? {
            Checked::Right(person) => person,
            Checked::Wrong => return Ok(Attempt::Wrong),
            Checked::TooManyAttempts => return Ok(Attempt::TooManyAttempts),
        };
        if !person.administrator && backup::closed_for(&self.pool).await?.is_some() {
            return Ok(Attempt::Closed);
        }
        let Some(mut change) = self.begin_as(&person).await? else {
            return Ok(Attempt::Wrong);
        };
        let token = start_sign_in(
            &mut change,
            person.id,
            username,
            Client::Browser(user_agent),
        )
        .await?;
        change.commit().await?;
        Ok(Attempt::Done(token))
    }

    async fn check_password(&self, username: &str, password: Password) -> anyhow::Result<Checked> {
        if !self.may_attempt(username).await? {
            self.record_failure(username, true).await?;
            return Ok(Checked::TooManyAttempts);
        }
        let user: Option<(Uuid, Option<String>, bool)> = sqlx::query_as(
            "SELECT id, password_hash, administrator FROM users WHERE username = $1",
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        let password_hash = user.as_ref().and_then(|(_, hash, _)| hash.clone());
        let matches = password.matches(password_hash).await?;
        let Some((id, password_hash, administrator)) = user.filter(|_| matches) else {
            self.record_failure(username, false).await?;
            return Ok(Checked::Wrong);
        };
        sqlx::query("DELETE FROM sign_in_attempts WHERE username = $1")
            .bind(username)
            .execute(&self.pool)
            .await?;
        Ok(Checked::Right(Person {
            id,
            administrator,
            password_hash,
        }))
    }

    /// Begins a change for someone who gave their password, unless that has changed since. A new
    /// one ends all sign-ins, so the old one can't start another.
    async fn begin_as(
        &self,
        person: &Person,
    ) -> sqlx::Result<Option<Transaction<'static, Postgres>>> {
        let mut change = self.pool.begin().await?;
        let current: Option<Option<String>> =
            sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1 FOR SHARE")
                .bind(person.id)
                .fetch_optional(&mut *change)
                .await?;
        Ok((current.flatten() == person.password_hash).then_some(change))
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

    /// Finds who sent a request. A browser's token doesn't work for a device, or the
    /// other way around. While the server is closed after a restore, only the browsers of
    /// administrators get in.
    pub async fn signed_in(&self, token: &Token, device: bool) -> sqlx::Result<Option<SignedIn>> {
        let signed_in: Option<SignedIn> = sqlx::query_as(
            "SELECT s.id, s.user_id, u.username, u.administrator AND device IS NULL AS administrator
             FROM current_sign_ins s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND (device IS NOT NULL) = $2
                 AND (u.administrator AND device IS NULL
                     OR (SELECT closed_for_backup IS NULL FROM installation))",
        )
        .bind(token.hash())
        .bind(device)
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

    /// Has everything that depends on a sign-in look again whether it is still there.
    pub fn check_sign_ins(&self) {
        self.sign_ins_changed.send_replace(());
    }

    /// Returns once a sign-in has ended, for answers that go on for long. See [`lost`].
    pub async fn ended(&self, sign_in: Uuid) {
        lost(self.sign_ins_changed.subscribe(), || async {
            let found = sqlx::query("SELECT 1 FROM current_sign_ins WHERE id = $1")
                .bind(sign_in)
                .fetch_optional(&self.pool)
                .await?;
            Ok(found.is_none().then_some(()))
        })
        .await;
    }

    /// Where the person is signed in, most recently used first.
    pub async fn sign_ins(&self, of: &SignedIn) -> sqlx::Result<Vec<SignInSummary>> {
        sqlx::query_as(
            "SELECT id, device, user_agent, created_at, last_used_at FROM current_sign_ins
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
        let was_device: Option<bool> = sqlx::query_scalar(
            "DELETE FROM sign_ins WHERE id = $1 AND user_id = $2 RETURNING device IS NOT NULL",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        if let Some(was_device) = was_device {
            let action = if was_device {
                Action::DeviceSignedOut
            } else if id == by.id {
                Action::SignedOut
            } else {
                Action::SignInEnded
            };
            Entry::new(action)
                .by(&by.username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        self.check_sign_ins();
        Ok(())
    }
}

/// Changes to who is an administrator take turns, so that the last one stays.
pub async fn lock_administrators(change: &mut sqlx::PgConnection) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(7305)")
        .execute(change)
        .await?;
    Ok(())
}

pub async fn start_sign_in(
    change: &mut sqlx::PgConnection,
    user_id: Uuid,
    username: &str,
    client: Client<'_>,
) -> sqlx::Result<Token> {
    sqlx::query("DELETE FROM sign_ins WHERE id NOT IN (SELECT id FROM current_sign_ins)")
        .execute(&mut *change)
        .await?;
    let token = Token::new();
    let (action, user_agent, device) = match client {
        Client::Browser(user_agent) => (Action::SignedIn, user_agent, None),
        Client::Device(name) => (Action::DeviceSignedIn, "", Some(name)),
    };
    sqlx::query(
        "INSERT INTO sign_ins (token_hash, user_id, user_agent, device) VALUES ($1, $2, $3, $4)",
    )
    .bind(token.hash())
    .bind(user_id)
    .bind(user_agent)
    .bind(device)
    .execute(&mut *change)
    .await?;
    Entry::new(action).by(username).record(&mut *change).await?;
    Ok(token)
}
