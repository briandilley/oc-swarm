//! The programs that agent daemons run, with OpenCode in them. Each has a protocol of its own, which
//! can be newer or older than that of the worker.

use sqlx::PgExecutor;
use uuid::Uuid;

/// The first version of the protocol whose workers can fetch programs.
pub const PROGRAMS_SINCE: u32 = 44;

/// Whether a person's agent daemon on a host has everything since this version of the protocol. A
/// host that has never connected can't say.
pub async fn daemon_knows(
    db: impl PgExecutor<'_>,
    host: Uuid,
    person: Uuid,
    since: u32,
) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar("SELECT daemon_protocol($1, $2) >= $3")
        .bind(host)
        .bind(person)
        .bind(since.cast_signed())
        .fetch_one(db)
        .await
}
