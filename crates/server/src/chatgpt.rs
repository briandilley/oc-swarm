//! People's own ChatGPT plans, one for each account that they signed in to. See also
//! [`crate::plans`].
//!
//! Only the agent daemon has the login, and the secret that turns OpenAI's answer into one. What
//! passes through here is the link to OpenAI's page and that answer, which works once and only
//! for the daemon. Neither they nor the hint at the account are saved or logged.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use time::OffsetDateTime;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::{
    identity::SignedIn,
    name::{Name, name_taken},
    plans::{self, LONGEST_PROBLEM, PlanMachine, Plans, SIGN_IN_MINUTES, Usable, shorten},
    redact::Keys,
    sandboxes::Denied,
};

/// What the daemon connects to, for answers and for signing in and out.
pub const DESTINATIONS: [&str; 2] = ["api.openai.com", "auth.openai.com"];

const LONGEST_HINT: usize = 100;
const LONGEST_LINK: usize = 4000;
/// How long to wait until the daemon knows the models of a new account.
const MODELS_TIMEOUT: Duration = Duration::from_secs(20);

const OFFLINE: &str = "This machine is offline. Sign in once it is back.";
const NOT_OPEN: &str = "This sign-in isn't open any more. Start signing in again.";
const NO_ANSWER: &str =
    "Your agent on this machine isn't answering. Wait a moment, then start signing in again.";
const LEAVING: &str =
    "You are still being signed out of this account on this machine. Try again shortly.";

/// A person's plan, as they see it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: Uuid,
    /// The person chose it, to tell their accounts apart.
    pub name: String,
    /// The person's machines where it works.
    pub machines: Vec<PlanMachine>,
    signed_in: bool,
    /// Whether there is any login, as far as this knows. Also one that can't be used.
    login: bool,
    signing_out: bool,
    /// Whether the time for signing in still runs, also while something is in the way.
    signing_in: bool,
    /// Whether the agent daemon starts, while the person waits to sign in.
    preparing: bool,
    /// Whether they can get a link to sign in now.
    can_sign_in: bool,
    /// Whether sessions can start with it.
    pub usable: bool,
    /// It reached a limit and hasn't answered since. It still can be asked, and only that shows
    /// when the limit is over.
    limited: bool,
    /// Why it can't be used right now, and what to do.
    problem: Option<String>,
}

#[derive(sqlx::FromRow)]
struct PlanRow {
    #[sqlx(rename = "plan_id")]
    id: Uuid,
    #[sqlx(rename = "plan_name")]
    name: String,
    host_id: Uuid,
    machines: Json<Vec<PlanMachine>>,
    #[sqlx(flatten)]
    usable: Usable,
    login: Option<bool>,
    signing_in: bool,
    /// Whether the daemon runs and has heard of this plan.
    prepared: bool,
    agent_problem: String,
}

impl PlanRow {
    fn describe(self, online: bool) -> Plan {
        let Usable {
            signed_in,
            signing_out,
            limited,
            ..
        } = self.usable;
        let signing_in = self.signing_in && !signed_in;
        let can_sign_in = signing_in && self.prepared && online;
        let obstacle = if !signing_in || can_sign_in {
            None
        } else if !online {
            Some(OFFLINE.into())
        } else {
            Some(self.agent_problem).filter(|problem| !problem.is_empty())
        };
        let preparing = signing_in && !can_sign_in && obstacle.is_none();
        let problem = if signing_in {
            // That they aren't signed in yet is no news.
            let ended = Some(&self.usable.plan_problem).filter(|problem| !problem.is_empty());
            obstacle.or_else(|| ended.cloned())
        } else {
            self.usable.problem()
        };
        Plan {
            id: self.id,
            name: self.name,
            machines: self.machines.0,
            signed_in,
            login: self.login == Some(true),
            signing_out,
            signing_in,
            preparing,
            can_sign_in,
            usable: self.usable.refusal().is_none(),
            limited,
            problem,
        }
    }
}

/// An account that someone signed out of, although OpenAI didn't confirm that. Nothing here has
/// the login any more.
#[derive(Serialize, sqlx::FromRow)]
pub struct Unconfirmed {
    id: Uuid,
    name: String,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
}

/// How signing in ended.
#[derive(Serialize)]
pub struct Finished {
    /// The plan that has the login now, which can be one that the person already had.
    id: Uuid,
    /// A hint at the account, to show once.
    hint: Option<String>,
    /// The name of the one that they already had.
    same: Option<String>,
    /// The names of others for the same person at OpenAI, maybe in another workspace.
    alike: Vec<String>,
}

/// What a daemon says about that.
#[derive(Deserialize)]
struct Told {
    problem: Option<String>,
    hint: Option<String>,
    same: Option<Uuid>,
    #[serde(default)]
    alike: Vec<Uuid>,
}

impl Plans {
    /// The person's own.
    pub async fn chatgpt(&self, of: &SignedIn) -> sqlx::Result<Vec<Plan>> {
        let rows: Vec<PlanRow> = sqlx::query_as(
            "SELECT p.*, coalesce((
                 SELECT jsonb_agg(jsonb_build_object('id', m.id, 'name', m.name)
                     ORDER BY lower(m.name))
                 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = p.host_id AND r.user_id = p.owner_id), '[]') AS machines
             FROM usable_plans p WHERE owner_id = $1 AND provider = 'chatgpt-plan'
             ORDER BY lower(plan_name)",
        )
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await?;
        let describe = |row: PlanRow| {
            let online = self.hosts.is_online(row.host_id);
            row.describe(online)
        };
        Ok(rows.into_iter().map(describe).collect())
    }

    /// Adds another account on a machine's host, and gets the person's agent daemon there ready
    /// for them to sign in. Returns the ID of the plan, or nothing if they already use the name.
    pub async fn add_chatgpt(
        &self,
        by: &SignedIn,
        machine: Uuid,
        name: &Name,
    ) -> sqlx::Result<Result<Option<Uuid>, Denied>> {
        let mut change = self.pool.begin().await?;
        let (host, agent) = match self.prepare(&mut change, by, machine).await? {
            Ok(ready) => ready,
            Err(denied) => return Ok(Err(denied)),
        };
        let id = Uuid::new_v4();
        let added = sqlx::query(
            "INSERT INTO ai_connections (id, owner_id, name, provider)
             VALUES ($1, $2, $3, 'chatgpt-plan')",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(name.as_str())
        .execute(&mut *change)
        .await;
        if name_taken(added)? {
            return Ok(Ok(None));
        }
        sqlx::query(
            "INSERT INTO plan_logins (id, plan_id, agent_id, signing_in_until)
             VALUES ($1, $2, $3, now() + make_interval(mins => $4))",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(agent)
        .bind(SIGN_IN_MINUTES)
        .execute(&mut *change)
        .await?;
        change.commit().await?;
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(Ok(Some(id)))
    }

    /// Gets ready for signing in to one of the person's own plans again, or gives them more
    /// time. They choose one of their machines on a host where it has a login.
    pub async fn start_chatgpt(
        &self,
        by: &SignedIn,
        id: Uuid,
        machine: Uuid,
    ) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool.begin().await?;
        let (host, agent) = match self.prepare(&mut change, by, machine).await? {
            Ok(ready) => ready,
            Err(denied) => return Ok(Err(denied)),
        };
        let leaving: Option<bool> = sqlx::query_scalar(
            "UPDATE plan_logins SET signing_in_until = CASE WHEN signing_out THEN signing_in_until
                 ELSE now() + make_interval(mins => $4) END
             FROM ai_connections c WHERE c.id = plan_id AND c.id = $1 AND owner_id = $2
                 AND agent_id = $3 AND provider = 'chatgpt-plan' RETURNING signing_out",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(agent)
        .bind(SIGN_IN_MINUTES)
        .fetch_optional(&mut *change)
        .await?;
        match leaving {
            None => return Ok(Err(Denied::Missing)),
            Some(true) => return Ok(Denied::unavailable(LEAVING)),
            Some(false) => change.commit().await?,
        }
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(Ok(()))
    }

    /// Returns the link to OpenAI's page, which then sends the person's browser to this port of
    /// their own computer. Without a port, the daemon chooses one, and the person copies the
    /// address from there. The daemon makes the link, and whoever opens it has to check it,
    /// because nobody in between should be able to change where it leads.
    pub async fn chatgpt_link(
        &self,
        by: &SignedIn,
        login: Uuid,
        port: Option<u16>,
    ) -> anyhow::Result<Result<String, Denied>> {
        // The daemon gives them that long from now on.
        let agent: Option<Option<Uuid>> = sqlx::query_scalar(
            "WITH open AS (
                 UPDATE plan_logins SET signing_in_until = now() + make_interval(mins => $3)
                 WHERE id IN (SELECT login_id FROM usable_plans WHERE login_id = $1
                     AND owner_id = $2 AND provider = 'chatgpt-plan' AND signing_in)
                 RETURNING id)
             SELECT CASE WHEN login_id IN (SELECT id FROM open) THEN agent_id END
             FROM usable_plans
             WHERE login_id = $1 AND owner_id = $2 AND provider = 'chatgpt-plan'",
        )
        .bind(login)
        .bind(by.user_id)
        .bind(SIGN_IN_MINUTES)
        .fetch_optional(&self.pool)
        .await?;
        let agent = match agent {
            None => return Ok(Err(Denied::Missing)),
            Some(None) => return Ok(Denied::unavailable(NOT_OPEN)),
            Some(Some(agent)) => agent,
        };
        let body = json!({ "port": port });
        let told = match self.ask_chatgpt(agent, login, "begin", &body).await {
            Ok(told) => told,
            Err(denied) => return Ok(Err(denied)),
        };
        if let Some(problem) = told["problem"].as_str() {
            return Ok(Err(Denied::Unavailable(shorten(problem, LONGEST_PROBLEM))));
        }
        let link = told["address"].as_str().unwrap_or_default();
        Ok(if link.is_empty() || link.len() > LONGEST_LINK {
            Denied::unavailable(NO_ANSWER)
        } else {
            Ok(link.into())
        })
    }

    /// Passes on the address where OpenAI sent the person's browser, which only the daemon can
    /// use. If they already had this account, that one gets the new login instead.
    pub async fn finish_chatgpt(
        &self,
        by: &SignedIn,
        login: Uuid,
        address: &str,
    ) -> anyhow::Result<Result<Finished, Denied>> {
        #[derive(sqlx::FromRow)]
        struct Own {
            login_id: Uuid,
            plan_id: Uuid,
            plan_name: String,
            agent_id: Uuid,
            signing_out: bool,
        }
        let own: Vec<Own> = sqlx::query_as(
            "SELECT login_id, plan_id, plan_name, agent_id, signing_out FROM usable_plans
             WHERE owner_id = $1 AND provider = 'chatgpt-plan'",
        )
        .bind(by.user_id)
        .fetch_all(&self.pool)
        .await?;
        let this = match own.iter().find(|one| one.login_id == login) {
            None => return Ok(Err(Denied::Missing)),
            Some(this) if this.signing_out => return Ok(Denied::unavailable(LEAVING)),
            Some(this) => this,
        };
        let agent = this.agent_id;
        let body = json!({ "address": address });
        let told: Told = match self.ask_chatgpt(agent, login, "finish", &body).await {
            Ok(told) => serde_json::from_value(told)?,
            Err(denied) => return Ok(Err(denied)),
        };
        if let Some(problem) = told.problem {
            return Ok(Err(Denied::Unavailable(shorten(&problem, LONGEST_PROBLEM))));
        }
        // The daemon can only speak for the logins in it.
        let find = |other: Uuid| {
            let mut own = own.iter().filter(|one| one.agent_id == agent);
            own.find(|one| one.login_id == other && other != login)
        };
        let same = told.same.and_then(find);
        if same.is_some() {
            // Nobody could choose it for a session yet, so there is nothing to show.
            plans::forget(&self.pool, agent, login, true, &Keys::default()).await?;
        }
        let now = same.unwrap_or(this);
        // Otherwise the list could still say "Not signed in" to someone who was just told that
        // agents can use it. If it takes longer, the login is there anyway.
        if let Ok(shown) = timeout(MODELS_TIMEOUT, self.shows_login(now.login_id)).await {
            shown?;
        }
        Ok(Ok(Finished {
            id: now.plan_id,
            hint: told.hint.map(|hint| shorten(&hint, LONGEST_HINT)),
            same: same.map(|one| one.plan_name.clone()),
            alike: told
                .alike
                .into_iter()
                .filter_map(find)
                .map(|one| one.plan_name.clone())
                .collect(),
        }))
    }

    /// Waits until the daemon has said that a login works, or it is gone.
    async fn shows_login(&self, login: Uuid) -> sqlx::Result<()> {
        loop {
            let query = sqlx::query_scalar("SELECT signed_in FROM plan_logins WHERE id = $1");
            let query = query.bind(login);
            if query.fetch_optional(&self.pool).await?.unwrap_or(true) {
                return Ok(());
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    /// Where the person themselves should make sure at OpenAI that they are signed out.
    pub async fn unconfirmed(&self, of: &SignedIn) -> sqlx::Result<Vec<Unconfirmed>> {
        sqlx::query_as(
            "SELECT id, name, at FROM unconfirmed_sign_outs WHERE owner_id = $1 ORDER BY at, id",
        )
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// They did that. Returns whether there was something to do.
    pub async fn settle(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<bool> {
        let settled =
            sqlx::query("DELETE FROM unconfirmed_sign_outs WHERE id = $1 AND owner_id = $2")
                .bind(id)
                .bind(by.user_id)
                .execute(&self.pool)
                .await?;
        Ok(settled.rows_affected() > 0)
    }

    async fn ask_chatgpt(
        &self,
        agent: Uuid,
        login: Uuid,
        what: &str,
        body: &Value,
    ) -> Result<Value, Denied> {
        let path = format!("chatgpt/{login}/{what}");
        self.agents.sign_in(agent, &path, body).await.map_err(|error| {
            // Not what it was asked, which nobody else may see.
            tracing::warn!(%agent, error = format!("{error:#}"), "can't sign someone in to ChatGPT");
            Denied::Unavailable(NO_ANSWER.into())
        })
    }
}
