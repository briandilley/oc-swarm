//! Bots that belong to people. Each is a user that nobody can sign in as, and owns what it works with like
//! anyone else, so it is apart from its owner and from every other bot. A thread is one of its sessions.
//!
//! Nothing here knows how a service such as Slack works, see `bots/service.rs`.

pub mod administrators;
pub mod app;
pub mod code;
mod ears;
mod files;
pub mod guests;
pub mod limits;
mod markdown;
mod merging;
mod messages;
pub mod owned;
pub mod owner;
mod plans;
mod presence;
pub mod questions;
mod rights;
pub mod service;
pub mod settings;
mod slack;
mod threads;
mod watch;
mod words;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use sqlx::PgPool;
use tokio::{
    sync::{Mutex as Turn, Notify, Semaphore, watch as watched},
    time::sleep,
};
use uuid::Uuid;

use crate::{
    access::Access, git::GitConnections, hosts::Hosts, identity::SignedIn,
    prompt_files::PromptFiles, sessions::Sessions, vault::Vault,
};
pub use ears::Ears;
pub use presence::Presence;
use service::{
    Click, Content, Failure, Kind, Login, Place, SecretField, Secrets, Service, Services, Words,
};
pub use threads::note_old;

/// How many threads of a bot get their messages handled at once. Its service may be slow, and then others don't
/// wait for it.
const MOST_AT_ONCE: usize = 10;
/// Anyone can only send so many files at once, and so can each bot.
const MOST_UPLOADS: usize = 3;

/// If the database didn't answer at the start.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Bots(Arc<Parts>);

pub struct Parts {
    pool: PgPool,
    vault: Arc<Vault>,
    access: Access,
    sessions: Sessions,
    git: GitConnections,
    files: PromptFiles,
    presence: Presence,
    /// Held while someone looks whether there is a bot, so that the last one is right.
    looking: Turn<()>,
    services: Services,
    /// At GitHub.
    logins: Mutex<rights::Logins>,
    rights: Mutex<rights::Rights>,
    wrong_links: app::Wrong,
    states: Mutex<HashMap<Uuid, State>>,
    /// Says that a bot has other secrets, or is new or gone.
    changed: watched::Sender<()>,
    /// Says that a message waits.
    arrived: Notify,
    /// Says that a thread may have something new to show.
    happened: Notify,
    /// Held while a click becomes an answer, until it is noted whose it was.
    clicks: Turn<()>,
    /// The questions about a merge that a click is answering right now.
    merging: Mutex<HashSet<Uuid>>,
    /// Says that the owner of a bot changed what counts for its agents.
    closed: Notify,
    rooms: Mutex<HashMap<Uuid, Room>>,
    /// What each message about an agent says right now, and since when.
    said: Mutex<HashMap<Place, (Words, Instant)>>,
    turns: Mutex<HashMap<Place, Arc<Turn<()>>>>,
    /// The connections of `git` in sandboxes, by host.
    places: Mutex<HashMap<Uuid, Arc<Semaphore>>>,
    /// The same for each sandbox.
    places_in: Mutex<HashMap<Uuid, Arc<Semaphore>>>,
    /// What a service didn't say whether it posted, how often, and the key that it had each time.
    unclear: Mutex<HashMap<u64, (u32, Uuid)>>,
    /// The threads whose messages can't be handled yet.
    later: Mutex<HashMap<Place, messages::Later>>,
}

impl std::ops::Deref for Bots {
    type Target = Parts;

    fn deref(&self) -> &Parts {
        &self.0
    }
}

/// What a bot may do at once.
#[derive(Clone)]
struct Room {
    threads: Arc<Semaphore>,
    /// How many files come from its service.
    files: Arc<Semaphore>,
}

/// How a bot is, as far as only this server knows.
#[derive(Clone, Default, serde::Serialize)]
pub struct State {
    connected: bool,
    problem: Option<String>,
    /// Why it couldn't work the last time. Its threads never hear that, because it can say something about the
    /// swarm.
    trouble: Option<String>,
}

/// One that can use its service. Has no `Debug`, like the secrets in it.
struct Bot {
    /// What it does its work as.
    user: SignedIn,
    name: String,
    instructions: String,
    kind: Kind,
    login: Arc<Login>,
}

/// A bot, for its owner. There is no other way to get one, so nothing that takes this can be about someone else's.
pub struct Mine {
    pub by: SignedIn,
    /// What it does its work as.
    pub user: SignedIn,
    pub name: String,
    pub kind: Kind,
}

impl Mine {
    pub fn bot(&self) -> Uuid {
        self.user.user_id
    }
}

fn belongs_to(bot: Uuid) -> String {
    format!("Secrets of the bot {bot}")
}

fn works_as(user_id: Uuid, username: String) -> SignedIn {
    SignedIn {
        id: Uuid::nil(),
        user_id,
        username,
        administrator: false,
        may_add_models: false,
    }
}

/// For the log, where nothing that people wrote may end up.
fn note(failure: &Failure, what: &str) {
    tracing::warn!(error = %failure, what, "a service didn't do something for a bot");
}

fn lock<T>(one: &Mutex<T>) -> MutexGuard<'_, T> {
    one.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Bots {
    pub fn new(
        pool: PgPool,
        vault: Arc<Vault>,
        access: Access,
        sessions: Sessions,
        git: GitConnections,
        files: PromptFiles,
        presence: Presence,
    ) -> anyhow::Result<Self> {
        Ok(Self(Arc::new(Parts {
            pool,
            vault,
            access,
            sessions,
            git,
            files,
            presence,
            looking: Turn::default(),
            services: Services::new()?,
            logins: Mutex::default(),
            rights: Mutex::default(),
            wrong_links: app::Wrong::default(),
            states: Mutex::default(),
            changed: watched::Sender::new(()),
            arrived: Notify::new(),
            happened: Notify::new(),
            clicks: Turn::default(),
            merging: Mutex::default(),
            closed: Notify::new(),
            rooms: Mutex::default(),
            said: Mutex::default(),
            turns: Mutex::default(),
            places: Mutex::default(),
            places_in: Mutex::default(),
            unclear: Mutex::default(),
            later: Mutex::default(),
        })))
    }

    /// Has everything here begin if there is a bot already. Nothing does before that.
    pub async fn begin_if_there(self) {
        while let Err(error) = self.look_for_any().await {
            tracing::warn!(%error, "can't look whether there are bots");
            sleep(LOOK_AGAIN).await;
        }
    }

    async fn look_for_any(&self) -> sqlx::Result<()> {
        let _turn = self.looking.lock().await;
        let is_there = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bots)")
            .fetch_one(&self.pool)
            .await?;
        self.presence.say(is_there);
        Ok(())
    }

    fn hosts(&self) -> &Hosts {
        &self.sessions.sandboxes.hosts
    }

    fn service(&self, kind: Kind) -> &dyn Service {
        self.services.get(kind)
    }

    /// What the owner of a bot has to enter for its service.
    pub fn secret_fields(&self, kind: Kind) -> &'static [SecretField] {
        self.service(kind).secrets()
    }

    /// Changes what is known about a bot since the server runs.
    fn state(&self, bot: Uuid, change: impl FnOnce(&mut State)) {
        change(lock(&self.states).entry(bot).or_default());
    }

    /// Keeps why a bot can't work, for its owner.
    fn has_trouble(&self, bot: Uuid, why: &str) {
        self.state(bot, |state| state.trouble = Some(why.into()));
    }

    fn room_of(&self, bot: Uuid) -> Room {
        let mut rooms = lock(&self.rooms);
        let new = || Room {
            threads: Arc::new(Semaphore::new(MOST_AT_ONCE)),
            files: Arc::new(Semaphore::new(MOST_UPLOADS)),
        };
        rooms.entry(bot).or_insert_with(new).clone()
    }

    /// Has to be held by whoever changes what a thread shows or does.
    fn turn_of(&self, place: &Place) -> Arc<Turn<()>> {
        let mut turns = lock(&self.turns);
        turns.retain(|_, turn| Arc::strong_count(turn) > 1);
        turns.entry(place.clone()).or_default().clone()
    }

    /// Those that have their secrets, or only this one.
    async fn load(&self, only: Option<Uuid>) -> anyhow::Result<HashMap<Uuid, Arc<Bot>>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: Uuid,
            username: String,
            name: String,
            instructions: String,
            service: Kind,
            secrets: Vec<u8>,
            account: String,
            home: String,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, username, name, instructions, service, secrets, account, home
             FROM bots JOIN users USING (id)
             WHERE secrets IS NOT NULL AND account IS NOT NULL AND home IS NOT NULL
                 AND ($1 IS NULL OR id = $1)",
        )
        .bind(only)
        .fetch_all(&self.pool)
        .await?;
        let read = |row: Row| {
            let secrets = self.vault.decrypt(&row.secrets, &belongs_to(row.id))?;
            let bot = Bot {
                user: works_as(row.id, row.username),
                name: row.name,
                instructions: row.instructions,
                kind: row.service,
                login: Arc::new(Login {
                    secrets: Secrets::read(&secrets)?,
                    account: row.account,
                    home: row.home,
                }),
            };
            anyhow::Ok((row.id, Arc::new(bot)))
        };
        let mut all = HashMap::new();
        for row in rows {
            let id = row.id;
            match read(row) {
                Ok((id, bot)) => _ = all.insert(id, bot),
                // The others don't suffer from it.
                Err(error) => threads::warn(&error, &format!("can't read the bot {id}")),
            }
        }
        Ok(all)
    }

    /// All that can be asked something right now. None while the server is closed after a restore, because another
    /// one could still answer for them.
    async fn at_work(&self) -> anyhow::Result<HashMap<Uuid, Arc<Bot>>> {
        if self.hosts().are_closed().await? {
            return Ok(HashMap::new());
        }
        let mut all = self.load(None).await?;
        all.retain(|_, bot| {
            let refusal = self.of(bot).refusal(&bot.login);
            refusal.is_none_or(|refusal| !refusal.holds_off())
        });
        Ok(all)
    }

    /// A bot, if it has its secrets.
    async fn bot(&self, id: Uuid) -> anyhow::Result<Option<Arc<Bot>>> {
        Ok(self.load(Some(id)).await?.remove(&id))
    }

    fn of(&self, bot: &Bot) -> &dyn Service {
        self.service(bot.kind)
    }

    /// What a bot does its work as, also without secrets.
    async fn user(&self, id: Uuid) -> sqlx::Result<Option<SignedIn>> {
        let name: Option<String> =
            sqlx::query_scalar("SELECT username FROM bots JOIN users USING (id) WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(name.map(|name| works_as(id, name)))
    }

    /// Says something that only whoever clicked reads.
    async fn tell(&self, bot: &Bot, click: &Click, words: &str) {
        if let Err(failure) = self.of(bot).tell(&bot.login, click, words).await {
            note(&failure, "tell someone why not");
        }
    }

    /// Changes a message. Returns an error if that can still work later.
    async fn change_message(
        &self,
        bot: &Bot,
        place: &Place,
        message: &str,
        content: &Content,
    ) -> Result<(), Failure> {
        match self
            .of(bot)
            .change(&bot.login, place, message, content)
            .await
        {
            Err(failure @ Failure::Refused(_)) => {
                note(&failure, "change a message");
                Ok(())
            }
            other => other,
        }
    }
}
