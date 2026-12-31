//! The bot in Slack. It is a user that nobody can sign in as, and owns what it works with like
//! anyone else. A thread is one of its sessions, and belongs to everyone in the thread's channel.

pub mod client;
pub mod code;
mod files;
pub mod limits;
mod merging;
mod messages;
mod presence;
pub mod questions;
mod socket;
mod text;
mod threads;
mod watch;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use sqlx::PgPool;
use tokio::{
    sync::{Mutex as Turn, Notify, Semaphore, watch as watched},
    time::sleep,
};
use uuid::Uuid;

use crate::{
    access::{Access, Holder},
    audit::{Action, Entry, sentences},
    git::GitConnections,
    hosts::{Hosts, Machine, NetworkKind, Saved, deleted_sandboxes},
    identity::SignedIn,
    limits::Share,
    prompt_files::PromptFiles,
    sessions::{BOT_NOT_ON_HOST, Sessions},
    vault::{Secret, Vault},
};
use client::{Failure, Slack};
use code::Code;
pub use presence::Presence;
use questions::Rules;
pub use threads::note_old;

/// Nobody else can have it, because names of people have no spaces.
const USERNAME: &str = "Slack bot";
/// What the bot may have on its machine at first. Others wait for their turn, and sandboxes that
/// nobody uses go to sleep.
const SHARE: Share = Share {
    sandboxes: 50,
    running: 5,
};

const MOST_AT_ONCE: usize = 20;
/// Anyone can only send so many files at once, and so can the bot.
const MOST_UPLOADS: usize = 3;

/// If the database didn't answer at the start.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

const NOT_CONNECTED: &str = "Connect the bot to Slack first.";

#[derive(Clone)]
pub struct SlackBot(Arc<Parts>);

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
    slack: Slack,
    /// At GitHub, for the bot.
    logins: Mutex<code::Logins>,
    state: Mutex<State>,
    /// Says when an administrator connected, changed or removed the bot.
    changed: watched::Sender<()>,
    /// Says that a message waits.
    arrived: Notify,
    /// Says that a thread may have something new to show.
    happened: Notify,
    /// Says that someone joined a channel.
    joined: Notify,
    /// Held while a click becomes an answer, until it is noted whose it was.
    clicks: Turn<()>,
    /// The questions about a merge that a click is answering right now.
    merging: Mutex<HashSet<Uuid>>,
    /// Says that nobody may work in a channel any more.
    closed: Notify,
    /// How many threads get their messages handled at once.
    room: Arc<Semaphore>,
    /// How many files come from Slack at once.
    fetching: Semaphore,
    /// What each message about an agent says right now, and since when.
    said: Mutex<HashMap<Place, (String, Instant)>>,
    turns: Mutex<HashMap<Place, Arc<Turn<()>>>>,
    /// The connections of `git` in sandboxes, by host.
    places: Mutex<HashMap<Uuid, Arc<Semaphore>>>,
    /// How often Slack didn't say whether it posted something, by what that was.
    unclear: Mutex<HashMap<u64, u32>>,
    /// The threads whose messages can't be handled yet.
    later: Mutex<HashMap<Place, messages::Later>>,
}

impl std::ops::Deref for SlackBot {
    type Target = Parts;

    fn deref(&self) -> &Parts {
        &self.0
    }
}

/// A thread, by its channel and first message.
type Place = (String, String);

/// How the connection to Slack is.
#[derive(Clone, Default, serde::Serialize)]
pub struct State {
    connected: bool,
    problem: Option<String>,
}

/// Has no `Debug`, like the tokens in it.
struct Bot {
    /// What it does its work as.
    user: SignedIn,
    team: String,
    /// What Slack calls it.
    slack_id: String,
    app_token: Secret,
    token: Secret,
}

/// What it works with.
#[derive(sqlx::FromRow)]
struct Work {
    machine_id: Option<Uuid>,
    ai_connection_id: Option<Uuid>,
    model: String,
}

/// As administrators see it. Never has a token.
#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    user_id: Uuid,
    team_name: String,
    /// Missing after the encryption key was replaced.
    has_tokens: bool,
    machine_id: Option<Uuid>,
    ai_connection_id: Option<Uuid>,
    model: String,
    #[sqlx(flatten)]
    #[serde(flatten)]
    rules: Rules,
    /// What it may do in repositories.
    code: Code,
    /// What each channel may use in a day. Missing if there is no limit.
    daily_tokens: Option<i64>,
    #[sqlx(skip)]
    github: Option<code::App>,
    #[sqlx(skip)]
    state: State,
    #[sqlx(skip)]
    channels: Vec<ChannelOn>,
    /// Why the chosen machine won't do, if so.
    #[sqlx(skip)]
    machine_problem: Option<&'static str>,
}

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct ChannelOn {
    id: String,
    name: String,
    #[sqlx(skip)]
    repositories: Vec<code::Chosen>,
    #[sqlx(skip)]
    chosen: Option<limits::Chosen>,
}

/// One that the bot is in, to choose from.
#[derive(serde::Serialize)]
pub struct ChannelToChoose {
    id: String,
    name: String,
    on: bool,
    /// Why nobody can turn it on, as far as the channel itself says.
    problem: Option<&'static str>,
}

#[derive(serde::Serialize)]
pub struct MachineToChoose {
    id: Uuid,
    name: String,
    problem: Option<&'static str>,
}

/// Missing ones stay as they are.
pub struct Tokens {
    pub app: Option<Secret>,
    pub bot: Option<Secret>,
}

fn belongs_to(kind: &str, user: Uuid) -> String {
    format!("Slack {kind} token of {user}")
}

/// Why the bot may not work on a machine. Whoever writes in Slack may be nobody in the swarm, so
/// they must not get into its network through an agent.
fn why_not_on(machine: &Machine) -> Option<&'static str> {
    if machine.sandboxes.is_direct() {
        Some(
            "Its sandboxes run directly on the host. The bot needs containers or virtual machines.",
        )
    } else if machine.sandboxes.backend.is_none() {
        Some("Choose how this machine runs sandboxes first.")
    } else if machine.network.network != Some(NetworkKind::Proxy) {
        Some("Its sandboxes don't use the proxy, so they could reach your own network.")
    } else if machine.puts_agents_on_host() {
        Some(BOT_NOT_ON_HOST)
    } else {
        None
    }
}

impl SlackBot {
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
            slack: Slack::new()?,
            logins: Mutex::default(),
            state: Mutex::default(),
            changed: watched::Sender::new(()),
            arrived: Notify::new(),
            happened: Notify::new(),
            joined: Notify::new(),
            clicks: Turn::default(),
            merging: Mutex::default(),
            closed: Notify::new(),
            room: Arc::new(Semaphore::new(MOST_AT_ONCE)),
            fetching: Semaphore::new(MOST_UPLOADS),
            said: Mutex::default(),
            turns: Mutex::default(),
            places: Mutex::default(),
            unclear: Mutex::default(),
            later: Mutex::default(),
        })))
    }

    /// Has everything here begin if there is a bot already. Nothing does before that.
    pub async fn begin_if_there(self) {
        while let Err(error) = self.look_for_one().await {
            tracing::warn!(%error, "can't look whether there is a bot in Slack");
            sleep(LOOK_AGAIN).await;
        }
    }

    async fn look_for_one(&self) -> sqlx::Result<()> {
        let _turn = self.looking.lock().await;
        let is_there = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM slack_bot)")
            .fetch_one(&self.pool)
            .await?;
        self.presence.say(is_there);
        Ok(())
    }

    fn hosts(&self) -> &Hosts {
        &self.sessions.sandboxes.hosts
    }

    fn slack(&self) -> &Slack {
        &self.slack
    }

    fn say_state(&self, connected: bool, problem: Option<String>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        *state = State { connected, problem };
    }

    /// Has to be held by whoever changes what a thread shows or does.
    fn turn_of(&self, place: &Place) -> Arc<Turn<()>> {
        let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|_, turn| Arc::strong_count(turn) > 1);
        turns.entry(place.clone()).or_default().clone()
    }

    /// The bot, if it has its tokens.
    async fn bot(&self) -> anyhow::Result<Option<Bot>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            user_id: Uuid,
            team_id: String,
            slack_user_id: String,
            app_token: Option<Vec<u8>>,
            bot_token: Option<Vec<u8>>,
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT user_id, team_id, slack_user_id, app_token, bot_token FROM slack_bot",
        )
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let Some((app, bot)) = row.app_token.zip(row.bot_token) else {
            return Ok(None);
        };
        Ok(Some(Bot {
            user: works_as(row.user_id),
            team: row.team_id,
            slack_id: row.slack_user_id,
            app_token: self.vault.decrypt(&app, &belongs_to("app", row.user_id))?,
            token: self.vault.decrypt(&bot, &belongs_to("bot", row.user_id))?,
        }))
    }

    /// What the bot does its work as, also without tokens.
    pub async fn user(&self) -> sqlx::Result<Option<SignedIn>> {
        let id: Option<Uuid> = sqlx::query_scalar("SELECT user_id FROM slack_bot")
            .fetch_optional(&self.pool)
            .await?;
        Ok(id.map(works_as))
    }

    pub async fn show(&self) -> anyhow::Result<Option<Shown>> {
        let shown: Option<Shown> = sqlx::query_as(
            "SELECT user_id, team_name, machine_id, ai_connection_id, model,
                 commands, allowed_commands, work_for, allow_for, code, daily_tokens,
                 app_token IS NOT NULL AND bot_token IS NOT NULL AS has_tokens
             FROM slack_bot",
        )
        .fetch_optional(&self.pool)
        .await?;
        let Some(mut shown) = shown else {
            return Ok(None);
        };
        shown.channels = sqlx::query_as("SELECT id, name FROM slack_channels ORDER BY name, id")
            .fetch_all(&self.pool)
            .await?;
        for one in self.chosen().await? {
            let mut channels = shown.channels.iter_mut();
            if let Some(channel) = channels.find(|channel| channel.id == one.channel) {
                channel.repositories.push(one);
            }
        }
        for channel in &mut shown.channels {
            channel.chosen = self.chosen_in(&channel.id).await?;
        }
        shown.github = self.show_github().await?;
        shown.state = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.clone()
        };
        // Hearing from Slack uses the other token.
        if let Ok(Some(bot)) = self.bot().await
            && let Some(problem) = self.slack.refusal_of(&bot.token)
        {
            shown.state.problem = Some(format!("Bot token: {problem}"));
        }
        if let Some(id) = shown.machine_id {
            shown.machine_problem = self.why_not_at(shown.user_id, id).await?;
        }
        Ok(Some(shown))
    }

    /// Why the bot can't work on its machine right now, if so. On one that doesn't fit, it counts as
    /// without access, see the view `runners`.
    async fn why_not_at(&self, user: Uuid, id: Uuid) -> sqlx::Result<Option<&'static str>> {
        if let Some(machine) = self.access.machine(user, id).await? {
            return Ok(why_not_on(&machine));
        }
        let machine = self.hosts().machine(id).await?;
        if let Some(why) = machine.as_ref().and_then(why_not_on) {
            return Ok(Some(why));
        }
        // From before, when all agents of this host ran like that.
        let is_on_host: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM agents a JOIN machines m USING (host_id)
             WHERE m.id = $1 AND a.owner_id = $2 AND a.backend = 'accounts')",
        )
        .bind(id)
        .bind(user)
        .fetch_one(&self.pool)
        .await?;
        Ok(Some(if is_on_host {
            BOT_NOT_ON_HOST
        } else {
            NO_ACCESS
        }))
    }

    pub async fn machines(&self) -> sqlx::Result<Vec<MachineToChoose>> {
        let all = self.hosts().machines().await?;
        let all = all.into_iter().map(|machine| MachineToChoose {
            id: machine.id,
            problem: why_not_on(&machine),
            name: machine.name,
        });
        Ok(all.collect())
    }

    /// Connects the bot, or changes its tokens. Asks Slack first whether they work.
    pub async fn connect(&self, by: &SignedIn, new: &Tokens) -> anyhow::Result<Saved> {
        let refused = |reason: String| Ok(Saved::Refused(reason));
        let before: Option<(Uuid, String, bool, bool)> = sqlx::query_as(
            "SELECT user_id, team_id, app_token IS NOT NULL, bot_token IS NOT NULL FROM slack_bot",
        )
        .fetch_optional(&self.pool)
        .await?;
        let (has_app, has_bot) = before
            .as_ref()
            .map_or((false, false), |(_, _, app, bot)| (*app, *bot));
        if new.app.is_none() && !has_app {
            return refused("Enter the app-level token. It begins with xapp-.".into());
        }
        if new.bot.is_none() && !has_bot {
            return refused("Enter the bot token. It begins with xoxb-.".into());
        }
        if let Some(app) = &new.app
            && let Err(failure) = self.slack.open(app).await
        {
            return refused(format!("App-level token: {}", failure.explain()));
        }
        let myself = match &new.bot {
            None => None,
            Some(bot) => match self.slack.myself(bot).await {
                Ok(myself) if myself.bot_id.is_some() => Some(myself),
                Ok(_) => {
                    let reason = "This is the token of a person. The bot needs the one that begins \
                        with xoxb-.";
                    return refused(reason.into());
                }
                Err(failure) => return refused(format!("Bot token: {}", failure.explain())),
            },
        };
        if let (Some(myself), Some((_, team, ..))) = (&myself, &before)
            && myself.team_id != *team
        {
            let reason = "This token is for another Slack workspace. Remove the bot first, and then \
                connect it there.";
            return refused(reason.into());
        }
        let mut change = self.pool.begin().await?;
        let user = match before {
            Some((user, ..)) => user,
            None => {
                let added: Option<Uuid> = sqlx::query_scalar(
                    "INSERT INTO users (username, administrator, bot) VALUES ($1, false, true)
                     ON CONFLICT DO NOTHING RETURNING id",
                )
                .bind(USERNAME)
                .fetch_optional(&mut *change)
                .await?;
                let (Some(user), Some(myself)) = (added, &myself) else {
                    return refused("There already is a bot. Look at this page again.".into());
                };
                sqlx::query(
                    "INSERT INTO slack_bot (user_id, team_id, team_name, slack_user_id)
                     VALUES ($1, $2, $3, $4)",
                )
                .bind(user)
                .bind(&myself.team_id)
                .bind(&myself.team)
                .bind(&myself.user_id)
                .execute(&mut *change)
                .await?;
                user
            }
        };
        let encrypt = |token: &Option<Secret>, kind| {
            let token = token.as_ref();
            token
                .map(|token| self.vault.encrypt(token, &belongs_to(kind, user)))
                .transpose()
        };
        let (app, bot) = (encrypt(&new.app, "app")?, encrypt(&new.bot, "bot")?);
        let saved = sqlx::query(
            "UPDATE slack_bot SET app_token = coalesce($2, app_token),
                 bot_token = coalesce($3, bot_token), team_name = coalesce($4, team_name),
                 slack_user_id = coalesce($5, slack_user_id)
             WHERE user_id = $1",
        )
        .bind(user)
        .bind(app)
        .bind(bot)
        .bind(myself.as_ref().map(|myself| &myself.team))
        .bind(myself.as_ref().map(|myself| &myself.user_id))
        .execute(&mut *change)
        .await?;
        if saved.rows_affected() == 0 {
            return Ok(Saved::Missing);
        }
        let team: String = sqlx::query_scalar("SELECT team_name FROM slack_bot")
            .fetch_one(&mut *change)
            .await?;
        let action = match before {
            Some(_) => Action::SlackBotChanged,
            None => Action::SlackBotConnected,
        };
        Entry::new(action)
            .by(&by.username)
            .about(&team)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.look_for_one().await?;
        self.changed.send_replace(());
        Ok(Saved::Done)
    }

    /// Removes the bot with everything that it has, such as its sessions, sandboxes and AI keys.
    pub async fn remove(&self, by: &SignedIn) -> anyhow::Result<Saved> {
        // Without its tokens, threads just can't hear of it.
        let bot = self.bot().await.ok().flatten();
        let mut change = self.pool.begin().await?;
        let found: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT user_id, team_name FROM slack_bot JOIN users u ON u.id = user_id
             FOR NO KEY UPDATE OF u",
        )
        .fetch_optional(&mut *change)
        .await?;
        let Some((user, team)) = found else {
            return Ok(Saved::Missing);
        };
        // Before its sandboxes and sessions, like everywhere else.
        sqlx::query(
            "SELECT 1 FROM hosts WHERE id IN (
                 SELECT host_id FROM agents WHERE owner_id = $1
                 UNION SELECT host_id FROM sandboxes s JOIN machines m ON m.id = machine_id
                     WHERE owner_id = $1)
             ORDER BY id FOR SHARE",
        )
        .bind(user)
        .execute(&mut *change)
        .await?;
        let sandboxes = deleted_sandboxes(&mut change, user).await?;
        let working: Vec<(String, String)> = sqlx::query_as(
            "SELECT channel, status FROM slack_threads WHERE status IS NOT NULL
             UNION ALL SELECT channel, message FROM slack_questions WHERE message IS NOT NULL
             UNION ALL SELECT channel, message FROM slack_merges WHERE message IS NOT NULL",
        )
        .fetch_all(&mut *change)
        .await?;
        for query in [
            "DELETE FROM slack_messages",
            "DELETE FROM slack_questions",
            "DELETE FROM slack_threads",
            "DELETE FROM slack_channels",
            "DELETE FROM slack_settings",
            "DELETE FROM slack_spent",
        ] {
            sqlx::query(query).execute(&mut *change).await?;
        }
        sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(user)
            .execute(&mut *change)
            .await?;
        Entry::new(Action::SlackBotRemoved)
            .by(&by.username)
            .about(&team)
            .detail(&sentences([sandboxes]))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.forget_logins();
        self.look_for_one().await?;
        self.changed.send_replace(());
        self.hosts().sync_all();
        if let Some(bot) = bot {
            let this = self.clone();
            tokio::spawn(async move {
                let text = "Stopped, because an administrator removed the bot.";
                let blocks = text::status(text, None);
                for (channel, status) in working {
                    let told = this
                        .slack
                        .change(&bot.token, &channel, &status, text, &blocks);
                    _ = told.await;
                }
            });
        }
        Ok(Saved::Done)
    }

    /// Chooses the machine of new threads, and gives the bot its place there.
    pub async fn choose_machine(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Saved> {
        let Some(user) = self.user().await? else {
            return Ok(Saved::Refused(NOT_CONNECTED.into()));
        };
        let Some(machine) = self.hosts().machine(id).await? else {
            return Ok(Saved::Missing);
        };
        if let Some(problem) = why_not_on(&machine) {
            return Ok(Saved::Refused(problem.into()));
        }
        let holder = Holder::Person(user.user_id);
        self.access.set_grant(by, id, holder, true).await?;
        // Whatever an administrator chose for it there stays.
        let has_share =
            sqlx::query("SELECT 1 FROM machine_exceptions WHERE machine_id = $1 AND user_id = $2")
                .bind(id)
                .bind(user.user_id)
                .fetch_optional(&self.pool)
                .await?;
        if has_share.is_none() {
            let hosts = self.hosts();
            let given = hosts
                .set_exception(by, id, user.user_id, Some(SHARE))
                .await?;
            if !matches!(given, Saved::Done) {
                return Ok(given);
            }
        }
        let detail = format!("Machine {}", machine.name);
        self.choose(
            by,
            sqlx::query("UPDATE slack_bot SET machine_id = $1").bind(id),
            &detail,
        )
        .await
    }

    /// Chooses the model of new threads, by one of the bot's own AI connections.
    pub async fn choose_model(
        &self,
        by: &SignedIn,
        connection: Uuid,
        model: &str,
    ) -> sqlx::Result<Saved> {
        if self.user().await?.is_none() {
            return Ok(Saved::Refused(NOT_CONNECTED.into()));
        }
        let query = sqlx::query(
            // In the order of whoever disconnects it right now.
            "WITH c AS MATERIALIZED (
                 SELECT id, owner_id FROM ai_connections WHERE id = $1 FOR KEY SHARE)
             UPDATE slack_bot b SET ai_connection_id = c.id, model = $2
             FROM c WHERE c.owner_id = b.user_id",
        );
        self.choose(by, query.bind(connection).bind(model), "Another model")
            .await
    }

    async fn choose(
        &self,
        by: &SignedIn,
        query: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
        detail: &str,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let changed = query.execute(&mut *change).await?;
        if changed.rows_affected() == 0 {
            return Ok(Saved::Missing);
        }
        let team: String = sqlx::query_scalar("SELECT team_name FROM slack_bot")
            .fetch_one(&mut *change)
            .await?;
        Entry::new(Action::SlackBotChanged)
            .by(&by.username)
            .about(&team)
            .detail(detail)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Saved::Done)
    }

    /// Keeps in the audit log what an administrator changed about the bot elsewhere.
    pub async fn note(&self, by: &SignedIn, detail: &str) -> sqlx::Result<()> {
        let team: Option<String> = sqlx::query_scalar("SELECT team_name FROM slack_bot")
            .fetch_optional(&self.pool)
            .await?;
        Entry::new(Action::SlackBotChanged)
            .by(&by.username)
            .about(team.as_deref().unwrap_or(USERNAME))
            .detail(detail)
            .record(&self.pool)
            .await
    }

    /// The channels that the bot was invited to.
    pub async fn channels(&self) -> anyhow::Result<Result<Vec<ChannelToChoose>, String>> {
        let Some(bot) = self.bot().await? else {
            return Ok(Err(NOT_CONNECTED.into()));
        };
        let found = match self.slack.channels(&bot.token).await {
            Ok(found) => found,
            Err(failure) => return Ok(Err(failure.explain())),
        };
        let on: Vec<String> = sqlx::query_scalar("SELECT id FROM slack_channels")
            .fetch_all(&self.pool)
            .await?;
        let mut all: Vec<_> = found
            .into_iter()
            .map(|channel| ChannelToChoose {
                on: on.contains(&channel.id),
                problem: channel.problem(),
                id: channel.id,
                name: channel.name,
            })
            .collect();
        all.sort_by(|one, other| one.name.cmp(&other.name));
        Ok(Ok(all))
    }

    /// Lets the bot answer in a channel.
    pub async fn turn_on(&self, by: &SignedIn, id: &str) -> anyhow::Result<Saved> {
        let Some(bot) = self.bot().await? else {
            return Ok(Saved::Refused(NOT_CONNECTED.into()));
        };
        self.slack.forget_people();
        let channel = match self.slack.why_not_in(&bot.token, id).await {
            Ok((channel, None)) => channel,
            Ok((_, Some(problem))) => return Ok(Saved::Refused(problem.into())),
            Err(failure) => return Ok(Saved::Refused(failure.explain())),
        };
        let mut change = self.pool.begin().await?;
        let added = sqlx::query(
            "INSERT INTO slack_channels (id, name) SELECT $1, $2 FROM slack_bot
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&channel.id)
        .bind(&channel.name)
        .execute(&mut *change)
        .await?;
        if added.rows_affected() == 1 {
            Entry::new(Action::SlackChannelOn)
                .by(&by.username)
                .about(&format!("#{}", channel.name))
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(Saved::Done)
    }

    /// Ends what the bot does in a channel, and lets it answer there no more.
    pub async fn turn_off(&self, by: &SignedIn, id: &str) -> anyhow::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let name: Option<String> =
            sqlx::query_scalar("DELETE FROM slack_channels WHERE id = $1 RETURNING name")
                .bind(id)
                .fetch_optional(&mut *change)
                .await?;
        let Some(name) = name else {
            return Ok(Saved::Missing);
        };
        Entry::new(Action::SlackChannelOff)
            .by(&by.username)
            .about(&format!("#{name}"))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        // Whatever works there ends soon.
        self.closed.notify_one();
        Ok(Saved::Done)
    }

    /// Whether the bot may work in a channel at all, going by what an administrator chose.
    async fn is_on_in(&self, channel: &str) -> sqlx::Result<bool> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM slack_channels WHERE id = $1)")
            .bind(channel)
            .fetch_one(&self.pool)
            .await
    }

    /// What it works with in a channel.
    async fn work_in(&self, channel: &str) -> sqlx::Result<Option<Work>> {
        sqlx::query_as(
            "SELECT machine_id, r.ai_connection_id, r.model FROM slack_rules r, slack_bot
             WHERE channel = $1",
        )
        .bind(channel)
        .fetch_optional(&self.pool)
        .await
    }
}

const NO_ACCESS: &str = "The bot has no access to this machine any more. Choose it again.";

/// For a thread.
fn cant_use_machine(why: &str) -> String {
    format!("I can't use my machine. An administrator of the swarm has to look at that. {why}")
}

fn works_as(user_id: Uuid) -> SignedIn {
    SignedIn {
        id: Uuid::nil(),
        user_id,
        username: USERNAME.into(),
        administrator: false,
        may_add_models: false,
    }
}

/// For the log, where nothing that people wrote may end up.
fn note(failure: &Failure, what: &str) {
    tracing::warn!(error = %failure, what, "Slack didn't do that");
}
