//! The record of sign-ins and access changes.

use sqlx::{PgExecutor, PgPool};
use time::OffsetDateTime;

pub const PAGE_SIZE: i64 = 100;

#[derive(Clone, Copy)]
pub enum Action {
    InstallationSetUp,
    SignedIn,
    SignInFailed,
    SignedOut,
    SessionEnded,
}

impl Action {
    const ALL: [Self; 5] = [
        Self::InstallationSetUp,
        Self::SignedIn,
        Self::SignInFailed,
        Self::SignedOut,
        Self::SessionEnded,
    ];

    /// The stored name. Changing one orphans existing entries.
    fn key(self) -> &'static str {
        match self {
            Self::InstallationSetUp => "installation.set_up",
            Self::SignedIn => "session.signed_in",
            Self::SignInFailed => "session.sign_in_failed",
            Self::SignedOut => "session.signed_out",
            Self::SessionEnded => "session.ended",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::InstallationSetUp => "Set up the server",
            Self::SignedIn => "Signed in",
            Self::SignInFailed => "Failed to sign in",
            Self::SignedOut => "Signed out",
            Self::SessionEnded => "Ended another session",
        }
    }
}

#[derive(sqlx::FromRow)]
pub struct Event {
    pub id: i64,
    pub at: OffsetDateTime,
    action: String,
    pub actor: Option<String>,
    pub subject: Option<String>,
}

impl Event {
    pub fn label(&self) -> &str {
        Action::ALL
            .into_iter()
            .find(|action| action.key() == self.action)
            .map_or(self.action.as_str(), |action| action.label())
    }
}

/// Pass the transaction that makes the change, so neither happens alone.
pub async fn record(
    executor: impl PgExecutor<'_>,
    action: Action,
    actor: Option<&str>,
    subject: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO audit_events (action, actor, subject) VALUES ($1, $2, $3)")
        .bind(action.key())
        .bind(actor)
        .bind(subject)
        .execute(executor)
        .await?;
    Ok(())
}

/// Newest first, starting before the event with the given ID.
pub async fn list(pool: &PgPool, before: Option<i64>) -> sqlx::Result<Vec<Event>> {
    sqlx::query_as(
        "SELECT id, at, action, actor, subject FROM audit_events
         WHERE id < $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(before.unwrap_or(i64::MAX))
    .bind(PAGE_SIZE)
    .fetch_all(pool)
    .await
}
