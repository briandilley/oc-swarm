use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::time::timeout;

const CHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// The server's database, which may be unavailable at any time.
#[derive(Clone)]
pub struct Database {
    pub pool: PgPool,
    prepared: Arc<AtomicBool>,
}

impl Database {
    /// Returns at once. Connections open when they are first needed.
    pub fn new(options: PgConnectOptions) -> Self {
        Self {
            pool: PgPoolOptions::new()
                .acquire_timeout(Duration::from_secs(5))
                .connect_lazy_with(options),
            prepared: Arc::default(),
        }
    }

    /// Brings the schema up to date.
    pub async fn migrate(&self) -> anyhow::Result<()> {
        Ok(sqlx::migrate!().run(&self.pool).await?)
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
