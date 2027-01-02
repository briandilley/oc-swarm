//! Puts an unused sandbox to sleep sooner than usual, if a prompt of the same person only waits because they run as
//! many as they may. Otherwise they would have to stop one by hand, or delete it.
//!
//! Only for their own share. On a full machine, the place could go to someone who has waited longer, and they
//! would have lost their programs for nothing. Bots take from the share of their owner, but neither of them puts
//! a sandbox of the other to sleep.

use std::{collections::HashSet, convert::Infallible, time::Duration};

use futures_util::future::join_all;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::{
    line::Line,
    sessions::Sessions,
    sleep::{KEPT, RUNS, lock_for_sleep, look_every, put_to_sleep},
    terminals::{Quiet, are_quiet},
};

/// Some get unused with time, and nobody says so.
const LOOK_EVERY: Duration = Duration::from_secs(10);
/// Many changes can come at once, and each look may ask a sandbox.
const PAUSE: Duration = Duration::from_secs(1);
/// One that is stuck holds up those after it.
const LONGEST_ANSWER: Duration = Duration::from_secs(5);

/// Those that can make room, as `b` like in `sleep.rs`. Two minutes without use are enough, and much less wouldn't
/// be: what goes on for long, such as a download, only says so about once a minute. Opened ports count for as long as
/// usual, and so do terminals, which only the sandbox knows about.
pub const MAKES_ROOM: &str = "b.owner_id NOT IN (SELECT id FROM users WHERE bot)
        AND u.last_used_at < now() - interval '2 minutes'
        AND (b.previewed_at IS NULL OR least(b.previewed_at,
                u.last_used_at + make_interval(hours => h.most_awake_hours))
            < now() - make_interval(mins => h.idle_minutes))";

/// What keeps the sandboxes that run for the owner of session `s` from making room for it, if it waits for that. The
/// one that was unused the longest comes first. Nothing for bots, because others may read what their sessions say.
macro_rules! in_the_way {
    () => {
        "(CASE WHEN s.waits_for = 'share' AND NOT EXISTS (SELECT 1 FROM bots WHERE id = s.owner_id)
            THEN (SELECT json_agg(json_build_object(
                    'title', coalesce(one.title, t.name),
                    'idleMinutes', idle_minutes,
                    'why', CASE
                        WHEN t.owner_id <> s.owner_id THEN 'bot'
                        WHEN t.awake_until > now() THEN 'kept'
                        WHEN t.reported = 'failed' THEN 'failed'
                        WHEN t.reported IS DISTINCT FROM 'running' THEN 'starts'
                        WHEN one.works THEN 'works'
                        WHEN one.asks THEN 'asks'
                        WHEN in_use THEN 'left'
                        WHEN one.uncloned THEN 'uncloned'
                        WHEN t.previewed_at IS NOT NULL AND least(t.previewed_at,
                                last_used_at + make_interval(hours => most_awake_hours))
                            >= now() - make_interval(mins => idle_minutes) THEN 'port'
                        -- The server needs a moment to look and to ask about terminals.
                        WHEN greatest(last_used_at + interval '2 minutes', s.waits_since)
                            > now() - interval '20 seconds' THEN 'soon'
                        ELSE 'unknown' END)
                    ORDER BY last_used_at, t.id)
                FROM sandboxes t JOIN sandbox_uses u ON u.id = t.id
                    JOIN machines m ON m.id = t.machine_id JOIN hosts h ON h.id = m.host_id
                    LEFT JOIN LATERAL (
                        SELECT title, asks, works AND NOT asks AS works, uncloned FROM (
                            SELECT title, active_at,
                                -- Its prompt waits for its owner.
                                clone IS NOT DISTINCT FROM 'failed' AND EXISTS (
                                    SELECT 1 FROM session_prompts p WHERE p.session_id = o.id) AS uncloned,
                                EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = o.id
                                    AND answer IS NULL AND asked_at > now() - interval '1 day') AS asks,
                                working OR helping OR behind OR clone IS NOT DISTINCT FROM 'waiting'
                                    -- No agent can begin with the others before their owner did something.
                                    OR clone IS DISTINCT FROM 'failed' AND EXISTS (
                                        SELECT 1 FROM session_prompts p WHERE p.session_id = o.id
                                            AND (sent OR o.ai_connection_id IS NOT NULL
                                                OR EXISTS (SELECT 1 FROM next_models n
                                                    WHERE n.session_id = o.id)))
                                    OR EXISTS (SELECT 1 FROM awaited_commands c
                                        WHERE c.session_id = o.id) AS works
                            FROM sessions o WHERE o.sandbox_id = t.id AND NOT lost
                        ) found
                        ORDER BY works AND NOT asks DESC, asks DESC, uncloned DESC, active_at DESC LIMIT 1
                    ) one ON true
                WHERE t.machine_id = s.machine_id AND t.wanted = 'running'
                    AND (t.owner_id = s.owner_id
                        OR t.owner_id IN (SELECT id FROM bots WHERE owner_id = s.owner_id)))
        END)"
    };
}
pub(crate) use in_the_way;

/// A sandbox that [`in_the_way`] finds.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InTheWay {
    /// Of its most important session, which may have none yet. Otherwise its own name.
    title: String,
    idle_minutes: i32,
    why: Why,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Why {
    Bot,
    Kept,
    Failed,
    Starts,
    Works,
    Asks,
    /// Its agent left a command running there.
    Left,
    Port,
    /// The repository of a session couldn't be cloned, and its prompt is still there.
    Uncloned,
    /// Nothing keeps it, so it makes room in a moment.
    Soon,
    /// The database doesn't know it. Most often someone typed in a terminal. But the sandbox may also not
    /// answer, or the machine be full too.
    Unknown,
}

/// Longer ones would hide what comes after them.
const LONGEST_TITLE: usize = 60;
/// How many are named, because this is a line above the prompt in OpenCode.
const MOST_NAMED: usize = 2;

/// How to call a session of the same person inside a sentence.
pub fn session_called(title: &str) -> String {
    let mut short: String = title.chars().take(LONGEST_TITLE).collect();
    if short.is_empty() {
        // It gets one after its first turn.
        return "another session of yours".into();
    }
    if short.len() < title.len() {
        short.push('…');
    }
    format!("“{short}”")
}

/// For the owner of a session that waits for their own share.
pub fn explain(all: &[InTheWay]) -> String {
    const MANY: &str = "You already run as many sandboxes on this machine as you may.";
    const TAKE_BACK: &str = "To take it back, stop the session.";
    if let Some(one) = all.iter().find(|one| one.why == Why::Soon) {
        let session = session_called(&one.title);
        return format!(
            "{MANY} The one of {session} goes to sleep once nobody has used it for 2 minutes. Your \
             prompt starts by itself once there is a place. {TAKE_BACK}"
        );
    }
    let (bots, mut own): (Vec<_>, Vec<_>) = all.iter().partition(|one| one.why == Why::Bot);
    // What people can do something about comes first, because only some are named.
    own.sort_by_key(|one| one.why == Why::Unknown);
    let mut text = vec![MANY.to_owned()];
    for one in own.iter().take(MOST_NAMED) {
        let what = match one.why {
            Why::Kept => "is kept running",
            Why::Failed => "can't start",
            Why::Starts => "is starting",
            Why::Works => "is at work",
            Why::Asks => "waits for your answer",
            Why::Left => "has a command running in the background",
            Why::Port => "has a preview or another port in use",
            Why::Uncloned => "couldn't clone its repository",
            Why::Unknown | Why::Soon | Why::Bot => {
                "can't make room right now, maybe because of a terminal in use"
            }
        };
        let mut session = session_called(&one.title);
        if let Some(first) = session.get(..1).map(str::to_uppercase) {
            session.replace_range(..1, &first);
        }
        text.push(format!("{session} {what}."));
    }
    if own.len() > MOST_NAMED {
        let more = own.len() - MOST_NAMED;
        text.push(format!(
            "{more} more run{}.",
            if more == 1 { "s" } else { "" }
        ));
    }
    match bots.as_slice() {
        [] => {}
        [one] => text.push(format!(
            "One of them is your bots', and goes to sleep after {} minutes without use.",
            one.idle_minutes
        )),
        [one, ..] => text.push(format!(
            "{} of them are your bots', and go to sleep after {} minutes without use.",
            bots.len(),
            one.idle_minutes
        )),
    }
    text.push("Your prompt starts by itself once there is a place.".into());
    let has_agent = |one: &&InTheWay| matches!(one.why, Why::Works | Why::Asks | Why::Left);
    if own.iter().any(has_agent) {
        text.push(
            "To get one sooner, stop an agent there, or its sandbox on the page of this session. \
             Files stay."
                .into(),
        );
    } else if !own.is_empty() {
        text.push(
            "To get one sooner, stop a sandbox on the page of this session. Files stay.".into(),
        );
    }
    text.push(TAKE_BACK.into());
    text.join(" ")
}

impl Sessions {
    /// Makes room while a host is connected. Not together with the line, because a sandbox that answers slowly
    /// must hold up nobody's prompt.
    pub async fn make_room_always(&self, host: Uuid) -> Infallible {
        let mut changes = self.sandboxes.hosts.changes();
        // As long as nothing else falls asleep either.
        sleep(look_every()).await;
        loop {
            changes.borrow_and_update();
            if let Err(error) = self.make_room(host).await {
                tracing::warn!(%host, %error, "can't make room for prompts that wait");
            }
            sleep(PAUSE).await;
            tokio::select! {
                _ = changes.changed() => {}
                // Shorter in tests.
                () = sleep(LOOK_EVERY.min(look_every())) => {}
            }
        }
    }

    async fn make_room(&self, host: Uuid) -> sqlx::Result<()> {
        let hosts = &self.sandboxes.hosts;
        if hosts.are_closed().await? {
            return Ok(());
        }
        let mut connection = self.pool.acquire().await?;
        let waits: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sessions s JOIN agents a ON a.id = agent_id
                 WHERE host_id = $1 AND waits_since IS NOT NULL)",
        )
        .bind(host)
        .fetch_one(&mut *connection)
        .await?;
        if !waits {
            return Ok(());
        }
        let line = Line::on(&mut connection, hosts, host).await?;
        drop(connection);
        // Whoever waits longest. Once they have their place, the next look is for the next one.
        let mut done = HashSet::new();
        for (session, owner, machine) in line.short_of_share() {
            if done.insert((owner, machine)) {
                self.make_room_for(host, session, owner, machine).await?;
            }
        }
        Ok(())
    }

    /// Puts those to sleep that were unused the longest, and no more than the session needs. That is more than one if
    /// an administrator lowered the share.
    async fn make_room_for(
        &self,
        host: Uuid,
        session: Uuid,
        owner: Uuid,
        machine: Uuid,
    ) -> sqlx::Result<()> {
        let query = format!(
            "SELECT b.id, idle_minutes {RUNS} AND {MAKES_ROOM} AND {KEPT} IS NULL
                 AND b.owner_id = $1 AND m.id = $2
             ORDER BY last_used_at, b.id"
        );
        let unused: Vec<(Uuid, i32)> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(owner)
            .bind(machine)
            .fetch_all(&self.pool)
            .await?;
        // At once, because one that is stuck takes a while to say nothing.
        let asked = unused.into_iter().map(async |(sandbox, idle_minutes)| {
            let seconds = u64::from(idle_minutes.unsigned_abs()) * 60;
            let asked = are_quiet(&self.sandboxes, host, sandbox, owner, seconds);
            match timeout(LONGEST_ANSWER, asked).await {
                Ok(Ok(Quiet::Yes(programs))) => Some((sandbox, programs)),
                // Without an answer, someone may be at work there.
                _ => None,
            }
        });
        let quiet: Vec<_> = join_all(asked).await.into_iter().flatten().collect();
        if quiet.is_empty() {
            return Ok(());
        }
        let asleep = self.sleep_for(host, session, quiet).await?;
        for sandbox in &asleep {
            tracing::info!(%sandbox, %session, "it goes to sleep, because its owner needs the place");
        }
        if !asleep.is_empty() {
            self.sandboxes.hosts.sync_stopped(host);
        }
        Ok(())
    }

    /// Returns those that sleep now. None, if the session couldn't start even then, or doesn't wait any more.
    async fn sleep_for(
        &self,
        host: Uuid,
        session: Uuid,
        quiet: Vec<(Uuid, Option<Vec<String>>)>,
    ) -> sqlx::Result<Vec<Uuid>> {
        let hosts = &self.sandboxes.hosts;
        let sandboxes: Vec<Uuid> = quiet.iter().map(|(sandbox, _)| *sandbox).collect();
        let mut change = self.pool.begin().await?;
        lock_for_sleep(&mut change, host, &sandboxes, Some(session)).await?;
        let mut line = Line::on(&mut change, hosts, host).await?;
        let mut asleep = Vec::new();
        for (sandbox, programs) in quiet {
            // The machine may be full too.
            if !line.is_short_of_share(session) {
                break;
            }
            if put_to_sleep(&mut change, sandbox, programs, Some(session)).await? {
                asleep.push(sandbox);
                line = Line::on(&mut change, hosts, host).await?;
            }
        }
        if asleep.is_empty() || !matches!(line.turn_of(session), Some(Ok(()))) {
            return Ok(Vec::new());
        }
        change.commit().await?;
        Ok(asleep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(all: &[(&str, Why)]) -> String {
        let one = |&(title, why): &(&str, Why)| InTheWay {
            title: title.into(),
            idle_minutes: 30,
            why,
        };
        let all: Vec<_> = all.iter().map(one).collect();
        let told = explain(&all);
        let told =
            told.strip_prefix("You already run as many sandboxes on this machine as you may. ");
        // Plugins cut off this end.
        let told = told.and_then(|told| told.strip_suffix(" To take it back, stop the session."));
        told.expect("it begins and ends like always").into()
    }

    #[test]
    fn people_read_what_is_in_the_way_and_what_helps() {
        assert_eq!(
            told(&[("Fix the login", Why::Works), ("", Why::Soon)]),
            "The one of another session of yours goes to sleep once nobody has used it for 2 \
             minutes. Your prompt starts by itself once there is a place."
        );
        assert_eq!(
            told(&[("Fix the login", Why::Asks)]),
            "“Fix the login” waits for your answer. Your prompt starts by itself once there is a \
             place. To get one sooner, stop an agent there, or its sandbox on the page of this \
             session. Files stay."
        );
        assert_eq!(
            told(&[
                ("", Why::Kept),
                ("Own", Why::Port),
                ("Third", Why::Unknown),
                ("Theirs", Why::Bot),
            ]),
            "Another session of yours is kept running. “Own” has a preview or another port in use. \
             1 more runs. One of them is your bots', and goes to sleep after 30 minutes without \
             use. Your prompt starts by itself once there is a place. To get one sooner, stop a \
             sandbox on the page of this session. Files stay."
        );
        // What is known is named, also if others were unused for longer.
        let unknown = ("Old", Why::Unknown);
        let text = told(&[unknown, unknown, ("Own", Why::Kept)]);
        assert!(
            text.starts_with("“Own” is kept running. “Old” can't make room right now"),
            "{text}"
        );
        assert!(text.contains(" 1 more runs. "), "{text}");
        // Nothing that a person could stop.
        assert_eq!(
            told(&[("Theirs", Why::Bot), ("Too", Why::Bot)]),
            "2 of them are your bots', and go to sleep after 30 minutes without use. Your prompt \
             starts by itself once there is a place."
        );
    }

    #[test]
    fn a_long_title_is_cut() {
        let called = session_called(&"ä".repeat(61));
        assert_eq!(called, format!("“{}…”", "ä".repeat(60)));
        assert_eq!(session_called("Ää"), "“Ää”");
    }
}
