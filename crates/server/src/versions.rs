//! Newer versions of OpenCode than the one that this server was tested with. See ADR 0062.
//!
//! The server asks npm's registry only if an administrator wants that: once, or once a day.

mod tries;

pub use tries::{Refusal, Tries, end_left};

use std::{convert::Infallible, sync::Arc, time::Duration};

use serde::Serialize;
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::{sync::Mutex, time::sleep};

use crate::{
    audit::{Action, Entry},
    backup::closed_for,
    builder::Builder,
    identity::SignedIn,
    packages::{About, Problem, Registry, Version},
};

/// How often to see whether a day is over.
const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);

#[derive(Clone)]
pub struct Versions {
    pool: PgPool,
    builder: Builder,
    /// Two administrators may ask at once, and one answer is enough at a time.
    looking: Arc<Mutex<()>>,
}

/// For administrators: whether there is anything newer to try.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Newer {
    /// The version that this server was tested with.
    tested: String,
    /// Whether it looks once a day.
    looks: bool,
    /// When the registry answered last.
    #[serde(with = "time::serde::rfc3339::option")]
    looked_at: Option<OffsetDateTime>,
    /// Why it didn't answer after that. Empty if it did.
    problem: String,
    newest: Option<Newest>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Newest {
    version: String,
    #[serde(with = "time::serde::rfc3339")]
    published_at: OffsetDateTime,
    /// If not, this server can't use it.
    fits_claude: bool,
}

#[derive(sqlx::FromRow)]
struct Looked {
    looks_for_versions: bool,
    looked_well_at: Option<OffsetDateTime>,
    look_problem: String,
    newest_version: Option<String>,
    newest_published_at: Option<OffsetDateTime>,
    newest_fits_claude: Option<bool>,
}

impl Versions {
    pub fn new(pool: PgPool, builder: Builder) -> Self {
        Self {
            pool,
            builder,
            looking: Arc::default(),
        }
    }

    /// Where OpenCode is published.
    fn registry(&self) -> &Registry {
        self.builder.registry()
    }

    /// Whether this is a release that came after the one that we tested.
    fn is_newer(&self, version: &Version) -> bool {
        version.is_newer_than(self.registry().tested()) == Some(true)
    }

    pub async fn newer(&self) -> sqlx::Result<Newer> {
        let looked: Looked = sqlx::query_as(
            "SELECT looks_for_versions, looked_well_at, look_problem, newest_version,
                 newest_published_at, newest_fits_claude
             FROM installation",
        )
        .fetch_one(&self.pool)
        .await?;
        // The swarm may have been updated since.
        let is_newer = |text: &String| Version::parse(text).is_some_and(|one| self.is_newer(&one));
        let newest = looked.newest_version.filter(is_newer);
        let about = looked.newest_published_at.zip(looked.newest_fits_claude);
        Ok(Newer {
            tested: self.registry().tested().number().into(),
            looks: looked.looks_for_versions,
            looked_at: looked.looked_well_at,
            problem: looked.look_problem,
            newest: newest
                .zip(about)
                .map(|(version, (published_at, fits_claude))| Newest {
                    version,
                    published_at,
                    fits_claude,
                }),
        })
    }

    /// Asks the registry once. What it says, or why it didn't, is in [`Self::newer`] after that.
    pub async fn look(&self) -> sqlx::Result<()> {
        let _only = self.looking.lock().await;
        let known = self.newer().await?.newest;
        let found = self.find(known.as_ref().map(|one| one.version.as_str()));
        match found.await {
            Ok(Found::Nothing) => self.save(None).await,
            Ok(Found::Same) => {
                sqlx::query(
                    "UPDATE installation SET looked_at = now(), looked_well_at = now(),
                         look_problem = ''",
                )
                .execute(&self.pool)
                .await?;
                Ok(())
            }
            Ok(Found::New(about)) => self.save(Some(about)).await,
            Err(problem) => {
                sqlx::query("UPDATE installation SET looked_at = now(), look_problem = $1")
                    .bind(problem.to_string())
                    .execute(&self.pool)
                    .await?;
                Ok(())
            }
        }
    }

    async fn find(&self, known: Option<&str>) -> Result<Found, Problem> {
        let job = self.registry().start();
        let newest = job.newest().await?.into_iter();
        let mut newest = newest.filter(|one| self.is_newer(one));
        let Some(version) = newest.next() else {
            return Ok(Found::Nothing);
        };
        if known == Some(version.number()) {
            return Ok(Found::Same);
        }
        // This is a hundred times larger, so only for a version that is new here.
        Ok(Found::New(job.about(&version).await?))
    }

    async fn save(&self, about: Option<About>) -> sqlx::Result<()> {
        let version = about.as_ref().map(|about| about.version.number());
        sqlx::query(
            "UPDATE installation SET looked_at = now(), looked_well_at = now(), look_problem = '',
                 newest_version = $1, newest_published_at = $2, newest_fits_claude = $3",
        )
        .bind(version)
        .bind(about.as_ref().map(|about| about.published))
        .bind(about.as_ref().map(|about| about.fits_claude))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Has it look once a day, or not any more.
    pub async fn set_looking(&self, by: &SignedIn, looks: bool) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let changed = sqlx::query(
            "UPDATE installation SET looks_for_versions = $1 WHERE looks_for_versions <> $1",
        )
        .bind(looks)
        .execute(&mut *change)
        .await?;
        if changed.rows_affected() > 0 {
            let action = if looks {
                Action::LookingForVersionsOn
            } else {
                Action::LookingForVersionsOff
            };
            Entry::new(action)
                .by(&by.username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await
    }

    /// Looks once a day while an administrator wants that, and never at the same time as others do.
    pub async fn look_daily(self) -> Infallible {
        let every = check_every();
        loop {
            sleep(at_random(every)).await;
            if let Err(error) = self.look_if_due().await {
                tracing::warn!(%error, "can't look for new versions of OpenCode");
            }
            sleep(every).await;
        }
    }

    async fn look_if_due(&self) -> sqlx::Result<()> {
        let due: bool = sqlx::query_scalar(
            "SELECT looks_for_versions
                 AND coalesce(looked_at < now() - interval '1 day', true)
             FROM installation",
        )
        .fetch_one(&self.pool)
        .await?;
        if due && closed_for(&self.pool).await?.is_none() {
            self.look().await?;
        }
        Ok(())
    }
}

enum Found {
    /// Nothing that is newer than ours.
    Nothing,
    /// The one that is known already.
    Same,
    New(About),
}

/// Somewhere between nothing and this.
fn at_random(most: Duration) -> Duration {
    let mut bytes = [0; 4];
    getrandom::fill(&mut bytes).expect("the system can't supply random numbers");
    most.mul_f64(f64::from(u32::from_le_bytes(bytes)) / f64::from(u32::MAX))
}

/// Tests can't wait for an hour.
#[cfg(debug_assertions)]
fn check_every() -> Duration {
    let seconds = std::env::var("SWARM_TEST_VERSION_LOOKS").ok();
    let seconds = seconds.and_then(|seconds| seconds.parse().ok());
    seconds.map_or(CHECK_EVERY, Duration::from_secs)
}

#[cfg(not(debug_assertions))]
fn check_every() -> Duration {
    CHECK_EVERY
}
