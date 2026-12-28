//! People's own plans of AI services. Each is a login that only the person's agent daemon on one
//! host has. This knows whether it is there, but never sees it. What is different for each
//! service is in a module of its own, such as [`crate::claude`].

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, types::Json};
use time::{OffsetDateTime, macros::format_description};
use uuid::Uuid;

use crate::{
    access::usable_machine,
    agents::Agents,
    claude,
    hosts::{Hosts, Machine, lock_host, lock_host_of_machine},
    identity::SignedIn,
    limits::Capacity,
    live::Update,
    next_model,
    people::lock_owner,
    providers::Model,
    redact::Keys,
    repositories::{Clones, SIGNED_OUT as SIGNED_OUT_FIRST},
    sandboxes::{Denied, GIVEN_BACK},
    sessions::{needs_agent, stop_using},
};

/// How long the agent daemon runs for someone who signs in.
pub const SIGN_IN_MINUTES: i32 = 15;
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

#[derive(Clone)]
pub struct Plans {
    pub pool: PgPool,
    pub hosts: Hosts,
    pub agents: Agents,
    clones: Clones,
}

/// Whether a session can use a plan right now.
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
        Some(reported.unwrap_or_else(|| {
            match self.chatgpt() {
                Some(account) => format!(
                    "You aren't signed in to your {account} on this machine. Sign in there again, \
                 then send your prompt again."
                ),
                None => "You aren't signed in to Claude on this machine. Sign in there again, or \
                     choose another AI connection to continue."
                    .into(),
            }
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
        Some(format!(
            "Your Claude plan has reached its limit until {until}. Send a prompt then, or choose \
             another AI connection to continue sooner."
        ))
    }

    /// Why it can't be used on other hosts than its own.
    fn elsewhere(&self) -> String {
        match self.chatgpt() {
            Some(account) => format!(
                "You are signed in to your {account} on another computer. Choose a machine \
                 there, or sign in to it on this machine too."
            ),
            None => "Your Claude login is on another machine. Choose one where you are signed in \
                     to Claude, or another AI connection."
                .into(),
        }
    }

    fn reported(&self) -> Option<String> {
        let problem = &self.plan_problem;
        if problem.is_empty() {
            return None;
        }
        Some(match self.chatgpt() {
            Some(account) => format!("{account}: {problem}"),
            None => problem.clone(),
        })
    }

    /// Which ChatGPT account this is, because people can have several.
    fn chatgpt(&self) -> Option<String> {
        let name = self.plan_name.as_deref().unwrap_or_default();
        let is_chatgpt = self.provider.as_deref() == Some(CHATGPT);
        is_chatgpt.then(|| format!("ChatGPT account \"{name}\""))
    }
}

#[derive(Deserialize, Serialize)]
pub struct PlanMachine {
    pub id: Uuid,
    pub name: String,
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
            "SELECT models FROM plans JOIN ai_connections USING (id)
             WHERE id = $1 AND owner_id = $2",
        )
        .bind(id)
        .bind(of.user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(models.map(|Json(models)| models))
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
        let machine = match may_sign_in(change, by, machine).await? {
            Ok(machine) => machine,
            Err(denied) => return Ok(Err(denied)),
        };
        if !self.hosts.is_online(host) {
            return Ok(Denied::unavailable("This machine is offline."));
        }
        // Before it counts as one that runs.
        if let Some(agent) = needs_agent(change, host, by.user_id).await? {
            let capacity = Capacity::measure(change, &self.hosts, &[host]).await?;
            if let Some(reason) = capacity.agent_refusal(host, &agent) {
                return Ok(Err(Denied::Unavailable(reason)));
            }
        }
        let agent = sqlx::query_scalar(
            "INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb)
             SELECT id, $2, $3, agent_cpu_millis, agent_memory_mb FROM hosts WHERE id = $1
             ON CONFLICT (host_id, owner_id) DO UPDATE SET backend = agents.backend RETURNING id",
        )
        .bind(host)
        .bind(by.user_id)
        .bind(&machine.sandboxes.backend)
        .fetch_one(change)
        .await?;
        Ok(Ok((host, agent)))
    }

    /// Ends the work that uses one of the person's own plans, and has its host delete the
    /// login once it is connected and has room for the daemon, which has to do that. Until
    /// then the plan stays, as one that is signing out. Returns whether there is such a plan.
    pub async fn sign_out(&self, by: &SignedIn, provider: &str, id: Uuid) -> anyhow::Result<bool> {
        let keys = self.agents.keys(by.user_id).await?;
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let host: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM hosts WHERE id = (
                 SELECT host_id FROM agents a JOIN ai_connections c ON agent_id = a.id
                 WHERE c.id = $1 AND c.owner_id = $2 AND provider = $3) FOR SHARE",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(provider)
        .fetch_optional(&mut *change)
        .await?;
        let Some(host) = host else {
            return Ok(false);
        };
        // Before the sessions, so that none starts with it in the meantime.
        sqlx::query("SELECT 1 FROM ai_connections WHERE id = $1 FOR UPDATE")
            .bind(id)
            .execute(&mut *change)
            .await?;
        let (stopped, dropped) = stop_using(&mut change, id, SIGNED_OUT_FIRST, &keys).await?;
        sqlx::query("UPDATE plans SET signing_out = true WHERE id = $1")
            .bind(id)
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

/// Decides who may sign in to their own plans on a machine's host: everyone who may use that
/// machine, because their agents run there. Nothing else decides this.
async fn may_sign_in(
    change: &mut PgConnection,
    by: &SignedIn,
    machine: Uuid,
) -> sqlx::Result<Result<Machine, Denied>> {
    let Some(machine) = usable_machine(change, by.user_id, machine).await? else {
        return Ok(Err(Denied::Missing));
    };
    Ok(match machine.why_no_agents() {
        Some(reason) => Err(Denied::Unavailable(reason)),
        None => Ok(machine),
    })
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
    let row: Option<Row> = sqlx::query_as("SELECT * FROM usable_plans WHERE id = $1")
        .bind(connection)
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
        "UPDATE plans SET signing_out = true WHERE id IN (
             SELECT p.id FROM plans p JOIN ai_connections c ON c.id = p.id
                 JOIN agents a ON a.id = c.agent_id
             WHERE NOT signing_out AND NOT EXISTS (
                 SELECT 1 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = a.host_id AND r.user_id = c.owner_id)
             ORDER BY p.id FOR UPDATE OF p)",
    )
    .execute(change)
    .await?;
    Ok(())
}

/// Saves what an agent daemon says about one of its plans. It can only speak for its own. While
/// Claude Code doesn't answer, it can't tell whether there is a login, and then this keeps
/// what it said before. The Claude plan has no ID there, because there is only one.
pub async fn heard(pool: &PgPool, agent: Uuid, told: &Value) -> sqlx::Result<()> {
    let text = |value: &Value| shorten(value.as_str().unwrap_or_default(), LONGEST_TEXT);
    let models = told["models"].as_array().into_iter().flatten();
    let models = models.take(MOST_MODELS).map(|model| Model {
        id: text(&model["id"]),
        name: text(&model["name"]),
    });
    let limited_until = told["limitedUntil"].as_i64();
    let id = told.get("id").map(|id| {
        // One that isn't an ID is none of its plans.
        id.as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .unwrap_or_default()
    });
    sqlx::query(
        "UPDATE plans SET signed_in = coalesce($2, signed_in),
             -- Somebody may have signed in since there was none.
             login = CASE WHEN $6 IS NULL THEN nullif(login, false) ELSE $6 END,
             limited_until = $3, limited = $7, problem = $4,
             -- Kept to choose from while it is signed out.
             models = CASE WHEN $2 THEN $5 ELSE models END
         WHERE id = (SELECT id FROM ai_connections
             WHERE agent_id = $1 AND CASE WHEN $8 IS NULL THEN provider = 'claude-plan'
                 ELSE id = $8 AND provider = 'chatgpt-plan' END)",
    )
    .bind(agent)
    .bind(told["signedIn"].as_bool())
    .bind(limited_until.and_then(|at| OffsetDateTime::from_unix_timestamp(at).ok()))
    .bind(shorten(
        told["problem"].as_str().unwrap_or_default(),
        LONGEST_PROBLEM,
    ))
    .bind(Json(models.collect::<Vec<_>>()))
    .bind(told["login"].as_bool())
    .bind(told["limited"] == true)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The plans that an agent daemon may use now, each with its AI service. It keeps those that it
/// `has` a little longer if it has to stop work with them first, because that then ends in order.
pub async fn wanted(pool: &PgPool, agent: Uuid, has: &[Uuid]) -> sqlx::Result<Vec<(Uuid, String)>> {
    sqlx::query_as(
        "SELECT id, provider FROM usable_plans p
         WHERE agent_id = $1 AND (NOT signing_out
             OR id = ANY($2) AND EXISTS (SELECT 1 FROM sessions
                 WHERE ai_connection_id = p.id AND stopping AND NOT lost))
         ORDER BY id",
    )
    .bind(agent)
    .bind(has)
    .fetch_all(pool)
    .await
}

/// The plans whose logins an agent daemon has to delete now, after the work with them ended.
pub async fn to_sign_out(pool: &PgPool, agent: Uuid) -> sqlx::Result<Vec<(Uuid, String)>> {
    sqlx::query_as(
        "SELECT id, provider FROM usable_plans p
         WHERE agent_id = $1 AND signing_out AND NOT EXISTS (
             SELECT 1 FROM sessions WHERE ai_connection_id = p.id AND stopping AND NOT lost)",
    )
    .bind(agent)
    .fetch_all(pool)
    .await
}

/// Forgets a plan whose login is gone, and its agent daemon if nothing else needs that. If the AI
/// service didn't confirm that the login ended, its owner has to hear that. Returns what to show
/// on open pages of sessions that were about to use it.
pub async fn forget(
    pool: &PgPool,
    agent: Uuid,
    plan: Uuid,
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
    for query in [
        "SELECT 1 FROM ai_connections WHERE id = $1 FOR UPDATE",
        "SELECT 1 FROM sessions WHERE ai_connection_id = $1
             OR id IN (SELECT session_id FROM next_models WHERE ai_connection_id = $1)
         ORDER BY id FOR UPDATE",
    ] {
        sqlx::query(query).bind(plan).execute(&mut *change).await?;
    }
    // Someone may have chosen it before they lost access to its host.
    let dropped = next_model::forget(&mut change, plan, keys).await?;
    if !confirmed {
        sqlx::query(
            // After a restore, its owner may have been told already.
            "INSERT INTO unconfirmed_sign_outs (id, owner_id, name)
             SELECT id, owner_id, name FROM ai_connections WHERE id = $1
             ON CONFLICT DO NOTHING",
        )
        .bind(plan)
        .execute(&mut *change)
        .await?;
    }
    sqlx::query("DELETE FROM ai_connections WHERE id = $1")
        .bind(plan)
        .execute(&mut *change)
        .await?;
    sqlx::query(
        "DELETE FROM agents WHERE id = $1 AND NOT outlived_restore
             AND NOT EXISTS (SELECT 1 FROM sessions WHERE agent_id = $1)
             -- It may have the logins of other plans.
             AND NOT EXISTS (
                 SELECT 1 FROM ai_connections JOIN plans USING (id)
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
pub struct Logins {
    claude: bool,
    /// The IDs of their plans here.
    chatgpt: Vec<Uuid>,
}

/// Has an agent daemon end those logins that are newer than the backup which was restored. Their
/// plans come back for that, as ones that are signing out. Nobody can use them until they are gone.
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
    let ending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ai_connections JOIN plans USING (id)
         WHERE agent_id = $1 AND signing_out",
    )
    .bind(agent)
    .fetch_one(&mut *change)
    .await?;
    let room = MOST_LOGINS.saturating_sub(usize::try_from(ending).unwrap_or(MOST_LOGINS));
    let known: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM ai_connections WHERE id = ANY($1)")
        .bind(&has.chatgpt)
        .fetch_all(&mut *change)
        .await?;
    let known: HashSet<Uuid> = known.into_iter().collect();
    let unknown: HashSet<Uuid> = has.chatgpt.iter().copied().collect();
    let unknown: Vec<Uuid> = unknown.difference(&known).copied().collect();
    let mut names = (1..=1000).map(|number| match number {
        1 => GIVEN_BACK.to_owned(),
        _ => format!("{GIVEN_BACK} {number}"),
    });
    let mut plans = Vec::new();
    for &id in unknown.iter().take(room) {
        // Nobody knows what they were called, and names can't be the same.
        for name in names.by_ref() {
            let added = sqlx::query(
                "INSERT INTO ai_connections (id, owner_id, name, provider, agent_id)
                 VALUES ($1, $2, $3, 'chatgpt-plan', $4) ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(owner)
            .bind(name)
            .bind(agent)
            .execute(&mut *change)
            .await?;
            if added.rows_affected() > 0 {
                plans.push(id);
                break;
            }
        }
    }
    let all = plans.len() == unknown.len();
    if has.claude {
        let added: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO ai_connections (id, owner_id, name, provider, agent_id)
             VALUES ($1, $2, $3, 'claude-plan', $4) ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(owner)
        .bind(claude::NAME)
        .bind(agent)
        .fetch_optional(&mut *change)
        .await?;
        plans.extend(added);
    }
    sqlx::query("INSERT INTO plans (id, login, signing_out) SELECT unnest($1::uuid[]), true, true")
        .bind(plans)
        .execute(&mut *change)
        .await?;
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
    fn claude_says_the_same_as_before() {
        let signed_out = plan(CLAUDE, |plan| plan.signed_in = false);
        let expected = "You aren't signed in to Claude on this machine. Sign in there again, or \
                        choose another AI connection to continue.";
        assert_eq!(signed_out.refusal().unwrap(), expected);
        let expected = "Your Claude login is on another machine. Choose one where you are signed \
                        in to Claude, or another AI connection.";
        assert_eq!(signed_out.elsewhere(), expected);
        let until = datetime!(2027-01-02 03:04 UTC);
        let at_limit = plan(CLAUDE, |plan| plan.limited_until = Some(until));
        let expected = "Your Claude plan has reached its limit until 2027-01-02 03:04 UTC. Send a \
                        prompt then, or choose another AI connection to continue sooner.";
        assert_eq!(at_limit.limit().unwrap(), expected);
        let away = plan(CLAUDE, |plan| plan.plan_problem = "It is away.".into());
        assert_eq!(away.problem().unwrap(), "It is away.");
    }
}
