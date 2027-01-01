//! What becomes of each message for a bot.

use std::{
    collections::{BTreeSet, HashMap},
    sync::MutexGuard,
    time::{Duration, Instant},
};

use sqlx::types::Json;
use tokio::time::timeout;
use uuid::Uuid;

use super::{
    Bot, Bots,
    administrators::OFF,
    conversations::starts_another,
    files::Files,
    limits::USED_UP,
    lock, note,
    owner::SEND_CODE,
    service::{Attached, Button, Click, Content, Failure, Place, Said, Service, Words},
    threads::warn,
    words::{self, Shown},
};
use crate::{
    identity::SignedIn,
    next_model::Choice,
    sandboxes::Denied,
    sessions::{Author, HowToStop, NewPrompt, NewSession},
    stops::StoppedBy,
    without_asking::How,
};

/// Also how soon a message is tried again that a service kept us from handling.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// The same after it failed for the second, third and fourth time, and so on. In seconds.
const TRY_AGAIN_AFTER: [u64; 5] = [5, 10, 20, 40, 60];
/// How many people a service is asked about for one prompt, as long as fewer wrote something. A text can name any
/// number, also some whom nobody knows. An agent reads the ID of the others.
const MOST_NAMED: usize = 100;
/// After that, the thread hears that nobody works on it.
const TRY_FOR: Duration = Duration::from_secs(10 * 60);

/// How long a message waits for a machine that is offline. It comes back later than the bot after a restart of the
/// server, and a host is away for a moment while it is updated.
const WAIT_FOR_MACHINE: Duration = Duration::from_secs(60);

/// When to try again with what waits in a thread.
pub(super) struct Later {
    tried: usize,
    since: Instant,
    next: Instant,
    /// Since when the bot's machine is offline, as far as this server knows.
    machine_away: Option<Instant>,
}

impl Later {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            tried: 0,
            since: now,
            next: now,
            machine_away: None,
        }
    }
}

#[derive(sqlx::FromRow)]
pub(super) struct Waiting {
    pub message: String,
    pub direct: bool,
    calls: bool,
    pub author: String,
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
        }
    }
}

/// What became of a message.
enum Handled {
    /// An agent has it.
    Given,
    /// Nobody gets it, and the thread hears why.
    Refused(String),
    /// The same, because its author can't give the bot work. A thread hears that once.
    TurnedAway,
    /// Nobody has to hear anything.
    Ignored,
}

/// What a bot works with.
pub(super) struct Work {
    pub(super) machine: Uuid,
    pub(super) connection: Uuid,
    pub(super) model: String,
}

/// Why a bot can't work in a thread right now.
pub(super) struct NotReady {
    for_thread: String,
    /// The same with more, because only they may know it.
    pub(super) for_owner: String,
    /// Whether they should also find it on the bot's page.
    is_trouble: bool,
}

const NOT_FOR_YOU: &str = "I only work for people whom my owner added.";
/// Whatever it is, a thread hears nothing about the swarm.
pub(super) const OWNER_KNOWS: &str = "My owner can see why on my page.";
/// The guide has the same words.
const OWNER_READS: &str = "My owner can read this conversation, and write in it.";

impl Bots {
    /// Gives messages to agents, for as long as the server runs.
    pub async fn handle_always(self) {
        loop {
            self.presence.begins().await;
            if let Err(error) = self.handle_all().await {
                warn(&error, "can't handle messages for bots");
            }
            let _ = timeout(LOOK_EVERY, self.arrived.notified()).await;
        }
    }

    async fn handle_all(&self) -> anyhow::Result<()> {
        let bots = self.at_work().await?;
        if bots.is_empty() {
            return Ok(());
        }
        // Nobody waits for an answer to these any more. They only get this old if a service was away all the time, or
        // didn't take the bot's secrets, so nobody could tell the threads.
        let old: Vec<bool> = sqlx::query_scalar(
            "DELETE FROM bot_messages WHERE received_at < now() - interval '2 days'
             RETURNING handled",
        )
        .fetch_all(&self.pool)
        .await?;
        let lost = old.iter().filter(|handled| !**handled).count();
        if lost > 0 {
            tracing::error!(lost, "gave up on messages for bots after two days");
        }
        let places: Vec<Place> = sqlx::query_as(
            "SELECT bot, channel, thread FROM bot_messages WHERE NOT handled
             -- So that some that can't go on never hold up all others.
             GROUP BY bot, channel, thread ORDER BY random()",
        )
        .fetch_all(&self.pool)
        .await?;
        self.later().retain(|place, _| places.contains(place));
        // Threads don't wait for each other.
        for place in places {
            let Some(bot) = bots.get(&place.bot).cloned() else {
                continue;
            };
            let is_later = |one: &Later| one.next > Instant::now();
            if self.later().get(&place).is_some_and(is_later) {
                continue;
            }
            // Whoever has it says when they are done.
            let Ok(turn) = self.turn_of(&place).try_lock_owned() else {
                continue;
            };
            let Ok(room) = self.room_of(place.bot).threads.try_acquire_owned() else {
                continue;
            };
            let this = self.clone();
            tokio::spawn(async move {
                let mut handled = this.handle(&bot, &place).await;
                if let Err(error) = &handled
                    && this.is_hopeless(&place, error)
                {
                    warn(error, "gave up on a message for a bot");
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
                    Err(error) => warn(&error, "can't handle a message for a bot yet"),
                }
            });
        }
        Ok(())
    }

    fn later(&self) -> MutexGuard<'_, HashMap<Place, Later>> {
        lock(&self.later)
    }

    /// Notes that the messages of a thread can't be handled yet. Returns whether that went on for so long that
    /// the thread has to hear it.
    fn is_hopeless(&self, place: &Place, error: &anyhow::Error) -> bool {
        let failure = error.downcast_ref();
        if matches!(failure, Some(Failure::Token(_))) {
            // Everything goes on once the bot has another one.
            return false;
        }
        let now = Instant::now();
        let mut later = self.later();
        let one = later.entry(place.clone()).or_insert_with(Later::new);
        let last = TRY_AGAIN_AFTER.len() - 1;
        one.next = now + Duration::from_secs(TRY_AGAIN_AFTER[one.tried.min(last)]);
        one.tried += 1;
        // While its service is away, nobody can say anything there. It goes on when that ends.
        !matches!(failure, Some(Failure::Away)) && one.since.elapsed() >= try_for()
    }

    /// Tells a thread that nobody works on what waits there. If that fails too, it all comes again.
    async fn give_up(&self, bot: &Bot, place: &Place, error: &anyhow::Error) -> anyhow::Result<()> {
        let last: Option<String> = sqlx::query_scalar(
            "SELECT max(message) FROM bot_messages
             WHERE bot = $1 AND channel = $2 AND thread = $3 AND NOT handled",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_one(&self.pool)
        .await?;
        let why = match error.downcast_ref() {
            Some(Failure::Refused(_) | Failure::Unclear) => {
                format!("{} isn't answering me as expected", self.of(bot).name())
            }
            _ => "my server has a problem with it".into(),
        };
        let why =
            format!("I can't work on this, because {why}. Write here again to try once more.");
        self.refuse(bot, place, &why).await?;
        sqlx::query(
            "UPDATE bot_messages SET handled = true, text = '', files = '[]'
             WHERE bot = $1 AND channel = $2 AND thread = $3 AND message <= $4",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(last)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Goes through the messages that wait in a thread, in their order. An error leaves the rest for
    /// later.
    async fn handle(&self, bot: &Bot, place: &Place) -> anyhow::Result<()> {
        let waiting: Vec<Waiting> = sqlx::query_as(
            "SELECT message, direct, calls, author, text, files, prompt_id FROM bot_messages
             WHERE bot = $1 AND channel = $2 AND thread = $3 AND NOT handled ORDER BY message",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_all(&self.pool)
        .await?;
        for one in waiting {
            let handled = self.handle_one(bot, place, &one).await?;
            match &handled {
                Handled::Given | Handled::Ignored => {}
                Handled::Refused(why) => self.refuse(bot, place, why).await?,
                Handled::TurnedAway => self.turn_away(bot, place, one.direct).await?,
            }
            sqlx::query(
                "UPDATE bot_messages SET handled = true, text = '', files = '[]', turned_away = $4
                 WHERE bot = $1 AND channel = $2 AND message = $3",
            )
            .bind(place.bot)
            .bind(&place.channel)
            .bind(&one.message)
            .bind(matches!(handled, Handled::TurnedAway))
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Says once in a thread that the bot isn't for everyone. Otherwise people could have it write without end.
    async fn turn_away(&self, bot: &Bot, place: &Place, direct: bool) -> anyhow::Result<()> {
        let knows: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bot_messages
                 WHERE bot = $1 AND channel = $2 AND turned_away
                     -- In a direct message, everyone can begin as many threads as they like.
                     AND (thread = $3 OR $4 AND received_at > now() - interval '10 minutes'))",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(direct)
        .fetch_one(&self.pool)
        .await?;
        if knows {
            return Ok(());
        }
        self.refuse(bot, place, NOT_FOR_YOU).await
    }

    async fn handle_one(&self, bot: &Bot, place: &Place, one: &Waiting) -> anyhow::Result<Handled> {
        let refused = |why: &str| Ok(Handled::Refused(why.into()));
        let service = self.of(bot);
        // One that came right after a mention that nobody could work on.
        if !one.calls && !self.has_thread(place).await? {
            return Ok(Handled::Ignored);
        }
        let knows_owner: bool =
            sqlx::query_scalar("SELECT owner_account IS NOT NULL FROM bots WHERE id = $1")
                .bind(place.bot)
                .fetch_one(&self.pool)
                .await?;
        if !knows_owner {
            return if one.direct {
                refused(SEND_CODE)
            } else {
                Ok(Handled::Ignored)
            };
        }
        // Anew for each message, because anyone can become a guest, or lose a role.
        let person = service.person(&bot.login, &one.author).await?;
        let let_in = match &person {
            Some(person) => {
                let (who, channel) = (&one.author, &place.channel);
                self.let_in(place.bot, who, person, channel, one.direct)
                    .await?
            }
            None => None,
        };
        let Some(let_in) = let_in else {
            // Others may just talk in the thread too.
            return Ok(if one.calls {
                Handled::TurnedAway
            } else {
                Handled::Ignored
            });
        };
        if one.direct && let_in.because != "owner" && !self.tell_of_owner(bot, place, one).await? {
            return refused(&no_way_to_write(service));
        }
        if one.direct && !service.has_direct_threads() && starts_another(&one.said()) {
            if self.is_off(place.bot).await? {
                return refused(OFF);
            }
            self.start_another(bot, place, one, &let_in).await?;
            return Ok(Handled::Ignored);
        }
        let Work {
            machine,
            connection,
            model,
        } = match self.ready(place).await? {
            Ok(work) => work,
            Err(not) => {
                if not.is_trouble {
                    self.has_trouble(place.bot, &not.for_owner);
                }
                return refused(&not.for_thread);
            }
        };
        if self.may_come_back(place, machine).await? {
            anyhow::bail!("its machine is offline");
        }
        let session = self.session_in(place).await?;
        // The name of a new conversation, if its service needs one.
        let title = service.in_words(&bot.login, &one.text, &HashMap::new());
        if !self.begin(bot, place, one, &let_in, &title).await? {
            // Nobody could read there what an agent does. The service may still take this.
            return refused(&no_way_to_write(service));
        }
        let given = match session {
            Some(session) if self.can_go_on(bot, session, machine).await? => {
                let (text, files) = self
                    .words(bot, place, one.direct, one.prompt_id, vec![one.said()])
                    .await?;
                let prompt = prompt(one.prompt_id, text, files);
                let sessions = &self.sessions;
                let given = match self.use_model(bot, session, connection, &model).await? {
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
                if place.thread != one.message {
                    let all = match service.thread(&bot.login, place).await {
                        Ok(all) => all,
                        Err(Failure::Refused(_)) => Vec::new(),
                        Err(unclear) => return Err(unclear.into()),
                    };
                    // Later ones come as prompts of their own. Whoever starts another conversation wrote nothing
                    // for an agent with that.
                    let begins = |other: &Said| {
                        let is_alone = one.direct && !service.has_direct_threads();
                        is_alone && other.at == place.thread && starts_another(other)
                    };
                    let before = all.into_iter();
                    let before = before.filter(|other| other.at < one.message && !begins(other));
                    said = before.chain(said).collect();
                }
                let again = said.iter().any(|one| one.author == bot.login.account);
                let where_to = self.describe(bot, place, one.direct).await?;
                let (words, files) = self
                    .words(bot, place, one.direct, one.prompt_id, said)
                    .await?;
                let code = self.about_code(place).await?;
                let text = words::introduction(&where_to, again, &code, &bot.instructions) + &words;
                let new = NewSession {
                    machine,
                    sandbox: None,
                    git_connection: None,
                    // Never one that a person connected.
                    git_account: None,
                    may_use_github: false,
                    ai_connection: connection,
                    model,
                    prompt: prompt(one.prompt_id, text, files),
                    repository: None,
                    task: None,
                    app_session: None,
                    how: How::OfBot,
                };
                self.sessions.create(&bot.user, &new).await?
            }
        };
        match given {
            Ok(session) => {
                sqlx::query(
                    "UPDATE bot_threads SET note = NULL, warned_at = NULL, used_at = now(),
                         quiet = quiet AND session_id = $4,
                         posted = CASE WHEN session_id = $4 THEN posted ELSE 0 END,
                         parts = CASE WHEN session_id = $4 THEN parts ELSE 0 END, session_id = $4
                     WHERE bot = $1 AND channel = $2 AND thread = $3",
                )
                .bind(place.bot)
                .bind(&place.channel)
                .bind(&place.thread)
                .bind(session)
                .execute(&self.pool)
                .await?;
                self.state(place.bot, |state| state.trouble = None);
                Ok(Handled::Given)
            }
            Err(denied) => {
                let why = match &denied {
                    Denied::Unavailable(why) => why.as_str(),
                    Denied::Full(full) => &full.reason,
                    Denied::Missing | Denied::Unread(_) => {
                        "Choose the machine and the model of the bot again."
                    }
                };
                self.has_trouble(place.bot, why);
                refused(&format!(
                    "I can't begin with this. {OWNER_KNOWS} Write here again to try once more."
                ))
            }
        }
    }

    /// Whether the machine for a message is offline, but not for as long as somebody has to hear that.
    async fn may_come_back(&self, place: &Place, machine: Uuid) -> sqlx::Result<bool> {
        let host: Option<Uuid> = sqlx::query_scalar("SELECT host_id FROM machines WHERE id = $1")
            .bind(machine)
            .fetch_optional(&self.pool)
            .await?;
        let is_there = host.is_none_or(|host| self.hosts().is_online(host));
        let mut later = self.later();
        if is_there {
            if let Some(one) = later.get_mut(place) {
                one.machine_away = None;
            }
            return Ok(false);
        }
        // Since this server found that out, because it may have been away itself.
        let one = later.entry(place.clone()).or_insert_with(Later::new);
        let since = one.machine_away.get_or_insert_with(Instant::now);
        Ok(since.elapsed() < WAIT_FOR_MACHINE.min(try_for()))
    }

    /// Whether a bot can work in a thread right now, and with what.
    pub(super) async fn ready(&self, place: &Place) -> sqlx::Result<Result<Work, NotReady>> {
        let not = |for_thread: String, for_owner: &str, is_trouble| {
            Ok(Err(NotReady {
                for_thread,
                for_owner: for_owner.into(),
                is_trouble,
            }))
        };
        if self.is_off(place.bot).await? {
            return not(OFF.into(), "This bot is turned off.", false);
        }
        if let Some(whose) = self.is_used_up(place).await? {
            let why = match whose {
                "I" => {
                    "The bot used up its tokens for today. Change its limit, or try again tomorrow."
                }
                _ => {
                    "This channel used up its tokens for today. Change its limit, or try again tomorrow."
                }
            };
            let thread = format!("I can't work on this, because {whose} {USED_UP}");
            return not(thread, why, false);
        }
        let chosen: Option<(Option<Uuid>, Option<Uuid>, String)> =
            sqlx::query_as("SELECT machine_id, ai_connection_id, model FROM bots WHERE id = $1")
                .bind(place.bot)
                .fetch_optional(&self.pool)
                .await?;
        let Some((Some(machine), Some(connection), model)) = chosen else {
            let thread = format!("I'm not set up yet. {OWNER_KNOWS}");
            return not(
                thread,
                "The bot isn't set up yet. Its page says what is missing.",
                false,
            );
        };
        // Someone may have changed or taken away the machine since.
        let problem = match self.why_not_at(place.bot, machine).await? {
            None => self.why_not_with(place.bot, connection).await?,
            problem => problem,
        };
        if let Some(problem) = problem {
            let thread = format!("I can't work right now. {OWNER_KNOWS}");
            return not(thread, problem, true);
        }
        Ok(Ok(Work {
            machine,
            connection,
            model,
        }))
    }

    /// Tells someone in a direct message once that the bot's owner can read along, before anything else. Returns
    /// whether they know it now.
    async fn tell_of_owner(&self, bot: &Bot, place: &Place, one: &Waiting) -> anyhow::Result<bool> {
        let knows: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bot_told_of_owner WHERE bot = $1 AND person = $2)",
        )
        .bind(place.bot)
        .bind(&one.author)
        .fetch_one(&self.pool)
        .await?;
        if knows {
            return Ok(true);
        }
        let service = self.of(bot);
        let title = service.in_words(&bot.login, &one.text, &HashMap::new());
        let told = match service.open_thread(&bot.login, place, &title).await {
            Ok(()) => {
                let content = Content::status(OWNER_READS.into());
                self.post(bot, place, &content).await
            }
            Err(failure) => Err(failure),
        };
        match told {
            Ok(_) => {}
            Err(failure @ Failure::Refused(_)) => {
                note(&failure, "say that the owner can read along");
                return Ok(false);
            }
            Err(unclear) => return Err(unclear.into()),
        }
        // Not if someone just deleted the bot.
        sqlx::query(
            "INSERT INTO bot_told_of_owner (bot, person) SELECT id, $2 FROM bots WHERE id = $1
             ON CONFLICT DO NOTHING",
        )
        .bind(place.bot)
        .bind(&one.author)
        .execute(&self.pool)
        .await?;
        Ok(true)
    }

    /// Where an agent answers, in words for it.
    async fn describe(&self, bot: &Bot, place: &Place, direct: bool) -> anyhow::Result<String> {
        let service = self.of(bot);
        let name = service.name();
        if direct {
            return Ok(format!("a direct message with one person in {name}"));
        }
        match service.channel(&bot.login, &place.channel).await {
            Ok(channel) => {
                let channel = words::visible(&channel.name);
                Ok(format!("a thread of the channel #{channel} in {name}"))
            }
            Err(Failure::Refused(_)) => Ok(format!("a thread in {name}")),
            Err(unclear) => Err(unclear.into()),
        }
    }

    /// Whether a session takes another prompt. Otherwise the thread needs a new one.
    pub(super) async fn can_go_on(
        &self,
        bot: &Bot,
        session: Uuid,
        machine: Uuid,
    ) -> sqlx::Result<bool> {
        let Some(found) = self.sessions.get(&bot.user, session).await? else {
            return Ok(false);
        };
        // The owner may have chosen another machine since.
        Ok(!found.session().is_over() && found.session().machine() == Some(machine))
    }

    /// The owner may have chosen another model since the thread began.
    pub(super) async fn use_model(
        &self,
        bot: &Bot,
        session: Uuid,
        connection: Uuid,
        model: &str,
    ) -> sqlx::Result<Result<(), Denied>> {
        let Some(found) = self.sessions.get(&bot.user, session).await? else {
            return Ok(Ok(()));
        };
        let found = found.session();
        if found.goes_on_with(connection, model) {
            return Ok(Ok(()));
        }
        // It can also go on with the one from before, so this has to say that it knows that.
        let seen = Some(found.choices());
        let choice = Choice { connection, model };
        let sessions = &self.sessions;
        sessions
            .choose_connection(&bot.user, session, choice, seen)
            .await
    }

    async fn has_thread(&self, place: &Place) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bot_threads
                 WHERE bot = $1 AND channel = $2 AND thread = $3)",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_one(&self.pool)
        .await
    }

    async fn session_in(&self, place: &Place) -> sqlx::Result<Option<Uuid>> {
        sqlx::query_scalar(
            "SELECT s.id FROM bot_threads t JOIN sessions s ON s.id = session_id
             WHERE bot = $1 AND channel = $2 AND thread = $3 AND owner_id = $1",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_optional(&self.pool)
        .await
    }

    /// Messages as an agent reads them, and their files.
    async fn words(
        &self,
        bot: &Bot,
        place: &Place,
        direct: bool,
        prompt: Uuid,
        mut said: Vec<Said>,
    ) -> anyhow::Result<(String, Vec<Uuid>)> {
        let service = self.of(bot);
        let Files { given, shown } = self.files_of(bot, prompt, &mut said).await?;
        let authors: BTreeSet<_> = said.iter().map(|one| one.author.clone()).collect();
        let mut ids: Vec<String> = authors.into_iter().collect();
        // The newest first, because those matter most.
        for id in said.iter().rev().flat_map(|one| service.named(&one.text)) {
            if ids.len() >= MOST_NAMED {
                break;
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let people = service.people(&bot.login, &ids).await?;
        let mut words = Vec::new();
        for (one, files) in said.iter().zip(shown) {
            let person = people.get(&one.author);
            let may = match person {
                Some(person) => {
                    let (who, channel) = (&one.author, &place.channel);
                    self.let_in(place.bot, who, person, channel, direct).await?
                }
                None => None,
            };
            let is_bot = one.author == bot.login.account;
            let text = service.in_words(&bot.login, &one.text, &people);
            let files: Vec<Shown> = files;
            let name = person.map(|person| person.name.as_str());
            words.push(words::message(name, is_bot, may.is_some(), &text, &files));
        }
        Ok((words::together(&words), given))
    }

    /// Someone pressed a button.
    pub(super) async fn pressed(&self, bot: &Bot, click: Click) {
        let done = match click.button {
            Button::Stop => self.stop_for(bot, &click).await,
            Button::Answer(answer) => self.clicked(bot, &click, answer).await,
            Button::Merge(yes) => self.decided(bot, &click, yes).await,
        };
        if let Err(error) = done {
            let error = format!("{error:#}");
            tracing::error!(error, "can't do what someone pressed for a bot");
        }
    }

    async fn stop_for(&self, bot: &Bot, click: &Click) -> anyhow::Result<()> {
        let session = click.about;
        let thread: Option<String> = sqlx::query_scalar(
            "SELECT thread FROM bot_threads
             WHERE session_id = $1 AND bot = $2 AND channel = $3 AND status IS NOT NULL",
        )
        .bind(session)
        .bind(bot.user.user_id)
        .bind(&click.channel)
        .fetch_optional(&self.pool)
        .await?;
        let Some(thread) = thread else {
            return Ok(());
        };
        let place = Place {
            bot: bot.user.user_id,
            channel: click.channel.clone(),
            thread,
        };
        if let Err(why) = self.let_in_by(bot, &click.by, &place).await? {
            self.tell(bot, click, why).await;
            return Ok(());
        }
        let why = Words::from("Stopped by ").person(&click.by);
        self.stop(&bot.user, session, &why.text(". Write here to go on."))
            .await
    }

    /// Ends what the agent of a thread does. The thread then hears `why`. Doesn't wait for whoever
    /// has the thread's turn, because that can take as long as its service does.
    pub(super) async fn stop(
        &self,
        user: &SignedIn,
        session: Uuid,
        why: &Words,
    ) -> anyhow::Result<()> {
        sqlx::query("UPDATE bot_threads SET note = $2 WHERE session_id = $1")
            .bind(session)
            .bind(Json(why))
            .execute(&self.pool)
            .await?;
        let stop = HowToStop::by(StoppedBy::Owner);
        let stopped = self.sessions.stop(user, session, stop);
        // One that can't go on doesn't have to be stopped either.
        _ = stopped.await?;
        self.happened.notify_one();
        Ok(())
    }
}

fn no_way_to_write(service: &dyn Service) -> String {
    format!(
        "I can't work on this, because {} doesn't let me write here as usual.",
        service.name()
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
pub(super) fn try_for() -> Duration {
    let seconds = std::env::var("SWARM_TEST_BOT_PATIENCE").ok();
    let seconds = seconds.and_then(|seconds| seconds.parse().ok());
    seconds.map_or(TRY_FOR, Duration::from_secs)
}

#[cfg(not(debug_assertions))]
pub(super) fn try_for() -> Duration {
    TRY_FOR
}
