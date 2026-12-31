//! People's own plans of AI services. A plan is what they see and name, and an AI connection like
//! any other. It has a login on each host where they signed in, which only their agent daemon there
//! has. This knows whether it is there, but never sees it. What is different for each service is in
//! a module of its own, such as [`crate::claude`].
//!
//! Both have an ID. Whatever goes to a daemon has the login's, and whatever people see has the
//! plan's. A session uses the login on its own host, and never another one. See ADR 0075.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, types::Json};
use swarm_protocol::ACCOUNTS;
use time::{OffsetDateTime, macros::format_description};
use uuid::Uuid;

use crate::{
    access::usable_machine,
    agents::Agents,
    claude,
    hosts::{Hosts, lock_host, lock_host_of_machine, place_of_agent},
    identity::SignedIn,
    limits::Capacity,
    live::Update,
    name::{Name, name_taken},
    next_model,
    people::lock_owner,
    providers::Model,
    redact::Keys,
    repositories::{Clones, SIGNED_OUT as SIGNED_OUT_FIRST},
    sandboxes::{Denied, GIVEN_BACK},
    sessions::{needs_agent, stop_using},
    usage,
};

/// How long the agent daemon runs for someone who signs in.
pub const SIGN_IN_MINUTES: i32 = 15;
const LEAVING: &str = "You are being signed out of it on this computer. Try again shortly.";
const SEVERAL: &str = "You are signed in to this on several computers. Choose one of them on the \
    swarm's web page.";
const ONLY_HERE: &str = "This is the only computer where you have it, so it is a plan of its own \
    already. You can rename it.";
const SAME_COMPUTER: &str = "You are signed in to both on the same computer, so they can't be one \
    plan. Sign out of one of them there first.";
const MOST_MODELS: usize = 100;
/// How many unknown logins of one agent daemon end at the same time.
const MOST_LOGINS: usize = 100;
const LONGEST_TEXT: usize = 200;
pub const LONGEST_PROBLEM: usize = 1000;

/// What each is in the database.
pub const CLAUDE: &str = "claude-plan";
pub const CHATGPT: &str = "chatgpt-plan";

/// Whether an AI connection is a plan, which nobody pays for by use.
pub fn is_plan(provider: &str) -> bool {
    [CLAUDE, CHATGPT].contains(&provider)
}

/// What an agent daemon has for a plan.
#[derive(Clone, PartialEq, sqlx::FromRow)]
pub struct Login {
    #[sqlx(rename = "login_id")]
    pub id: Uuid,
    provider: String,
    /// Always, except for the Claude login from before people could have several. That one has no
    /// ID there.
    pub own_folder: bool,
}

impl Login {
    pub fn is_claude(&self) -> bool {
        self.provider == CLAUDE
    }

    /// Where the daemon takes requests about it.
    pub fn path(&self) -> String {
        let id = self.id;
        match (self.is_claude(), self.own_folder) {
            (true, false) => "plan".into(),
            (true, true) => format!("claude/{id}"),
            (false, _) => format!("chatgpt/{id}"),
        }
    }
}

#[derive(Clone)]
pub struct Plans {
    pub pool: PgPool,
    pub hosts: Hosts,
    pub agents: Agents,
    clones: Clones,
}

/// Whether a session can use a login right now.
#[derive(Clone, Default, sqlx::FromRow)]
pub struct Usable {
    pub signed_in: bool,
    pub signing_out: bool,
    pub limited_until: Option<OffsetDateTime>,
    /// The same without a time, because OpenAI doesn't say.
    pub limited: bool,
    /// What the agent daemon says, which doesn't know the name of an account.
    pub plan_problem: String,
    /// Both are missing if this is no plan.
    provider: Option<String>,
    plan_name: Option<String>,
}

impl Usable {
    /// Why it can't be used right now, and what to do.
    pub fn problem(&self) -> Option<String> {
        self.refusal().or_else(|| self.reported())
    }

    /// The same, but only if that doesn't pass by itself. Prompts can wait for anything else,
    /// and even have to, because that starts the agent daemon, which then looks again.
    pub fn refusal(&self) -> Option<String> {
        if self.signed_in && !self.signing_out {
            return None;
        }
        let reported = self.reported().filter(|_| !self.signing_out);
        Some(reported.unwrap_or_else(|| match self.chatgpt() {
            Some(account) => format!(
                "You aren't signed in to your {account} on this machine. Sign in there again, \
                 then send your prompt again."
            ),
            None => format!(
                    "You aren't signed in to {} on this machine. Sign in there again, or choose \
                     another AI connection to continue.",
                    self.claude().map_or("Claude".into(), |plan| format!("your {plan}"))
                ),
        }))
    }

    /// Why its next answer would fail. It still can be asked.
    pub fn limit(&self) -> Option<String> {
        if let Some(account) = self.chatgpt() {
            // OpenAI forbids to get around its limits with other accounts, so this never
            // mentions any. See ADR 0033.
            return self.limited.then(|| {
                format!(
                    "Your {account} has reached a limit of its plan. OpenAI doesn't say until \
                     when. You can look at https://chatgpt.com/settings/usage. Send your prompt \
                     again later."
                )
            });
        }
        let until = self.limited_until?;
        let format = format_description!("[year]-[month]-[day] [hour]:[minute] UTC");
        let until = until.format(format).ok()?;
        // Another Claude plan is never the way around a limit. See ADR 0049.
        Some(format!(
            "Your {} has reached its limit until {until}. Send a prompt then, or choose an API \
             key or a ChatGPT plan to continue sooner.",
            self.claude().unwrap_or("Claude plan".into())
        ))
    }

    /// Why it can't be used on other hosts than its own.
    fn elsewhere(&self) -> String {
        match self.chatgpt() {
            Some(account) => format!(
                "You are signed in to your {account} on another computer. Choose a machine \
                 there, or sign in to it on this machine too."
            ),
            None => match self.claude() {
                Some(plan) => format!(
                    "You are signed in to your {plan} on another machine. Choose one there, or \
                     another AI connection."
                ),
                None => "Your Claude login is on another machine. Choose one where you are signed \
                         in to Claude, or another AI connection."
                    .into(),
            },
        }
    }

    fn reported(&self) -> Option<String> {
        let problem = &self.plan_problem;
        if problem.is_empty() {
            return None;
        }
        Some(match self.chatgpt().or_else(|| self.claude()) {
            Some(plan) => format!("{plan}: {problem}"),
            None => problem.clone(),
        })
    }

    /// Which ChatGPT account this is, because people can have several.
    fn chatgpt(&self) -> Option<String> {
        let name = self.plan_name.as_deref().unwrap_or_default();
        let is_chatgpt = self.provider.as_deref() == Some(CHATGPT);
        is_chatgpt.then(|| format!("ChatGPT account \"{name}\""))
    }

    /// The same for a Claude plan, unless it has the name that it gets by itself.
    fn claude(&self) -> Option<String> {
        let name = self.plan_name.as_deref().unwrap_or(claude::NAME);
        (name != claude::NAME).then(|| format!("Claude plan \"{name}\""))
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct PlanMachine {
    pub id: Uuid,
    pub name: String,
}

/// What people see of one login of a plan.
pub trait OnComputer {
    /// The ID of its plan, which others can share.
    fn plan(&self) -> Uuid;
    fn name(&self) -> &str;
    /// Whether sessions can start with it.
    fn is_usable(&self) -> bool;
    /// Whether signing in is all that it lacks.
    fn needs_sign_in(&self) -> bool;
    /// The person's machines on its host.
    fn machines(&self) -> &[PlanMachine];
    fn add_machines(&mut self, more: &[PlanMachine]);
}

/// One entry for each plan, with all machines where it can be used. For pages and devices from
/// before a plan could have several logins, which would take a second one for another plan.
pub fn one_each<T: OnComputer>(logins: Vec<T>) -> Vec<T> {
    let mut all: Vec<T> = Vec::new();
    for login in logins {
        match all.iter_mut().find(|one| one.plan() == login.plan()) {
            None => all.push(login),
            Some(_) if !login.is_usable() => {}
            Some(one) if one.is_usable() => one.add_machines(login.machines()),
            Some(one) => *one = login,
        }
    }
    all
}

impl Plans {
    pub fn new(pool: PgPool, hosts: Hosts, agents: Agents, clones: Clones) -> Self {
        Self {
            pool,
            hosts,
            agents,
            clones,
        }
    }

    /// What one of the person's own plans offers, or nothing if this isn't one.
    pub async fn models(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Vec<Model>>> {
        let models: Option<Json<Vec<Model>>> = sqlx::query_scalar(
            "SELECT models FROM plan_logins l JOIN ai_connections c ON c.id = plan_id
             WHERE c.id = $1 AND owner_id = $2
             -- It is the same plan everywhere, and those that work know it best. One that was just
             -- signed in may not have asked yet.
             ORDER BY models = '[]', signed_in AND NOT signing_out DESC, l.id LIMIT 1",
        )
        .bind(id)
        .bind(of.user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(models.map(|Json(models)| models))
    }

    /// Which login someone means who names one of their own plans, and maybe one of their machines
    /// on its host. Without that, there has to be only one.
    pub async fn login_of(
        &self,
        by: &SignedIn,
        provider: &str,
        plan: Uuid,
        machine: Option<Uuid>,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let found: Vec<Uuid> = sqlx::query_scalar(
            "SELECT login_id FROM usable_plans p
             WHERE plan_id = $1 AND owner_id = $2 AND provider = $3
                 AND ($4::uuid IS NULL OR EXISTS (
                     SELECT 1 FROM machines m JOIN runners r ON r.machine_id = m.id
                     WHERE m.id = $4 AND m.host_id = p.host_id AND r.user_id = p.owner_id))
             LIMIT 2",
        )
        .bind(plan)
        .bind(by.user_id)
        .bind(provider)
        .bind(machine)
        .fetch_all(&self.pool)
        .await?;
        Ok(match found[..] {
            [] => Err(Denied::Missing),
            [login] => Ok(login),
            _ => Denied::unavailable(SEVERAL),
        })
    }

    /// Makes a plan of its own out of one of the person's logins, if that turns out to be another
    /// account. What uses it on its host goes on with it, and what they used there counts for the
    /// new one. The agent daemon knows only the login, so it notices nothing. Returns the ID of the
    /// new plan, or nothing if they already use the name.
    pub async fn make_own(
        &self,
        by: &SignedIn,
        provider: &str,
        login: Uuid,
        name: &Name,
    ) -> sqlx::Result<Result<Option<Uuid>, Denied>> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let found: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT agent_id, plan_id FROM plan_logins l
                 JOIN ai_connections c ON c.id = plan_id JOIN agents a ON a.id = agent_id
                 JOIN hosts h ON h.id = host_id
             WHERE l.id = $1 AND c.owner_id = $2 AND provider = $3 FOR SHARE OF h",
        )
        .bind(login)
        .bind(by.user_id)
        .bind(provider)
        .fetch_optional(&mut *change)
        .await?;
        let Some((agent, old)) = found else {
            return Ok(Err(Denied::Missing));
        };
        // Nothing starts with it in the meantime, and no login of it goes.
        if !lock_own(&mut change, by, provider, old).await? {
            return Ok(Err(Denied::Missing));
        }
        let others: Option<bool> = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM plan_logins WHERE plan_id = $1 AND id <> $2)
             FROM plan_logins WHERE id = $2 AND plan_id = $1 AND NOT signing_out",
        )
        .bind(old)
        .bind(login)
        .fetch_optional(&mut *change)
        .await?;
        match others {
            None => return Ok(Denied::unavailable(LEAVING)),
            Some(false) => return Ok(Denied::unavailable(ONLY_HERE)),
            Some(true) => {}
        }
        let new = Uuid::new_v4();
        let added = sqlx::query(
            "INSERT INTO ai_connections (id, owner_id, name, provider) VALUES ($1, $2, $3, $4)",
        )
        .bind(new)
        .bind(by.user_id)
        .bind(name.as_str())
        .bind(provider)
        .execute(&mut *change)
        .await;
        if name_taken(added)? {
            return Ok(Ok(None));
        }
        move_logins(&mut change, old, new, Some(agent)).await?;
        change.commit().await?;
        Ok(Ok(Some(new)))
    }

    /// Puts two of the person's own plans together because both are for the same account, which
    /// nobody could know when they signed in. The one goes `into` the other, whose name stays, with
    /// everything that uses it. The agent daemons know only the logins, so they notice nothing.
    pub async fn put_together(
        &self,
        by: &SignedIn,
        provider: &str,
        one: Uuid,
        into: Uuid,
    ) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool.begin().await?;
        if let Err(denied) = lock_both(&mut change, by, provider, one, into).await? {
            return Ok(Err(denied));
        }
        // This can take a while, and nothing should wait for it.
        change.rollback().await?;
        if provider == CHATGPT
            && let Err(denied) = self.compare_chatgpt(by, one, into).await?
        {
            return Ok(Err(denied));
        }
        let mut change = self.pool.begin().await?;
        // Also waits for usage of theirs that is just being saved, so that none counts for the plan
        // that goes. See `usage::add`.
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        if let Err(denied) = lock_both(&mut change, by, provider, one, into).await? {
            return Ok(Err(denied));
        }
        move_logins(&mut change, one, into, None).await?;
        sqlx::query("DELETE FROM ai_connections WHERE id = $1")
            .bind(one)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Ok(()))
    }

    /// Begins to sign someone in on a machine's host. Makes sure that their agent daemon will be
    /// there, which has to do that, and returns the host and the daemon.
    pub async fn prepare(
        &self,
        change: &mut PgConnection,
        by: &SignedIn,
        machine: Uuid,
    ) -> sqlx::Result<Result<(Uuid, Uuid), Denied>> {
        lock_owner(change, by.user_id).await?;
        let Some(host) = lock_host_of_machine(change, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let place = match may_sign_in(change, by, machine).await? {
            Ok(place) => place,
            Err(denied) => return Ok(Err(denied)),
        };
        if !self.hosts.is_online(host) {
            return Ok(Denied::unavailable("This machine is offline."));
        }
        // Before it counts as one that runs.
        if let Some(agent) = needs_agent(change, host, by.user_id).await? {
            let capacity = Capacity::measure(change, &self.hosts, &[host]).await?;
            if let Some(reason) = capacity.agent_refusal(host, place == ACCOUNTS, &agent) {
                return Ok(Err(Denied::Unavailable(reason)));
            }
        }
        let agent = sqlx::query_scalar(
            "INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb,
                 wanted_program)
             SELECT id, $2, $3, agent_cpu_millis, agent_memory_mb,
                 (SELECT program FROM host_targets t WHERE t.id = hosts.id AND ready)
             FROM hosts WHERE id = $1
             ON CONFLICT (host_id, owner_id) DO UPDATE SET backend = agents.backend RETURNING id",
        )
        .bind(host)
        .bind(by.user_id)
        .bind(place)
        .fetch_one(change)
        .await?;
        Ok(Ok((host, agent)))
    }

    /// The person says that a login is for the same account as the others of its plan. Returns
    /// whether there is such a login.
    pub async fn confirm_same(
        &self,
        by: &SignedIn,
        provider: &str,
        login: Uuid,
    ) -> sqlx::Result<bool> {
        let said = sqlx::query(
            "UPDATE plan_logins l SET unsure = false FROM ai_connections c
             WHERE l.id = $1 AND c.id = plan_id AND owner_id = $2 AND provider = $3",
        )
        .bind(login)
        .bind(by.user_id)
        .bind(provider)
        .execute(&self.pool)
        .await?;
        Ok(said.rows_affected() > 0)
    }

    /// Ends the work that uses one of the person's own logins, and has its host delete that once
    /// it is connected and has room for the daemon, which has to do that. Until then the login
    /// stays, as one that is signing out. What uses the same plan on other hosts goes on. Someone
    /// who only changed their mind about signing in means it `if_unused`. If somebody ever signed in
    /// to it, only that sign-in is over then. Returns whether there is such a login.
    pub async fn sign_out(
        &self,
        by: &SignedIn,
        provider: &str,
        login: Uuid,
        if_unused: bool,
    ) -> anyhow::Result<bool> {
        let keys = self.agents.keys(by.user_id).await?;
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let found: Option<(Uuid, Uuid, Uuid)> = sqlx::query_as(
            "SELECT h.id, a.id, c.id FROM plan_logins l JOIN ai_connections c ON c.id = plan_id
                 JOIN agents a ON a.id = agent_id JOIN hosts h ON h.id = host_id
             WHERE l.id = $1 AND c.owner_id = $2 AND provider = $3 FOR SHARE OF h",
        )
        .bind(login)
        .bind(by.user_id)
        .bind(provider)
        .fetch_optional(&mut *change)
        .await?;
        let Some((host, agent, plan)) = found else {
            return Ok(false);
        };
        // Before the sessions, so that none starts with it in the meantime.
        sqlx::query("SELECT 1 FROM ai_connections WHERE id = $1 FOR NO KEY UPDATE")
            .bind(plan)
            .execute(&mut *change)
            .await?;
        if if_unused {
            let used = sqlx::query_scalar("SELECT used FROM usable_plans WHERE login_id = $1");
            let used: Option<bool> = used.bind(login).fetch_optional(&mut *change).await?;
            if used == Some(true) {
                sqlx::query("UPDATE plan_logins SET signing_in_until = NULL, new_sign_in = false WHERE id = $1")
                    .bind(login)
                    .execute(&mut *change)
                    .await?;
                change.commit().await?;
                self.hosts.sync(host);
                return Ok(true);
            }
        }
        let (stopped, dropped) =
            stop_using(&mut change, plan, Some(agent), SIGNED_OUT_FIRST, &keys).await?;
        sqlx::query("UPDATE plan_logins SET signing_out = true WHERE id = $1")
            .bind(login)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        for session in stopped {
            self.clones.stop(session);
        }
        for (session, dropped) in dropped {
            self.agents.live().tell(session, dropped);
        }
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(true)
    }
}

/// Locks two of the person's own plans that they want to put together, like [`lock_own`]. A plan has
/// only one login on each host.
async fn lock_both(
    change: &mut PgConnection,
    by: &SignedIn,
    provider: &str,
    one: Uuid,
    other: Uuid,
) -> sqlx::Result<Result<(), Denied>> {
    let found = sqlx::query(
        "SELECT 1 FROM ai_connections WHERE id IN ($1, $2) AND owner_id = $3 AND provider = $4
         ORDER BY id FOR NO KEY UPDATE",
    )
    .bind(one)
    .bind(other)
    .bind(by.user_id)
    .bind(provider)
    .fetch_all(&mut *change)
    .await?;
    if found.len() != 2 {
        return Ok(Err(Denied::Missing));
    }
    let meet: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM plan_logins a JOIN plan_logins b USING (agent_id)
             WHERE a.plan_id = $1 AND b.plan_id = $2)",
    )
    .bind(one)
    .bind(other)
    .fetch_one(change)
    .await?;
    Ok(if meet {
        Denied::unavailable(SAME_COMPUTER)
    } else {
        Ok(())
    })
}

/// Has the login in one agent daemon belong to another plan of the same person and service, with all
/// that uses it there. Without a daemon, that is everything that the old plan has. Both plans have
/// to be locked.
async fn move_logins(
    change: &mut PgConnection,
    old: Uuid,
    new: Uuid,
    agent: Option<Uuid>,
) -> sqlx::Result<()> {
    // Each of them has to use all three.
    for sql in [
        "SELECT 1 FROM sessions WHERE $2::uuid IS NOT NULL AND ($3::uuid IS NULL OR agent_id = $3)
             AND (ai_connection_id = $1
                 OR id IN (SELECT session_id FROM next_models WHERE ai_connection_id = $1))
         ORDER BY id FOR UPDATE",
        "UPDATE plan_logins SET plan_id = $2
         WHERE plan_id = $1 AND ($3::uuid IS NULL OR agent_id = $3)",
        "UPDATE next_models n SET ai_connection_id = $2 FROM sessions s
         WHERE s.id = session_id AND n.ai_connection_id = $1
             AND ($3::uuid IS NULL OR agent_id = $3)",
        "UPDATE sessions SET ai_connection_id = $2
         WHERE ai_connection_id = $1 AND ($3::uuid IS NULL OR agent_id = $3)",
        // Those that wait have to find it, and none should look as if someone chose another one.
        "UPDATE delegation_tasks SET ai_connection_id = $2,
             connection_name = (SELECT name FROM ai_connections WHERE id = $2)
         WHERE ai_connection_id = $1 AND ($3::uuid IS NULL OR machine_id IN (
             SELECT m.id FROM machines m JOIN agents a ON a.host_id = m.host_id WHERE a.id = $3))",
        // What a login used that is gone still counts for the same plan as before.
        "UPDATE former_logins SET plan_id = $2 WHERE plan_id = $1 AND $3::uuid IS NULL",
    ] {
        sqlx::query(sql)
            .bind(old)
            .bind(new)
            .bind(agent)
            .execute(&mut *change)
            .await?;
    }
    usage::count_for(change, old, new, agent).await?;
    for plan in [old, new] {
        sqlx::query("SELECT settle_plan($1)")
            .bind(plan)
            .execute(&mut *change)
            .await?;
    }
    Ok(())
}

/// Locks one of the person's own plans, before it gets another login or loses one. Returns whether
/// it is there.
pub async fn lock_own(
    change: &mut PgConnection,
    by: &SignedIn,
    provider: &str,
    plan: Uuid,
) -> sqlx::Result<bool> {
    let found = sqlx::query(
        "SELECT 1 FROM ai_connections WHERE id = $1 AND owner_id = $2 AND provider = $3
         FOR NO KEY UPDATE",
    )
    .bind(plan)
    .bind(by.user_id)
    .bind(provider)
    .fetch_optional(change)
    .await?;
    Ok(found.is_some())
}

/// Decides who may sign in to their own plans on a machine's host: everyone who may use that
/// machine, because their agents run there. Nothing else decides this. Returns the backend for their agent.
async fn may_sign_in(
    change: &mut PgConnection,
    by: &SignedIn,
    machine: Uuid,
) -> sqlx::Result<Result<String, Denied>> {
    let Some(machine) = usable_machine(&mut *change, by.user_id, machine).await? else {
        return Ok(Err(Denied::Missing));
    };
    let has = place_of_agent(change, machine.host_id, by.user_id).await?;
    let place = machine.place_for_agent(by, has.as_deref());
    Ok(place.map(Into::into).map_err(Denied::Unavailable))
}

/// Why a session on this machine's host can't use an AI connection, if it is a plan. Lock
/// that first.
pub async fn why_not(
    change: &mut PgConnection,
    connection: Uuid,
    host: Uuid,
) -> sqlx::Result<Option<String>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        host_id: Uuid,
        #[sqlx(flatten)]
        usable: Usable,
    }
    let row: Option<Row> = sqlx::query_as(
        "SELECT * FROM usable_plans WHERE plan_id = $1 ORDER BY host_id = $2 DESC LIMIT 1",
    )
    .bind(connection)
    .bind(host)
    .fetch_optional(change)
    .await?;
    Ok(row.and_then(|row| {
        if row.host_id == host {
            row.usable.refusal()
        } else {
            Some(row.usable.elsewhere())
        }
    }))
}

/// Has the logins deleted of everyone who can't use any machine of that host any more. Part
/// of taking access away.
pub async fn sign_out_without_access(change: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE plan_logins SET signing_out = true WHERE id IN (
             SELECT l.id FROM plan_logins l JOIN agents a ON a.id = agent_id
             WHERE NOT signing_out AND NOT EXISTS (
                 SELECT 1 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = a.host_id AND r.user_id = a.owner_id)
             ORDER BY l.id FOR UPDATE OF l)",
    )
    .execute(change)
    .await?;
    Ok(())
}

/// Saves what an agent daemon says about one of its logins. It can only speak for its own. While
/// Claude Code doesn't answer, it can't tell whether there is one, and then this keeps what it
/// said before. The Claude login without a folder of its own has no ID there.
pub async fn heard(pool: &PgPool, agent: Uuid, told: &Value) -> sqlx::Result<()> {
    let text = |value: &Value| shorten(value.as_str().unwrap_or_default(), LONGEST_TEXT);
    let models = told["models"].as_array().into_iter().flatten();
    let models = models.take(MOST_MODELS).map(|model| Model {
        id: text(&model["id"]),
        name: text(&model["name"]),
    });
    let limited_until = told["limitedUntil"].as_i64();
    let id = told.get("id").map(|id| {
        // One that isn't an ID is none of its logins.
        id.as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .unwrap_or_default()
    });
    let signed_in = told["signedIn"].as_bool();
    let mut change = pool.begin().await?;
    if signed_in == Some(true) {
        // If someone signs in on two computers at the same time, the second one sees the first.
        sqlx::query(
            "SELECT 1 FROM ai_connections WHERE id IN (SELECT plan_id FROM plan_logins
                 WHERE agent_id = $1 AND new_sign_in AND NOT signed_in
                     AND CASE WHEN own_folder THEN id = $2 ELSE $2 IS NULL END)
             FOR NO KEY UPDATE",
        )
        .bind(agent)
        .bind(id)
        .execute(&mut *change)
        .await?;
    }
    sqlx::query(
        "UPDATE plan_logins SET signed_in = coalesce($2, signed_in),
             -- Somebody may have signed in since there was none.
             login = CASE WHEN $6 IS NULL THEN nullif(login, false) ELSE $6 END,
             limited_until = $3, limited = $7, problem = $4,
             -- Kept to choose from while it is signed out.
             models = CASE WHEN $2 THEN $5 ELSE models END,
             -- Nobody can compare the accounts of Claude, so only the person knows. For ChatGPT,
             -- whoever finishes the sign-in says it better, unless their answer got lost.
             new_sign_in = new_sign_in AND $2 IS NOT TRUE,
             unsure = CASE WHEN $2 AND NOT signed_in AND new_sign_in
                 THEN EXISTS (SELECT 1 FROM usable_plans o WHERE o.plan_id = plan_logins.plan_id
                     AND o.login_id <> plan_logins.id AND o.used AND NOT o.signing_out)
                 ELSE unsure END
         WHERE agent_id = $1 AND CASE WHEN own_folder THEN id = $8 ELSE $8 IS NULL END",
    )
    .bind(agent)
    .bind(signed_in)
    .bind(limited_until.and_then(|at| OffsetDateTime::from_unix_timestamp(at).ok()))
    .bind(shorten(
        told["problem"].as_str().unwrap_or_default(),
        LONGEST_PROBLEM,
    ))
    .bind(Json(models.collect::<Vec<_>>()))
    .bind(told["login"].as_bool())
    .bind(told["limited"] == true)
    .bind(id)
    .execute(&mut *change)
    .await?;
    change.commit().await
}

/// The logins that an agent daemon may use now. It keeps those that it `has` a little longer if it
/// has to stop work with them first, because that then ends in order.
pub async fn wanted(pool: &PgPool, agent: Uuid, has: &[Uuid]) -> sqlx::Result<Vec<Login>> {
    sqlx::query_as(
        "SELECT login_id, provider, own_folder FROM usable_plans p
         WHERE agent_id = $1 AND (NOT signing_out
             OR login_id = ANY($2) AND EXISTS (SELECT 1 FROM sessions s
                 WHERE ai_connection_id = plan_id AND s.agent_id = $1 AND stopping AND NOT lost))
         ORDER BY login_id",
    )
    .bind(agent)
    .bind(has)
    .fetch_all(pool)
    .await
}

/// The logins that an agent daemon has to delete now, after the work with them ended.
pub async fn to_sign_out(pool: &PgPool, agent: Uuid) -> sqlx::Result<Vec<Login>> {
    sqlx::query_as(
        "SELECT login_id, provider, own_folder FROM usable_plans p
         WHERE agent_id = $1 AND signing_out AND NOT EXISTS (SELECT 1 FROM sessions s
             WHERE ai_connection_id = plan_id AND s.agent_id = $1 AND stopping AND NOT lost)",
    )
    .bind(agent)
    .fetch_all(pool)
    .await
}

/// Locks the plans that have a login in an agent daemon, before that goes along with all of them.
/// Each takes its plan along if it was the last one, and the daemon of another host may go at the
/// same time.
pub async fn lock_all_in(change: &mut PgConnection, agent: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "SELECT 1 FROM ai_connections
         WHERE id IN (SELECT plan_id FROM plan_logins WHERE agent_id = $1)
         ORDER BY id FOR UPDATE",
    )
    .bind(agent)
    .execute(change)
    .await?;
    Ok(())
}

/// Forgets a login that is gone, its plan if there is no other login, and its agent daemon if
/// nothing else needs that. If the AI service didn't confirm that the login ended, its owner has to
/// hear that. Returns what to show on open pages of sessions that were about to use it.
pub async fn forget(
    pool: &PgPool,
    agent: Uuid,
    login: Uuid,
    confirmed: bool,
    keys: &Keys,
) -> sqlx::Result<Vec<(Uuid, Vec<Update>)>> {
    let mut change = pool.begin().await?;
    sqlx::query(
        "SELECT 1 FROM hosts WHERE id = (SELECT host_id FROM agents WHERE id = $1) FOR UPDATE",
    )
    .bind(agent)
    .execute(&mut *change)
    .await?;
    // Its daemon may go too.
    lock_all_in(&mut change, agent).await?;
    let plan: Option<Uuid> =
        sqlx::query_scalar("SELECT plan_id FROM plan_logins WHERE id = $1 AND agent_id = $2")
            .bind(login)
            .bind(agent)
            .fetch_optional(&mut *change)
            .await?;
    let Some(plan) = plan else {
        return Ok(Vec::new());
    };
    sqlx::query(
        "SELECT 1 FROM sessions WHERE agent_id = $2 AND (ai_connection_id = $1
             OR id IN (SELECT session_id FROM next_models WHERE ai_connection_id = $1))
         ORDER BY id FOR UPDATE",
    )
    .bind(plan)
    .bind(agent)
    .execute(&mut *change)
    .await?;
    // Someone may have chosen it before they lost access to its host.
    let dropped = next_model::forget(&mut change, plan, Some(agent), keys).await?;
    if !confirmed {
        sqlx::query(
            // After a restore, its owner may have been told already.
            "INSERT INTO unconfirmed_sign_outs (id, owner_id, name)
             SELECT $2, owner_id, name FROM ai_connections WHERE id = $1
             ON CONFLICT DO NOTHING",
        )
        .bind(plan)
        .bind(login)
        .execute(&mut *change)
        .await?;
    }
    // The rest is in the trigger `leave_plan`, because logins also go along with their host.
    sqlx::query("DELETE FROM plan_logins WHERE id = $1")
        .bind(login)
        .execute(&mut *change)
        .await?;
    sqlx::query(
        "DELETE FROM agents WHERE id = $1 AND NOT outlived_restore
             AND NOT EXISTS (SELECT 1 FROM sessions WHERE agent_id = $1)
             -- It may have the logins of other plans.
             AND NOT EXISTS (
                 SELECT 1 FROM plan_logins
                 WHERE agent_id = $1 AND (login IS DISTINCT FROM false
                     OR signing_in_until > now()))",
    )
    .bind(agent)
    .execute(&mut *change)
    .await?;
    change.commit().await?;
    Ok(dropped)
}

/// What an agent daemon has saved, whether or not that still works.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Logins {
    /// The one of Claude without a folder of its own.
    claude: bool,
    /// Their IDs. Daemons before protocol 39 have no such ones of Claude.
    #[serde(default)]
    claude_plans: Vec<Uuid>,
    chatgpt: Vec<Uuid>,
}

/// Has an agent daemon end those logins that are newer than the backup which was restored. They
/// come back for that, as ones that are signing out, each with a plan of its own, because nobody
/// knows any more which it was. Nobody can use them until they are gone.
/// Returns whether that were all of them. The others have to wait until some of these are gone.
pub async fn end_unknown(pool: &PgPool, agent: Uuid, has: &Logins) -> sqlx::Result<bool> {
    let mut change = pool.begin().await?;
    let found: Option<(Uuid, Uuid)> =
        sqlx::query_as("SELECT owner_id, host_id FROM agents WHERE id = $1")
            .bind(agent)
            .fetch_optional(&mut *change)
            .await?;
    let Some((owner, host)) = found else {
        return Ok(true);
    };
    lock_owner(&mut change, owner).await?;
    lock_host(&mut change, host).await?;
    let ending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM plan_logins WHERE agent_id = $1 AND signing_out")
            .bind(agent)
            .fetch_one(&mut *change)
            .await?;
    let room = MOST_LOGINS.saturating_sub(usize::try_from(ending).unwrap_or(MOST_LOGINS));
    let claude = has.claude_plans.iter().map(|id| (*id, CLAUDE));
    let chatgpt = has.chatgpt.iter().map(|id| (*id, CHATGPT));
    let mut unknown: HashMap<Uuid, &str> = claude.chain(chatgpt).collect();
    let known: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM plan_logins WHERE id = ANY($1)")
        .bind(unknown.keys().copied().collect::<Vec<_>>())
        .fetch_all(&mut *change)
        .await?;
    for id in known {
        unknown.remove(&id);
    }
    let all = unknown.len() <= room;
    let mut unknown: Vec<(Uuid, &str, bool)> = unknown
        .into_iter()
        .take(room)
        .map(|(id, provider)| (id, provider, true))
        .collect();
    if has.claude {
        let is_known: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM plan_logins WHERE agent_id = $1 AND NOT own_folder)",
        )
        .bind(agent)
        .fetch_one(&mut *change)
        .await?;
        if !is_known {
            unknown.push((Uuid::new_v4(), CLAUDE, false));
        }
    }
    for (login, provider, own_folder) in unknown {
        let plan = Uuid::new_v4();
        // Nobody knows what they were called, and names can't be the same.
        for number in 1.. {
            let name = match number {
                1 => GIVEN_BACK.to_owned(),
                _ => format!("{GIVEN_BACK} {number}"),
            };
            let added = sqlx::query(
                "INSERT INTO ai_connections (id, owner_id, name, provider)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (owner_id, lower(name)) WHERE provider <> 'shared' DO NOTHING",
            )
            .bind(plan)
            .bind(owner)
            .bind(name)
            .bind(provider)
            .execute(&mut *change)
            .await?;
            if added.rows_affected() > 0 {
                break;
            }
        }
        sqlx::query(
            "INSERT INTO plan_logins (id, plan_id, agent_id, own_folder, login, signing_out)
             VALUES ($1, $2, $3, $4, true, true)",
        )
        .bind(login)
        .bind(plan)
        .bind(agent)
        .bind(own_folder)
        .execute(&mut *change)
        .await?;
    }
    sqlx::query("UPDATE agents SET logins_unchecked = $2 WHERE id = $1")
        .bind(agent)
        .bind(!all)
        .execute(&mut *change)
        .await?;
    change.commit().await?;
    Ok(all)
}

pub fn shorten(text: &str, longest: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(longest)
        .collect()
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    fn plan(provider: &str, change: impl Fn(&mut Usable)) -> Usable {
        let mut plan = Usable {
            signed_in: true,
            provider: Some(provider.into()),
            plan_name: Some("Work".into()),
            ..Default::default()
        };
        change(&mut plan);
        plan
    }

    struct Shown(Uuid, bool, Vec<PlanMachine>);

    impl OnComputer for Shown {
        fn plan(&self) -> Uuid {
            self.0
        }
        fn name(&self) -> &str {
            "Work"
        }
        fn is_usable(&self) -> bool {
            self.1
        }
        fn needs_sign_in(&self) -> bool {
            !self.1
        }
        fn machines(&self) -> &[PlanMachine] {
            &self.2
        }
        fn add_machines(&mut self, more: &[PlanMachine]) {
            self.2.extend_from_slice(more);
        }
    }

    #[test]
    fn who_knows_only_one_login_sees_where_a_plan_works() {
        let [work, home, away] = [1, 2, 3].map(Uuid::from_u128);
        let on = |plan, usable, name: &str| {
            let (id, name) = (Uuid::new_v4(), name.to_owned());
            Shown(plan, usable, vec![PlanMachine { id, name }])
        };
        let all = one_each(vec![
            on(work, false, "Tower"),
            on(work, true, "Attic"),
            on(work, true, "Office"),
            on(work, false, "Cellar"),
            on(home, true, "Tower"),
            on(home, false, "Attic"),
            on(away, false, "Tower"),
            on(away, false, "Attic"),
        ]);
        let shown = all.iter().map(|one| {
            let names: Vec<_> = one.2.iter().map(|machine| machine.name.as_str()).collect();
            (one.0, one.1, names.join(", "))
        });
        let expected = [
            (work, true, "Attic, Office".into()),
            (home, true, "Tower".into()),
            (away, false, "Tower".into()),
        ];
        assert_eq!(shown.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_limit_of_chatgpt_leads_nowhere_else() {
        let at_limit = plan(CHATGPT, |plan| plan.limited = true);
        let expected = "Your ChatGPT account \"Work\" has reached a limit of its plan. OpenAI \
                        doesn't say until when. You can look at \
                        https://chatgpt.com/settings/usage. Send your prompt again later.";
        assert_eq!(at_limit.limit().unwrap(), expected);
        // It can still be asked.
        assert_eq!(at_limit.problem(), None);
        assert_eq!(at_limit.refusal(), None);
        assert_eq!(plan(CHATGPT, |_| {}).limit(), None);
    }

    #[test]
    fn problems_name_the_chatgpt_account() {
        let signed_out = plan(CHATGPT, |plan| plan.signed_in = false);
        let expected = "You aren't signed in to your ChatGPT account \"Work\" on this machine. \
                        Sign in there again, then send your prompt again.";
        assert_eq!(signed_out.refusal().unwrap(), expected);
        assert_eq!(signed_out.problem().unwrap(), expected);
        let leaving = plan(CHATGPT, |plan| {
            plan.signing_out = true;
            plan.plan_problem = "It is away.".into();
        });
        assert_eq!(leaving.refusal().unwrap(), expected);
        let expected = "You are signed in to your ChatGPT account \"Work\" on another computer. \
                        Choose a machine there, or sign in to it on this machine too.";
        assert_eq!(signed_out.elsewhere(), expected);
        // One that passes, and one that doesn't.
        let away = plan(CHATGPT, |plan| plan.plan_problem = "It is away.".into());
        let expected = "ChatGPT account \"Work\": It is away.";
        assert_eq!(away.problem().unwrap(), expected);
        assert_eq!(away.refusal(), None);
        let ended = plan(CHATGPT, |plan| {
            plan.signed_in = false;
            plan.plan_problem = "It has ended.".into();
        });
        let expected = "ChatGPT account \"Work\": It has ended.";
        assert_eq!(ended.refusal().unwrap(), expected);
    }

    #[test]
    fn problems_name_the_claude_plan() {
        let signed_out = plan(CLAUDE, |plan| plan.signed_in = false);
        let expected = "You aren't signed in to your Claude plan \"Work\" on this machine. Sign in \
                        there again, or choose another AI connection to continue.";
        assert_eq!(signed_out.refusal().unwrap(), expected);
        let expected = "You are signed in to your Claude plan \"Work\" on another machine. Choose \
                        one there, or another AI connection.";
        assert_eq!(signed_out.elsewhere(), expected);
        let until = datetime!(2027-01-02 03:04 UTC);
        let at_limit = plan(CLAUDE, |plan| plan.limited_until = Some(until));
        let expected = "Your Claude plan \"Work\" has reached its limit until 2027-01-02 03:04 UTC. \
                        Send a prompt then, or choose an API key or a ChatGPT plan to continue \
                        sooner.";
        assert_eq!(at_limit.limit().unwrap(), expected);
        let away = plan(CLAUDE, |plan| plan.plan_problem = "It is away.".into());
        assert_eq!(away.problem().unwrap(), "Claude plan \"Work\": It is away.");
    }

    #[test]
    fn claude_says_the_same_as_before() {
        let plan = |change: fn(&mut Usable)| {
            let mut plan = plan(CLAUDE, change);
            plan.plan_name = Some(claude::NAME.into());
            plan
        };
        let signed_out = plan(|plan| plan.signed_in = false);
        let expected = "You aren't signed in to Claude on this machine. Sign in there again, or \
                        choose another AI connection to continue.";
        assert_eq!(signed_out.refusal().unwrap(), expected);
        let expected = "Your Claude login is on another machine. Choose one where you are signed \
                        in to Claude, or another AI connection.";
        assert_eq!(signed_out.elsewhere(), expected);
        let at_limit = plan(|plan| {
            plan.limited_until = Some(datetime!(2027-01-02 03:04 UTC));
        });
        let expected = "Your Claude plan has reached its limit until 2027-01-02 03:04 UTC. Send a \
                        prompt then, or choose an API key or a ChatGPT plan to continue sooner.";
        assert_eq!(at_limit.limit().unwrap(), expected);
        let away = plan(|plan| plan.plan_problem = "It is away.".into());
        assert_eq!(away.problem().unwrap(), "It is away.");
    }
}
