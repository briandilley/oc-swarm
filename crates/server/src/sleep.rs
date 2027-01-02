//! Personal sandboxes that nobody uses go to sleep, so that their place is free for others. They
//! are stopped like any other, and whatever needs one wakes it up.
//!
//! Agents, their questions and their prompts are in the database already, so this only adds what
//! people do themselves. See the view `sandbox_uses`. What they type in terminals is only known
//! in the sandbox, so that is asked last.
//!
//! If their owner needs the place, they sleep sooner, see `room.rs`. Separate ones only do then.

use std::{collections::HashMap, convert::Infallible, time::Duration};

use futures_util::future::join_all;
use serde_json::json;
use sqlx::PgConnection;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::{Instant, sleep, timeout};
use uuid::Uuid;

use crate::{
    history::add_entry,
    hosts::lock_host,
    identity::SignedIn,
    line::WAITS_SINCE,
    live::Update,
    room::{MAKES_ROOM, session_called},
    sandboxes::{Denied, Sandboxes, lock_host_of},
    stops::{Because, stop_in_sandboxes},
    terminals::{Quiet, are_quiet},
};

/// Also how long nothing falls asleep after a host connects. Until then, the server hears what
/// happened there in the meantime.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// How long someone waits for a sandbox that wakes up. Proxies often give up after a minute.
const LONGEST_WAKE: Duration = Duration::from_secs(45);
const CHECK_EVERY: Duration = Duration::from_millis(300);

/// Sandboxes that run, as `b`, with what [`UNUSED`] and [`KEPT`] need.
pub const RUNS: &str = "FROM sandboxes b JOIN sandbox_uses u ON u.id = b.id
        JOIN machines m ON m.id = b.machine_id JOIN hosts h ON h.id = m.host_id
    WHERE b.wanted = 'running' AND b.reported = 'running'";

/// Those that nobody used for long enough. What only goes through opened ports counts
/// for as long as people can keep one running. A bot only has shared ones, one for each
/// thread, and nobody could stop those by hand.
const UNUSED: &str = "(b.personal OR b.owner_id IN (SELECT id FROM users WHERE bot))
        AND greatest(u.last_used_at, least(coalesce(b.previewed_at, u.last_used_at),
                u.last_used_at + make_interval(hours => h.most_awake_hours)))
            < now() - make_interval(mins => h.idle_minutes)";

/// Why one of them still has to stay awake, or null. Also a prompt that its agent never got,
/// because that would wait for the next one. Without an AI connection, it can't use the sandbox.
pub const KEPT: &str = "CASE
        WHEN b.awake_until > now() THEN 'its owner keeps it running'
        WHEN EXISTS (SELECT 1 FROM session_prompts p JOIN sessions s ON s.id = p.session_id
            WHERE s.sandbox_id = b.id AND NOT p.sent AND (s.ai_connection_id IS NOT NULL
                OR EXISTS (SELECT 1 FROM next_models n WHERE n.session_id = s.id)))
            THEN 'a prompt waits for its agent'
        WHEN u.in_use THEN 'an agent works there, waits for an answer or left a command running'
    END";

/// What an administrator chooses for a host.
#[derive(Clone, Copy, PartialEq, sqlx::FromRow, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SleepTimes {
    /// How long nobody has to use a sandbox before it goes to sleep.
    pub idle_minutes: i32,
    /// How long people can keep one running without using it.
    pub most_awake_hours: i32,
}

impl SleepTimes {
    /// Says what is wrong with it, if anything. The database enforces the same.
    pub fn problem(self) -> Option<&'static str> {
        if !(5..=7 * 24 * 60).contains(&self.idle_minutes) {
            Some("Choose between 5 minutes and 7 days until an unused sandbox goes to sleep.")
        } else if !(0..=7 * 24).contains(&self.most_awake_hours) {
            Some("Choose up to 7 days for how long people can keep a sandbox running.")
        } else {
            None
        }
    }
}

#[derive(sqlx::FromRow)]
struct Unused {
    id: Uuid,
    owner_id: Uuid,
    idle_minutes: i32,
    kept: Option<String>,
}

/// Whether the agent of a session has to stop because its sandbox went to sleep. Its commands may end
/// before it hears of that, which wakes it for a moment. That is neither work nor use.
pub const FALLS_ASLEEP: &str = "(stopping AND EXISTS (
    SELECT 1 FROM sandboxes b WHERE b.id = sandbox_id AND asleep_since IS NOT NULL))";

impl Sandboxes {
    /// Like `host_of_running`, for someone who does something there now. Pages that only look by
    /// themselves, such as at the list of terminals, must not call this.
    pub async fn enter(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Result<Uuid, Denied>> {
        // Most of what people do comes in many requests, and one change a minute is enough.
        // If it is falling asleep right now, this waits for that and then finds it stopped.
        sqlx::query(
            "UPDATE sandboxes SET used_at = now() WHERE id = $1 AND owner_id = $2
                 AND wanted = 'running' AND used_at < now() - interval '1 minute'",
        )
        .bind(id)
        .bind(by.user_id)
        .execute(&self.pool)
        .await?;
        self.host_of_running(by, id).await
    }

    /// A program in the sandbox uses something that its owner may use, which the caller checked.
    pub async fn note_use(&self, sandbox: Uuid) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE sandboxes SET used_at = now()
             WHERE id = $1 AND wanted = 'running' AND used_at < now() - interval '1 minute'",
        )
        .bind(sandbox)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Something goes through a port that the sandbox's owner opened.
    pub async fn note_preview(&self, sandbox: Uuid) -> sqlx::Result<()> {
        sqlx::query("UPDATE sandboxes SET previewed_at = now() WHERE id = $1")
            .bind(sandbox)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Like [`Self::enter`], but first wakes the sandbox up if it sleeps, and waits until it runs.
    /// Only for what someone asks for themselves, or a forgotten page would wake it again and again.
    pub async fn wake(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Result<Uuid, Denied>> {
        let mut changes = self.hosts.changes();
        let late = Instant::now() + LONGEST_WAKE;
        loop {
            changes.borrow_and_update();
            let entered = self.enter(by, id).await?;
            if entered.is_ok() {
                return Ok(entered);
            }
            // One that can't start says why on its page.
            let runs: Option<bool> = sqlx::query_scalar(
                "SELECT wanted = 'running' FROM sandboxes WHERE id = $1 AND owner_id = $2
                     AND asleep_since IS NOT NULL AND reported IS DISTINCT FROM 'failed'",
            )
            .bind(id)
            .bind(by.user_id)
            .fetch_optional(&self.pool)
            .await?;
            match runs {
                // It runs by now, or it was stopped and has to be started.
                None => return self.enter(by, id).await,
                Some(true) => {}
                Some(false) => {
                    if let Err(denied) = self.set_running(by, id, true).await? {
                        return Ok(Err(denied));
                    }
                }
            }
            if Instant::now() > late {
                return Ok(Denied::unavailable(
                    "Your sandbox is still waking up. Try again in a moment.",
                ));
            }
            // What its host says isn't announced.
            let _ = timeout(CHECK_EVERY, changes.changed()).await;
        }
    }

    /// Keeps one of the person's own sandboxes from falling asleep for so many hours, or ends
    /// that with 0.
    pub async fn keep_running(
        &self,
        by: &SignedIn,
        id: Uuid,
        hours: i32,
    ) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool.begin().await?;
        lock_host_of(&mut change, by, id).await?;
        let found: Option<(bool, i32)> = sqlx::query_as(
            "SELECT wanted = 'running', most_awake_hours
             FROM sandboxes s JOIN machines m ON m.id = machine_id JOIN hosts h ON h.id = host_id
             WHERE s.id = $1 AND owner_id = $2 AND wanted <> 'deleted' FOR NO KEY UPDATE OF s",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        let Some((runs, most)) = found else {
            return Ok(Err(Denied::Missing));
        };
        if !runs {
            return Ok(Denied::unavailable("This sandbox isn't running."));
        }
        if !(0..=most).contains(&hours) {
            return Ok(Err(Denied::Unavailable(match most {
                0 => "An administrator doesn't let people keep sandboxes running on this machine."
                    .into(),
                _ => format!("You can keep it running for up to {most} hours on this machine."),
            })));
        }
        sqlx::query(
            "UPDATE sandboxes SET used_at = now(),
                 awake_until = CASE WHEN $2 > 0 THEN now() + make_interval(hours => $2) END
             WHERE id = $1",
        )
        .bind(id)
        .bind(hours)
        .execute(&mut *change)
        .await?;
        change.commit().await?;
        Ok(Ok(()))
    }

    /// Puts sandboxes to sleep while their host is connected.
    pub async fn let_sleep_always(&self, host: Uuid) -> Infallible {
        let mut kept = HashMap::new();
        loop {
            sleep(look_every()).await;
            if let Err(error) = self.let_sleep(host, &mut kept).await {
                tracing::warn!(%host, %error, "can't look for sandboxes that nobody uses");
            }
        }
    }

    /// `kept` is why sandboxes stayed awake the last time, so that each reason is logged once.
    async fn let_sleep(&self, host: Uuid, kept: &mut HashMap<Uuid, String>) -> sqlx::Result<()> {
        if self.hosts.are_closed().await? {
            return Ok(());
        }
        let query = format!(
            "SELECT b.id, b.owner_id, h.idle_minutes, {KEPT} AS kept {RUNS} AND {UNUSED} AND h.id = $1"
        );
        let unused: Vec<Unused> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(host)
            .fetch_all(&self.pool)
            .await?;
        // At once, because one that is stuck takes a while to say nothing.
        let done = join_all(unused.iter().map(|one| self.let_one_sleep(host, one)));
        let before = std::mem::take(kept);
        for (one, reason) in unused.iter().zip(done.await) {
            let Some(reason) = reason? else { continue };
            if before.get(&one.id) != Some(&reason) {
                tracing::info!(sandbox = %one.id, reason, "nobody uses it, but it stays awake");
            }
            kept.insert(one.id, reason);
        }
        Ok(())
    }

    /// Returns why it has to stay awake, if so.
    async fn let_one_sleep(&self, host: Uuid, one: &Unused) -> sqlx::Result<Option<String>> {
        if one.kept.is_some() {
            return Ok(one.kept.clone());
        }
        let seconds = u64::from(one.idle_minutes.unsigned_abs()) * 60;
        let programs = match are_quiet(self, host, one.id, one.owner_id, seconds).await {
            Ok(Quiet::Yes(programs)) => programs,
            Ok(Quiet::No) => return Ok(Some("someone typed in a terminal".into())),
            // Someone may be at work there.
            Err(reason) => return Ok(Some(format!("nobody knows about its terminals: {reason}"))),
        };
        if self.fall_asleep(host, one.id, programs).await? {
            tracing::info!(sandbox = %one.id, "nobody uses it, so it goes to sleep");
            self.hosts.sync_stopped(host);
        }
        Ok(None)
    }

    /// Returns whether nobody has used it in the meantime.
    async fn fall_asleep(
        &self,
        host: Uuid,
        id: Uuid,
        programs: Option<Vec<String>>,
    ) -> sqlx::Result<bool> {
        let mut change = self.pool.begin().await?;
        lock_for_sleep(&mut change, host, &[id], None).await?;
        let asleep = put_to_sleep(&mut change, id, programs, None).await?;
        if asleep {
            change.commit().await?;
        }
        Ok(asleep)
    }
}

/// Prompts and access need the host, people the sandboxes and agents the sessions. Whoever came first is seen
/// after this, and everyone else finds them asleep. Also locks the session that they make room for.
pub async fn lock_for_sleep(
    change: &mut PgConnection,
    host: Uuid,
    sandboxes: &[Uuid],
    room_for: Option<Uuid>,
) -> sqlx::Result<()> {
    lock_host(&mut *change, host).await?;
    sqlx::query("SELECT 1 FROM sandboxes WHERE id = ANY($1) ORDER BY id FOR NO KEY UPDATE")
        .bind(sandboxes)
        .execute(&mut *change)
        .await?;
    sqlx::query(
        "SELECT 1 FROM sessions WHERE sandbox_id = ANY($1) OR id = $2 ORDER BY id FOR UPDATE",
    )
    .bind(sandboxes)
    .bind(room_for)
    .execute(&mut *change)
    .await?;
    Ok(())
}

/// Returns whether nobody uses it, after [`lock_for_sleep`]. Two minutes are enough for that if a session waits for
/// its place.
pub async fn put_to_sleep(
    change: &mut PgConnection,
    id: Uuid,
    programs: Option<Vec<String>>,
    room_for: Option<Uuid>,
) -> sqlx::Result<bool> {
    let unused = match room_for {
        Some(_) => MAKES_ROOM,
        None => UNUSED,
    };
    let query = format!(
        "UPDATE sandboxes SET wanted = 'stopped', stopped_because = NULL, reported = NULL,
             problem = '', asleep_since = now(), awake_until = NULL, ended_programs = $2,
             slept_for = $3
         WHERE id IN (SELECT b.id {RUNS} AND {unused} AND b.id = $1 AND {KEPT} IS NULL)"
    );
    let asleep = sqlx::query(sqlx::AssertSqlSafe(query))
        .bind(id)
        .bind(programs)
        .bind(room_for)
        .execute(&mut *change)
        .await?;
    if asleep.rows_affected() == 0 {
        return Ok(false);
    }
    // Prompts that are still here have no AI connection. Once their owner chose another one, the
    // line wakes the sandbox for them. The day that they may wait has begun already, and after
    // it the line takes them back.
    let wait = format!(
        "UPDATE sessions s SET waits_since = {WAITS_SINCE},
             waits_for = coalesce(waits_for, 'room')
         WHERE sandbox_id = $1 AND NOT lost AND clone IS DISTINCT FROM 'failed'
             AND EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id AND NOT sent)"
    );
    sqlx::query(sqlx::AssertSqlSafe(wait))
        .bind(id)
        .execute(&mut *change)
        .await?;
    // Only an agent that is silent for too long, or whose question is too old, can still be at
    // work.
    stop_in_sandboxes(&mut *change, &[id], Because::Silent).await?;
    sqlx::query(
        "UPDATE sessions s SET stopped_because = $2
         WHERE sandbox_id = $1 AND stopped_because = $3
             AND EXISTS (SELECT 1 FROM session_questions q
                 WHERE q.session_id = s.id AND q.answer IS NULL)",
    )
    .bind(id)
    .bind(Because::Unanswered)
    .bind(Because::Silent)
    .execute(&mut *change)
    .await?;
    Ok(true)
}

/// For the owner of programs that ended without a word from anyone.
pub fn these_ended(when: &str, names: &str) -> String {
    format!("These ended {when}: {names}.")
}

/// For the owner of a sandbox that sleeps. `programs` is missing if its worker is too old to say.
/// Nothing if nothing ran.
pub fn explain_ended(programs: Option<&[String]>) -> Option<String> {
    match programs {
        None => Some("Programs that ran in it have ended.".into()),
        Some([]) => None,
        Some(names) => Some(these_ended("when it fell asleep", &names.join(", "))),
    }
}

/// For the owner of a sandbox that made room for another of their sessions, with the title of that.
pub fn explain_room(title: &str) -> String {
    format!(
        "It went to sleep because {} needed its place.",
        session_called(title)
    )
}

/// Has a session say in its conversation that its sandbox slept and what ended there, if a prompt has to
/// wake that up. Whoever only asks later may find it running, and nobody knows any more what ended. Once
/// for each sleep, however many prompts come. The session has to be locked, and the sandbox too, so that
/// its host can't say in between that it runs.
pub async fn tell_waking(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Option<Update>> {
    let asleep: Option<(OffsetDateTime, Option<Vec<String>>, Option<String>)> = sqlx::query_as(
        "SELECT asleep_since, ended_programs, CASE WHEN slept_for IS NOT NULL
                 THEN coalesce((SELECT title FROM sessions r WHERE r.id = slept_for), '') END
         FROM sandboxes b JOIN sessions s ON s.sandbox_id = b.id
         WHERE s.id = $1 AND asleep_since IS NOT NULL",
    )
    .bind(session)
    .fetch_optional(&mut *change)
    .await?;
    let Some((since, programs, room_for)) = asleep else {
        return Ok(None);
    };
    let since = since.format(&Rfc3339).unwrap_or_default();
    let mut entry = json!({ "type": "woke", "since": since });
    let is_told: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM session_entries
             WHERE session_id = $1 AND source IS NULL AND entry @> $2)",
    )
    .bind(session)
    .bind(&entry)
    .fetch_one(&mut *change)
    .await?;
    if is_told {
        return Ok(None);
    }
    // Plugins show this as it is, also older ones, so the reason goes there too.
    let why = room_for.map(|title| explain_room(&title));
    let told: Vec<String> = why
        .into_iter()
        .chain(explain_ended(programs.as_deref()))
        .collect();
    if !told.is_empty() {
        entry["ended"] = told.join(" ").into();
    }
    add_entry(change, session, None, entry).await
}

/// Tests can't wait for minutes.
#[cfg(debug_assertions)]
pub fn look_every() -> Duration {
    let seconds = std::env::var("SWARM_TEST_SLEEP_LOOKS").ok();
    let seconds = seconds.and_then(|seconds| seconds.parse().ok());
    seconds.map_or(LOOK_EVERY, Duration::from_secs)
}

#[cfg(not(debug_assertions))]
pub fn look_every() -> Duration {
    LOOK_EVERY
}
