//! Signing in from a device without a browser of its own, such as OpenCode in a
//! terminal. It works like OAuth's device flow (RFC 8628): the device shows a short
//! code, and a person enters it in a browser where they are already signed in.

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    identity::{Client, SignedIn, start_sign_in},
    token::Token,
};

pub const CODE_WORKS_FOR_SECONDS: u32 = 10 * 60;

/// Without vowels, so that codes don't spell words, and without lookalikes.
const LETTERS: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";
const CODE_LENGTH: usize = 8;
const LONGEST_NAME: usize = 60;
/// Anyone who reaches the server can ask, so this keeps them from filling the database.
const MOST_WAITING: i64 = 1000;
/// In ten minutes, for each person.
const MOST_WRONG_CODES: i32 = 10;

#[derive(Clone)]
pub struct Devices {
    pool: PgPool,
}

/// The short code that a device shows.
pub struct Code(String);

impl Code {
    fn new() -> Self {
        let mut code = String::new();
        while code.len() < CODE_LENGTH {
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes).expect("the system can't supply random numbers");
            // Leaving out the highest numbers makes every letter equally likely.
            let fair = bytes.into_iter().filter(|byte| *byte < 240);
            let letters = fair.map(|byte| char::from(LETTERS[usize::from(byte) % LETTERS.len()]));
            code.extend(letters.take(CODE_LENGTH - code.len()));
        }
        Self(code)
    }

    /// Accepts it however a person types it.
    pub fn typed(text: &str) -> Self {
        let letters = text.chars().filter(char::is_ascii_alphanumeric);
        Self(letters.take(100).collect::<String>().to_ascii_uppercase())
    }

    pub fn shown(&self) -> String {
        let (start, end) = self.0.split_at(CODE_LENGTH / 2);
        format!("{start}-{end}")
    }

    fn hash(&self) -> Vec<u8> {
        Token::received(&self.0).hash()
    }
}

/// What a device calls itself. Strangers choose it and a person decides by it, so it
/// can't contain anything that changes how the text around it reads.
pub struct DeviceName(String);

impl DeviceName {
    pub fn parse(text: &str) -> Self {
        let kept = |c: char| c.is_alphanumeric() || " -_.'’()".contains(c);
        let text: String = text.chars().filter(|c| kept(*c)).collect();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let name: String = text.chars().take(LONGEST_NAME).collect();
        Self(if name.is_empty() {
            "Unnamed device".into()
        } else {
            name
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a person entered a code for.
pub enum Entered<T> {
    Found(T),
    /// Wrong, already used or too old.
    Wrong,
    TooManyWrong,
}

/// What a waiting device hears when it asks.
pub enum Progress {
    Waiting,
    Approved {
        token: Token,
        username: String,
    },
    Refused,
    /// The code is too old, or the device already has its token.
    Gone,
}

impl Devices {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// What a device calls itself.
    pub async fn name(&self, device: &SignedIn) -> sqlx::Result<Option<String>> {
        sqlx::query_scalar("SELECT device FROM sign_ins WHERE id = $1 AND device IS NOT NULL")
            .bind(device.id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Records whether a device shares any of its tools, if that is new. Administrators can
    /// read that, but not what it shares. Closing OpenCode for a while changes nothing.
    pub async fn note_sharing(&self, by: &SignedIn, shares: bool) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let changed = sqlx::query("UPDATE sign_ins SET shares = $2 WHERE id = $1 AND shares <> $2")
            .bind(by.id)
            .bind(shares)
            .execute(&mut *change)
            .await?;
        if changed.rows_affected() == 1 {
            let action = if shares {
                Action::SharingStarted
            } else {
                Action::SharingStopped
            };
            Entry::new(action)
                .by(&by.username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await
    }

    /// Returns the code to show, and the secret that the device asks with.
    pub async fn start(&self, name: &DeviceName) -> sqlx::Result<(Code, Token)> {
        let (code, secret) = (Code::new(), Token::new());
        let mut change = self.pool.begin().await?;
        // One at a time, so that they can't get past the limit together.
        sqlx::query("SELECT pg_advisory_xact_lock(7306)")
            .execute(&mut *change)
            .await?;
        // Making room instead of refusing means a flood can't keep people out for long.
        sqlx::query(
            "DELETE FROM device_requests WHERE expires_at <= now() OR secret_hash IN
                 (SELECT secret_hash FROM device_requests ORDER BY created_at DESC OFFSET $1)",
        )
        .bind(MOST_WAITING - 1)
        .execute(&mut *change)
        .await?;
        sqlx::query(
            "INSERT INTO device_requests (secret_hash, code_hash, name, expires_at)
             VALUES ($1, $2, $3, now() + $4 * interval '1 second')",
        )
        .bind(secret.hash())
        .bind(code.hash())
        .bind(&name.0)
        .bind(f64::from(CODE_WORKS_FOR_SECONDS))
        .execute(&mut *change)
        .await?;
        change.commit().await?;
        Ok((code, secret))
    }

    /// Finds the name of the device that shows a code.
    pub async fn find(&self, by: &SignedIn, code: &Code) -> sqlx::Result<Entered<String>> {
        let mut change = self.pool.begin().await?;
        if !may_enter_code(&mut change, by.user_id).await? {
            return Ok(Entered::TooManyWrong);
        }
        let name: Option<String> = sqlx::query_scalar(
            "SELECT name FROM device_requests
             WHERE code_hash = $1 AND expires_at > now() AND approved_by IS NULL AND NOT refused",
        )
        .bind(code.hash())
        .fetch_optional(&mut *change)
        .await?;
        let Some(name) = name else {
            count_wrong_code(&mut change, by.user_id).await?;
            change.commit().await?;
            return Ok(Entered::Wrong);
        };
        Ok(Entered::Found(name))
    }

    /// Lets the device that shows a code sign in as this person, or refuses it. Either
    /// uses up the code.
    pub async fn answer(
        &self,
        by: &SignedIn,
        code: &Code,
        approve: bool,
    ) -> sqlx::Result<Entered<()>> {
        let mut change = self.pool.begin().await?;
        if !may_enter_code(&mut change, by.user_id).await? {
            return Ok(Entered::TooManyWrong);
        }
        let answered = sqlx::query(
            "UPDATE device_requests SET approved_by = $2, refused = $2 IS NULL
             WHERE code_hash = $1 AND expires_at > now() AND approved_by IS NULL AND NOT refused",
        )
        .bind(code.hash())
        .bind(approve.then_some(by.id))
        .execute(&mut *change)
        .await?;
        let found = answered.rows_affected() == 1;
        if !found {
            count_wrong_code(&mut change, by.user_id).await?;
        } else if !approve {
            Entry::new(Action::DeviceRefused)
                .by(&by.username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(if found {
            Entered::Found(())
        } else {
            Entered::Wrong
        })
    }

    /// Tells a device what the person decided. Its token exists only in this one answer.
    pub async fn progress(&self, secret: &Token) -> sqlx::Result<Progress> {
        let request: Option<(bool, Option<Uuid>)> = sqlx::query_as(
            "SELECT refused, user_id FROM device_requests LEFT JOIN sign_ins s ON s.id = approved_by
             WHERE secret_hash = $1 AND expires_at > now()",
        )
        .bind(secret.hash())
        .fetch_optional(&self.pool)
        .await?;
        let user_id = match request {
            None => return Ok(Progress::Gone),
            Some((true, _)) => return Ok(Progress::Refused),
            Some((false, None)) => return Ok(Progress::Waiting),
            Some((false, Some(user_id))) => user_id,
        };
        let mut change = self.pool.begin().await?;
        // A new password ends all sign-ins, so none may start while it is saved.
        let username: Option<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE id = $1 FOR SHARE")
                .bind(user_id)
                .fetch_optional(&mut *change)
                .await?;
        let name: Option<String> = sqlx::query_scalar(
            "DELETE FROM device_requests WHERE secret_hash = $1 AND expires_at > now()
                 AND approved_by IN (SELECT id FROM current_sign_ins)
             RETURNING name",
        )
        .bind(secret.hash())
        .fetch_optional(&mut *change)
        .await?;
        let (Some(username), Some(name)) = (username, name) else {
            return Ok(Progress::Gone);
        };
        let token = start_sign_in(&mut change, user_id, &username, Client::Device(&name)).await?;
        change.commit().await?;
        Ok(Progress::Approved { token, username })
    }
}

/// Holds the person's row until the change ends, so simultaneous guesses can't slip
/// through.
async fn may_enter_code(change: &mut PgConnection, user: Uuid) -> sqlx::Result<bool> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .execute(&mut *change)
        .await?;
    sqlx::query("DELETE FROM wrong_device_codes WHERE user_id = $1 AND since < now() - interval '10 minutes'")
        .bind(user)
        .execute(&mut *change)
        .await?;
    let wrong: Option<i32> =
        sqlx::query_scalar("SELECT count FROM wrong_device_codes WHERE user_id = $1")
            .bind(user)
            .fetch_optional(change)
            .await?;
    Ok(wrong.unwrap_or(0) < MOST_WRONG_CODES)
}

async fn count_wrong_code(change: &mut PgConnection, user: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO wrong_device_codes AS w (user_id, count) VALUES ($1, 1)
         ON CONFLICT (user_id) DO UPDATE SET count = w.count + 1",
    )
    .bind(user)
    .execute(change)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_easy_to_type() {
        let code = Code::new();
        let shown = code.shown();
        assert_eq!(shown.len(), 9);
        assert!(shown.bytes().all(|c| c == b'-' || LETTERS.contains(&c)));
        for typed in [
            shown.to_lowercase(),
            format!(" {} ", shown.replace('-', " ")),
        ] {
            assert_eq!(Code::typed(&typed).0, code.0);
        }
    }

    #[test]
    fn device_names_cannot_mislead() {
        let long = "a".repeat(100);
        for (given, expected) in [
            ("Alex's laptop", "Alex's laptop"),
            ("Büro-PC.local", "Büro-PC.local"),
            (" a\n\n b\t", "a b"),
            ("safe\u{202e}\u{200b}\u{0}<b>\"", "safeb"),
            ("\u{202e}", "Unnamed device"),
            (&long, &long[..60]),
        ] {
            assert_eq!(DeviceName::parse(given).0, expected);
        }
    }
}
