//! The service where people can sign in instead of here, if an administrator connects one. It only
//! ever says who someone is.

pub mod accounts;
mod certificates;
mod id_token;
mod requests;

use std::{collections::HashSet, sync::Arc};

use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use url::Url;
use uuid::Uuid;

use crate::{
    audit::{Action, Entry, listed, sentences},
    hosts::Saved,
    identity::{Identity, SignedIn, lock_administrators},
    name::Name,
    people::Member,
    vault::{Secret, Vault},
};
pub use certificates::Certificates;
pub use requests::parse_address;
use requests::{Requests, is_same};

const NO_SECRET: &str = "Enter the client secret, which the provider shows for the swarm.";

#[derive(Clone)]
pub struct SignInProvider {
    pool: PgPool,
    vault: Arc<Vault>,
    identity: Identity,
    requests: Arc<Requests>,
    /// Where it sends people back to. Follows from the server's own address, and never from what
    /// a request claims.
    pub returns_to: String,
}

/// As administrators see it. Never has the client secret.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    name: String,
    address: String,
    client_id: String,
    /// Missing after the encryption key was replaced.
    has_secret: bool,
    /// When the first of its own certificates ends, if someone pasted any.
    #[serde(with = "time::serde::rfc3339::option")]
    certificate_ends: Option<OffsetDateTime>,
    /// What the provider was told to send people back to, if that isn't right any more.
    returned_to: Option<String>,
    /// Why someone couldn't come through it last.
    last_problem: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    last_problem_at: Option<OffsetDateTime>,
    /// Whether it says when it last asked someone who they are. Missing until the server knows.
    says_when: Option<bool>,
    /// Who couldn't sign in without it.
    only_way_for: Vec<Member>,
}

/// What an administrator entered.
pub struct Settings {
    pub name: Name,
    pub address: Url,
    pub client_id: String,
    /// Missing to keep the saved one.
    pub secret: Option<Secret>,
    /// The same.
    pub certificates: Option<Certificates>,
}

pub enum Removed {
    /// With the people and sign-ins that this ended.
    Done(Vec<(Uuid, Uuid)>),
    Missing,
    /// Other people than the administrator saw would lose their only way in.
    Others,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    name: String,
    issuer: String,
    client_id: String,
    has_secret: bool,
    certificates: Vec<Vec<u8>>,
    returns_to: String,
    last_problem: Option<String>,
    last_problem_at: Option<OffsetDateTime>,
    says_when: Option<bool>,
}

const ROW: &str = "SELECT id, name, issuer, client_id, client_secret IS NOT NULL AS has_secret,
    certificates, returns_to, last_problem, last_problem_at, says_when FROM sign_in_provider";

impl SignInProvider {
    pub fn new(pool: PgPool, vault: Arc<Vault>, identity: Identity, server: &Url) -> Self {
        Self {
            requests: Arc::new(Requests::new(pool.clone())),
            pool,
            vault,
            identity,
            returns_to: format!("{server}sign-in/provider"),
        }
    }

    /// The only address of the server where people can leave for the provider. The cookie that they
    /// come back with belongs to it.
    pub fn at(&self) -> String {
        let at = self.returns_to.strip_suffix("/sign-in/provider");
        at.unwrap_or_default().to_owned()
    }

    /// Its name, if people can sign in through it. Never asks the provider, because everyone who
    /// opens a page here waits for this.
    pub async fn offered(&self) -> sqlx::Result<Option<String>> {
        sqlx::query_scalar("SELECT name FROM sign_in_provider WHERE client_secret IS NOT NULL")
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn get(&self) -> sqlx::Result<Option<Connected>> {
        let mut connection = self.pool.acquire().await?;
        let row: Option<Row> = sqlx::query_as(ROW).fetch_optional(&mut *connection).await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let only_way_for = only_way_for(&mut connection).await?;
        Ok(Some(Connected {
            name: row.name,
            address: row.issuer,
            client_id: row.client_id,
            has_secret: row.has_secret,
            certificate_ends: Certificates::saved(row.certificates).end(),
            returned_to: Some(row.returns_to).filter(|before| *before != self.returns_to),
            last_problem: row.last_problem,
            last_problem_at: row.last_problem_at,
            says_when: row.says_when,
            only_way_for,
        }))
    }

    pub async fn connect(&self, by: &SignedIn, new: &Settings) -> anyhow::Result<Saved> {
        let Some(secret) = &new.secret else {
            return Ok(Saved::Refused(NO_SECRET.into()));
        };
        let certificates = new.certificates.clone().unwrap_or_default();
        let issuer = match self.requests.look_at(&new.address, &certificates).await? {
            Ok(places) => places.issuer,
            Err(problem) => return Ok(Saved::Refused(problem)),
        };
        let id = Uuid::new_v4();
        let mut change = self.pool.begin().await?;
        let added = sqlx::query(
            "INSERT INTO sign_in_provider
                 (id, name, issuer, client_id, client_secret, certificates, returns_to)
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (only_row) DO NOTHING",
        )
        .bind(id)
        .bind(new.name.as_str())
        .bind(&issuer)
        .bind(&new.client_id)
        .bind(self.vault.encrypt(secret, &secret_of(id))?)
        .bind(certificates.to_save())
        .bind(&self.returns_to)
        .execute(&mut *change)
        .await?;
        if added.rows_affected() == 0 {
            let reason =
                "There already is a sign-in provider. Change that one, or remove it first.";
            return Ok(Saved::Refused(reason.into()));
        }
        Entry::new(Action::SignInProviderConnected)
            .by(&by.username)
            .about(new.name.as_str())
            .detail(&format!("At {issuer}"))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.requests.forget();
        Ok(Saved::Done)
    }

    /// Changes everything except which provider it is, so all links stay.
    pub async fn change(&self, by: &SignedIn, new: &Settings) -> anyhow::Result<Saved> {
        let saved: Option<Row> = sqlx::query_as(ROW).fetch_optional(&self.pool).await?;
        let Some(saved) = saved else {
            return Ok(Saved::Missing);
        };
        if !is_same(&saved.issuer, new.address.as_str()) {
            return Ok(Saved::Refused(format!(
                "Another address is another provider, where the same account can be someone else. \
                 Remove {} first, and then connect the new one. People link their accounts again.",
                saved.name
            )));
        }
        let own = Certificates::saved(saved.certificates);
        let certificates = new.certificates.as_ref().unwrap_or(&own);
        let issuer = match self.requests.look_at(&new.address, certificates).await? {
            Ok(places) => places.issuer,
            Err(problem) => return Ok(Saved::Refused(problem)),
        };
        if issuer != saved.issuer {
            let reason = "The provider writes its own address in another way now, with or without \
                a / at the end. Change that back there.";
            return Ok(Saved::Refused(reason.into()));
        }
        let mut change = self.pool.begin().await?;
        let query = sqlx::AssertSqlSafe(format!("{ROW} WHERE id = $1 FOR UPDATE"));
        let before: Option<Row> = sqlx::query_as(query)
            .bind(saved.id)
            .fetch_optional(&mut *change)
            .await?;
        let Some(before) = before else {
            return Ok(Saved::Missing);
        };
        let secret = match &new.secret {
            Some(secret) => Some(self.vault.encrypt(secret, &secret_of(before.id))?),
            None if before.has_secret => None,
            None => return Ok(Saved::Refused(NO_SECRET.into())),
        };
        let new_certificates = new.certificates.as_ref().map(Certificates::to_save);
        sqlx::query(
            "UPDATE sign_in_provider SET name = $2, client_id = $3, returns_to = $6,
                 client_secret = coalesce($4, client_secret),
                 certificates = coalesce($5, certificates),
                 last_problem = NULL, last_problem_at = NULL
             WHERE id = $1",
        )
        .bind(before.id)
        .bind(new.name.as_str())
        .bind(&new.client_id)
        .bind(&secret)
        .bind(&new_certificates)
        .bind(&self.returns_to)
        .execute(&mut *change)
        .await?;
        let renamed = before.name != new.name.as_str();
        let other_certificates = new_certificates.is_some_and(|new| new != before.certificates);
        let other = [
            (before.client_id != new.client_id).then_some("client ID"),
            secret.map(|_| "client secret"),
            other_certificates.then_some("certificate"),
        ];
        let other: Vec<String> = other.into_iter().flatten().map(str::to_owned).collect();
        let was = renamed.then(|| format!("Was {}", before.name));
        let detail = sentences([was.unwrap_or_default(), listed("Changed", &other)]);
        if !detail.is_empty() {
            Entry::new(Action::SignInProviderChanged)
                .by(&by.username)
                .about(new.name.as_str())
                .detail(&detail)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        self.requests.forget();
        Ok(Saved::Done)
    }

    /// Ends all links and every browser that came through it. `losing` is who the administrator
    /// saw that can't sign in any more afterward.
    pub async fn remove(&self, by: &SignedIn, losing: HashSet<Uuid>) -> sqlx::Result<Removed> {
        let mut change = self.pool.begin().await?;
        // Otherwise someone could remove their password after we look, because they still have
        // their linked account, and then lose both.
        lock_administrators(&mut change).await?;
        let name: Option<String> =
            sqlx::query_scalar("SELECT name FROM sign_in_provider FOR UPDATE")
                .fetch_optional(&mut *change)
                .await?;
        let Some(name) = name else {
            return Ok(Removed::Missing);
        };
        let lost = only_way_for(&mut change).await?;
        if losing != lost.iter().map(|person| person.id).collect() {
            return Ok(Removed::Others);
        }
        let ended = sqlx::query_as(
            "DELETE FROM sign_ins WHERE provider_id IS NOT NULL RETURNING user_id, id",
        )
        .fetch_all(&mut *change)
        .await?;
        sqlx::query("DELETE FROM sign_in_provider")
            .execute(&mut *change)
            .await?;
        let lost: Vec<_> = lost.into_iter().map(|person| person.username).collect();
        Entry::new(Action::SignInProviderRemoved)
            .by(&by.username)
            .about(&name)
            .detail(&listed("Need a link to sign in again", &lost))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.identity.check_sign_ins();
        Ok(Removed::Done(ended))
    }
}

/// What the vault knows the client secret by.
fn secret_of(provider: Uuid) -> String {
    format!("sign-in provider {provider}")
}

/// Also those who can't come through it right now, because its client secret is missing. Their
/// linked account would work again with a new one.
async fn only_way_for(connection: &mut PgConnection) -> sqlx::Result<Vec<Member>> {
    sqlx::query_as(
        "SELECT id, username FROM users JOIN linked_accounts ON user_id = id
         WHERE id NOT IN (SELECT id FROM able_without_provider) ORDER BY username",
    )
    .fetch_all(connection)
    .await
}
