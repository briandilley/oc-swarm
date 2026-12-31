//! What threads in Slack hear of the agents that work for them. Each has one message that changes
//! while the agent works, and gets every answer as a new one, so that people hear of it.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use serde_json::Value;
use sqlx::PgPool;
use tokio::{
    sync::broadcast::{Receiver, error::RecvError},
    time::{sleep, timeout},
};
use uuid::Uuid;

use super::{
    Bot, Place, SlackBot, cant_use_machine,
    client::Failure,
    note,
    text::{self, escape, status},
};
use crate::{live::Happened, session::Progress};

const LOOK_EVERY: Duration = Duration::from_secs(3);
/// Slack allows about 50 changes in a minute, for all threads together.
const CHANGE_EVERY: Duration = Duration::from_secs(5);
/// How soon to try again where Slack doesn't let the bot write.
const REFUSED_FOR: Duration = Duration::from_secs(5 * 60);
const CHANGES_IN_A_MINUTE: u32 = 40;
/// How long a thread that nobody uses keeps its sandbox. It hears of that a day before.
const KEPT_FOR_DAYS: i32 = 7;

const BEGINS: &str = "Getting ready…";
const DONE: &str = "Done.";
const ASKS: &str = "Waiting until someone answers below.";

/// How often something is posted again while Slack doesn't say whether it did that. Each time could show it twice.
const MOST_UNCLEAR: u32 = 3;
/// How many of those the server remembers.
const MOST_REMEMBERED: usize = 1_000;
/// What a refusal says then.
const NO_WORD: &str = "it never said whether it posted this";
const NOT_TAKEN: &str = "Slack didn't take my answer, or not all of it. Ask me for a shorter one.";
const MAYBE_TAKEN: &str = "Slack didn't say whether it took my answer. If you don't see all of it here, ask me for it again.";
/// When to say something once more that everyone in a thread has to hear.
const SAY_AGAIN_AFTER: [u64; 4] = [5, 30, 2 * 60, 10 * 60];

/// Whatever a loop misses here is found when it looks the next time.
pub(super) async fn news(happens: &mut Receiver<(Uuid, Happened)>) {
    loop {
        match happens.recv().await {
            Ok((_, Happened::Settled(_) | Happened::Deleted)) => {}
            Ok(_) | Err(RecvError::Lagged(_)) => return,
            Err(RecvError::Closed) => return std::future::pending().await,
        }
    }
}

pub(super) fn warn(error: &anyhow::Error, what: &str) {
    let error = format!("{error:#}");
    tracing::warn!(error, "{what}");
}

/// Notes that a thread heard everything that its session has from before a restore, once the server knows all
/// of that. What the agent was asked since then is new. Messages from before are gone, so those that are there
/// say what that is.
pub async fn note_old(pool: &PgPool, session: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE slack_threads SET quiet = false, parts = 0, posted = greatest(posted, coalesce(
             (SELECT min(number) - 1 FROM session_entries e
                  JOIN prompt_ids p ON p.session_id = e.session_id AND p.entry_id = entry->>'id'
                  JOIN slack_messages m ON m.prompt_id = p.id
                  WHERE e.session_id = $1 AND entry->>'type' = 'prompt'),
             (SELECT max(number) FROM session_entries WHERE session_id = $1), 0))
         WHERE session_id = $1 AND quiet",
    )
    .bind(session)
    .execute(pool)
    .await?;
    Ok(())
}

impl SlackBot {
    /// Posts something in a thread, and returns its ID. If Slack doesn't say whether it did, whoever calls this
    /// tries again. After some times, that counts as refused, or a thread could fill up with the same message.
    pub(super) async fn post(
        &self,
        bot: &Bot,
        place: &Place,
        text: &str,
        blocks: &Value,
    ) -> Result<String, Failure> {
        let (channel, thread) = place;
        let posted = self.slack.post(&bot.token, channel, thread, text, blocks);
        let posted = posted.await;
        let mut hasher = DefaultHasher::new();
        (place, text, blocks.to_string()).hash(&mut hasher);
        let what = hasher.finish();
        let mut unclear = self.unclear.lock().unwrap_or_else(PoisonError::into_inner);
        match posted {
            Err(Failure::Unclear) => {
                // Some are never tried again.
                if unclear.len() > MOST_REMEMBERED {
                    unclear.clear();
                }
                let times = unclear.entry(what).or_default();
                *times += 1;
                if *times < MOST_UNCLEAR {
                    return posted;
                }
                unclear.remove(&what);
                Err(Failure::Refused(NO_WORD.into()))
            }
            Err(Failure::Away) => posted,
            _ => {
                unclear.remove(&what);
                posted
            }
        }
    }

    /// Posts something that everyone in a thread has to hear, also if that takes a while.
    pub(super) async fn insist(&self, bot: &Bot, place: &Place, text: &str) {
        let blocks = status(text, None);
        for wait in SAY_AGAIN_AFTER {
            match self.post(bot, place, text, &blocks).await {
                Ok(_) => return,
                Err(failure @ Failure::Refused(_)) => return note(&failure, "say something"),
                Err(_) => sleep(Duration::from_secs(wait)).await,
            }
        }
        tracing::error!("a thread in Slack never heard what became of a button");
    }

    /// Posts a part of an answer. If that can't be, the thread reads why where it says how the work ended.
    async fn post_part(
        &self,
        bot: &Bot,
        place: &Place,
        text: &str,
        blocks: &Value,
    ) -> anyhow::Result<()> {
        let mut posted = self.post(bot, place, text, blocks).await;
        // Without its form, Slack may take it. That is worth a try, unless it is there already.
        if let Err(Failure::Refused(why)) = &posted
            && why != NO_WORD
            && let Some((text, plain)) = text::plainly(blocks)
        {
            note(&Failure::Refused(why.clone()), "post an answer");
            posted = self.post(bot, place, &text, &plain).await;
        }
        let failure = match posted {
            Ok(_) => return Ok(()),
            Err(failure @ Failure::Refused(_)) => failure,
            Err(unclear) => return Err(unclear.into()),
        };
        note(&failure, "post an answer without its form");
        let is_unsure = matches!(&failure, Failure::Refused(why) if why == NO_WORD);
        sqlx::query(
            "UPDATE slack_threads SET note = coalesce(note, $3)
             WHERE channel = $1 AND thread = $2",
        )
        .bind(&place.0)
        .bind(&place.1)
        .bind(if is_unsure { MAYBE_TAKEN } else { NOT_TAKEN })
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Shows in Slack what agents do, for as long as the server runs.
    pub async fn show_always(self) {
        loop {
            self.presence.begins().await;
            let mut happens = self.sessions.agents.live().everything();
            while self.presence.is_there() {
                if let Err(error) = self.show_all().await {
                    warn(&error, "can't show in Slack what agents do");
                }
                let any = async {
                    tokio::select! {
                        () = news(&mut happens) => {}
                        () = self.happened.notified() => {}
                    }
                };
                let _ = timeout(LOOK_EVERY, any).await;
            }
        }
    }

    async fn show_all(&self) -> anyhow::Result<()> {
        if self.hosts().are_closed().await? {
            return Ok(());
        }
        let Some(bot) = self.bot().await? else {
            return Ok(());
        };
        if self.slack.holds_off(&bot.token) {
            return Ok(());
        }
        let places: Vec<Place> = sqlx::query_as(
            "SELECT channel, thread FROM slack_threads t WHERE status IS NOT NULL
                 OR NOT quiet AND EXISTS (SELECT 1 FROM session_entries e
                     WHERE e.session_id = t.session_id AND number > posted)
                 OR EXISTS (SELECT 1 FROM slack_questions q
                     WHERE q.channel = t.channel AND q.thread = t.thread)",
        )
        .fetch_all(&self.pool)
        .await?;
        self.said().retain(|place, _| places.contains(place));
        let working = u32::try_from(places.len()).unwrap_or(u32::MAX);
        let every = CHANGE_EVERY.max(Duration::from_secs(60) * working / CHANGES_IN_A_MINUTE);
        // Threads don't wait for each other.
        let bot = Arc::new(bot);
        for place in places {
            // Someone just wrote there. This comes back soon.
            let Ok(turn) = self.turn_of(&place).try_lock_owned() else {
                continue;
            };
            let (this, bot) = (self.clone(), bot.clone());
            tokio::spawn(async move {
                let shown = this.show_thread(&bot, &place, every).await;
                drop(turn);
                match shown {
                    // A message may have waited for this.
                    Ok(()) => this.arrived.notify_one(),
                    Err(error) => warn(
                        &error,
                        "can't show in a thread in Slack what its agent does",
                    ),
                }
            });
        }
        Ok(())
    }

    fn said(&self) -> MutexGuard<'_, HashMap<Place, (String, Instant)>> {
        self.said.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the message of a thread should stay as it is for now.
    fn is_said(&self, place: &Place, text: &str, every: Duration) -> bool {
        let said = self.said();
        let before = said.get(place);
        before.is_some_and(|(shown, at)| shown == text || at.elapsed() < every)
    }

    async fn show_thread(&self, bot: &Bot, place: &Place, every: Duration) -> anyhow::Result<()> {
        let (channel, thread) = place;
        let asks = self.show_questions(bot, place).await?;
        #[derive(sqlx::FromRow)]
        struct Row {
            session_id: Option<Uuid>,
            status: Option<String>,
            posted: i64,
            parts: i32,
            note: Option<String>,
            quiet: bool,
            waits: bool,
            /// Why nothing more may be said there.
            closed: Option<String>,
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT session_id, status, posted, parts, note, quiet, EXISTS (SELECT 1 FROM slack_messages m
                     WHERE m.channel = t.channel AND m.thread = t.thread AND NOT handled) AS waits,
                 (SELECT why FROM closed_slack_threads c
                     WHERE c.channel = t.channel AND c.thread = t.thread) AS closed
             FROM slack_threads t WHERE channel = $1 AND thread = $2",
        )
        .bind(channel)
        .bind(thread)
        .fetch_optional(&self.pool)
        .await?;
        // The next message belongs to the same work.
        let Some(row) = row.filter(|row| !row.waits) else {
            return Ok(());
        };
        let session = match row.session_id {
            Some(id) => self.sessions.get(&bot.user, id).await?,
            None => None,
        };
        let Some(session) = session else {
            let end = row
                .note
                .as_deref()
                .unwrap_or("Stopped, because its session is gone.");
            return self.end(bot, place, row.status.as_deref(), end).await;
        };
        // Only after the session itself. What comes in between is shown the next time, and until then
        // this counts as at work.
        let entries: Vec<(i64, Value)> = sqlx::query_as(
            "SELECT number, entry FROM session_entries WHERE session_id = $1 AND number > $2
                 -- It isn't known yet which of them the thread heard before a restore.
                 AND NOT $3
             ORDER BY number",
        )
        .bind(session.session().id())
        .bind(row.posted)
        .bind(row.quiet)
        .fetch_all(&self.pool)
        .await?;
        let model = session.session().model_name();
        let mut problem = None;
        let mut said_parts = usize::try_from(row.parts).unwrap_or_default();
        let mut turn: Vec<&Value> = Vec::new();
        for (number, entry) in &entries {
            turn.push(entry);
            if entry["type"] != "ended" {
                continue;
            }
            problem = entry["problem"].as_str().map(str::to_owned);
            if entry["stopped"] != true && row.closed.is_none() {
                let answer = text::answer(&last_words(&turn), model);
                // Without those that it has, if Slack took only some of them before.
                for (text, blocks) in answer.into_iter().skip(said_parts) {
                    self.post_part(bot, place, &text, &blocks).await?;
                    self.note_part(place).await?;
                }
            }
            said_parts = 0;
            self.note_posted(place, *number).await?;
            turn.clear();
        }
        let why = match session.session().progress() {
            Progress::Works(problem) => {
                let Some(message) = row.status else {
                    // It goes on by itself, for example because a command ended that it left running.
                    let why_not = "Slack doesn't let the bot say so";
                    if !self.is_said(place, why_not, REFUSED_FOR) && !self.begin(bot, place).await?
                    {
                        let now = (why_not.into(), Instant::now());
                        self.said().insert(place.clone(), now);
                    }
                    return Ok(());
                };
                let steps = turn.iter().filter(|entry| entry["type"] == "tool").count();
                let text = match (problem, steps) {
                    (None, _) if asks => ASKS.into(),
                    (Some(problem), _) => format!("Waiting. {}", escape(&problem)),
                    (None, 0) => "Working…".into(),
                    (None, 1) => "Working… 1 step so far.".into(),
                    (None, steps) => format!("Working… {steps} steps so far."),
                };
                if self.is_said(place, &text, every) {
                    return Ok(());
                }
                let blocks = status(&text, Some(session.session().id()));
                let changed = self
                    .slack
                    .change(&bot.token, channel, &message, &text, &blocks);
                if let Err(failure) = changed.await {
                    note(&failure, "change a message");
                }
                self.said().insert(place.clone(), (text, Instant::now()));
                return Ok(());
            }
            Progress::Rests(why) => why,
        };
        if let Some((last, _)) = entries.last() {
            self.note_posted(place, *last).await?;
        }
        // Whoever stopped it may have done so since.
        let note: Option<Option<String>> =
            sqlx::query_scalar("SELECT note FROM slack_threads WHERE channel = $1 AND thread = $2")
                .bind(channel)
                .bind(thread)
                .fetch_optional(&self.pool)
                .await?;
        let note = note.flatten().or(row.closed);
        let its_machine = session
            .session()
            .machine()
            .filter(|_| note.is_none() && why.is_some());
        let trouble = match its_machine {
            Some(machine) => self.why_not_at(bot.user.user_id, machine).await?,
            None => None,
        };
        let note =
            note.or(trouble.map(|why| format!("Stopped. {}", escape(&cant_use_machine(why)))));
        let text = match (note, problem.or(why)) {
            (Some(note), _) => note,
            (None, Some(problem)) => {
                // Written for someone who has a session in front of them.
                let problem = problem.replace("Send a prompt to continue", "Write here to go on");
                format!("Stopped. {}", escape(&problem))
            }
            (None, None) => match &*self.pull_requests(place).await? {
                [] => DONE.into(),
                [one] => format!("{DONE} Pull request: {one}"),
                all => format!("{DONE} Pull requests: {}", all.join(", ")),
            },
        };
        self.end(bot, place, row.status.as_deref(), &text).await
    }

    async fn note_posted(&self, (channel, thread): &Place, number: i64) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE slack_threads SET posted = $3, parts = 0, used_at = now()
             WHERE channel = $1 AND thread = $2",
        )
        .bind(channel)
        .bind(thread)
        .bind(number)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn note_part(&self, (channel, thread): &Place) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE slack_threads SET parts = parts + 1 WHERE channel = $1 AND thread = $2",
        )
        .bind(channel)
        .bind(thread)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Makes sure that a thread has a message about the work in it. Returns whether it has one,
    /// because Slack may not let the bot write there at all.
    pub(super) async fn begin(&self, bot: &Bot, place: &Place) -> anyhow::Result<bool> {
        let (channel, thread) = place;
        let shown: Option<Option<String>> = sqlx::query_scalar(
            "SELECT status FROM slack_threads WHERE channel = $1 AND thread = $2",
        )
        .bind(channel)
        .bind(thread)
        .fetch_optional(&self.pool)
        .await?;
        if shown.flatten().is_some() {
            return Ok(true);
        }
        let blocks = status(BEGINS, None);
        let posted = match self.post(bot, place, BEGINS, &blocks).await {
            Ok(posted) => posted,
            Err(failure @ Failure::Refused(_)) => {
                note(&failure, "begin in a thread");
                return Ok(false);
            }
            Err(unclear) => return Err(unclear.into()),
        };
        // That was about another message.
        self.said().remove(place);
        // Not if an administrator just removed the bot.
        sqlx::query(
            "INSERT INTO slack_threads (channel, thread, status) SELECT $1, $2, $3 FROM slack_bot
             ON CONFLICT (channel, thread) DO UPDATE SET status = excluded.status",
        )
        .bind(channel)
        .bind(thread)
        .bind(posted)
        .execute(&self.pool)
        .await?;
        Ok(true)
    }

    /// Says how the work in a thread ended. `text` is in Slack's own form.
    async fn end(
        &self,
        bot: &Bot,
        (channel, thread): &Place,
        message: Option<&str>,
        text: &str,
    ) -> anyhow::Result<()> {
        if let Some(message) = message {
            let blocks = status(text, None);
            let changed = self
                .slack
                .change(&bot.token, channel, message, text, &blocks);
            match changed.await {
                Ok(()) => {}
                Err(failure @ Failure::Refused(_)) => note(&failure, "change a message"),
                Err(unclear) => return Err(unclear.into()),
            }
        }
        sqlx::query(
            "UPDATE slack_threads SET status = NULL, note = NULL
             WHERE channel = $1 AND thread = $2",
        )
        .bind(channel)
        .bind(thread)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Says why nobody works on a message. `why` is ordinary text.
    pub(super) async fn refuse(&self, bot: &Bot, place: &Place, why: &str) -> anyhow::Result<()> {
        let (channel, thread) = place;
        let why = escape(why);
        let shown: Option<(Option<String>, bool)> = sqlx::query_as(
            "SELECT status, EXISTS (SELECT 1 FROM busy_sessions b WHERE b.id = session_id)
                 OR EXISTS (SELECT 1 FROM sessions s WHERE s.id = session_id AND waits_since IS NOT NULL)
                 OR EXISTS (SELECT 1 FROM session_questions q
                     WHERE q.session_id = t.session_id AND answer IS NULL)
             FROM slack_threads t WHERE channel = $1 AND thread = $2",
        )
        .bind(channel)
        .bind(thread)
        .fetch_optional(&self.pool)
        .await?;
        // An agent may still be at work on what came before.
        if let Some((Some(message), false)) = shown {
            return self.end(bot, place, Some(&message), &why).await;
        }
        let blocks = status(&why, None);
        match self.post(bot, place, &why, &blocks).await {
            Ok(_) => Ok(()),
            Err(failure @ Failure::Refused(_)) => {
                note(&failure, "say why not");
                Ok(())
            }
            Err(unclear) => Err(unclear.into()),
        }
    }

    /// Deletes the sandboxes of threads that nobody used for long, a day after they heard of it.
    pub(super) async fn clean_up(&self) -> anyhow::Result<()> {
        if self.hosts().are_closed().await? {
            return Ok(());
        }
        let Some(bot) = self.bot().await? else {
            return Ok(());
        };
        if self.slack.holds_off(&bot.token) {
            return Ok(());
        }
        sqlx::query("DELETE FROM slack_spent WHERE day < now() - interval '7 days'")
            .execute(&self.pool)
            .await?;
        let threads: Vec<Place> = sqlx::query_as(
            "SELECT channel, thread FROM slack_threads WHERE session_id IS NOT NULL
                 AND used_at < now() - make_interval(days => $1 - 1)",
        )
        .bind(KEPT_FOR_DAYS)
        .fetch_all(&self.pool)
        .await?;
        for place in threads {
            let Ok(_turn) = self.turn_of(&place).try_lock_owned() else {
                continue;
            };
            // Someone may have written there since.
            if let Some((session, is_warned)) = self.unused(&place).await? {
                let done = self.clean_up_thread(&bot, &place, session, is_warned);
                // The others don't wait for this one.
                if let Err(error) = done.await {
                    warn(&error, "can't clean up a thread in Slack yet");
                }
            }
        }
        // No thread has these, for example because a host brought them back after a restore.
        let lost: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM sessions s WHERE owner_id = $1
                 AND NOT EXISTS (SELECT 1 FROM slack_threads WHERE session_id = s.id)
                 -- Its message is still being handled.
                 AND NOT EXISTS (SELECT 1 FROM prompt_ids p JOIN slack_messages m
                     ON m.prompt_id = p.id WHERE p.session_id = s.id AND NOT handled)",
        )
        .bind(bot.user.user_id)
        .fetch_all(&self.pool)
        .await?;
        for session in lost {
            self.sessions.delete(&bot.user, session).await?;
        }
        // By then, a reply needs another mention.
        sqlx::query(
            "DELETE FROM slack_threads
             WHERE session_id IS NULL AND status IS NULL AND used_at < now() - interval '90 days'",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The session of a thread that nobody used for long, and whether the thread heard of it a day
    /// ago.
    async fn unused(&self, (channel, thread): &Place) -> sqlx::Result<Option<(Uuid, bool)>> {
        sqlx::query_as(
            "SELECT session_id, warned_at IS NOT NULL
             FROM slack_threads t JOIN sessions s ON s.id = session_id
             WHERE channel = $2 AND thread = $3 AND greatest(used_at, active_at) < now() - make_interval(days => $1 - 1)
                 AND status IS NULL
                 AND (warned_at IS NULL OR warned_at < now() - interval '1 day')
                 AND NOT EXISTS (SELECT 1 FROM slack_messages m
                     WHERE m.channel = t.channel AND m.thread = t.thread AND NOT handled)",
        )
        .bind(KEPT_FOR_DAYS)
        .bind(channel)
        .bind(thread)
        .fetch_optional(&self.pool)
        .await
    }

    async fn clean_up_thread(
        &self,
        bot: &Bot,
        place: &Place,
        session: Uuid,
        is_warned: bool,
    ) -> anyhow::Result<()> {
        let (channel, thread) = place;
        if is_warned {
            self.sessions.delete(&bot.user, session).await?;
            return Ok(());
        }
        let text = "Nobody wrote here for a while. I delete my files of this thread in a day. \
            To keep them, write here. You can also write here later, and I start again with \
            what this thread says.";
        // Not where an administrator turned it off.
        if self.is_on_in(channel).await? {
            let blocks = status(text, None);
            match self.post(bot, place, text, &blocks).await {
                Err(failure @ Failure::Refused(_)) => note(&failure, "warn a thread"),
                Err(unclear) => return Err(unclear.into()),
                Ok(_) => {}
            }
        }
        sqlx::query(
            "UPDATE slack_threads SET warned_at = now() WHERE channel = $1 AND thread = $2",
        )
        .bind(channel)
        .bind(thread)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// What the agent wrote last in a turn, which is its answer. That can be several texts of one reply.
fn last_words(turn: &[&Value]) -> String {
    let texts = turn.iter().filter(|entry| entry["type"] == "text");
    let texts = texts.filter_map(|entry| Some((entry["id"].as_str()?, entry["text"].as_str()?)));
    let texts: Vec<_> = texts.filter(|(_, text)| !text.trim().is_empty()).collect();
    // `text-<reply>-<number>`
    let reply = |id: &str| id.rsplit_once('-').map(|(reply, _)| reply.to_owned());
    let Some(last) = texts.last().map(|(id, _)| reply(id)) else {
        return String::new();
    };
    let last = texts.iter().filter(|(id, _)| reply(id) == last);
    let last: Vec<_> = last.map(|(_, text)| text.trim()).collect();
    last.join("\n\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_answer_is_the_last_reply_with_words() {
        let text = |id: &str, text: &str| json!({ "type": "text", "id": id, "text": text });
        let turn = [
            text("text-msg_1-0", "Let me look"),
            json!({ "type": "tool", "id": "msg_1-a", "name": "shell" }),
            text("text-msg_2-0", "It works."),
            text("text-msg_2-1", "Try it."),
            text("text-msg_3-0", " "),
            json!({ "type": "ended" }),
        ];
        let turn: Vec<_> = turn.iter().collect();
        assert_eq!(last_words(&turn), "It works.\n\nTry it.");
        assert_eq!(last_words(&turn[5..]), "");
    }
}
