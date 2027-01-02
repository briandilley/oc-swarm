//! What threads hear of the agents that work for them. Each has one message that changes while the agent works, and
//! gets every answer as a new one, so that people hear of it.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, MutexGuard},
    time::{Duration, Instant},
};

use futures_util::{StreamExt, stream};
use serde_json::Value;
use sqlx::{PgPool, types::Json};
use tokio::{
    sync::broadcast::{Receiver, error::RecvError},
    time::timeout,
};
use uuid::Uuid;

use super::{
    Bot, Bots,
    guests::LetIn,
    lock,
    messages::{OWNER_KNOWS, Waiting},
    note,
    service::{Content, Failure, Part, Place, Words},
};
use crate::{identity::SignedIn, live::Happened, session::Progress};

const LOOK_EVERY: Duration = Duration::from_secs(3);
/// Slack allows about 50 changes in a minute, for all threads together. Others allow more.
const CHANGE_EVERY: Duration = Duration::from_secs(5);
/// How soon to try again where the service doesn't let the bot write.
const REFUSED_FOR: Duration = Duration::from_secs(5 * 60);
const CHANGES_IN_A_MINUTE: u32 = 40;
/// How long a thread that nobody uses keeps its sandbox. It hears of that a day before.
const KEPT_FOR_DAYS: i32 = 7;
/// How many bots are cleaned up after at once, and how long each may take before the next time.
const CLEANED_AT_ONCE: usize = 8;
const CLEAN_FOR: Duration = Duration::from_secs(60);

/// The reason is only for its owner.
const STOPPED: &str = "Stopped. My owner can see why on my page. Write here to go on.";
const BEGINS: &str = "Getting ready…";
const DONE: &str = "Done.";
const ASKS: &str = "Waiting until someone answers below.";

/// How often something is posted again while the service doesn't say whether it did that. Each time could show it
/// twice, unless the service knows it by its key.
const MOST_UNCLEAR: u32 = 3;
/// How many of those the server remembers.
const MOST_REMEMBERED: usize = 1_000;
/// What a refusal says then.
const NO_WORD: &str = "it never said whether it posted this";
/// What a thread hears whose work may not go on.
pub(super) const fn why_closed(turned_off: bool) -> &'static str {
    if turned_off {
        "Stopped, because I'm turned off."
    } else {
        "Stopped, because my owner changed who I work for."
    }
}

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
        "UPDATE bot_threads SET quiet = false, parts = 0, posted = greatest(posted, coalesce(
             (SELECT min(number) - 1 FROM session_entries e
                  JOIN prompt_ids p ON p.session_id = e.session_id AND p.entry_id = entry->>'id'
                  WHERE e.session_id = $1 AND entry->>'type' = 'prompt'
                      AND (EXISTS (SELECT 1 FROM bot_messages m WHERE m.prompt_id = p.id)
                          OR EXISTS (SELECT 1 FROM bot_written w
                              WHERE w.session_id = $1 AND w.prompt_id = p.id))),
             (SELECT max(number) FROM session_entries WHERE session_id = $1), 0))
         WHERE session_id = $1 AND quiet",
    )
    .bind(session)
    .execute(pool)
    .await?;
    Ok(())
}

impl Bots {
    /// Posts something in a thread, and returns its ID. If the service doesn't say whether it did, whoever calls this
    /// tries again. After some times, that counts as refused, or a thread could fill up with the same message.
    pub(super) async fn post(
        &self,
        bot: &Bot,
        place: &Place,
        content: &Content,
    ) -> Result<String, Failure> {
        let what = hash_of(&(place, content));
        let before = lock(&self.unclear).get(&what).copied();
        let key = before.map_or_else(Uuid::new_v4, |(_, key)| key);
        let posted = self.of(bot).post(&bot.login, place, content, key).await;
        self.count_unclear(what, key, posted)
    }

    /// Changes a message. Returns whether it is changed, and an error if that can still work later. As with `post`,
    /// that ends if the service never says whether it did it.
    pub(super) async fn changes(
        &self,
        bot: &Bot,
        place: &Place,
        message: &str,
        content: &Content,
    ) -> Result<bool, Failure> {
        let service = self.of(bot);
        let changed = service.change(&bot.login, place, message, content).await;
        let what = hash_of(&(place, message, content));
        match self.count_unclear(what, Uuid::nil(), changed) {
            Ok(()) => Ok(true),
            Err(failure @ Failure::Refused(_)) => {
                note(&failure, "change a message");
                Ok(false)
            }
            Err(unclear) => Err(unclear),
        }
    }

    /// Has an answer count as refused if the service was unclear about the same thing too often. `key` is kept for the
    /// next time.
    fn count_unclear<T>(
        &self,
        what: u64,
        key: Uuid,
        answer: Result<T, Failure>,
    ) -> Result<T, Failure> {
        let mut unclear = lock(&self.unclear);
        match answer {
            Err(Failure::Unclear) => {
                let times = unclear.get(&what).map_or(0, |(times, _)| *times) + 1;
                if times >= MOST_UNCLEAR {
                    unclear.remove(&what);
                    return Err(Failure::Refused(NO_WORD.into()));
                }
                // Some are never tried again.
                if unclear.len() > MOST_REMEMBERED {
                    unclear.clear();
                }
                unclear.insert(what, (times, key));
            }
            Err(Failure::Away) => {}
            _ => _ = unclear.remove(&what),
        }
        answer
    }

    /// Posts a part of something in Markdown. Says why if the service didn't take it, or never said whether it did.
    pub(super) async fn post_formed(
        &self,
        bot: &Bot,
        place: &Place,
        part: Part,
        model: Option<String>,
        hint: Option<Words>,
    ) -> anyhow::Result<Result<(), String>> {
        let mut posted = Ok(String::new());
        for plain in [false, true] {
            let content = Content::Answer {
                part: part.clone(),
                model: model.clone(),
                hint: hint.clone(),
                plain,
            };
            posted = self.post(bot, place, &content).await;
            // Without its form, the service may take it. That is worth a try, unless it is there already.
            match &posted {
                Err(failure @ Failure::Refused(why)) if why != NO_WORD => {
                    note(failure, "post something in Markdown");
                }
                _ => break,
            }
        }
        match posted {
            Ok(_) => Ok(Ok(())),
            Err(Failure::Refused(why)) => Ok(Err(why)),
            Err(unclear) => Err(unclear.into()),
        }
    }

    /// Posts a part of an answer. If that can't be, the thread reads why where it says how the work ended.
    async fn post_part(
        &self,
        bot: &Bot,
        place: &Place,
        part: Part,
        model: Option<String>,
        hint: Option<Words>,
    ) -> anyhow::Result<()> {
        let posted = self.post_formed(bot, place, part, model, hint);
        let Err(why) = posted.await? else {
            return Ok(());
        };
        let service = self.of(bot).name();
        let words = if why == NO_WORD {
            format!(
                "{service} didn't say whether it took my answer. If you don't see all of it here, ask me \
                 for it again."
            )
        } else {
            format!("{service} didn't take my answer, or not all of it. Ask me for a shorter one.")
        };
        sqlx::query(
            "UPDATE bot_threads SET note = coalesce(note, $4)
             WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(Json(Words::from(&*words)))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Shows in threads what agents do, for as long as the server runs.
    pub async fn show_always(self) {
        loop {
            self.presence.begins().await;
            let mut happens = self.sessions.agents.live().everything();
            while self.presence.is_there() {
                if let Err(error) = self.show_all().await {
                    warn(&error, "can't show what the agents of bots do");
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
        let bots = self.at_work().await?;
        if bots.is_empty() {
            return Ok(());
        }
        let places: Vec<Place> = sqlx::query_as(
            "SELECT bot, channel, thread FROM bot_threads t WHERE status IS NOT NULL
                 OR NOT quiet AND EXISTS (SELECT 1 FROM session_entries e
                     WHERE e.session_id = t.session_id AND number > posted)
                 OR EXISTS (SELECT 1 FROM bot_written w
                     WHERE w.session_id = t.session_id AND NOT posted)
                 OR EXISTS (SELECT 1 FROM bot_merges m WHERE m.bot = t.bot AND m.channel = t.channel
                     AND m.thread = t.thread AND unsaid IS NOT NULL)
                 OR EXISTS (SELECT 1 FROM bot_questions q WHERE q.bot = t.bot
                     AND q.channel = t.channel AND q.thread = t.thread)",
        )
        .fetch_all(&self.pool)
        .await?;
        self.said().retain(|place, _| places.contains(place));
        let mut working: HashMap<Uuid, u32> = HashMap::new();
        for place in &places {
            *working.entry(place.bot).or_default() += 1;
        }
        // Threads don't wait for each other.
        for place in places {
            let Some(bot) = bots.get(&place.bot).cloned() else {
                continue;
            };
            let every = Duration::from_secs(60) * working[&place.bot] / CHANGES_IN_A_MINUTE;
            let every = CHANGE_EVERY.max(every);
            // Someone just wrote there. This comes back soon.
            let Ok(turn) = self.turn_of(&place).try_lock_owned() else {
                continue;
            };
            let this = self.clone();
            tokio::spawn(async move {
                let shown = this.show_thread(&bot, &place, every).await;
                drop(turn);
                match shown {
                    // A message may have waited for this.
                    Ok(()) => this.arrived.notify_one(),
                    Err(error) => warn(&error, "can't show in a thread what its agent does"),
                }
            });
        }
        Ok(())
    }

    fn said(&self) -> MutexGuard<'_, HashMap<Place, (Words, Instant)>> {
        lock(&self.said)
    }

    /// Whether the message of a thread should stay as it is for now.
    fn is_said(&self, place: &Place, words: &Words, every: Duration) -> bool {
        let said = self.said();
        let before = said.get(place);
        before.is_some_and(|(shown, at)| shown == words || at.elapsed() < every)
    }

    /// Whether nothing more may be said there, and then if that is because the bot is turned off. Without a thread,
    /// its bot was deleted.
    pub(super) async fn closed(&self, place: &Place) -> sqlx::Result<Option<Option<bool>>> {
        sqlx::query_scalar(
            "SELECT (SELECT turned_off FROM closed_bot_threads c WHERE c.bot = t.bot
                 AND c.channel = t.channel AND c.thread = t.thread)
             FROM bot_threads t WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_optional(&self.pool)
        .await
    }

    async fn show_thread(&self, bot: &Bot, place: &Place, every: Duration) -> anyhow::Result<()> {
        self.say_merges(bot, place).await?;
        let asks = self.show_questions(bot, place).await?;
        #[derive(sqlx::FromRow)]
        struct Row {
            session_id: Option<Uuid>,
            status: Option<String>,
            posted: i64,
            parts: i32,
            note: Option<Json<Words>>,
            quiet: bool,
            waits: bool,
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT session_id, status, posted, parts, note, quiet,
                 EXISTS (SELECT 1 FROM bot_messages m WHERE m.bot = t.bot
                     AND m.channel = t.channel AND m.thread = t.thread AND NOT handled) AS waits
             FROM bot_threads t WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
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
            let gone = || Words::from("Stopped, because my files of this thread are gone.");
            let end = row.note.map_or_else(gone, |note| note.0);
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
        let Some(mut closed) = self.closed(place).await? else {
            return Ok(());
        };
        let model = session.session().model_name();
        let mut problem = None;
        let mut said_parts = usize::try_from(row.parts).unwrap_or_default();
        let mut turn: Vec<&Value> = Vec::new();
        let id = session.session().id();
        for (number, entry) in &entries {
            turn.push(entry);
            // Before the answer to it, and after those to what came before.
            if entry["type"] == "prompt" && closed.is_none() {
                let entry = entry["id"].as_str().unwrap_or_default();
                self.show_written(bot, place, id, Some(entry)).await?;
            }
            if entry["type"] != "ended" {
                continue;
            }
            problem = entry["problem"].as_str().map(str::to_owned);
            if entry["stopped"] != true && closed.is_none() {
                let parts = self.of(bot).parts(&last_words(&turn));
                let count = parts.len();
                // Without those that it has, if the service took only some of them before.
                for (at, part) in parts.into_iter().enumerate().skip(said_parts) {
                    // Each one can take long, and what waited isn't for them any more after a change.
                    let Some(closed_now) = self.closed(place).await? else {
                        return Ok(());
                    };
                    closed = closed_now;
                    if closed.is_some() {
                        break;
                    }
                    let is_last = at + 1 == count;
                    let model = is_last.then(|| model.to_owned());
                    let hint = if is_last {
                        self.hint(bot, place).await?
                    } else {
                        None
                    };
                    let hints = hint.is_some();
                    self.post_part(bot, place, part, model, hint).await?;
                    self.note_part(place, hints).await?;
                }
            }
            said_parts = 0;
            self.note_posted(place, *number).await?;
            turn.clear();
        }
        if closed.is_none() {
            self.show_written(bot, place, id, None).await?;
        }
        let why = match session.session().progress() {
            Progress::Works(problem) => {
                let Some(message) = row.status else {
                    // The thread heard how the work ended. The title of a new session can come after that, and a stop
                    // by a person that ended something has a note.
                    let only_title = turn.iter().all(|entry| entry["type"] == "title");
                    if session.session().only_stops() && only_title && row.note.is_none() {
                        return Ok(());
                    }
                    // It goes on by itself, for example because a command ended that it left running.
                    let why_not = Words::from("The service doesn't let the bot say so.");
                    if !self.is_said(place, &why_not, REFUSED_FOR)
                        && !self.begin_again(bot, place).await?
                    {
                        self.said().insert(place.clone(), (why_not, Instant::now()));
                    }
                    return Ok(());
                };
                let steps = turn.iter().filter(|entry| entry["type"] == "tool").count();
                let words = match (problem, steps) {
                    (None, _) if asks => ASKS.into(),
                    (Some(problem), _) => {
                        self.has_trouble(place.bot, &problem);
                        format!("Waiting. {OWNER_KNOWS}")
                    }
                    (None, 0) => "Working…".into(),
                    (None, 1) => "Working… 1 step so far.".into(),
                    (None, steps) => format!("Working… {steps} steps so far."),
                };
                let words = Words::from(&*words);
                if self.is_said(place, &words, every) {
                    return Ok(());
                }
                let content = Content::Status {
                    words: words.clone(),
                    stops: Some(session.session().id()),
                };
                let changed = self.of(bot).change(&bot.login, place, &message, &content);
                if let Err(failure) = changed.await {
                    note(&failure, "change a message");
                }
                self.said().insert(place.clone(), (words, Instant::now()));
                return Ok(());
            }
            Progress::Rests(why) => why,
        };
        if let Some((last, _)) = entries.last() {
            self.note_posted(place, *last).await?;
        }
        // Whoever stopped it may have done so since.
        let note: Option<Option<Json<Words>>> = sqlx::query_scalar(
            "SELECT note FROM bot_threads WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_optional(&self.pool)
        .await?;
        let words = match (note.flatten(), problem, why) {
            (Some(note), ..) => note.0,
            _ if let Some(off) = closed => why_closed(off).into(),
            (None, Some(problem), _) => {
                // Can name models of the swarm, or have what an AI service says about its owner's account.
                self.has_trouble(place.bot, &problem);
                Words::from(STOPPED)
            }
            (None, None, Some(why)) => {
                let machine = session.session().machine();
                let machine = match machine {
                    Some(machine) => self.why_not_at(place.bot, machine).await?,
                    None => None,
                };
                self.has_trouble(place.bot, machine.unwrap_or(&why));
                Words::from(STOPPED)
            }
            (None, None, None) => {
                let all = self.pull_requests(place).await?;
                let before = match all.len() {
                    0 => "",
                    1 => " Pull request: ",
                    _ => " Pull requests: ",
                };
                let mut words = Words::from(DONE);
                for (at, (name, address)) in all.iter().enumerate() {
                    let before = if at == 0 { before } else { ", " };
                    words = words.text(before).link(name, address);
                }
                words
            }
        };
        self.end(bot, place, row.status.as_deref(), words).await
    }

    async fn note_posted(&self, place: &Place, number: i64) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE bot_threads SET posted = $4, parts = 0, used_at = now()
             WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(number)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn note_part(&self, place: &Place, hints: bool) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE bot_threads SET parts = parts + 1, told_new = told_new OR $4
             WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(hints)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Makes sure that a thread is there, and has a message about the work in it. Returns whether it has one,
    /// because the service may not let the bot write there at all.
    pub(super) async fn begin(
        &self,
        bot: &Bot,
        place: &Place,
        about: &Waiting,
        let_in: &LetIn,
        title: &str,
    ) -> anyhow::Result<bool> {
        // Before anything is there to read, because this decides whether the work may go on.
        let status: Option<Option<String>> = sqlx::query_scalar(
            "UPDATE bot_threads SET let_in_by = $4, let_in_id = $5, asked_by = $6
             WHERE bot = $1 AND channel = $2 AND thread = $3 RETURNING status",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(&let_in.because)
        .bind(&let_in.id)
        .bind(&about.author)
        .fetch_optional(&self.pool)
        .await?;
        if status.flatten().is_some() {
            return Ok(true);
        }
        let opened = self.of(bot).open_thread(&bot.login, place, title).await;
        let Some(posted) = self.post_begin(bot, place, opened).await? else {
            return Ok(false);
        };
        // Not if someone just deleted the bot.
        sqlx::query(
            "INSERT INTO bot_threads
                 (bot, channel, thread, direct, let_in_by, let_in_id, asked_by, status)
             SELECT id, $2, $3, $4, $5, $6, $7, $8 FROM bots WHERE id = $1
             ON CONFLICT (bot, channel, thread) DO UPDATE SET status = excluded.status",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(about.direct)
        .bind(&let_in.because)
        .bind(&let_in.id)
        .bind(&about.author)
        .bind(posted)
        .execute(&self.pool)
        .await?;
        Ok(true)
    }

    /// The same for a thread that is there.
    async fn begin_again(&self, bot: &Bot, place: &Place) -> anyhow::Result<bool> {
        let Some(posted) = self.post_begin(bot, place, Ok(())).await? else {
            return Ok(false);
        };
        sqlx::query(
            "UPDATE bot_threads SET status = $4 WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(posted)
        .execute(&self.pool)
        .await?;
        Ok(true)
    }

    async fn post_begin(
        &self,
        bot: &Bot,
        place: &Place,
        opened: Result<(), Failure>,
    ) -> anyhow::Result<Option<String>> {
        let content = Content::status(BEGINS.into());
        let posted = match opened {
            Ok(()) => self.post(bot, place, &content).await,
            Err(failure) => Err(failure),
        };
        match posted {
            Ok(posted) => {
                // That was about another message.
                self.said().remove(place);
                Ok(Some(posted))
            }
            Err(failure @ Failure::Refused(_)) => {
                note(&failure, "begin in a thread");
                Ok(None)
            }
            Err(unclear) => Err(unclear.into()),
        }
    }

    /// Says how the work in a thread ended.
    async fn end(
        &self,
        bot: &Bot,
        place: &Place,
        message: Option<&str>,
        words: Words,
    ) -> anyhow::Result<()> {
        if let Some(message) = message {
            let content = Content::status(words);
            self.changes(bot, place, message, &content).await?;
        }
        // What was said there is over. If the agent goes on, that needs a new message at once.
        self.said().remove(place);
        sqlx::query(
            "UPDATE bot_threads SET status = NULL, note = NULL
             WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Says why nobody works on a message.
    pub(super) async fn refuse(&self, bot: &Bot, place: &Place, why: &str) -> anyhow::Result<()> {
        let shown: Option<(Option<String>, bool)> = sqlx::query_as(
            "SELECT status, EXISTS (SELECT 1 FROM busy_sessions b WHERE b.id = session_id)
                 OR EXISTS (SELECT 1 FROM sessions s WHERE s.id = session_id AND waits_since IS NOT NULL)
                 OR EXISTS (SELECT 1 FROM session_questions q
                     WHERE q.session_id = t.session_id AND answer IS NULL)
             FROM bot_threads t WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_optional(&self.pool)
        .await?;
        // An agent may still be at work on what came before.
        if let Some((Some(message), false)) = shown {
            return self.end(bot, place, Some(&message), why.into()).await;
        }
        let service = self.of(bot);
        let opened = match shown {
            Some(_) => Ok(()),
            None => {
                service
                    .open_thread(&bot.login, place, bot.name.as_str())
                    .await
            }
        };
        let content = Content::status(why.into());
        let posted = match opened {
            Ok(()) => self.post(bot, place, &content).await.map(|_| ()),
            Err(failure) => Err(failure),
        };
        match posted {
            Err(failure @ Failure::Refused(_)) => {
                note(&failure, "say why not");
                Ok(())
            }
            other => Ok(other?),
        }
    }

    /// Deletes the sandboxes of threads that nobody used for long, a day after they heard of it. Those of conversations
    /// that ended go at once.
    pub(super) async fn clean_up(&self) -> anyhow::Result<()> {
        if self.hosts().are_closed().await? {
            return Ok(());
        }
        let bots = self.at_work().await?;
        sqlx::query("DELETE FROM bot_spent WHERE day < now() - interval '7 days'")
            .execute(&self.pool)
            .await?;
        let threads: Vec<Place> = sqlx::query_as(
            "SELECT bot, channel, thread FROM bot_threads WHERE session_id IS NOT NULL
                 AND (ended OR used_at < now() - make_interval(days => $1 - 1))",
        )
        .bind(KEPT_FOR_DAYS)
        .fetch_all(&self.pool)
        .await?;
        let mut of_each: HashMap<Uuid, Vec<Place>> = HashMap::new();
        for place in threads {
            of_each.entry(place.bot).or_default().push(place);
        }
        // One whose service is slow doesn't hold up the others.
        stream::iter(of_each)
            .for_each_concurrent(CLEANED_AT_ONCE, |(id, places)| {
                let bot = bots.get(&id);
                async move {
                    if let Err(error) = self.clean_up_threads(id, bot, places).await {
                        warn(&error, "can't clean up after a bot yet");
                    }
                }
            })
            .await;
        // No thread has these, for example because a host brought them back after a restore.
        let lost: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT b.id, s.id FROM sessions s JOIN bots b ON b.id = s.owner_id
             WHERE NOT EXISTS (SELECT 1 FROM bot_threads WHERE session_id = s.id)
                 -- Its message is still being handled.
                 AND NOT EXISTS (SELECT 1 FROM prompt_ids p JOIN bot_messages m
                     ON m.prompt_id = p.id WHERE p.session_id = s.id AND NOT handled)",
        )
        .fetch_all(&self.pool)
        .await?;
        for (bot, session) in lost {
            if let Some(user) = self.user(bot).await? {
                self.sessions.delete(&user, session).await?;
            }
        }
        // By then, a reply needs another mention.
        sqlx::query(
            "DELETE FROM bot_threads
             WHERE session_id IS NULL AND status IS NULL AND used_at < now() - interval '90 days'",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The same for one bot. Without `bot`, its threads can't hear of it, but its files take the place of its owner
    /// all the same.
    async fn clean_up_threads(
        &self,
        id: Uuid,
        bot: Option<&Arc<Bot>>,
        places: Vec<Place>,
    ) -> anyhow::Result<()> {
        let Some(user) = self.user(id).await? else {
            return Ok(());
        };
        let begun = Instant::now();
        for place in places {
            // The rest has its turn the next time.
            if begun.elapsed() > CLEAN_FOR {
                break;
            }
            let Ok(_turn) = self.turn_of(&place).try_lock_owned() else {
                continue;
            };
            // Someone may have written there since.
            if let Some((session, is_warned)) = self.unused(&place).await? {
                let done = self.clean_up_thread(&user, bot, &place, session, is_warned);
                // The others don't wait for this one.
                if let Err(error) = done.await {
                    warn(&error, "can't clean up a thread of a bot yet");
                }
            }
        }
        Ok(())
    }

    /// The session of a thread that nobody used for long, and whether the thread heard of it a day
    /// ago.
    async fn unused(&self, place: &Place) -> sqlx::Result<Option<(Uuid, bool)>> {
        sqlx::query_as(
            "SELECT session_id, ended OR warned_at IS NOT NULL
             FROM bot_threads t JOIN sessions s ON s.id = session_id
             WHERE bot = $2 AND channel = $3 AND thread = $4
                 AND (greatest(used_at, active_at) < now() - make_interval(days => $1 - 1)
                         AND (warned_at IS NULL OR warned_at < now() - interval '1 day')
                     OR ended AND (lost OR NOT (working OR helping OR stopping)))
                 AND status IS NULL
                 AND NOT EXISTS (SELECT 1 FROM bot_messages m WHERE m.bot = t.bot
                     AND m.channel = t.channel AND m.thread = t.thread AND NOT handled)",
        )
        .bind(KEPT_FOR_DAYS)
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_optional(&self.pool)
        .await
    }

    async fn clean_up_thread(
        &self,
        user: &SignedIn,
        bot: Option<&Arc<Bot>>,
        place: &Place,
        session: Uuid,
        is_warned: bool,
    ) -> anyhow::Result<()> {
        if is_warned {
            self.sessions.delete(user, session).await?;
            return Ok(());
        }
        let is_closed = self.closed(place).await? != Some(None);
        if let Some(bot) = bot.filter(|_| !is_closed) {
            let words = Words::from(
                "Nobody wrote here for a while. I delete my files of this thread in a day. To keep them, \
                 write here. You can also write here later, and I start again with what this thread says.",
            );
            match self.post(bot, place, &Content::status(words)).await {
                // Also if it doesn't take the bot's secrets any more.
                Err(failure @ (Failure::Refused(_) | Failure::Token(_))) => {
                    note(&failure, "warn a thread");
                }
                Err(unclear) => return Err(unclear.into()),
                Ok(_) => {}
            }
        }
        sqlx::query(
            "UPDATE bot_threads SET warned_at = now()
             WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn hash_of(what: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    what.hash(&mut hasher);
    hasher.finish()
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
