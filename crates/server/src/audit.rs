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
    SignInEnded,
    HostAdded,
    HostRenamed,
    HostRemoved,
    HostCodeCreated,
    HostJoined,
    HostRefused,
    MachineAdded,
    MachineChanged,
    MachineRemoved,
}

impl Action {
    const ALL: [Self; 14] = [
        Self::InstallationSetUp,
        Self::SignedIn,
        Self::SignInFailed,
        Self::SignedOut,
        Self::SignInEnded,
        Self::HostAdded,
        Self::HostRenamed,
        Self::HostRemoved,
        Self::HostCodeCreated,
        Self::HostJoined,
        Self::HostRefused,
        Self::MachineAdded,
        Self::MachineChanged,
        Self::MachineRemoved,
    ];

    /// The stored name. Changing one orphans existing entries.
    fn key(self) -> &'static str {
        match self {
            Self::InstallationSetUp => "installation.set_up",
            Self::SignedIn => "sign_in.started",
            Self::SignInFailed => "sign_in.failed",
            Self::SignedOut => "sign_in.signed_out",
            Self::SignInEnded => "sign_in.ended",
            Self::HostAdded => "host.added",
            Self::HostRenamed => "host.renamed",
            Self::HostRemoved => "host.removed",
            Self::HostCodeCreated => "host.code_created",
            Self::HostJoined => "host.joined",
            Self::HostRefused => "host.refused",
            Self::MachineAdded => "machine.added",
            Self::MachineChanged => "machine.changed",
            Self::MachineRemoved => "machine.removed",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::InstallationSetUp => "Set up the server",
            Self::SignedIn => "Signed in",
            Self::SignInFailed => "Failed to sign in",
            Self::SignedOut => "Signed out",
            Self::SignInEnded => "Signed out another browser",
            Self::HostAdded => "Added a host",
            Self::HostRenamed => "Renamed a host",
            Self::HostRemoved => "Removed a host",
            Self::HostCodeCreated => "Created a code for a host",
            Self::HostJoined => "Host joined",
            Self::HostRefused => "Host refused",
            Self::MachineAdded => "Added a machine",
            Self::MachineChanged => "Changed a machine",
            Self::MachineRemoved => "Removed a machine",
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
    pub detail: String,
}

impl Event {
    pub fn label(&self) -> &str {
        Action::ALL
            .into_iter()
            .find(|action| action.key() == self.action)
            .map_or(self.action.as_str(), |action| action.label())
    }
}

/// An event to record. Leave out secrets: administrators can read all of it.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    action: Action,
    actor: Option<&'a str>,
    subject: Option<&'a str>,
    detail: &'a str,
}

impl<'a> Entry<'a> {
    pub fn new(action: Action) -> Self {
        Self {
            action,
            actor: None,
            subject: None,
            detail: "",
        }
    }

    pub fn by(self, actor: &'a str) -> Self {
        Self {
            actor: Some(actor),
            ..self
        }
    }

    pub fn about(self, subject: &'a str) -> Self {
        Self {
            subject: Some(subject),
            ..self
        }
    }

    pub fn detail(self, detail: &'a str) -> Self {
        Self { detail, ..self }
    }

    /// Pass the transaction that makes the change, so neither happens alone.
    pub async fn record(self, executor: impl PgExecutor<'_>) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO audit_events (action, actor, subject, detail) VALUES ($1, $2, $3, $4)",
        )
        .bind(self.action.key())
        .bind(self.actor)
        .bind(self.subject)
        .bind(self.detail)
        .execute(executor)
        .await?;
        Ok(())
    }
}

/// Newest first, starting before the event with the given ID.
pub async fn list(pool: &PgPool, before: Option<i64>) -> sqlx::Result<Vec<Event>> {
    sqlx::query_as(
        "SELECT id, at, action, actor, subject, detail FROM audit_events
         WHERE id < $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(before.unwrap_or(i64::MAX))
    .bind(PAGE_SIZE)
    .fetch_all(pool)
    .await
}
