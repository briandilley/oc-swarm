//! What Slack says that happened, and what becomes of each message for the bot. A message is saved
//! before Slack hears that it arrived, so nothing is lost if the server stops right then.

use std::{
    collections::HashMap,
    sync::{Arc, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use serde_json::Value;
use sqlx::types::Json;
use tokio::time::timeout;
use uuid::Uuid;

use super::{
    Bot, Place, SlackBot, cant_use_machine,
    client::{ALLOW, ALLOW_ALL, DONT_MERGE, Failure, MERGE, REFUSE, STOP},
    files::Attached,
    limits::USED_UP,
    note,
    questions::may,
    text::{self, Said, mentions},
    threads::warn,
};
use crate::{
    next_model::Choice,
    sandboxes::Denied,
    sessions::{Answer, Author, NewPrompt, NewSession},
    stops::StoppedBy,
    without_asking::How,
};

/// Also how soon a message is tried again that Slack kept us from handling.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// The same after it failed for the second, third and fourth time, and so on. In seconds.
const TRY_AGAIN_AFTER: [u64; 5] = [5, 10, 20, 40, 60];
/// After that, the thread hears that nobody works on it.
const TRY_FOR: Duration = Duration::from_secs(10 * 60);

/// When to try again with what waits in a thread.
pub(super) struct Later {
    tried: usize,
    since: Instant,
    next: Instant,
}

#[derive(sqlx::FromRow)]
struct Waiting {
    message: String,
    author: String,
    text: String,
    #[sqlx(json)]
    files: Vec<Attached>,
    prompt_id: Uuid,
}

impl Waiting {
    fn said(&self) -> Said {
        Said {
            at: self.message.clone(),
            author: self.author.clone(),
            text: self.text.clone(),
            files: self.files.clone(),
            shown: Vec::new(),
        }
    }
}

/// What became of a message.
enum Handled {
    /// An agent has it.
    Given,
    /// Nobody gets it, and the thread hears why.
    Refused(String),
    /// Nobody has to hear anything.
    Ignored,
}

/// What a button in a message is for.
enum Button {
    Stop,
    Answer(Answer),
    /// Whether to merge.
    Merge(bool),
}

impl SlackBot {
    /// Slack sent something. Only returns an error if it has to send it again.
    pub(super) async fn arrived(&self, bot: &Bot, kind: &str, what: &Value) -> anyhow::Result<()> {
        match kind {
            "events_api" if what["team_id"] == bot.team => self.event(bot, &what["event"]).await,
            "interactive" if what["team"]["id"] == bot.team => {
                self.pressed(what);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn event(&self, bot: &Bot, event: &Value) -> anyhow::Result<()> {
        let channel = event["channel"].as_str().unwrap_or_default();
        match event["type"].as_str() {
            Some("message") if is_in_a_channel(event) => {
                let Some(said) = Said::of(event) else {
                    return Ok(());
                };
                // Two bots could answer each other for ever.
                let is_bot = event["bot_id"].is_string() || event["user"].is_null();
                if is_bot || said.author == bot.slack_id {
                    return Ok(());
                }
                self.save(bot, channel, event["thread_ts"].as_str(), &said)
                    .await
            }
            Some("member_joined_channel" | "channel_shared") => {
                if let Some(who) = event["user"].as_str() {
                    self.slack.forget_person(who);
                }
                sqlx::query("UPDATE slack_channels SET joins = joins + 1 WHERE id = $1")
                    .bind(channel)
                    .execute(&self.pool)
                    .await?;
                self.joined.notify_one();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Keeps a message if it is for the bot. Slack may send the same one again.
    async fn save(
        &self,
        bot: &Bot,
        channel: &str,
        thread: Option<&str>,
        said: &Said,
    ) -> anyhow::Result<()> {
        let saved = sqlx::query(
            "INSERT INTO slack_messages (channel, message, thread, author, text, files)
             SELECT $1, $2, $3, $4, $5, $6 FROM slack_bot
             WHERE $7 OR EXISTS (
                 SELECT 1 FROM slack_threads WHERE channel = $1 AND thread = $3)
                 -- The mention before it may still wait.
                 OR EXISTS (SELECT 1 FROM slack_messages
                     WHERE channel = $1 AND thread = $3 AND NOT handled)
             ON CONFLICT DO NOTHING",
        )
        .bind(channel)
        .bind(&said.at)
        .bind(thread.unwrap_or(&said.at))
        .bind(&said.author)
        // PostgreSQL can't keep these.
        .bind(said.text.replace('\0', ""))
        .bind(Json(&said.files))
        .bind(mentions(&said.text, &bot.slack_id))
        .execute(&self.pool)
        .await?;
        if saved.rows_affected() == 1 {
            self.arrived.notify_one();
        }
        Ok(())
    }

    /// Gives messages to agents, for as long as the server runs.
    pub async fn handle_always(self) {
        loop {
            self.presence.begins().await;
            if let Err(error) = self.handle_all().await {
                warn(&error, "can't handle messages from Slack");
            }
            let _ = timeout(LOOK_EVERY, self.arrived.notified()).await;
        }
    }

    async fn handle_all(&self) -> anyhow::Result<()> {
        if self.hosts().are_closed().await? {
            return Ok(());
        }
        let Some(bot) = self.bot().await? else {
            return Ok(());
        };
        if self.slack.holds_off(&bot.token) {
            return Ok(());
        }
        // Nobody waits for an answer to these any more. They only get this old if Slack was away all the time, or
        // didn't take the bot's token, so nobody could tell the threads.
        let old: Vec<bool> = sqlx::query_scalar(
            "DELETE FROM slack_messages WHERE received_at < now() - interval '2 days'
             RETURNING handled",
        )
        .fetch_all(&self.pool)
        .await?;
        let lost = old.iter().filter(|handled| !**handled).count();
        if lost > 0 {
            tracing::error!(lost, "gave up on messages from Slack after two days");
        }
        let places: Vec<Place> = sqlx::query_as(
            "SELECT channel, thread FROM slack_messages WHERE NOT handled
             -- So that some that can't go on never hold up all others.
             GROUP BY channel, thread ORDER BY random()",
        )
        .fetch_all(&self.pool)
        .await?;
        // Threads don't wait for each other.
        let bot = Arc::new(bot);
        self.later().retain(|place, _| places.contains(place));
        for place in places {
            if self
                .later()
                .get(&place)
                .is_some_and(|one| one.next > Instant::now())
            {
                continue;
            }
            // Whoever has it says when they are done.
            let Ok(turn) = self.turn_of(&place).try_lock_owned() else {
                continue;
            };
            let Ok(room) = self.room.clone().try_acquire_owned() else {
                break;
            };
            let (this, bot) = (self.clone(), bot.clone());
            tokio::spawn(async move {
                let mut handled = this.handle(&bot, &place).await;
                if let Err(error) = &handled
                    && this.is_hopeless(&place, error)
                {
                    warn(error, "gave up on a message from Slack");
                    handled = this.give_up(&bot, &place, error).await;
                }
                drop((turn, room));
                match handled {
                    Ok(()) => {
                        this.later().remove(&place);
                        this.happened.notify_one();
                        // Others may have waited for this.
                        this.arrived.notify_one();
                    }
                    Err(error) => warn(&error, "can't handle a message from Slack yet"),
                }
            });
        }
        Ok(())
    }

    fn later(&self) -> MutexGuard<'_, HashMap<Place, Later>> {
        self.later.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that the messages of a thread can't be handled yet. Returns whether that went on for so long that
    /// the thread has to hear it.
    fn is_hopeless(&self, place: &Place, error: &anyhow::Error) -> bool {
        let failure = error.downcast_ref();
        if matches!(failure, Some(Failure::Token(_))) {
            // Everything goes on once an administrator entered another one.
            return false;
        }
        let now = Instant::now();
        let mut later = self.later();
        let one = later.entry(place.clone()).or_insert(Later {
            tried: 0,
            since: now,
            next: now,
        });
        let last = TRY_AGAIN_AFTER.len() - 1;
        one.next = now + Duration::from_secs(TRY_AGAIN_AFTER[one.tried.min(last)]);
        one.tried += 1;
        // While Slack is away, nobody can say anything there. It goes on when that ends.
        !matches!(failure, Some(Failure::Away)) && one.since.elapsed() >= try_for()
    }

    /// Tells a thread that nobody works on what waits there. If that fails too, it all comes again.
    async fn give_up(&self, bot: &Bot, place: &Place, error: &anyhow::Error) -> anyhow::Result<()> {
        let last: Option<String> = sqlx::query_scalar(
            "SELECT max(message) FROM slack_messages
             WHERE channel = $1 AND thread = $2 AND NOT handled",
        )
        .bind(&place.0)
        .bind(&place.1)
        .fetch_one(&self.pool)
        .await?;
        let why = match error.downcast_ref() {
            Some(Failure::Refused(_) | Failure::Unclear) => "Slack isn't answering me as expected",
            _ => "my server has a problem with it",
        };
        let why =
            format!("I can't work on this, because {why}. Write here again to try once more.");
        self.refuse(bot, place, &why).await?;
        sqlx::query(
            "UPDATE slack_messages SET handled = true, text = '', files = '[]'
             WHERE channel = $1 AND thread = $2 AND message <= $3",
        )
        .bind(&place.0)
        .bind(&place.1)
        .bind(last)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Goes through the messages that wait in a thread, in their order. An error leaves the rest for
    /// later.
    async fn handle(&self, bot: &Bot, place: &Place) -> anyhow::Result<()> {
        let (channel, thread) = place;
        let waiting: Vec<Waiting> = sqlx::query_as(
            "SELECT message, author, text, files, prompt_id FROM slack_messages
             WHERE channel = $1 AND thread = $2 AND NOT handled ORDER BY message",
        )
        .bind(channel)
        .bind(thread)
        .fetch_all(&self.pool)
        .await?;
        for one in waiting {
            match self.handle_one(bot, place, &one).await? {
                Handled::Given | Handled::Ignored => {}
                Handled::Refused(why) => self.refuse(bot, place, &why).await?,
            }
            sqlx::query(
                "UPDATE slack_messages SET handled = true, text = '', files = '[]'
                 WHERE channel = $1 AND message = $2",
            )
            .bind(channel)
            .bind(&one.message)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    async fn handle_one(&self, bot: &Bot, place: &Place, one: &Waiting) -> anyhow::Result<Handled> {
        let (channel, thread) = place;
        let refused = |why: &str| Ok(Handled::Refused(why.into()));
        // One that came right after a mention that nobody could work on.
        if !mentions(&one.text, &bot.slack_id) && !self.has_thread(place).await? {
            return Ok(Handled::Ignored);
        }
        let joins: Option<i64> =
            sqlx::query_scalar("SELECT joins FROM slack_channels WHERE id = $1")
                .bind(channel)
                .fetch_optional(&self.pool)
                .await?;
        let Some(joins) = joins else {
            // In a thread from before it was turned off, people may just go on talking.
            if !mentions(&one.text, &bot.slack_id) {
                return Ok(Handled::Ignored);
            }
            return refused(
                "I'm not turned on in this channel. An administrator of the swarm can do that on \
                 its page \"Slack bot\".",
            );
        };
        let Some(rules) = self.rules_in(channel).await? else {
            return Ok(Handled::Ignored);
        };
        if !may(rules.work_for.as_deref(), &one.author) {
            // Others may talk in the thread too.
            if !mentions(&one.text, &bot.slack_id) {
                return Ok(Handled::Ignored);
            }
            return refused(
                "I only work for people whom an administrator chose on the swarm's page \
                 \"Slack bot\".",
            );
        }
        if self.is_used_up(channel).await? {
            return refused(&format!("I can't work on this, because {USED_UP}"));
        }
        let name = match self.slack.why_not_in(&bot.token, channel).await {
            Ok((found, None)) => {
                // Unless someone else came in while Slack answered.
                sqlx::query(
                    "UPDATE slack_channels SET problem = NULL WHERE id = $1 AND joins = $2",
                )
                .bind(channel)
                .bind(joins)
                .execute(&self.pool)
                .await?;
                found.name
            }
            Ok((_, Some(problem))) => {
                self.close(channel, problem).await?;
                return refused(&format!("I can't work here. {problem}"));
            }
            Err(Failure::Refused(why)) => {
                note(&Failure::Refused(why), "look at a channel");
                return refused("I can't work here, because Slack doesn't tell me who is here.");
            }
            Err(unclear) => return Err(unclear.into()),
        };
        let Some(work) = self.work_in(channel).await? else {
            return Ok(Handled::Ignored);
        };
        let (Some(machine), Some(connection)) = (work.machine_id, work.ai_connection_id) else {
            return refused(
                "I'm not set up yet. An administrator of the swarm has to choose my machine and \
                 model on its page \"Slack bot\".",
            );
        };
        // Its administrator may have changed it since.
        if let Some(problem) = self.why_not_at(bot.user.user_id, machine).await? {
            return Ok(Handled::Refused(cant_use_machine(problem)));
        }
        let session = self.session_of(bot, place).await?;
        if !self.begin(bot, place).await? {
            // Nobody could read there what an agent does. Slack may still take this.
            return refused(
                "I can't work on this, because Slack doesn't let me write here as usual.",
            );
        }
        let given = match session {
            Some(session) if self.can_go_on(bot, session, machine).await? => {
                let (text, files) = self
                    .words(bot, channel, one.prompt_id, &mut [one.said()])
                    .await?;
                let prompt = prompt(one.prompt_id, text, files);
                let sessions = &self.sessions;
                let given = match self
                    .use_model(bot, session, connection, &work.model)
                    .await?
                {
                    Ok(()) => sessions.prompt(&bot.user, session, &prompt).await?,
                    Err(denied) => Err(denied),
                };
                given.map(|()| session)
            }
            before => {
                if let Some(session) = before {
                    self.sessions.delete(&bot.user, session).await?;
                }
                let mut said = vec![one.said()];
                if *thread != one.message {
                    let all = match self.slack.thread(&bot.token, channel, thread).await {
                        Ok(all) => all,
                        Err(Failure::Refused(_)) => Vec::new(),
                        Err(unclear) => return Err(unclear.into()),
                    };
                    // Later ones come as prompts of their own.
                    let before = all.into_iter().filter(|other| other.at < one.message);
                    said = before.chain(said).collect();
                }
                let again = said.iter().any(|one| one.author == bot.slack_id);
                let (words, files) = self.words(bot, channel, one.prompt_id, &mut said).await?;
                let code = self.about_code(place).await?;
                let text = text::introduction(&name, again, &code) + &words;
                let new = NewSession {
                    machine,
                    sandbox: None,
                    git_connection: None,
                    // Never one that a person connected.
                    git_account: None,
                    may_use_github: false,
                    ai_connection: connection,
                    model: work.model,
                    prompt: prompt(one.prompt_id, text, files),
                    repository: None,
                    task: None,
                    app_session: None,
                    how: How::AsUsual,
                };
                self.sessions.create(&bot.user, &new).await?
            }
        };
        match given {
            Ok(session) => {
                sqlx::query(
                    "UPDATE slack_threads SET note = NULL, warned_at = NULL, used_at = now(),
                         quiet = quiet AND session_id = $3,
                         posted = CASE WHEN session_id = $3 THEN posted ELSE 0 END,
                         parts = CASE WHEN session_id = $3 THEN parts ELSE 0 END, session_id = $3
                     WHERE channel = $1 AND thread = $2",
                )
                .bind(channel)
                .bind(thread)
                .bind(session)
                .execute(&self.pool)
                .await?;
                Ok(Handled::Given)
            }
            Err(Denied::Unavailable(why)) => Ok(Handled::Refused(format!(
                "I can't begin with this. {why} Write here again to try once more."
            ))),
            Err(Denied::Full(full)) => Ok(Handled::Refused(full.reason)),
            Err(Denied::Missing | Denied::Unread(_)) => refused(
                "I can't begin with this. An administrator of the swarm has to look at my machine \
                 and model on its page \"Slack bot\".",
            ),
        }
    }

    /// Whether a session takes another prompt. Otherwise the thread needs a new one.
    async fn can_go_on(&self, bot: &Bot, session: Uuid, machine: Uuid) -> sqlx::Result<bool> {
        let Some(found) = self.sessions.get(&bot.user, session).await? else {
            return Ok(false);
        };
        // An administrator may have chosen another machine, because the old one isn't safe any more.
        Ok(!found.session().is_over() && found.session().machine() == Some(machine))
    }

    /// An administrator may have chosen another model since the thread began.
    async fn use_model(
        &self,
        bot: &Bot,
        session: Uuid,
        connection: Uuid,
        model: &str,
    ) -> sqlx::Result<Result<(), Denied>> {
        let found = self.sessions.get(&bot.user, session).await?;
        if found.is_none_or(|found| found.session().goes_on_with(connection, model)) {
            return Ok(Ok(()));
        }
        let choice = Choice { connection, model };
        let sessions = &self.sessions;
        sessions
            .choose_connection(&bot.user, session, choice, None)
            .await
    }

    async fn has_thread(&self, (channel, thread): &Place) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM slack_threads WHERE channel = $1 AND thread = $2)",
        )
        .bind(channel)
        .bind(thread)
        .fetch_one(&self.pool)
        .await
    }

    async fn session_of(&self, bot: &Bot, (channel, thread): &Place) -> sqlx::Result<Option<Uuid>> {
        sqlx::query_scalar(
            "SELECT s.id FROM slack_threads t JOIN sessions s ON s.id = session_id
             WHERE channel = $1 AND thread = $2 AND owner_id = $3",
        )
        .bind(channel)
        .bind(thread)
        .bind(bot.user.user_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Messages as an agent reads them, and their files.
    async fn words(
        &self,
        bot: &Bot,
        channel: &str,
        prompt: Uuid,
        said: &mut [Said],
    ) -> anyhow::Result<(String, Vec<Uuid>)> {
        let files = self.files_of(bot, prompt, said).await?;
        let mut ids: Vec<String> = said.iter().map(|one| one.author.clone()).collect();
        ids.extend(said.iter().flat_map(|one| text::mentioned(&one.text)));
        ids.sort();
        ids.dedup();
        // Bots that only have an ID as such aren't among people.
        ids.retain(|id| id.starts_with(['U', 'W']));
        let people = self.slack.people(&bot.token, &ids).await?;
        let rules = self.rules_in(channel).await?;
        let only = rules.as_ref().and_then(|rules| rules.work_for.as_deref());
        let words = said
            .iter()
            .map(|one| text::message(one, &people, &bot.slack_id, may(only, &one.author)));
        Ok((text::together(&words.collect::<Vec<_>>()), files))
    }

    /// Someone pressed a button. If this gets lost, they press it again.
    fn pressed(&self, what: &Value) {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let mut actions = what["actions"].as_array().into_iter().flatten();
        let pressed = actions.find_map(|action| {
            let button = match action["action_id"].as_str()? {
                STOP => Button::Stop,
                ALLOW => Button::Answer(Answer::Once),
                ALLOW_ALL => Button::Answer(Answer::Session),
                REFUSE => Button::Answer(Answer::Refuse),
                MERGE => Button::Merge(true),
                DONT_MERGE => Button::Merge(false),
                _ => return None,
            };
            Some((button, action["value"].as_str()?.parse::<Uuid>().ok()?))
        });
        let Some((button, id)) = pressed else {
            return;
        };
        let (channel, by) = (text(&what["channel"]["id"]), text(&what["user"]["id"]));
        let thread = text(&what["message"]["thread_ts"]);
        // It ends up in a message of ours.
        if by.is_empty() || !by.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            let done = match button {
                Button::Stop => this.stop_for(id, &channel, &by).await,
                Button::Answer(answer) => this.clicked(id, answer, &(channel, thread), &by).await,
                Button::Merge(yes) => this.decided(id, yes, &(channel, thread), &by).await,
            };
            if let Err(error) = done {
                let error = format!("{error:#}");
                tracing::error!(error, "can't do what someone in Slack pressed");
            }
        });
    }

    async fn stop_for(&self, session: Uuid, channel: &str, by: &str) -> anyhow::Result<()> {
        // Everyone who sees the button is in the channel.
        let thread: Option<String> = sqlx::query_scalar(
            "SELECT thread FROM slack_threads
             WHERE session_id = $1 AND channel = $2 AND status IS NOT NULL",
        )
        .bind(session)
        .bind(channel)
        .fetch_optional(&self.pool)
        .await?;
        let (Some(thread), Some(rules)) = (thread, self.rules_in(channel).await?) else {
            return Ok(());
        };
        if !may(rules.work_for.as_deref(), by) {
            let why = "Only people whom an administrator of the swarm chose can stop this.";
            return self.whisper(channel, &thread, by, why).await;
        }
        self.stop(
            session,
            &format!("Stopped by <@{by}>. Write here to go on."),
        )
        .await
    }

    /// Ends what the agent of a thread does. The thread then hears `why`. Doesn't wait for whoever
    /// has the thread's turn, because that can take as long as Slack does.
    pub(super) async fn stop(&self, session: Uuid, why: &str) -> anyhow::Result<()> {
        let Some(user) = self.user().await? else {
            return Ok(());
        };
        sqlx::query("UPDATE slack_threads SET note = $2 WHERE session_id = $1")
            .bind(session)
            .bind(why)
            .execute(&self.pool)
            .await?;
        let stopped = self.sessions.stop(&user, session, StoppedBy::Owner, None);
        // One that can't go on doesn't have to be stopped either.
        _ = stopped.await?;
        self.happened.notify_one();
        Ok(())
    }
}

/// Not in a conversation that others in the channel can't see.
fn is_in_a_channel(event: &Value) -> bool {
    matches!(
        event["channel_type"].as_str(),
        Some("channel" | "group" | "private_channel")
    )
}

fn prompt(id: Uuid, text: String, files: Vec<Uuid>) -> NewPrompt {
    NewPrompt {
        id: Some(id),
        text,
        files,
        author: Author::Owner,
    }
}

/// Tests don't wait that long.
#[cfg(debug_assertions)]
fn try_for() -> Duration {
    let seconds = std::env::var("SWARM_TEST_SLACK_PATIENCE").ok();
    let seconds = seconds.and_then(|seconds| seconds.parse().ok());
    seconds.map_or(TRY_FOR, Duration::from_secs)
}

#[cfg(not(debug_assertions))]
fn try_for() -> Duration {
    TRY_FOR
}
