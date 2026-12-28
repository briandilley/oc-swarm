//! The ways in that a person has: a password, passkeys or both. They change their own only
//! shortly after they proved who they are, and always keep one that works.

use sqlx::{Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;
use webauthn_rs::prelude::{PublicKeyCredential, RegisterPublicKeyCredential};

use super::{
    Attempt, Checked, Client, Identity, SignedIn, has_administrator, lock_administrators,
    passkeys::{ANSWER_WITHIN_MINUTES, Answer, Owner, Purpose, Question, Refusal},
    start_sign_in,
};
use crate::{
    audit::{Action, Entry},
    backup,
    name::Name,
    password::Password,
    token::Token,
};

/// Signing in counts too. After that, a browser that someone left open can't change anything.
pub const RECENT_MINUTES: u32 = 10;
pub const MOST_PASSKEYS: i64 = 20;

/// How someone can sign in.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ways {
    pub password: bool,
    pub passkeys: Vec<PasskeySummary>,
    /// Whether they can change any of it now, or have to confirm that it's them.
    pub confirmed: bool,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasskeySummary {
    pub id: Uuid,
    pub name: String,
    pub server_name: String,
    /// The server has another name now if not.
    pub works: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
}

/// How a change of someone's own ways in ended.
pub enum Change<T = ()> {
    Done(T),
    Missing,
    NotConfirmed,
    /// They couldn't sign in any more.
    LastWay,
    /// No administrator could sign in any more without the sign-in provider.
    LastAdministrator,
    TooMany,
    /// Passkeys don't work at the server's address.
    NoPasskeys,
    /// The answer of the browser isn't right.
    Wrong,
    Expired,
    /// Someone has this passkey already.
    Taken,
}

impl<T> Change<T> {
    pub fn map<U>(self, with: impl FnOnce(T) -> U) -> Change<U> {
        match self {
            Self::Done(done) => Change::Done(with(done)),
            Self::Missing => Change::Missing,
            Self::NotConfirmed => Change::NotConfirmed,
            Self::LastWay => Change::LastWay,
            Self::LastAdministrator => Change::LastAdministrator,
            Self::TooMany => Change::TooMany,
            Self::NoPasskeys => Change::NoPasskeys,
            Self::Wrong => Change::Wrong,
            Self::Expired => Change::Expired,
            Self::Taken => Change::Taken,
        }
    }
}

/// Someone who proved with a passkey who they are, in a change that holds their row.
struct Proven {
    change: Transaction<'static, Postgres>,
    user_id: Uuid,
    username: String,
    administrator: bool,
}

impl Identity {
    pub async fn ways(&self, by: &SignedIn) -> sqlx::Result<Ways> {
        let (password, confirmed) = sqlx::query_as(
            "SELECT password_hash IS NOT NULL, confirmed_at > now() - $2 * interval '1 minute'
             FROM sign_ins s JOIN users u ON u.id = s.user_id WHERE s.id = $1",
        )
        .bind(by.id)
        .bind(f64::from(RECENT_MINUTES))
        .fetch_one(&self.pool)
        .await?;
        let passkeys = sqlx::query_as(
            "SELECT id, name, server_name, created_at, last_used_at,
                 server_name IS NOT DISTINCT FROM $2 AS works
             FROM passkeys WHERE user_id = $1 ORDER BY created_at, id",
        )
        .bind(by.user_id)
        .bind(self.passkeys.as_ref().map(|passkeys| &passkeys.name))
        .fetch_all(&self.pool)
        .await?;
        Ok(Ways {
            password,
            passkeys,
            confirmed,
        })
    }

    /// Proves again in this browser who someone is. Counts like signing in, so that nobody can
    /// guess a password here either.
    pub async fn confirm_with_password(
        &self,
        by: &SignedIn,
        password: Password,
    ) -> anyhow::Result<Attempt<()>> {
        let person = match self.check_password(&by.username, password).await? {
            Checked::Right(person) => person,
            Checked::Wrong => return Ok(Attempt::Wrong),
            Checked::TooManyAttempts => return Ok(Attempt::TooManyAttempts),
        };
        let Some(mut change) = self.begin_as(&person).await? else {
            return Ok(Attempt::Wrong);
        };
        confirm(&mut change, by).await?;
        change.commit().await?;
        Ok(Attempt::Done(()))
    }

    /// Asks any browser that can sign in for a passkey, or nothing if none work here.
    pub async fn ask_to_sign_in(&self) -> anyhow::Result<Option<Question>> {
        Ok(match &self.passkeys {
            Some(passkeys) => Some(passkeys.ask(Purpose::SignIn, &[]).await?),
            None => None,
        })
    }

    pub async fn sign_in_with_passkey(
        &self,
        token: &Token,
        answer: &PublicKeyCredential,
        user_agent: &str,
    ) -> anyhow::Result<Attempt> {
        let proof = self.prove(Purpose::SignIn, token, answer, None).await?;
        let mut proven = match proof {
            Ok(proven) => proven,
            Err(refused) => return Ok(refused),
        };
        if !proven.administrator && backup::closed_for(&mut *proven.change).await?.is_some() {
            // Still remembers that the passkey was used.
            proven.change.commit().await?;
            return Ok(Attempt::Closed);
        }
        let started = start_sign_in(
            &mut proven.change,
            proven.user_id,
            &proven.username,
            Client::Browser(user_agent),
        );
        let token = started.await?;
        proven.change.commit().await?;
        Ok(Attempt::Done(token))
    }

    /// Asks for one of the person's own passkeys.
    pub async fn ask_to_confirm(&self, by: &SignedIn) -> anyhow::Result<Option<Question>> {
        let Some(passkeys) = &self.passkeys else {
            return Ok(None);
        };
        let theirs: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT credential_id FROM passkeys WHERE user_id = $1 AND server_name = $2 ORDER BY id",
        )
        .bind(by.user_id)
        .bind(&passkeys.name)
        .fetch_all(&self.pool)
        .await?;
        let question = passkeys.ask(Purpose::Confirm(by.id), &theirs).await?;
        Ok(Some(question))
    }

    pub async fn confirm_with_passkey(
        &self,
        by: &SignedIn,
        token: &Token,
        answer: &PublicKeyCredential,
    ) -> anyhow::Result<Attempt<()>> {
        let purpose = Purpose::Confirm(by.id);
        let proof = self.prove(purpose, token, answer, Some(by.user_id)).await?;
        let mut proven = match proof {
            Ok(proven) => proven,
            Err(refused) => return Ok(refused),
        };
        confirm(&mut proven.change, by).await?;
        proven.change.commit().await?;
        Ok(Attempt::Done(()))
    }

    /// Finds out whose passkey answered. Every refusal looks the same from outside, so that nobody
    /// learns which passkeys exist. Wrong passwords don't count here, so whoever guesses someone's
    /// password can't lock out their passkeys too.
    async fn prove<T>(
        &self,
        purpose: Purpose<'_>,
        token: &Token,
        answer: &PublicKeyCredential,
        only: Option<Uuid>,
    ) -> anyhow::Result<Result<Proven, Attempt<T>>> {
        let Some(passkeys) = &self.passkeys else {
            return Ok(Err(Attempt::Expired));
        };
        let Some(question) = passkeys.take_question(purpose, token).await? else {
            return Ok(Err(Attempt::Expired));
        };
        let failed = Entry::new(Action::SignInFailed);
        let known: Option<(Uuid, Uuid, String)> = sqlx::query_as(
            "SELECT p.id, u.id, username FROM passkeys p JOIN users u ON u.id = user_id
             WHERE credential_id = $1 AND server_name = $2 AND ($3 IS NULL OR u.id = $3)",
        )
        .bind(answer.get_credential_id())
        .bind(&passkeys.name)
        .bind(only)
        .fetch_optional(&self.pool)
        .await?;
        let Some((id, user_id, username)) = known else {
            let entry = failed.detail("Unknown passkey");
            entry.record_occasionally(&self.pool).await?;
            return Ok(Err(Attempt::Wrong));
        };
        // No username has a space.
        let counted = format!("passkey {id}");
        if !self.may_attempt(&counted).await? {
            let entry = failed.about(&username).detail("Too many attempts");
            entry.record_occasionally(&self.pool).await?;
            return Ok(Err(Attempt::TooManyAttempts));
        }
        let mut change = self.pool.begin().await?;
        let administrator: Option<bool> =
            sqlx::query_scalar("SELECT administrator FROM users WHERE id = $1 FOR UPDATE")
                .bind(user_id)
                .fetch_optional(&mut *change)
                .await?;
        let Some(administrator) = administrator else {
            return Ok(Err(Attempt::Wrong));
        };
        let checked = passkeys.check(&mut change, id, question, answer).await?;
        if let Err(refusal) = checked {
            let detail = match refusal {
                Refusal::Wrong => "With a passkey",
                Refusal::Copied => "Someone may have a copy of their passkey",
            };
            let entry = failed.about(&username).detail(detail);
            entry.record(&mut *change).await?;
            change.commit().await?;
            return Ok(Err(Attempt::Wrong));
        }
        sqlx::query("DELETE FROM sign_in_attempts WHERE username = $1")
            .bind(&counted)
            .execute(&mut *change)
            .await?;
        Ok(Ok(Proven {
            change,
            user_id,
            username,
            administrator,
        }))
    }

    pub async fn start_passkey(&self, by: &SignedIn) -> anyhow::Result<Change<Question>> {
        let Some(passkeys) = &self.passkeys else {
            return Ok(Change::NoPasskeys);
        };
        let Some(mut change) = self.begin_own(by, RECENT_MINUTES).await? else {
            return Ok(Change::NotConfirmed);
        };
        if has_too_many(&mut change, by).await? {
            return Ok(Change::TooMany);
        }
        let known =
            sqlx::query_scalar("SELECT credential_id FROM passkeys WHERE user_id = $1 ORDER BY id")
                .bind(by.user_id)
                .fetch_all(&mut *change)
                .await?;
        drop(change);
        let owner = Owner {
            id: by.user_id,
            username: by.username.clone(),
        };
        let question = passkeys.ask_for_new(Purpose::Add(by.id), owner, known);
        Ok(Change::Done(question.await?))
    }

    pub async fn add_passkey(
        &self,
        by: &SignedIn,
        token: &Token,
        answer: &RegisterPublicKeyCredential,
        name: &Name,
    ) -> anyhow::Result<Change> {
        let Some(passkeys) = &self.passkeys else {
            return Ok(Change::NoPasskeys);
        };
        let new = match passkeys
            .check_new(Purpose::Add(by.id), token, answer)
            .await?
        {
            Answer::Right(new) => new,
            Answer::Wrong => return Ok(Change::Wrong),
            Answer::Expired => return Ok(Change::Expired),
        };
        // They had confirmed when they began.
        let within = RECENT_MINUTES + ANSWER_WITHIN_MINUTES;
        let Some(mut change) = self.begin_own(by, within).await? else {
            return Ok(Change::NotConfirmed);
        };
        if has_too_many(&mut change, by).await? {
            return Ok(Change::TooMany);
        }
        if !passkeys.save(&mut change, &new, name).await? {
            return Ok(Change::Taken);
        }
        Entry::new(Action::PasskeyAdded)
            .by(&by.username)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Change::Done(()))
    }

    pub async fn rename_passkey(
        &self,
        by: &SignedIn,
        id: Uuid,
        name: &Name,
    ) -> sqlx::Result<Change> {
        let Some(mut change) = self.begin_own(by, RECENT_MINUTES).await? else {
            return Ok(Change::NotConfirmed);
        };
        let renamed = sqlx::query("UPDATE passkeys SET name = $3 WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(by.user_id)
            .bind(name.as_str())
            .execute(&mut *change)
            .await?;
        if renamed.rows_affected() == 0 {
            return Ok(Change::Missing);
        }
        Entry::new(Action::PasskeyRenamed)
            .by(&by.username)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Change::Done(()))
    }

    pub async fn remove_passkey(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Change> {
        let Some((mut change, managed)) = self.begin_removing(by).await? else {
            return Ok(Change::NotConfirmed);
        };
        let removed = sqlx::query("DELETE FROM passkeys WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        if removed.rows_affected() == 0 {
            return Ok(Change::Missing);
        }
        finish_removing(change, by, managed, Action::PasskeyRemoved).await
    }

    /// Chooses a password, also for someone who has only passkeys. Ends their other browsers,
    /// because someone else may have known the old one, and returns which those were. Devices
    /// stay, because they can't change how someone signs in and people work with them.
    pub async fn choose_password(
        &self,
        by: &SignedIn,
        password: Password,
    ) -> anyhow::Result<Change<Vec<Uuid>>> {
        // Checked again later. This keeps an open browser from making us hash passwords.
        if self.begin_own(by, RECENT_MINUTES).await?.is_none() {
            return Ok(Change::NotConfirmed);
        }
        let hash = password.hash().await?;
        let Some(mut change) = self.begin_own(by, RECENT_MINUTES).await? else {
            return Ok(Change::NotConfirmed);
        };
        sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
            .bind(by.user_id)
            .bind(hash)
            .execute(&mut *change)
            .await?;
        let ended: Vec<Uuid> = sqlx::query_scalar(
            "DELETE FROM sign_ins WHERE user_id = $1 AND id <> $2 AND device IS NULL RETURNING id",
        )
        .bind(by.user_id)
        .bind(by.id)
        .fetch_all(&mut *change)
        .await?;
        Entry::new(Action::PasswordChosen)
            .by(&by.username)
            .detail("Signed out their other browsers")
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.check_sign_ins();
        Ok(Change::Done(ended))
    }

    pub async fn remove_password(&self, by: &SignedIn) -> sqlx::Result<Change> {
        let Some((mut change, managed)) = self.begin_removing(by).await? else {
            return Ok(Change::NotConfirmed);
        };
        let removed = sqlx::query(
            "UPDATE users SET password_hash = NULL WHERE id = $1 AND password_hash IS NOT NULL",
        )
        .bind(by.user_id)
        .execute(&mut *change)
        .await?;
        if removed.rows_affected() == 0 {
            return Ok(Change::Missing);
        }
        finish_removing(change, by, managed, Action::PasswordRemoved).await
    }

    /// Begins a change of someone's own ways in, and holds their row until it ends. Returns
    /// nothing if they didn't prove lately who they are, or their sign-in has ended meanwhile.
    pub async fn begin_own(
        &self,
        by: &SignedIn,
        within_minutes: u32,
    ) -> sqlx::Result<Option<Transaction<'static, Postgres>>> {
        let mut change = self.pool.begin().await?;
        let confirmed = lock_own(&mut change, by, within_minutes).await?;
        Ok(confirmed.then_some(change))
    }

    /// The same for a change that takes one away. Also returns whether an administrator can sign
    /// in without the sign-in provider until then.
    pub async fn begin_removing(
        &self,
        by: &SignedIn,
    ) -> sqlx::Result<Option<(Transaction<'static, Postgres>, bool)>> {
        let mut change = self.pool.begin().await?;
        // Comes before any person's row, like everywhere else.
        lock_administrators(&mut change).await?;
        if !lock_own(&mut change, by, RECENT_MINUTES).await? {
            return Ok(None);
        }
        let managed = has_administrator(&mut change).await?;
        Ok(Some((change, managed)))
    }
}

/// Holds the person's row. Returns whether they proved in time who they are.
async fn lock_own(
    change: &mut Transaction<'_, Postgres>,
    by: &SignedIn,
    within_minutes: u32,
) -> sqlx::Result<bool> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(by.user_id)
        .execute(&mut **change)
        .await?;
    let confirmed = sqlx::query(
        "SELECT 1 FROM sign_ins WHERE id = $1 AND user_id = $2
             AND confirmed_at > now() - $3 * interval '1 minute'",
    )
    .bind(by.id)
    .bind(by.user_id)
    .bind(f64::from(within_minutes))
    .fetch_optional(&mut **change)
    .await?;
    Ok(confirmed.is_some())
}

async fn confirm(change: &mut Transaction<'_, Postgres>, by: &SignedIn) -> sqlx::Result<()> {
    sqlx::query("UPDATE sign_ins SET confirmed_at = now() WHERE id = $1")
        .bind(by.id)
        .execute(&mut **change)
        .await?;
    Entry::new(Action::Confirmed)
        .by(&by.username)
        .record(&mut **change)
        .await
}

async fn has_too_many(change: &mut Transaction<'_, Postgres>, by: &SignedIn) -> sqlx::Result<bool> {
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM passkeys WHERE user_id = $1")
        .bind(by.user_id)
        .fetch_one(&mut **change)
        .await?;
    Ok(count >= MOST_PASSKEYS)
}

/// Takes the removal back if nothing is left that works at the server's address, or if nobody
/// could manage the server without the sign-in provider any more.
pub async fn finish_removing(
    mut change: Transaction<'_, Postgres>,
    by: &SignedIn,
    managed: bool,
    action: Action,
) -> sqlx::Result<Change> {
    let able = sqlx::query("SELECT 1 FROM able_to_sign_in WHERE id = $1")
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
    if able.is_none() {
        return Ok(Change::LastWay);
    }
    if managed && !has_administrator(&mut change).await? {
        return Ok(Change::LastAdministrator);
    }
    Entry::new(action)
        .by(&by.username)
        .record(&mut *change)
        .await?;
    change.commit().await?;
    Ok(Change::Done(()))
}
