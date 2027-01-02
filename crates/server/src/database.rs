use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sqlx::{
    PgPool,
    migrate::{MigrateError, Migrator},
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::time::timeout;

const CHECK_TIMEOUT: Duration = Duration::from_secs(2);

static MIGRATIONS: Migrator = sqlx::migrate!();

/// Whether a query failed only because the database is away, for example while it restarts.
pub fn is_away(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut => true,
        // It says that it stops, ended suddenly, or is still starting.
        sqlx::Error::Database(error) => {
            matches!(error.code().as_deref(), Some("57P01" | "57P02" | "57P03"))
        }
        _ => false,
    }
}

/// The newest schema that this server knows.
pub fn newest_schema() -> i64 {
    let versions = MIGRATIONS.iter().map(|migration| migration.version);
    versions.max().unwrap_or_default()
}

/// The server's database, which may be unavailable at any time.
#[derive(Clone)]
pub struct Database {
    pub pool: PgPool,
    prepared: Arc<AtomicBool>,
}

/// Whether bringing it up to date failed because a newer server has used this database.
/// Trying again can't help then.
pub fn is_too_new(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref(),
        Some(MigrateError::VersionMissing(_) | MigrateError::VersionTooNew(..))
    )
}

impl Database {
    /// Returns at once. Connections open when they are first needed.
    pub fn new(options: PgConnectOptions) -> Self {
        Self {
            pool: PgPoolOptions::new()
                .acquire_timeout(Duration::from_secs(5))
                .after_connect(|connection, _| {
                    Box::pin(async move {
                        // PostgreSQL would compile a query first if it expects much work, also from parts that
                        // it then skips. For a list of sessions, that took several times as long as the query.
                        sqlx::query("SET jit = off").execute(connection).await?;
                        Ok(())
                    })
                })
                .connect_lazy_with(options),
            prepared: Arc::default(),
        }
    }

    /// Brings the schema up to date.
    pub async fn migrate(&self) -> anyhow::Result<()> {
        Ok(MIGRATIONS.run(&self.pool).await?)
    }

    /// Call once everything that needs the database at startup is done.
    pub fn mark_prepared(&self) {
        self.prepared.store(true, Ordering::Release);
    }

    pub async fn is_ready(&self) -> bool {
        self.prepared.load(Ordering::Acquire)
            && matches!(
                timeout(CHECK_TIMEOUT, sqlx::query("SELECT 1").execute(&self.pool)).await,
                Ok(Ok(_))
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn postgresql_compiles_none_of_our_queries() {
        let postgres = std::env::var("TEST_POSTGRES")
            .expect("run the tests with ./check, which starts PostgreSQL");
        let url = format!("postgres://postgres:test@{postgres}/postgres");
        let database = Database::new(url.parse().unwrap());
        let jit: String = sqlx::query_scalar("SHOW jit")
            .fetch_one(&database.pool)
            .await
            .unwrap();
        assert_eq!(jit, "off");
    }
}
