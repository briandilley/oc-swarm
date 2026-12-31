//! What the owner of a bot chooses about it.

use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{
    Bots, Mine, State,
    administrators::why_off,
    belongs_to,
    code::{self, Code},
    guests::Guest,
    limits::{limit_in_words, why_not_limit},
    lock,
    owner::Claim,
    plans::{ONLY_FOR_OWNER, has_guests, is_own_plan},
    questions::{Commands, checked_commands, commands_in_words},
    service::{Choosable, Kind, SecretField, Secrets, Unfit, Words},
    works_as,
};
use crate::{
    audit::{Action, Entry, sentences},
    hosts::{Machine, NetworkKind, Saved, deleted_sandboxes},
    identity::SignedIn,
    name::Name,
    people::lock_owner,
    sandboxes::Denied,
    sessions::BOT_NOT_ON_HOST,
    vault::Secret,
};

/// Each can hold an agent daemon of its own.
const MOST_BOTS: i64 = 20;
const LONGEST_INSTRUCTIONS: usize = 10_000;

pub(super) const NO_SECRETS: &str = "Connect the bot first.";
const NO_ACCESS: &str = "You can't use this machine any more. Choose another one.";
const NOT_YOURS: &str = "Someone just deleted this bot.";

/// In the order in which its page asks for them.
#[derive(Clone, Copy, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
enum Missing {
    Secrets,
    Account,
    Machine,
    Model,
}

/// A bot, as its owner sees it in a list.
#[derive(sqlx::FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    id: Uuid,
    name: String,
    service: Kind,
    home_name: String,
    /// The first that its owner has to do before it can work, if so.
    missing: Option<Missing>,
    /// What it used today.
    tokens: i64,
    #[serde(skip)]
    stopped: bool,
    /// Why it may not work, if so.
    #[sqlx(skip)]
    turned_off: Option<&'static str>,
    #[sqlx(skip)]
    #[serde(flatten)]
    state: State,
}

/// Everything about a bot, for its owner. Never has a secret.
#[derive(sqlx::FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    id: Uuid,
    name: String,
    instructions: String,
    service: Kind,
    home_name: String,
    /// Missing after the encryption key was replaced.
    has_secrets: bool,
    owner_account: Option<String>,
    owner_account_name: String,
    /// Who sent the code, until the owner says whether that was them.
    #[sqlx(skip)]
    claim: Option<Claim>,
    machine_id: Option<Uuid>,
    ai_connection_id: Option<Uuid>,
    model: String,
    commands: Commands,
    allowed_commands: Vec<String>,
    code: Code,
    /// What it may use in a day, all in all. Missing if there is no limit.
    daily_tokens: Option<i64>,
    /// What it used today.
    tokens: i64,
    #[serde(skip)]
    stopped: bool,
    /// Why it may not work, if so.
    #[sqlx(skip)]
    turned_off: Option<&'static str>,
    #[sqlx(skip)]
    service_name: &'static str,
    #[sqlx(skip)]
    secret_fields: &'static [SecretField],
    /// What its service needs to make it.
    #[sqlx(skip)]
    setup: serde_json::Value,
    #[sqlx(skip)]
    guests: Vec<Guest>,
    #[sqlx(skip)]
    repositories: Vec<code::Chosen>,
    #[sqlx(skip)]
    github: Option<super::app::App>,
    #[sqlx(skip)]
    #[serde(flatten)]
    state: State,
    /// Why the chosen machine won't do, if so.
    #[sqlx(skip)]
    machine_problem: Option<&'static str>,
    #[sqlx(skip)]
    machines: Vec<MachineToChoose>,
}

#[derive(Serialize)]
struct MachineToChoose {
    id: Uuid,
    name: String,
    problem: Option<&'static str>,
}

/// What to change. Missing ones stay as they are.
#[derive(Default)]
pub struct Change<'a> {
    pub name: Option<Name>,
    pub instructions: Option<&'a str>,
    pub machine: Option<Uuid>,
    /// One of the bot's own AI connections, and what that calls the model.
    pub model: Option<(Uuid, &'a str)>,
    pub commands: Option<(Commands, &'a [String])>,
    pub code: Option<Code>,
    pub daily_tokens: Option<Option<i64>>,
}

/// Why a bot may not work on a machine. Whoever writes to it may be nobody in the swarm, so they must not get into
/// its network through an agent.
fn why_not_on(machine: &Machine) -> Option<&'static str> {
    if machine.sandboxes.is_direct() {
        Some("Its sandboxes run directly on the host. A bot needs containers or virtual machines.")
    } else if machine.sandboxes.backend.is_none() {
        Some("An administrator has to choose how this machine runs sandboxes first.")
    } else if machine.network.network != Some(NetworkKind::Proxy) {
        Some("Its sandboxes don't use the proxy, so they could reach the network of the swarm.")
    } else if machine.puts_agents_on_host() {
        Some(BOT_NOT_ON_HOST)
    } else {
        None
    }
}

/// Unlike names of people, this has spaces. So it can't be anyone else's.
fn username(name: &str, owner: &str) -> String {
    format!("{name} (bot of {owner})")
}

/// Whoever deletes a bot begins with its row in `users`, and so does everyone who changes more than one thing of it.
pub(super) async fn lock_bot(change: &mut PgConnection, bot: Uuid) -> sqlx::Result<()> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 AND bot FOR NO KEY UPDATE")
        .bind(bot)
        .execute(change)
        .await?;
    Ok(())
}

/// Deletes a bot with everything that it has, such as its sessions, sandboxes and AI keys. Returns what that
/// was, for the audit log.
async fn delete(change: &mut PgConnection, bot: Uuid) -> sqlx::Result<String> {
    // Before its sandboxes and sessions, like everywhere else.
    sqlx::query(
        "SELECT 1 FROM hosts WHERE id IN (
             SELECT host_id FROM agents WHERE owner_id = $1
             UNION SELECT host_id FROM sandboxes s JOIN machines m ON m.id = machine_id
                 WHERE owner_id = $1)
         ORDER BY id FOR SHARE",
    )
    .bind(bot)
    .execute(&mut *change)
    .await?;
    let sandboxes = deleted_sandboxes(change, bot).await?;
    sqlx::query("DELETE FROM users WHERE id = $1 AND bot")
        .bind(bot)
        .execute(change)
        .await?;
    Ok(sandboxes)
}

impl Bots {
    /// The only way to someone's bot. Nothing if it isn't theirs.
    pub async fn mine(&self, by: SignedIn, id: Uuid) -> sqlx::Result<Option<Mine>> {
        let found: Option<(String, String, Kind)> = sqlx::query_as(
            "SELECT username, name, service FROM bots JOIN users USING (id)
             WHERE id = $1 AND owner_id = $2",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.map(|(username, name, kind)| Mine {
            by,
            user: works_as(id, username),
            name,
            kind,
        }))
    }

    /// Whether someone may have bots, going by what administrators chose.
    pub async fn may_have_some(&self, by: &SignedIn) -> sqlx::Result<bool> {
        sqlx::query_scalar("SELECT may_have_bots FROM users WHERE id = $1")
            .bind(by.user_id)
            .fetch_one(&self.pool)
            .await
    }

    /// Whether someone may have bots, or still has one from when they could.
    pub async fn shows_bots_to(&self, by: &SignedIn) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT may_have_bots OR EXISTS (SELECT 1 FROM bots WHERE owner_id = $1)
             FROM users WHERE id = $1",
        )
        .bind(by.user_id)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn list(&self, by: &SignedIn) -> sqlx::Result<Vec<Listed>> {
        let mut all: Vec<Listed> = sqlx::query_as(
            "SELECT b.id, name, service, home_name, stopped, tokens,
                 CASE WHEN secrets IS NULL THEN 'secrets' WHEN owner_account IS NULL THEN 'account'
                     WHEN machine_id IS NULL THEN 'machine'
                     WHEN ai_connection_id IS NULL THEN 'model' END AS missing
             FROM bots b JOIN bot_today t ON t.bot = b.id AND channel = ''
             WHERE owner_id = $1 ORDER BY lower(name), b.id",
        )
        .bind(by.user_id)
        .fetch_all(&self.pool)
        .await?;
        let may = self.may_have_some(by).await?;
        for one in &mut all {
            one.turned_off = why_off(one.stopped, may);
            one.state = self.state_of(one.id);
        }
        Ok(all)
    }

    fn state_of(&self, bot: Uuid) -> State {
        lock(&self.states).get(&bot).cloned().unwrap_or_default()
    }

    pub async fn show(&self, mine: &Mine) -> anyhow::Result<Option<Shown>> {
        let id = mine.bot();
        let shown: Option<Shown> = sqlx::query_as(
            "SELECT b.id, name, instructions, service, home_name, secrets IS NOT NULL AS has_secrets,
                 owner_account, owner_account_name, machine_id, ai_connection_id, model, commands,
                 allowed_commands, code, b.daily_tokens, tokens, stopped
             FROM bots b JOIN bot_today t ON t.bot = b.id AND channel = '' WHERE b.id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(mut shown) = shown else {
            return Ok(None);
        };
        let service = self.service(mine.kind);
        shown.service_name = service.name();
        shown.secret_fields = service.secrets();
        shown.setup = service.setup(&shown.name);
        shown.claim = self.claim(mine).await?;
        shown.guests = self.guests(id).await?;
        shown.repositories = self.chosen(id).await?;
        shown.github = self.show_github(id).await?;
        shown.state = self.state_of(id);
        shown.turned_off = why_off(shown.stopped, self.may_have_some(&mine.by).await?);
        // Hearing something may use another secret.
        if let Some(bot) = self.bot(id).await?
            && let Some(refusal) = service.refusal(&bot.login)
        {
            shown.state.problem = Some(refusal.why);
            shown.state.link = None;
            shown.state.hint = None;
        }
        if let Some(machine) = shown.machine_id {
            shown.machine_problem = self.why_not_at(id, machine).await?;
        }
        let all = self.access.machines(mine.by.user_id).await?;
        let all = all.into_iter().map(|machine| MachineToChoose {
            id: machine.id,
            problem: why_not_on(&machine),
            name: machine.name,
        });
        shown.machines = all.collect();
        Ok(Some(shown))
    }

    /// Why a bot can't work on its machine right now, if so. On one that doesn't fit, it counts as without access,
    /// see the view `runners`.
    pub(super) async fn why_not_at(
        &self,
        bot: Uuid,
        id: Uuid,
    ) -> sqlx::Result<Option<&'static str>> {
        if let Some(machine) = self.access.machine(bot, id).await? {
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
        .bind(bot)
        .fetch_one(&self.pool)
        .await?;
        Ok(Some(if is_on_host {
            BOT_NOT_ON_HOST
        } else {
            NO_ACCESS
        }))
    }

    /// Makes a bot that can't do anything yet. Returns its ID, or why not.
    pub async fn add(
        &self,
        by: &SignedIn,
        name: &Name,
        kind: Kind,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let mut change = self.pool.begin().await?;
        // Also keeps two at once from being more than there may be.
        let may: bool =
            sqlx::query_scalar("SELECT may_have_bots FROM users WHERE id = $1 FOR NO KEY UPDATE")
                .bind(by.user_id)
                .fetch_one(&mut *change)
                .await?;
        if !may {
            return Ok(Denied::unavailable(
                "Ask an administrator whether you may have bots.",
            ));
        }
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bots WHERE owner_id = $1")
            .bind(by.user_id)
            .fetch_one(&mut *change)
            .await?;
        if count >= MOST_BOTS {
            return Ok(Denied::unavailable(&format!(
                "You can have at most {MOST_BOTS} bots. Delete one that you don't use."
            )));
        }
        let added: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO users (username, administrator, bot) VALUES ($1, false, true)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(username(name.as_str(), &by.username))
        .fetch_optional(&mut *change)
        .await?;
        let is_free =
            sqlx::query("SELECT 1 FROM bots WHERE owner_id = $1 AND lower(name) = lower($2)")
                .bind(by.user_id)
                .bind(name.as_str())
                .fetch_optional(&mut *change)
                .await?
                .is_none();
        let Some(id) = added.filter(|_| is_free) else {
            return Ok(Denied::unavailable(&taken(name)));
        };
        sqlx::query("INSERT INTO bots (id, owner_id, name, service) VALUES ($1, $2, $3, $4)")
            .bind(id)
            .bind(by.user_id)
            .bind(name.as_str())
            .bind(kind)
            .execute(&mut *change)
            .await?;
        Entry::new(Action::BotAdded)
            .by(&by.username)
            .about(name.as_str())
            .detail(self.service(kind).name())
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.look_for_any().await?;
        Ok(Ok(id))
    }

    /// Keeps what a bot signs in with, after its service took that. Those that are missing stay.
    pub async fn set_secrets(
        &self,
        mine: &Mine,
        new: Vec<(&'static str, Secret)>,
    ) -> anyhow::Result<Result<Saved, Unfit>> {
        let refused = |reason: String| Ok(Err(reason.into()));
        let service = self.service(mine.kind);
        let mut secrets = Secrets::default();
        if let Some(bot) = self.bot(mine.bot()).await? {
            for field in service.secrets() {
                if let Ok(one) = bot.login.secrets.get(field.name) {
                    secrets.set(field.name, Secret::new(one.reveal()));
                }
            }
        }
        for (name, secret) in new {
            secrets.set(name, secret);
        }
        if let Some(field) = service.secrets().iter().find(|one| !secrets.has(one.name)) {
            return refused(format!("Enter this too: {}", field.label));
        }
        let myself = match service.check(&secrets).await {
            Ok(myself) => myself,
            Err(unfit) => return Ok(Err(unfit)),
        };
        let encrypted = self
            .vault
            .encrypt(&secrets.write()?, &belongs_to(mine.bot()))?;
        let mut change = self.pool.begin().await?;
        let before: Option<Option<String>> = sqlx::query_scalar(
            "SELECT identity FROM bots WHERE id = $1 AND owner_id = $2 FOR UPDATE",
        )
        .bind(mine.bot())
        .bind(mine.by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        let Some(before) = before else {
            return Ok(Ok(Saved::Missing));
        };
        // Its channels, people and threads are of the other one.
        if before.is_some_and(|before| before != myself.identity) {
            let name = service.name();
            return refused(format!(
                "This belongs to another bot in {name}. Make a new bot here for that one."
            ));
        }
        let saved = sqlx::query(
            "UPDATE bots SET secrets = $2, identity = $3, account = $4, home = $5, home_name = $6
             WHERE id = $1 AND NOT EXISTS (
                 SELECT 1 FROM bots WHERE service = $7 AND identity = $3 AND id <> $1)",
        )
        .bind(mine.bot())
        .bind(encrypted)
        .bind(&myself.identity)
        .bind(&myself.account)
        .bind(&myself.home)
        .bind(&myself.home_name)
        .bind(mine.kind)
        .execute(&mut *change)
        .await;
        let is_taken = match saved {
            Ok(saved) => saved.rows_affected() == 0,
            // Someone else was a moment faster.
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => true,
            Err(error) => return Err(error.into()),
        };
        if is_taken {
            return refused("This bot is connected to a swarm bot already.".into());
        }
        self.changed_by(mine, &format!("Connected to {}", service.name()))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.changed.send_replace(());
        Ok(Ok(Saved::Done))
    }

    /// For the audit log, which administrators read. So it never says what the owner wrote, or whom they chose.
    pub(super) fn changed_by<'a>(&self, mine: &'a Mine, detail: &'a str) -> Entry<'a> {
        Entry::new(Action::BotChanged)
            .by(&mine.by.username)
            .about(&mine.name)
            .detail(detail)
    }

    pub async fn change(&self, mine: &Mine, new: Change<'_>) -> anyhow::Result<Saved> {
        let refused = |reason: &str| Ok(Saved::Refused(reason.into()));
        let id = mine.bot();
        let mut details = Vec::new();
        if (new.instructions).is_some_and(|text| text.chars().count() > LONGEST_INSTRUCTIONS) {
            return refused("The instructions are too long. They can have 10,000 characters.");
        }
        let machine = match new.machine {
            None => None,
            Some(machine) => {
                let Some(machine) = self.access.machine(mine.by.user_id, machine).await? else {
                    return Ok(Saved::Missing);
                };
                if let Some(problem) = why_not_on(&machine) {
                    return refused(problem);
                }
                details.push(format!("Machine {}", machine.name));
                Some(machine.id)
            }
        };
        if let Some(why) = new.daily_tokens.and_then(why_not_limit) {
            return Ok(Saved::Refused(why));
        }
        let commands = match new.commands {
            None => None,
            Some((commands, list)) => match checked_commands(list) {
                Ok(list) => {
                    details.push(commands_in_words(commands).into());
                    Some((commands, list))
                }
                Err(why) => return Ok(Saved::Refused(why)),
            },
        };
        let mut change = self.pool.begin().await?;
        lock_bot(&mut change, id).await?;
        if let Some(machine) = machine {
            // Before the bot, in the order of whoever removes it right now.
            let is_there = sqlx::query("SELECT 1 FROM machines WHERE id = $1 FOR KEY SHARE")
                .bind(machine)
                .fetch_optional(&mut *change)
                .await?;
            if is_there.is_none() {
                return Ok(Saved::Missing);
            }
        }
        if let Some((connection, _)) = new.model {
            // In the order of whoever disconnects it right now.
            let is_its = sqlx::query(
                "SELECT 1 FROM ai_connections WHERE id = $1 AND owner_id = $2 FOR KEY SHARE",
            )
            .bind(connection)
            .bind(id)
            .fetch_optional(&mut *change)
            .await?;
            if is_its.is_none() {
                return Ok(Saved::Missing);
            }
        }
        let found = sqlx::query("SELECT 1 FROM bots WHERE id = $1 AND owner_id = $2 FOR UPDATE")
            .bind(id)
            .bind(mine.by.user_id)
            .fetch_optional(&mut *change)
            .await?;
        if found.is_none() {
            return Ok(Saved::Missing);
        }
        if let Some((connection, _)) = new.model
            && has_guests(&mut change, id).await?
            && is_own_plan(&mut change, connection).await?
        {
            return refused(ONLY_FOR_OWNER);
        }
        if let Some(name) = &new.name {
            let is_taken: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM bots
                     WHERE owner_id = $1 AND lower(name) = lower($2) AND id <> $3)
                     OR EXISTS (SELECT 1 FROM users WHERE username = $4 AND id <> $3)",
            )
            .bind(mine.by.user_id)
            .bind(name.as_str())
            .bind(id)
            .bind(username(name.as_str(), &mine.by.username))
            .fetch_one(&mut *change)
            .await?;
            if is_taken {
                return Ok(Saved::NameTaken);
            }
            sqlx::query("UPDATE users SET username = $2 WHERE id = $1")
                .bind(id)
                .bind(username(name.as_str(), &mine.by.username))
                .execute(&mut *change)
                .await?;
            details.push(format!("Now called {}", name.as_str()));
        }
        if new.instructions.is_some() {
            details.push("Other instructions".into());
        }
        if let Some(code) = new.code {
            details.push(code.in_words().into());
        }
        if let Some(limit) = new.daily_tokens {
            details.push(limit_in_words(limit));
            // Another limit has its own warnings, and may already be used up.
            sqlx::query("UPDATE bot_spent SET warned = 0 WHERE bot = $1 AND channel = ''")
                .bind(id)
                .execute(&mut *change)
                .await?;
        }
        let (commands, list) = commands.unzip();
        sqlx::query(
            "UPDATE bots SET name = coalesce($2, name), instructions = coalesce($3, instructions),
                 machine_id = coalesce($4, machine_id),
                 ai_connection_id = coalesce($5, ai_connection_id), model = coalesce($6, model),
                 commands = coalesce($7, commands),
                 allowed_commands = coalesce($8, allowed_commands), code = coalesce($9, code),
                 daily_tokens = CASE WHEN $10 THEN $11 ELSE daily_tokens END
             WHERE id = $1",
        )
        .bind(id)
        .bind(new.name.as_ref().map(Name::as_str))
        .bind(new.instructions)
        .bind(machine)
        .bind(new.model.map(|(connection, _)| connection))
        .bind(new.model.map(|(_, model)| model))
        .bind(commands)
        .bind(list)
        .bind(new.code)
        .bind(new.daily_tokens.is_some())
        .bind(new.daily_tokens.flatten())
        .execute(&mut *change)
        .await?;
        // Nothing is said about its AI connection, as with those of people.
        if !details.is_empty() {
            self.changed_by(mine, &details.join(". "))
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        self.state(id, |state| state.trouble = None);
        if new.commands.is_some() {
            // Someone who wants to be asked can rely on that from now on.
            self.sessions.follow_bots().await?;
        }
        // What waits may not need anyone any more, and what works may have to stop.
        self.say_closed();
        Ok(Saved::Done)
    }

    /// Removes a bot with everything that it has.
    pub async fn remove(&self, mine: &Mine) -> anyhow::Result<Saved> {
        let owner = Some(mine.by.user_id);
        let says = "Stopped, because my owner deleted me.";
        self.remove_of(&mine.by, mine.bot(), owner, says).await
    }

    /// Deletes the bot of this owner, who may be gone. Its threads hear why.
    pub(super) async fn remove_of(
        &self,
        by: &SignedIn,
        id: Uuid,
        owner: Option<Uuid>,
        says: &'static str,
    ) -> anyhow::Result<Saved> {
        // Without its secrets, threads just can't hear of it.
        let bot = self.bot(id).await?;
        let mut change = self.pool.begin().await?;
        if let Some(owner) = owner {
            lock_owner(&mut change, owner).await?;
        }
        let found: Option<(String, String)> = sqlx::query_as(
            "SELECT name, username FROM users u JOIN bots b USING (id)
             WHERE id = $1 AND owner_id IS NOT DISTINCT FROM $2 FOR NO KEY UPDATE OF u",
        )
        .bind(id)
        .bind(owner)
        .fetch_optional(&mut *change)
        .await?;
        let Some((name, username)) = found else {
            return Ok(Saved::Missing);
        };
        let is_own = owner == Some(by.user_id);
        let working: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT channel, thread, status FROM bot_threads WHERE bot = $1 AND status IS NOT NULL
             UNION ALL SELECT channel, thread, message FROM bot_questions
                 WHERE bot = $1 AND message IS NOT NULL
             UNION ALL SELECT channel, thread, message FROM bot_merges
                 WHERE bot = $1 AND message IS NOT NULL",
        )
        .bind(id)
        .fetch_all(&mut *change)
        .await?;
        let sandboxes = delete(&mut change, id).await?;
        Entry::new(Action::BotRemoved)
            .by(&by.username)
            .about(if is_own { &name } else { &username })
            .detail(&sentences([sandboxes]))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.forget(id);
        self.look_for_any().await?;
        self.changed.send_replace(());
        self.hosts().sync_all();
        if let Some(bot) = bot {
            let this = self.clone();
            tokio::spawn(async move {
                let words = Words::from(says);
                let content = super::Content::status(words);
                for (channel, thread, message) in working {
                    let place = super::Place {
                        bot: bot.user.user_id,
                        channel,
                        thread,
                    };
                    _ = this.changes(&bot, &place, &message, &content).await;
                }
            });
        }
        Ok(Saved::Done)
    }

    /// Takes everything out of memory that is about a bot.
    fn forget(&self, bot: Uuid) {
        self.forget_logins(bot);
        lock(&self.states).remove(&bot);
        lock(&self.rooms).remove(&bot);
    }

    /// People, channels or roles of the service, to choose from.
    pub async fn to_choose(
        &self,
        mine: &Mine,
        what: ToChoose<'_>,
    ) -> anyhow::Result<Result<serde_json::Value, String>> {
        let Some(bot) = self.bot(mine.bot()).await? else {
            return Ok(Err(NO_SECRETS.into()));
        };
        let service = self.of(&bot);
        let login = &bot.login;
        let named =
            |all: super::service::Answer<Vec<Choosable>>| all.map(|all| serde_json::json!(all));
        let found = match what {
            ToChoose::People(name) => named(service.find_people(login, name).await),
            ToChoose::Roles => named(service.roles(login).await),
            ToChoose::Channels => {
                let all = service.channels(login).await;
                all.map(|all| serde_json::json!(all))
            }
            ToChoose::Channel(id) => {
                let one = service.channel(login, id).await;
                one.map(|one| serde_json::json!(one))
            }
        };
        Ok(found.map_err(|failure| service.explain(&failure)))
    }
}

pub enum ToChoose<'a> {
    /// Whose name has this in it.
    People(&'a str),
    Roles,
    Channels,
    /// With what to know before it is added.
    Channel(&'a str),
}

fn taken(name: &Name) -> String {
    format!(
        "You already have a bot with the name \"{}\".",
        name.as_str()
    )
}

/// If a bot is gone or belongs to someone else by now.
pub(super) fn gone() -> Saved {
    Saved::Refused(NOT_YOURS.into())
}
