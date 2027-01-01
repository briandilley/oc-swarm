//! People's conversations with agents. The database has a copy of everything in them,
//! so they can be read without the host.

use std::collections::HashSet;

use futures_util::{Stream, stream::unfold};
use serde_json::Value;
use sqlx::{Connection, PgExecutor, PgPool, types::Json};
use swarm_protocol::{ACCOUNTS, capacity::Need};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    access::usable_machine,
    agents::{Agents, Changes, KeyHolder, delete_unneeded},
    background,
    delegations::{self, Counted},
    devices::{self, APPROVE_FOR_SANDBOX},
    direct, folders,
    follower::Follower,
    git,
    history::{Unread, drop_prompts, lock_session},
    hosts::{lock_host_of_machine, place_of_agent},
    identity::SignedIn,
    limits::AgentSize,
    live::Update,
    long_work,
    name::Name,
    next_model::{self, Choice},
    own_usage::{self, SessionUsage},
    people::lock_owner,
    places::{Places, Taken},
    prompt_files::{self, LISTED, Listed},
    redact::Keys,
    repositories::{Clones, DISCONNECTED, Repository, STOPPED},
    sandboxes::{Denied, New, Sandboxes, Work, delete_in},
    session::{NO_CONNECTION, Row, SESSION, Session},
    shared_calls,
    sleep::tell_waking,
    stops::{Again, Because, StoppedBy, note_reason, note_who, only_owner_continues, stop_one},
    team::{self, MOST_UNREAD, Message},
    usage,
    without_asking::{self, By, How, Place, Read, TURNED_OFF, Warning},
};

const MOST_LISTED: i64 = 200;
/// How many sessions of each person can be compared at the same time. The whole answer to each is in
/// memory.
const MOST_COMPARED: usize = 8;
/// What an agent hears that writes to such a session, so that it can tell the person.
const ONLY_OWNER: &str = "This agent was stopped. Only the person you work for can continue it, by \
    writing to it in its session, on the web page or in OpenCode.";
const STOPPED_BEFORE: &str =
    "Not sent, because it was stopped before it arrived. Send it again if you still want that.";
const PLAN_OVER: &str = "The plan of this agent has ended. Only the person you work for can continue \
    it, by writing to it in its session, or by approving a new plan.";
/// The same for an agent of a plan that was approved where its owner hadn't allowed the use of their accounts.
const NOT_WITH_LOGIN: &str = "That agent's sandbox has the GitHub login of the person you work for, and they approved \
    this plan on a device that may not use it. Only they can write there.";
/// The server starts these later, so approving the device wouldn't change anything any more.
const PLAN_WITHOUT_LOGIN: &str = "This sandbox has your GitHub login now, and you approved the plan on a device that you \
    hadn't allowed to use that. End this plan, have your agent propose it again, and approve it on the web page.";
/// Its agents ask nobody before commands, and work for people who may be nobody in the swarm.
pub const BOT_NOT_ON_HOST: &str = "The bot's agent would run directly on this machine's host, because that \
    can't run containers right now. Choose a machine whose host can.";
const UNREAD: &str = "That agent has unread messages already. Write again once it has read them.";

/// How someone stops an agent.
pub struct HowToStop {
    pub who: StoppedBy,
    /// The prompt that their device sent last. If it is still on its way, it starts nothing any more.
    pub last: Option<Uuid>,
    /// If the device tries it once more.
    pub again: Option<Again>,
    /// What the thread of a bot then says, if the agent has something to do.
    pub note: Option<Value>,
}

impl HowToStop {
    pub fn by(who: StoppedBy) -> Self {
        Self {
            who,
            last: None,
            again: None,
            note: None,
        }
    }
}

/// What became of that.
pub enum Stopped {
    Now {
        /// The commands in the background that end with it, in words.
        ends: Option<String>,
    },
    /// The session went on since the device tried it first, so nothing was stopped.
    Late,
}

#[derive(Clone)]
pub struct Sessions {
    pub(crate) pool: PgPool,
    pub(crate) sandboxes: Sandboxes,
    pub(crate) agents: Agents,
    pub(crate) clones: Clones,
    /// For each person.
    comparing: Places<Uuid>,
}

pub struct NewSession {
    pub machine: Uuid,
    /// One of the person's own personal sandboxes there, which the session shares with their
    /// others. Without it, the session gets a new sandbox of its own.
    pub sandbox: Option<Uuid>,
    /// A Git connection that the new sandbox may use.
    pub git_connection: Option<Uuid>,
    /// The account at GitHub that it works with, if its owner chose one.
    pub git_account: Option<Uuid>,
    /// Whether whoever starts it may use those that they connected with a code. Without it, the session never gets one.
    pub may_use_github: bool,
    pub ai_connection: Uuid,
    pub model: String,
    pub prompt: NewPrompt,
    pub repository: Option<Repository>,
    /// The task of a plan for several agents that this is.
    pub task: Option<Uuid>,
    /// Its ID in OpenCode Mobile, if it began on a phone.
    pub app_session: Option<String>,
    pub how: How,
}

pub struct NewPrompt {
    /// What a device calls it, if it said so.
    pub id: Option<Uuid>,
    pub text: String,
    /// Those that arrived before it.
    pub files: Vec<Uuid>,
    pub author: Author,
}

/// Who wrote a prompt.
pub enum Author {
    Owner,
    /// Their local agent, as their device says.
    LocalAgent,
    /// Another agent of the same plan.
    Agent(Sender),
    /// The owner of the bot that the session belongs to.
    OwnerOfBot {
        /// Who they are in the bot's service.
        account: String,
        /// What the bot's thread sees of it.
        shown: String,
    },
}

pub struct Sender {
    pub session: Uuid,
    pub title: String,
}

/// A prompt that hasn't reached the agent yet.
#[derive(serde::Serialize)]
pub struct Waiting {
    id: String,
    text: String,
    /// The same for people, if another agent wrote it.
    message: Option<Message>,
    files: Json<Vec<Listed>>,
}

/// What the person decided about something the agent asked.
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Answer {
    /// Only this time.
    Once,
    /// Also anything similar, until the session ends.
    Session,
    Refuse,
}

/// An answer that hasn't reached the agent yet.
#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Answered {
    id: String,
    answer: Answer,
}

/// Something that an agent waits for its owner to answer.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Asking {
    id: String,
    session_id: Uuid,
    title: String,
    machine_name: String,
}

/// A session as its owner sees it when they open it.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    #[serde(flatten)]
    session: Session,
    used: SessionUsage,
    waiting: Vec<Waiting>,
    answered: Vec<Answered>,
    /// What it means for this one to work without asking, in short.
    without_asking_means: String,
}

impl Shown {
    pub fn machine(&self) -> &str {
        &self.session.machine_name
    }

    pub fn session(&self) -> &Session {
        &self.session
    }
}

/// Something that an agent waits for an answer to, for a bot that answers by itself.
#[derive(sqlx::FromRow)]
pub struct Unanswered {
    pub session: Uuid,
    pub id: String,
    /// Whether it is about more than a command or a folder of the sandbox, such as a tool on
    /// someone's device, or something that this server doesn't know.
    pub is_special: bool,
    /// What it says in the history.
    pub entry: Option<sqlx::types::Json<serde_json::Value>>,
    /// Whether it waits for a day already.
    pub is_old: bool,
    /// Whether its machine lets agents run anything without a person who allowed it.
    pub may_run_alone: bool,
}

impl Sessions {
    pub fn new(pool: PgPool, sandboxes: Sandboxes, agents: Agents, clones: Clones) -> Self {
        Self {
            pool,
            sandboxes,
            agents,
            clones,
            comparing: Places::default(),
        }
    }

    /// The person's own sessions, the latest first.
    pub async fn list(&self, of: &SignedIn) -> sqlx::Result<Vec<Session>> {
        let query = format!("{SESSION} WHERE s.owner_id = $1 ORDER BY active_at DESC LIMIT $2");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(MOST_LISTED)
            .fetch_all(&self.pool)
            .await?;
        let describe = |row: Row| row.describe(&self.sandboxes.hosts, &self.agents);
        Ok(rows.into_iter().map(describe).collect())
    }

    /// Those with these IDs, the latest first, for whoever has looked that the person may see them.
    pub async fn these(&self, ids: &[Uuid]) -> sqlx::Result<Vec<Session>> {
        let query = format!("{SESSION} WHERE s.id = ANY($1) ORDER BY active_at DESC");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(ids)
            .fetch_all(&self.pool)
            .await?;
        let describe = |row: Row| row.describe(&self.sandboxes.hosts, &self.agents);
        Ok(rows.into_iter().map(describe).collect())
    }

    async fn find(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Row>> {
        find_in(&self.pool, of, id).await
    }

    /// Finds one of the person's own sessions that can still go on.
    async fn find_open(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Result<Row, Denied>> {
        find_open_in(&self.pool, of, id).await
    }

    /// Finds one of the person's own sessions, with what still has to reach the agent.
    pub async fn get(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Shown>> {
        // First, so that a prompt which arrives in between isn't missing from both.
        let query = format!(
            "SELECT id, text, sender, {LISTED} FROM session_prompts WHERE session_id =
                 (SELECT id FROM sessions WHERE id = $1 AND owner_id = $2)
             ORDER BY created_at, id"
        );
        let waiting: Vec<Unread> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(of.user_id)
            .fetch_all(&self.pool)
            .await?;
        let waiting = waiting.into_iter().map(|one| {
            let (text, message) = team::from_row(&one.id, one.text, one.sender);
            Waiting {
                id: one.id,
                text,
                message,
                files: one.files,
            }
        });
        let answered = sqlx::query_as(
            "SELECT id, answer FROM session_questions
             WHERE answer IS NOT NULL AND shown AND session_id =
                 (SELECT id FROM sessions WHERE id = $1 AND owner_id = $2)",
        )
        .bind(id)
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await?;
        let Some(row) = self.find(of, id).await? else {
            return Ok(None);
        };
        let place = Place::of(&mut *self.pool.acquire().await?, id).await?;
        Ok(Some(Shown {
            session: row.describe(&self.sandboxes.hosts, &self.agents),
            used: own_usage::of_session(&self.pool, id).await?,
            waiting: waiting.collect(),
            answered,
            without_asking_means: place.in_short(),
        }))
    }

    /// What the person can answer right now, in any of their own sessions.
    pub async fn asking(&self, of: &SignedIn) -> sqlx::Result<Vec<Asking>> {
        let query = format!(
            "{SESSION} WHERE s.owner_id = $1 AND NOT stopping AND EXISTS (SELECT 1
                 FROM session_questions q WHERE q.session_id = s.id AND answer IS NULL)
             ORDER BY active_at, s.id LIMIT $2"
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(MOST_LISTED)
            .fetch_all(&self.pool)
            .await?;
        let mut sessions = rows;
        sessions.retain(|row| row.ended_because().is_none());
        let ids: Vec<Uuid> = sessions.iter().map(|row| row.id).collect();
        let questions: Vec<(String, i32)> = sqlx::query_as(
            "SELECT id, array_position($1, session_id) FROM session_questions
             WHERE session_id = ANY($1) AND answer IS NULL ORDER BY 2, id LIMIT $2",
        )
        .bind(&ids)
        .bind(MOST_LISTED)
        .fetch_all(&self.pool)
        .await?;
        let describe = |(id, position): (String, i32)| {
            // PostgreSQL counts from one.
            let session = &sessions[position as usize - 1];
            Asking {
                id,
                session_id: session.id,
                title: session.title.clone(),
                machine_name: session.machine_name.clone(),
            }
        };
        Ok(questions.into_iter().map(describe).collect())
    }

    /// What the agents of a bot wait for.
    pub async fn unanswered(
        &self,
        of: &SignedIn,
        session: Option<Uuid>,
    ) -> sqlx::Result<Vec<Unanswered>> {
        sqlx::query_as(
            "SELECT q.session_id AS session, q.id, entry,
                 device IS NOT NULL OR entry IS NULL OR entry->>'kind' IS NOT NULL AS is_special,
                 asked_at < now() - interval '1 day' AS is_old,
                 coalesce((SELECT may_work_without_asking FROM machines m
                     WHERE m.id = machine_id), false) AS may_run_alone
             FROM session_questions q JOIN sessions s ON s.id = q.session_id
                 LEFT JOIN LATERAL (SELECT entry FROM session_entries e
                     WHERE e.session_id = q.session_id AND entry->>'type' = 'asks'
                         AND entry->>'id' = q.id LIMIT 1) e ON true
             WHERE owner_id = $1 AND (q.session_id = $2 OR $2 IS NULL)
                 AND answer IS NULL AND NOT stopping ORDER BY asked_at",
        )
        .bind(of.user_id)
        .bind(session)
        .fetch_all(&self.pool)
        .await
    }

    /// Which of the person's own sessions got a prompt with this ID.
    pub async fn with_prompt(
        &self,
        of: &SignedIn,
        prompt: Option<Uuid>,
    ) -> sqlx::Result<Option<Uuid>> {
        let Some(prompt) = prompt else {
            return Ok(None);
        };
        Ok(self.arrived(of, prompt).await?.map(|(session, _)| session))
    }

    /// The session of a prompt that arrived, and its entry there.
    pub async fn arrived(
        &self,
        of: &SignedIn,
        prompt: Uuid,
    ) -> sqlx::Result<Option<(Uuid, Option<String>)>> {
        sqlx::query_as(
            "SELECT session_id, entry_id FROM prompt_ids
             WHERE id = $1 AND owner_id = $2 AND session_id IS NOT NULL",
        )
        .bind(prompt)
        .bind(of.user_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Creates a session. Returns its ID, also if its first prompt arrived before.
    pub async fn create(
        &self,
        by: &SignedIn,
        new: &NewSession,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        if let Some(session) = self.with_prompt(by, new.prompt.id).await? {
            return Ok(Ok(session));
        }
        if let Some(sandbox) = new.sandbox
            && !new.may_use_github
            && !devices::may_work_in(&mut *self.pool.acquire().await?, by, &[sandbox]).await?
        {
            return Ok(Denied::unavailable(match new.task {
                Some(_) => PLAN_WITHOUT_LOGIN,
                None => APPROVE_FOR_SANDBOX,
            }));
        }
        let account = match self.account_for(by, new).await? {
            Ok(account) => account,
            Err(denied) => return Ok(Err(denied)),
        };
        let mut change = self.pool.begin().await?;
        if new.task.is_some() {
            delegations::wait_briefly(&mut change).await?;
        }
        lock_owner(&mut change, by.user_id).await?;
        // Its plan can't end from here on, or it has already.
        if let Some(task) = new.task
            && !delegations::may_start(&mut change, task).await?
        {
            return Ok(Err(Denied::Missing));
        }
        let Some(host) = lock_host_of_machine(&mut change, new.machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let connection =
            sqlx::query("SELECT 1 FROM ai_connections WHERE id = $1 AND owner_id = $2 FOR SHARE")
                .bind(new.ai_connection)
                .bind(by.user_id)
                .fetch_optional(&mut *change)
                .await?;
        if connection.is_none() {
            return Ok(Err(Denied::Missing));
        }
        let chosen = Choice {
            connection: new.ai_connection,
            model: &new.model,
        };
        if let Some(reason) = next_model::why_not(&mut change, chosen, new.machine, host).await? {
            return Ok(Err(Denied::Unavailable(reason)));
        }
        let agent = needs_agent(&mut change, host, by.user_id).await?;
        let ready = match new.sandbox {
            Some(personal) => {
                self.sandboxes
                    .enter_in(&mut change, by, new.machine, personal, agent)
                    .await?
            }
            None => {
                let name = Name::fixed("Session sandbox");
                self.sandboxes
                    .create_in(&mut change, by, new.machine, &name, New::Separate, agent)
                    .await?
            }
        };
        let (sandbox, machine, waits) = match ready {
            Ok(ready) => ready,
            Err(denied) => return Ok(Err(denied)),
        };
        let has = place_of_agent(&mut *change, host, by.user_id).await?;
        let place = match machine.place_for_agent(by, has.as_deref()) {
            Ok(place) => place,
            Err(reason) => return Ok(Err(Denied::Unavailable(reason))),
        };
        if place == ACCOUNTS && is_bot(&mut *change, by.user_id).await? {
            return Ok(Denied::unavailable(BOT_NOT_ON_HOST));
        }
        if let Some(connection) = new.git_connection {
            // A personal one has its own switch.
            let is_new = new.sandbox.is_none();
            if !is_new || !git::allow_in(&mut change, by.user_id, connection, sandbox).await? {
                return Ok(Err(Denied::Missing));
            }
        }
        let id = Uuid::new_v4();
        // Nobody else can choose the name of the folder.
        let folder = new.sandbox.map(|_| id.to_string());
        sqlx::query(
            "WITH agent AS (
                 INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb,
                     wanted_program)
                 SELECT id, $2, $3, agent_cpu_millis, agent_memory_mb,
                     (SELECT program FROM host_targets t WHERE t.id = hosts.id AND ready)
                 FROM hosts WHERE id = $1
                 ON CONFLICT (host_id, owner_id) DO UPDATE SET backend = agents.backend
                 RETURNING id)
             INSERT INTO sessions (id, owner_id, agent_id, machine_id, machine_name, sandbox_id,
                 folder, ai_connection_id, model, repository, branch, clone, waits_for,
                 waits_since, title, app_session, git_connection_id, without_github)
             SELECT $11, $2, id, $4, $5, $6, $12, $7, $8, $9, $10,
                 CASE WHEN $9 IS NOT NULL THEN 'waiting' END, $13,
                 CASE WHEN $13 IS NOT NULL THEN now() END,
                 -- Its owner knows it by that. All others get one from the AI later.
                 coalesce((SELECT title FROM delegation_tasks WHERE id = $14), ''), $15,
                 -- It may have been disconnected just now.
                 (SELECT id FROM git_connections WHERE id = $16 AND owner_id = $2 FOR KEY SHARE), $17
             FROM agent",
        )
        .bind(host)
        .bind(by.user_id)
        .bind(place)
        .bind(machine.id)
        .bind(&machine.name)
        .bind(sandbox)
        .bind(new.ai_connection)
        .bind(&new.model)
        .bind(new.repository.as_ref().map(|one| &one.address))
        .bind(new.repository.as_ref().and_then(|one| one.branch.as_ref()))
        .bind(id)
        .bind(folder)
        .bind(waits)
        .bind(new.task)
        .bind(&new.app_session)
        .bind(account)
        .bind(!new.may_use_github)
        .execute(&mut *change)
        .await?;
        // The change holds its host, so nobody changes the machine meanwhile.
        if let Err(denied) = without_asking::begin(&mut change, by, id, &new.how).await? {
            change.rollback().await?;
            if let (Denied::Unread(_), How::WithoutAsking(read)) = (&denied, &new.how) {
                // They don't have to read these again when they try once more.
                without_asking::remember(&mut *self.pool.acquire().await?, by.user_id, read)
                    .await?;
            }
            return Ok(Err(denied));
        }
        // Nobody has this one open yet, so there is nobody to tell.
        tell_waking(&mut change, id).await?;
        match add_prompt(&mut change, by, id, &new.prompt).await? {
            Added::New => {}
            Added::Before => {
                // It arrived twice at the same time.
                change.rollback().await?;
                let first = self.with_prompt(by, new.prompt.id).await?;
                return Ok(first.ok_or(Denied::Missing));
            }
            Added::Stopped => return Ok(Denied::unavailable(STOPPED_BEFORE)),
            Added::WithoutFiles(denied) => return Ok(Err(denied)),
        }
        if let Some(task) = new.task
            && !delegations::started(&mut change, task, id).await?
        {
            return Ok(Err(Denied::Missing));
        }
        change.commit().await?;
        self.sandboxes.hosts.sync(host);
        Ok(Ok(id))
    }

    /// Which account at GitHub a new session works with. Nothing if it makes no difference.
    async fn account_for(
        &self,
        by: &SignedIn,
        new: &NewSession,
    ) -> sqlx::Result<Result<Option<Uuid>, Denied>> {
        let git = self.clones.git();
        if let Some(chosen) = new.git_account.or(new.git_connection) {
            if !git.has(by, chosen).await? {
                return Ok(Err(Denied::Missing));
            }
            return self.can_work_with(new, chosen).await;
        }
        // Nobody can ask there, and a plan mustn't wait for GitHub while others wait for it. So the best one is taken
        // before the clone.
        if new.app_session.is_some() || new.task.is_some() || !new.may_use_github {
            return Ok(Ok(None));
        }
        let Some(repository) = &new.repository else {
            return Ok(Ok(None));
        };
        let choices = git.choices(by, &repository.address, new.sandbox).await?;
        let Some(choices) = choices else {
            return Ok(Err(Denied::Missing));
        };
        if !choices.is_unclear() {
            return match choices.chosen {
                Some(chosen) => self.can_work_with(new, chosen).await,
                None => Ok(Ok(None)),
            };
        }
        let names: Vec<_> = choices.accounts.iter().map(|one| &*one.account).collect();
        Ok(Err(Denied::Unavailable(format!(
            "Several of your GitHub accounts reach this repository: {}. Choose the one that this session works with.",
            names.join(", ")
        ))))
    }

    /// In a sandbox that sessions share, older workers can't say which of them a program belongs to. It would work with
    /// the usual account.
    async fn can_work_with(
        &self,
        new: &NewSession,
        account: Uuid,
    ) -> sqlx::Result<Result<Option<Uuid>, Denied>> {
        let host: Option<Uuid> = sqlx::query_scalar("SELECT host_id FROM machines WHERE id = $1")
            .bind(new.machine)
            .fetch_optional(&self.pool)
            .await?;
        let too_old = host.is_some_and(|host| self.sandboxes.hosts.is_too_old_for_accounts(host));
        if new.sandbox.is_some() && too_old && !self.clones.git().is_usual(account).await? {
            return Ok(Denied::unavailable(
                "This host needs an update before a session in your own sandbox can work with another GitHub account \
                 than your usual one. Ask an administrator to update it, or start in a new sandbox.",
            ));
        }
        Ok(Ok(Some(account)))
    }

    /// Continues one of the person's own sessions. It starts its sandbox if needed. Does
    /// nothing if a prompt with the same ID arrived before.
    pub async fn prompt(
        &self,
        by: &SignedIn,
        id: Uuid,
        prompt: &NewPrompt,
    ) -> sqlx::Result<Result<(), Denied>> {
        // First, because it may be too late for another one.
        if self.with_prompt(by, prompt.id).await? == Some(id) {
            return Ok(Ok(()));
        }
        self.go_on(by, id, Some(prompt)).await
    }

    /// Tries again to clone the repository of one of the person's own sessions. The
    /// prompts that wait for it still do.
    pub async fn clone_again(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Result<(), Denied>> {
        self.go_on(by, id, None).await
    }

    async fn may_tell(&self, by: &SignedIn, session: Uuid) -> sqlx::Result<bool> {
        devices::may_tell(&mut *self.pool.acquire().await?, by, session).await
    }

    async fn go_on(
        &self,
        by: &SignedIn,
        id: Uuid,
        new: Option<&NewPrompt>,
    ) -> sqlx::Result<Result<(), Denied>> {
        let row = match self.find_open(by, id).await? {
            Ok(row) => row,
            Err(denied) => return Ok(Err(denied)),
        };
        let (Some(machine), Some(sandbox)) = (row.machine_id, row.sandbox_id) else {
            return Ok(Err(Denied::Missing));
        };
        let mut change = self.pool.begin().await?;
        let author = new.map_or(&Author::Owner, |new| &new.author);
        if !matches!(author, Author::Agent(_)) && !devices::may_tell(&mut change, by, id).await? {
            return Ok(Denied::unavailable(APPROVE_FOR_SANDBOX));
        }
        let counted = match author {
            Author::Owner | Author::OwnerOfBot { .. } => Counted::Free,
            Author::LocalAgent => delegations::count_message(&mut change, id).await?,
            Author::Agent(from) => {
                delegations::count_message_from(&mut change, from.session, id).await?
            }
        };
        if matches!(counted, Counted::NotTogether) {
            return Ok(Err(Denied::Missing));
        }
        if matches!(counted, Counted::Over) {
            return Ok(Denied::unavailable(PLAN_OVER));
        }
        if matches!(counted, Counted::TooMany) {
            // It may have arrived twice at the same time, and the other one was the last.
            change.rollback().await?;
            if self.with_prompt(by, new.and_then(|new| new.id)).await? == Some(id) {
                return Ok(Ok(()));
            }
            return Ok(Denied::unavailable(
                "The plan allows no more messages. Only the person you work for can still write here.",
            ));
        }
        // Between agents, it counts where their plan was approved.
        if matches!(author, Author::Agent(_))
            && devices::has_login(&mut *change, by.user_id, &[sandbox]).await?
            && !delegations::may_use_github(&mut change, id).await?
        {
            return Ok(Denied::unavailable(NOT_WITH_LOGIN));
        }
        // First, because nothing else that is wrong matters to an agent then. Again below, once
        // nobody can stop it in between.
        if only_owner_continues(&mut change, id, author).await? {
            return Ok(Denied::unavailable(ONLY_OWNER));
        }
        let Some(host) = lock_host_of_machine(&mut change, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let Some(usable) = usable_machine(&mut *change, by.user_id, machine).await? else {
            return Ok(Denied::unavailable("You can't use this machine any more."));
        };
        let has = place_of_agent(&mut *change, host, by.user_id).await?;
        if has.is_some_and(|has| direct::why_not(&has, usable.host_direct, None).is_some()) {
            return Ok(Denied::unavailable(direct::AGENT_OFF));
        }
        if !self.sandboxes.hosts.is_online(host) {
            return Ok(Denied::unavailable("This machine is offline."));
        }
        let agent = needs_agent(&mut change, host, by.user_id).await?;
        // An agent that is at work, or waits for an answer, takes more prompts.
        let works: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM busy_sessions WHERE id = $1)
                 OR EXISTS (SELECT 1 FROM working_sessions WHERE id = $1)",
        )
        .bind(id)
        .fetch_one(&mut *change)
        .await?;
        let work = if works { Work::Nothing } else { Work::Of(id) };
        let started = self
            .sandboxes
            .set_running_in(&mut change, by, sandbox, true, agent, work)
            .await?;
        let waits = match started {
            Ok(_) => None,
            Err(Denied::Full(full)) => Some(full.waits),
            Err(denied) => {
                change.rollback().await?;
                // Its owner may have just reset the sandbox, which the session can explain.
                let row = self.find_open(by, id).await?;
                return Ok(row.and(Err(denied)));
            }
        };
        // Disconnecting it holds this row too, so nothing starts after that. What was chosen for
        // it is only certain once that is over, so it takes a query of its own.
        lock_session(&mut change, id).await?;
        if only_owner_continues(&mut change, id, author).await? {
            // It may have arrived twice at the same time, and was stopped after the other one.
            change.rollback().await?;
            if self.with_prompt(by, new.and_then(|new| new.id)).await? == Some(id) {
                return Ok(Ok(()));
            }
            return Ok(Denied::unavailable(ONLY_OWNER));
        }
        if matches!(author, Author::Agent(_)) && has_unread(&mut change, id).await? {
            return Ok(Denied::unavailable(UNREAD));
        }
        let connected: Option<(Option<Uuid>, String)> = sqlx::query_as(
            "SELECT coalesce(n.ai_connection_id, s.ai_connection_id), coalesce(n.model, s.model)
             FROM sessions s LEFT JOIN next_models n ON n.session_id = s.id WHERE s.id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *change)
        .await?;
        match connected {
            Some((Some(connection), model)) => {
                let model = &*model;
                let chosen = Choice { connection, model };
                if let Some(reason) =
                    next_model::why_not(&mut change, chosen, machine, host).await?
                {
                    return Ok(Err(Denied::Unavailable(reason)));
                }
            }
            Some((None, _)) => return Ok(Denied::unavailable(NO_CONNECTION)),
            None => return Ok(Err(Denied::Missing)),
        }
        // It keeps its place in the line, if it waited already.
        sqlx::query(
            "UPDATE sessions SET waits_for = $2,
                 waits_since = CASE WHEN $2 IS NOT NULL THEN coalesce(waits_since, now()) END
             WHERE id = $1",
        )
        .bind(id)
        .bind(waits)
        .execute(&mut *change)
        .await?;
        // The agent needs it for a new prompt as well. If its owner agreed to it by now, it can have an account that
        // it couldn't when it started.
        let may_use_github = devices::may_use_github(&mut *change, by).await?;
        let again = sqlx::query(
            "UPDATE sessions SET clone = 'waiting', clone_tries = 0, clone_problem = '',
                 active_at = now(), without_github = without_github AND NOT $2,
                 git_connection_id = CASE WHEN NOT (without_github AND $2) THEN git_connection_id END
             WHERE id = $1 AND clone = 'failed'",
        )
        .bind(id)
        .bind(may_use_github)
        .execute(&mut *change)
        .await?;
        let woke = tell_waking(&mut change, id).await?;
        if let Some(prompt) = new {
            match add_prompt(&mut change, by, id, prompt).await? {
                Added::New => {}
                Added::Before => {
                    // It arrived twice at the same time.
                    change.rollback().await?;
                    let first = self.with_prompt(by, prompt.id).await?;
                    return Ok(first
                        .filter(|one| *one == id)
                        .map(drop)
                        .ok_or(Denied::Missing));
                }
                Added::Stopped => return Ok(Denied::unavailable(STOPPED_BEFORE)),
                Added::WithoutFiles(denied) => return Ok(Err(denied)),
            }
        } else if again.rows_affected() == 0 {
            return Ok(Denied::unavailable("This session isn't waiting for that."));
        }
        change.commit().await?;
        self.agents.live().tell(id, woke);
        self.sandboxes.hosts.sync(host);
        self.clones.look(host).await?;
        self.agents.look(host).await?;
        Ok(Ok(()))
    }

    /// Decides about something that the agent in one of the person's own sessions asked.
    /// Only the first answer counts.
    pub async fn answer(
        &self,
        by: &SignedIn,
        id: Uuid,
        question: &str,
        answer: Answer,
        reason: &str,
    ) -> sqlx::Result<Result<(), Denied>> {
        let row = match self.find_open(by, id).await? {
            Ok(row) => row,
            Err(denied) => return Ok(Err(denied)),
        };
        // Only a plain no is always fine. What comes with it tells the agent what to do.
        let is_no = matches!(answer, Answer::Refuse) && reason.is_empty();
        if !is_no && !self.may_tell(by, id).await? {
            return Ok(Denied::unavailable(APPROVE_FOR_SANDBOX));
        }
        let mut change = self.pool.begin().await?;
        lock_session(&mut change, id).await?;
        if !shared_calls::may_answer(&mut change, by, id, question, answer).await? {
            return Ok(Denied::unavailable(
                "Only the device that shares this tool can allow it, or you on the swarm's web \
                 page.",
            ));
        }
        let answered = sqlx::query(
            "UPDATE session_questions SET answer = $3, reason = $4,
                 on_device = device IS NOT DISTINCT FROM $6
             WHERE session_id = $1 AND id = $2 AND answer IS NULL
                 AND EXISTS (
                     SELECT 1 FROM sessions WHERE id = $1 AND owner_id = $5 AND NOT stopping)",
        )
        .bind(id)
        .bind(question)
        .bind(answer)
        .bind(reason)
        .bind(by.user_id)
        .bind(by.id)
        .execute(&mut *change)
        .await?;
        if answered.rows_affected() == 0 {
            return Ok(Denied::unavailable(
                "This was already answered, or the agent doesn't need an answer any more.",
            ));
        }
        if matches!(answer, Answer::Session) {
            shared_calls::allow_for_session(&mut change, id, question).await?;
        }
        long_work::begin_anew(&mut change, id).await?;
        usage::wait(&mut change, id).await?;
        change.commit().await?;
        self.agents.check_shared_calls(id);
        self.look(&row).await?;
        Ok(Ok(()))
    }

    /// Has the agent of one of the person's own sessions work without asking, or ask first again. Changes
    /// nothing if they still have to read something about that, and returns it. `read` is what they have
    /// read right now.
    pub async fn work_without_asking(
        &self,
        by: &SignedIn,
        id: Uuid,
        on: bool,
        read: &[Read],
    ) -> sqlx::Result<Result<Vec<Warning>, Denied>> {
        let row = match self.find_open(by, id).await? {
            Ok(row) => row,
            Err(denied) => return Ok(Err(denied)),
        };
        if on && !self.may_tell(by, id).await? {
            return Ok(Denied::unavailable(APPROVE_FOR_SANDBOX));
        }
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        without_asking::remember(&mut change, by.user_id, read).await?;
        without_asking::hold_machine(&mut change, row.machine_id).await?;
        // Questions come while this is locked too, so each is either open by now or sees the change.
        if !lock_session(&mut change, id).await? {
            return Ok(Err(Denied::Missing));
        }
        if on {
            let place = Place::of(&mut change, id).await?;
            if !place.allowed {
                return Ok(Denied::unavailable(TURNED_OFF));
            }
            let unread = without_asking::unread(&mut change, by.user_id, place).await?;
            if !unread.is_empty() {
                change.commit().await?;
                return Ok(Ok(unread));
            }
        }
        let added = without_asking::set(&mut change, id, on, By::Owner(by.id)).await?;
        usage::wait(&mut change, id).await?;
        change.commit().await?;
        self.agents.live().tell(id, added);
        self.look(&row).await?;
        Ok(Ok(Vec::new()))
    }

    /// Has sessions of bots work without asking, or ask first, as their owners and administrators want it by now.
    pub async fn follow_bots(&self) -> sqlx::Result<()> {
        let all: Vec<(Uuid, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            "SELECT s.id, s.machine_id, m.host_id FROM bots b JOIN sessions s ON s.owner_id = b.id
                 LEFT JOIN machines m ON m.id = s.machine_id
             WHERE without_asking <> (commands = 'never' AND coalesce(may_work_without_asking, false)
                 -- Where it can't work, its agents ask in any case.
                 AND EXISTS (SELECT 1 FROM runners r WHERE r.machine_id = m.id AND r.user_id = b.id))",
        )
        .fetch_all(&self.pool)
        .await?;
        for (id, machine, host) in all {
            // The others don't wait for this one.
            if let Err(error) = self.follow_bot(id, machine, host).await {
                tracing::warn!(%error, "can't change whether a session of a bot works without asking");
            }
        }
        Ok(())
    }

    async fn follow_bot(
        &self,
        id: Uuid,
        machine: Option<Uuid>,
        host: Option<Uuid>,
    ) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        without_asking::hold_machine(&mut change, machine).await?;
        if !lock_session(&mut change, id).await? {
            return Ok(());
        }
        let added = without_asking::follow_bot(&mut change, id).await?;
        usage::wait(&mut change, id).await?;
        change.commit().await?;
        self.agents.live().tell(id, added);
        if let Some(host) = host {
            self.agents.look(host).await?;
        }
        Ok(())
    }

    /// Ends what the agent does in one of the person's own sessions, and takes back the
    /// prompts it hasn't read. The session can go on with a new one of whoever may continue it.
    pub async fn stop(
        &self,
        by: &SignedIn,
        id: Uuid,
        stop: HowToStop,
    ) -> anyhow::Result<Result<Stopped, Denied>> {
        let row = match self.find_open(by, id).await? {
            Ok(row) => row,
            Err(denied) => return Ok(Err(denied)),
        };
        let keys = self.agents.keys(by.user_id).await?;
        let mut change = self.pool.begin().await?;
        lock_session(&mut change, id).await?;
        if let Some(last) = stop.last {
            refuse_prompt(&mut change, by, last).await?;
        }
        if let Some(again) = &stop.again
            && again.is_late(&mut change, by.user_id, id).await?
        {
            change.commit().await?;
            return Ok(Ok(Stopped::Late));
        }
        if let Some(note) = &stop.note {
            // Otherwise it would be about whatever the agent does next.
            sqlx::query(
                "UPDATE bot_threads SET note = $2 WHERE session_id = $1 AND (status IS NOT NULL
                     OR EXISTS (SELECT 1 FROM busy_sessions b WHERE b.id = session_id))",
            )
            .bind(id)
            .bind(note)
            .execute(&mut *change)
            .await?;
        }
        note_who(&mut change, id, stop.who).await?;
        let ends = background::ends_with(&mut change, id).await?;
        let dropped = stop_in(&mut change, id, STOPPED, &keys).await?;
        change.commit().await?;
        self.clones.stop(id);
        self.agents.check_shared_calls(id);
        self.agents.live().tell(id, dropped);
        self.look(&row).await?;
        Ok(Ok(Stopped::Now { ends }))
    }

    /// Stops what a prompt began that should start a session, also if it only arrives later. A device can't know
    /// whether an earlier try arrived, so this is always as if there had been one.
    pub async fn stop_first(
        &self,
        by: &SignedIn,
        prompt: Uuid,
    ) -> anyhow::Result<Result<Stopped, Denied>> {
        let mut change = self.pool.begin().await?;
        // If the session is just being created, this waits for that.
        refuse_prompt(&mut change, by, prompt).await?;
        change.commit().await?;
        let Some(session) = self.with_prompt(by, Some(prompt)).await? else {
            return Ok(Ok(Stopped::Now { ends: None }));
        };
        let again = Again {
            seen: 0,
            prompts: vec![prompt],
        };
        let stop = HowToStop {
            again: Some(again),
            ..HowToStop::by(StoppedBy::Owner)
        };
        self.stop(by, session, stop).await
    }

    /// Has a session go on with another of the person's own AI connections, or with another
    /// model. The agent keeps its conversation and its sandbox. What it does right now ends as it
    /// began, and the next prompt uses the choice. `seen` is as in [`next_model::choose`].
    pub async fn choose_connection(
        &self,
        by: &SignedIn,
        id: Uuid,
        chosen: Choice<'_>,
        seen: Option<i32>,
    ) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let theirs =
            sqlx::query("SELECT 1 FROM ai_connections WHERE id = $1 AND owner_id = $2 FOR SHARE")
                .bind(chosen.connection)
                .bind(by.user_id)
                .fetch_optional(&mut *change)
                .await?;
        let row = match find_open_in(&mut *change, by, id).await? {
            Ok(row) => row,
            Err(denied) => return Ok(Err(denied)),
        };
        if theirs.is_none() {
            return Ok(Err(Denied::Missing));
        }
        if let Some((machine, host)) = row.machine_id.zip(row.host_id)
            && let Some(reason) = next_model::why_not(&mut change, chosen, machine, host).await?
        {
            return Ok(Err(Denied::Unavailable(reason)));
        }
        let added = match next_model::choose(&mut change, &row, chosen, seen).await? {
            Ok(added) => added,
            Err(denied) => return Ok(Err(denied)),
        };
        change.commit().await?;
        self.agents.live().tell(id, added);
        // Its agent daemon may have to reach another AI service soon.
        if let Some(host) = row.host_id {
            self.sandboxes.hosts.sync(host);
        }
        self.look(&row).await?;
        Ok(Ok(()))
    }

    /// Deletes one of the person's own AI connections, along with its key, and ends the work
    /// that uses it. Returns the machines where an agent may still have the key, or nothing
    /// if there is no such connection.
    pub async fn disconnect(
        &self,
        by: &SignedIn,
        connection: Uuid,
    ) -> anyhow::Result<Option<Vec<String>>> {
        let keys = self.agents.keys(by.user_id).await?;
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        // Removing a host changes its sessions too.
        sqlx::query(
            "SELECT 1 FROM hosts WHERE id IN (SELECT host_id FROM agents WHERE owner_id = $1)
             ORDER BY id FOR SHARE",
        )
        .bind(by.user_id)
        .execute(&mut *change)
        .await?;
        // Before the sessions, so that none starts with it in the meantime.
        let found = sqlx::query(
            "SELECT 1 FROM ai_connections WHERE id = $1 AND owner_id = $2
                 AND provider NOT IN ('claude-plan', 'chatgpt-plan', 'shared') FOR NO KEY UPDATE",
        )
        .bind(connection)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        if found.is_none() {
            return Ok(None);
        }
        let (stopped, dropped) =
            stop_using(&mut change, connection, None, DISCONNECTED, &keys).await?;
        // All of the person's daemons, because a session that used it may be deleted already.
        let holders: Vec<KeyHolder> = sqlx::query_as(
            "SELECT a.id AS agent, host_id AS host, coalesce((
                     SELECT machine_name FROM sessions s WHERE agent_id = a.id
                     ORDER BY ai_connection_id IS NOT DISTINCT FROM $1 DESC, active_at DESC LIMIT 1
                 ), 'a machine') AS machine
             FROM agents a JOIN hosts h ON h.id = host_id
             WHERE owner_id = $2 AND reported = 'running' AND may_work_until > now()",
        )
        .bind(connection)
        .bind(by.user_id)
        .fetch_all(&mut *change)
        .await?;
        sqlx::query(
            "INSERT INTO ended_ai_keys (id, agent_id, owner_id, api_key)
             SELECT DISTINCT c.id, s.agent_id, c.owner_id, api_key
             FROM ai_connections c JOIN sessions s ON s.ai_connection_id = c.id
             WHERE c.id = $1 AND stopping AND s.agent_id IS NOT NULL AND api_key IS NOT NULL",
        )
        .bind(connection)
        .execute(&mut *change)
        .await?;
        sqlx::query("DELETE FROM ai_connections WHERE id = $1")
            .bind(connection)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        for id in stopped {
            self.clones.stop(id);
        }
        for (id, updates) in dropped {
            self.agents.live().tell(id, updates);
        }
        for host in holders.iter().map(|one| one.host).collect::<HashSet<_>>() {
            self.agents.look(host).await?;
        }
        Ok(Some(
            self.agents
                .wait_until_forgotten(connection, holders)
                .await?,
        ))
    }

    /// Deletes one of the person's own sessions, along with its sandbox if it had one of its
    /// own, or its folder. What its host has goes once that is connected. Returns whether it existed.
    pub async fn delete(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<bool> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let host: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM hosts WHERE id = (
                 SELECT host_id FROM agents a JOIN sessions s ON agent_id = a.id
                 WHERE s.id = $1 AND s.owner_id = $2
             ) FOR UPDATE",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        // Before the session, like everywhere else.
        sqlx::query(
            "SELECT 1 FROM sandboxes WHERE id = (
                 SELECT sandbox_id FROM sessions WHERE id = $1 AND owner_id = $2
             ) FOR NO KEY UPDATE",
        )
        .bind(id)
        .bind(by.user_id)
        .execute(&mut *change)
        .await?;
        let own = sqlx::query("SELECT 1 FROM sessions WHERE id = $1 AND owner_id = $2 FOR UPDATE")
            .bind(id)
            .bind(by.user_id)
            .fetch_optional(&mut *change)
            .await?;
        if own.is_none() {
            return Ok(false);
        }
        // Whatever is wrong with the numbers, the session goes.
        let mut keeping = change.begin().await?;
        let uncounted = match usage::keep(&mut keeping, id).await {
            Ok(uncounted) => {
                keeping.commit().await?;
                uncounted
            }
            Err(error) => {
                tracing::warn!(session = %id, %error, "can't keep what a deleted session used");
                keeping.rollback().await?;
                false
            }
        };
        type Deleted = (Option<Uuid>, Option<Uuid>, Option<String>, OffsetDateTime);
        let deleted: Option<Deleted> = sqlx::query_as(
            "DELETE FROM sessions WHERE id = $1 AND owner_id = $2
             RETURNING agent_id, sandbox_id, folder, created_at",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        let Some((agent, sandbox, folder, began)) = deleted else {
            return Ok(false);
        };
        if let Some(agent) = agent {
            sqlx::query(
                "INSERT INTO deleted_sessions (id, agent_id, sandbox_id, folder, began_at, uncounted)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(id)
            .bind(agent)
            .bind(sandbox)
            .bind(&folder)
            .bind(began)
            .bind(uncounted)
            .execute(&mut *change)
            .await?;
            // Then its host deletes what it has of all of them.
            delete_unneeded(&mut change, agent).await?;
        }
        if let Some(sandbox) = sandbox {
            if folder.is_some() {
                folders::leave(&mut change, sandbox, id).await?;
            } else {
                delete_in(&mut change, by, sandbox).await?;
            }
        }
        change.commit().await?;
        self.clones.stop(id);
        self.agents.check_shared_calls(id);
        self.agents.live().forget(id);
        if let Some(host) = host {
            self.sandboxes.hosts.sync(host);
            self.agents.look(host).await?;
        }
        Ok(true)
    }

    /// Lets the agent daemon of a session know at once that something waits for it.
    async fn look(&self, row: &Row) -> sqlx::Result<()> {
        match row.host_id {
            Some(host) => self.agents.look(host).await,
            None => Ok(()),
        }
    }

    /// What changed in the sandbox of one of the person's own sessions since it started.
    /// Starts the agent daemon if it stopped, because only that knows. The answer can be large, so it
    /// has to keep the places until it was sent.
    pub async fn changes(
        &self,
        by: &SignedIn,
        id: Uuid,
    ) -> anyhow::Result<Result<(Changes, Taken), Denied>> {
        let row = match self.find_open(by, id).await? {
            Ok(row) => row,
            Err(denied) => return Ok(Err(denied)),
        };
        let (Some(machine), Some(sandbox)) = (row.machine_id, row.sandbox_id) else {
            return Ok(Err(Denied::Missing));
        };
        let row = if row.asleep {
            if let Err(denied) = self.sandboxes.wake(by, sandbox).await? {
                return Ok(Err(denied));
            }
            match self.find_open(by, id).await? {
                Ok(row) => row,
                Err(denied) => return Ok(Err(denied)),
            }
        } else {
            row
        };
        let mut change = self.pool.begin().await?;
        let Some(host) = lock_host_of_machine(&mut change, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let usable = usable_machine(&mut *change, by.user_id, machine).await?;
        if usable.is_none() {
            return Ok(Denied::unavailable("You can't use this machine any more."));
        }
        if !self.sandboxes.hosts.is_online(host) {
            return Ok(Denied::unavailable("This machine is offline."));
        }
        if row.sandbox_wanted.as_deref() != Some("running")
            || row.sandbox_reported.as_deref() != Some("running")
        {
            return Ok(Denied::unavailable(
                "The sandbox of this session isn't running. Start it to see its changes.",
            ));
        }
        let started: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM session_entries WHERE session_id = $1 AND source IS NOT NULL
             )",
        )
        .bind(id)
        .fetch_one(&mut *change)
        .await?;
        if !started {
            return Ok(Denied::unavailable("The agent hasn't started yet."));
        }
        let agent = needs_agent(&mut change, host, by.user_id).await?;
        let asleep = agent.is_some();
        // The sandbox runs already, but there has to be room for the agent daemon.
        let room = self
            .sandboxes
            .set_running_in(&mut change, by, sandbox, true, agent, Work::Nothing)
            .await?;
        if let Err(denied) = room {
            return Ok(Err(denied));
        }
        sqlx::query("UPDATE sessions SET active_at = now() WHERE id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        if asleep {
            self.sandboxes.hosts.sync(host);
        }
        // Only once the sandbox is awake, because that can take longer than anyone waits here.
        let full = format!(
            "The changes of {MOST_COMPARED} of your sessions are being compared already. Try again \
             shortly."
        );
        let places = self.comparing.take([(by.user_id, MOST_COMPARED, full)]);
        let places = match places.await {
            Ok(places) => places,
            Err(full) => return Ok(Err(Denied::Unavailable(full))),
        };
        let folder = row.folder.as_deref();
        Ok(match self.agents.changes(id, sandbox, folder).await {
            Ok(changes) => changes
                .map(|changes| (changes, places))
                .map_err(Denied::Unavailable),
            Err(error) => {
                tracing::warn!(session = %id, error = format!("{error:#}"), "can't compare");
                Denied::unavailable("The changes couldn't be compared. Try again.")
            }
        })
    }

    /// Everything after an entry, and then whatever happens, as lines of JSON.
    pub async fn follow(
        &self,
        of: &SignedIn,
        id: Uuid,
        after: i64,
    ) -> sqlx::Result<Option<impl Stream<Item = String> + Send + use<>>> {
        if self.find(of, id).await?.is_none() {
            return Ok(None);
        }
        let follower = Follower::new(self.pool.clone(), self.agents.clone(), id, after);
        Ok(Some(unfold(follower, Follower::next)))
    }
}

/// Whether this is someone's bot.
async fn is_bot(from: impl PgExecutor<'_>, user: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE id = $1 AND bot)")
        .bind(user)
        .fetch_one(from)
        .await
}

/// What the person's agent daemon takes on this host, unless it runs already. One that starts
/// again gets the size that its host has by now.
pub async fn needs_agent(
    change: &mut sqlx::PgConnection,
    host: Uuid,
    owner: Uuid,
) -> sqlx::Result<Option<Need>> {
    let runs = sqlx::query(
        "SELECT 1 FROM agents WHERE host_id = $1 AND owner_id = $2
             AND id IN (SELECT id FROM active_agents)",
    )
    .bind(host)
    .bind(owner)
    .fetch_optional(&mut *change)
    .await?;
    if runs.is_some() {
        return Ok(None);
    }
    let size = AgentSize::on(&mut *change, host).await?;
    sqlx::query(
        "UPDATE agents SET cpu_millis = $3, memory_mb = $4
         WHERE host_id = $1 AND owner_id = $2 AND (cpu_millis, memory_mb) <> ($3, $4)",
    )
    .bind(host)
    .bind(owner)
    .bind(size.agent_cpu_millis)
    .bind(size.agent_memory_mb)
    .execute(change)
    .await?;
    Ok(Some(size.need()))
}

async fn find_in(from: impl PgExecutor<'_>, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Row>> {
    let query = format!("{SESSION} WHERE s.id = $1 AND s.owner_id = $2");
    sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(id)
        .bind(of.user_id)
        .fetch_optional(from)
        .await
}

async fn find_open_in(
    from: impl PgExecutor<'_>,
    of: &SignedIn,
    id: Uuid,
) -> sqlx::Result<Result<Row, Denied>> {
    let Some(row) = find_in(from, of, id).await? else {
        return Ok(Err(Denied::Missing));
    };
    Ok(match row.ended_because() {
        Some(reason) => Denied::unavailable(reason),
        None => Ok(row),
    })
}

/// The sessions whose work ended, and what to show on open pages of each that changed.
type Ended = (Vec<Uuid>, Vec<(Uuid, Vec<Update>)>);

/// Ends all work that uses an AI connection, which has to be locked, and forgets where it was
/// chosen for later. A plan can lose its login in only one agent daemon, and then its work in the
/// others goes on. `not_cloned` is as in [`stop_in`].
pub async fn stop_using(
    change: &mut sqlx::PgConnection,
    connection: Uuid,
    only_in: Option<Uuid>,
    not_cloned: &str,
    keys: &Keys,
) -> sqlx::Result<Ended> {
    // All of them, because deleting it changes all. Only then look at their prompts, or one
    // that arrives right now would be missed.
    sqlx::query(
        "SELECT 1 FROM sessions WHERE ($2::uuid IS NULL OR agent_id = $2) AND (ai_connection_id = $1
             OR id IN (SELECT session_id FROM next_models WHERE ai_connection_id = $1))
         ORDER BY id FOR UPDATE",
    )
    .bind(connection)
    .bind(only_in)
    .execute(&mut *change)
    .await?;
    let using: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sessions s WHERE ai_connection_id = $1
             AND ($2::uuid IS NULL OR agent_id = $2)
             AND (id IN (SELECT id FROM active_sessions UNION SELECT id FROM open_sessions)
                 OR clone = 'waiting'
                 OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id))",
    )
    .bind(connection)
    .bind(only_in)
    .fetch_all(&mut *change)
    .await?;
    delegations::fail_using(change, connection, only_in).await?;
    let mut dropped = next_model::forget(change, connection, only_in, keys).await?;
    for id in &using {
        note_reason(change, *id, Because::Connection).await?;
        dropped.push((*id, stop_in(change, *id, not_cloned, keys).await?));
    }
    Ok((using, dropped))
}

/// Takes back what no agent has read yet, with its files. `problem` says why, if its owner
/// didn't do that.
pub async fn drop_unsent(
    change: &mut sqlx::PgConnection,
    session: Uuid,
    keys: &Keys,
    problem: &str,
) -> sqlx::Result<Vec<Update>> {
    let unsent: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM session_prompts WHERE session_id = $1 AND NOT sent FOR UPDATE",
    )
    .bind(session)
    .fetch_all(&mut *change)
    .await?;
    drop_prompts(change, session, &unsent, keys, problem).await
}

/// Ends the work in a session that is locked. `not_cloned` tells its owner why there is no
/// repository, if it still waits for that. Returns what to show on open pages.
pub async fn stop_in(
    change: &mut sqlx::PgConnection,
    id: Uuid,
    not_cloned: &str,
    keys: &Keys,
) -> sqlx::Result<Vec<Update>> {
    let dropped = take_back(change, id, not_cloned, "", keys).await?;
    stop_one(change, id).await?;
    Ok(dropped)
}

/// Takes back what the agent hasn't read, and what waits for a place. The rest is as in
/// [`stop_in`] and [`drop_unsent`].
pub async fn take_back(
    change: &mut sqlx::PgConnection,
    id: Uuid,
    not_cloned: &str,
    problem: &str,
    keys: &Keys,
) -> sqlx::Result<Vec<Update>> {
    let dropped = drop_unsent(change, id, keys, problem).await?;
    sqlx::query(
        "UPDATE sessions SET waits_since = NULL, waits_for = NULL,
             clone_problem = CASE WHEN clone = 'waiting' THEN $2 ELSE clone_problem END,
             clone = CASE WHEN clone = 'waiting' THEN 'failed' ELSE clone END
         WHERE id = $1",
    )
    .bind(id)
    .bind(not_cloned)
    .execute(&mut *change)
    .await?;
    Ok(dropped)
}

/// Whether as many messages of other agents wait in a session, which is locked, as it can have.
async fn has_unread(change: &mut sqlx::PgConnection, session: Uuid) -> sqlx::Result<bool> {
    // An agent at work has got them, but only reads them at its next step.
    let unread: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM session_prompts WHERE session_id = $1 AND sender IS NOT NULL)
             + (SELECT count(*) FROM session_entries
                WHERE session_id = $1 AND entry->>'type' = 'prompt' AND entry ? 'message'
                    AND number > coalesce((SELECT number FROM session_entries
                        WHERE session_id = $1
                            AND entry->>'type' IN ('started', 'tool', 'text', 'thinking')
                        ORDER BY number DESC LIMIT 1), 0))",
    )
    .bind(session)
    .fetch_one(change)
    .await?;
    Ok(unread >= MOST_UNREAD)
}

/// What became of a prompt. Roll back unless it is new.
enum Added {
    New,
    /// One with this ID arrived before.
    Before,
    /// It was stopped before it arrived.
    Stopped,
    WithoutFiles(Denied),
}

/// Has a prompt start nothing if it arrives later. Changes nothing if it did already.
async fn refuse_prompt(
    change: &mut sqlx::PgConnection,
    by: &SignedIn,
    prompt: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO prompt_ids (id, owner_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(prompt)
        .bind(by.user_id)
        .execute(change)
        .await?;
    Ok(())
}

async fn add_prompt(
    change: &mut sqlx::PgConnection,
    by: &SignedIn,
    session: Uuid,
    new: &NewPrompt,
) -> sqlx::Result<Added> {
    let message = message_id(OffsetDateTime::now_utc(), Uuid::new_v4());
    if let Some(id) = new.id {
        let added = sqlx::query(
            "INSERT INTO prompt_ids (id, owner_id, session_id, entry_id) VALUES ($1, $2, $3, $4)
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(session)
        .bind(&message)
        .execute(&mut *change)
        .await?;
        if added.rows_affected() == 0 {
            // It is gone if its session was deleted just now.
            let is_stopped: Option<bool> = sqlx::query_scalar(
                "SELECT session_id IS NULL FROM prompt_ids WHERE id = $1 AND owner_id = $2",
            )
            .bind(id)
            .bind(by.user_id)
            .fetch_optional(&mut *change)
            .await?;
            return Ok(if is_stopped == Some(true) {
                Added::Stopped
            } else {
                Added::Before
            });
        }
    }
    sqlx::query(
        "UPDATE sessions SET active_at = now(), stopped_because = NULL, stopped_by = NULL,
             ended_commands = NULL, ended_by = NULL
         WHERE id = $1",
    )
    .bind(session)
    .execute(&mut *change)
    .await?;
    match new.author {
        Author::Owner | Author::OwnerOfBot { .. } => {
            long_work::begin_anew(change, session).await?;
        }
        // They may not know yet how long it has worked.
        Author::LocalAgent | Author::Agent(_) => {}
    }
    let sender = match &new.author {
        Author::Agent(from) => Some(&from.title),
        Author::Owner | Author::LocalAgent | Author::OwnerOfBot { .. } => None,
    };
    sqlx::query(
        "INSERT INTO session_prompts (id, session_id, text, sender) VALUES ($1, $2, $3, $4)",
    )
    .bind(&message)
    .bind(session)
    .bind(&new.text)
    .bind(sender)
    .execute(&mut *change)
    .await?;
    if let (Author::OwnerOfBot { account, shown }, Some(id)) = (&new.author, new.id) {
        // As if they had written in the thread. This decides whether the work may go on, also after whoever asked
        // for it before may not have it any more.
        sqlx::query(
            "UPDATE bot_threads SET let_in_by = 'owner', let_in_id = $2, asked_by = $2
             WHERE session_id = $1",
        )
        .bind(session)
        .bind(account)
        .execute(&mut *change)
        .await?;
        sqlx::query("INSERT INTO bot_written (session_id, prompt_id, text) VALUES ($1, $2, $3)")
            .bind(session)
            .bind(id)
            .bind(shown)
            .execute(&mut *change)
            .await?;
    }
    let claimed = prompt_files::claim(change, by.user_id, &message, &new.files).await?;
    Ok(match claimed {
        Ok(()) => Added::New,
        Err(denied) => Added::WithoutFiles(denied),
    })
}

/// In OpenCode's form, which sorts by time. Choosing it here lets us send a prompt
/// twice without the agent seeing it twice.
fn message_id(now: OffsetDateTime, random: Uuid) -> String {
    let millis = now.unix_timestamp_nanos() / 1_000_000;
    let time = (millis as u64 * 0x1000) & 0xffff_ffff_ffff;
    let random = &random.simple().to_string()[..14];
    format!("msg_{time:012x}{random}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_ids_sort_among_those_of_opencode() {
        // One that OpenCode made at this time.
        let now = OffsetDateTime::from_unix_timestamp_nanos(1_798_351_832_439 * 1_000_000).unwrap();
        let id = message_id(now, Uuid::nil());
        assert_eq!(id.len(), "msg_2b61f40a70017QPFYVw1TC10x4".len());
        assert!(id.starts_with("msg_2b61f4"), "{id}");
    }
}
