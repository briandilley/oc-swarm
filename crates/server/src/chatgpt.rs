//! People's own ChatGPT plans, one for each account that they signed in to. See also
//! [`crate::plans`].
//!
//! Only the agent daemon has the login, and the secret that turns OpenAI's answer into one. What
//! passes through here is the link to OpenAI's page and that answer, which works once and only
//! for the daemon. Neither they nor the hint at the account are saved or logged.

use std::time::Duration;

use anyhow::anyhow;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use swarm_protocol::ACCOUNTS;
use time::OffsetDateTime;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::{
    agents::Unwilling,
    hosts::lock_host,
    identity::SignedIn,
    limits::Capacity,
    name::{Name, name_taken},
    people::lock_owner,
    plans::{
        self, CHATGPT, LONGEST_PROBLEM, OnComputer, PlanMachine, Plans, SIGN_IN_MINUTES, Usable,
        lock_own, shorten,
    },
    redact::Keys,
    sandboxes::Denied,
    sessions::needs_agent,
};

/// What the daemon connects to, for answers and for signing in and out.
pub const DESTINATIONS: [&str; 2] = ["api.openai.com", "auth.openai.com"];

const LONGEST_HINT: usize = 100;
const LONGEST_LINK: usize = 4000;
const LONGEST_WHOSE: usize = 100;
/// How long another daemon may take to say whose account it has. Without that, the person says it.
const WHOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the person waits for an agent daemon that only starts now, to hear that from it.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// How long to wait until the daemon knows the models of a new account.
const MODELS_TIMEOUT: Duration = Duration::from_secs(20);
/// How long two agent daemons may take to start and to compare their accounts.
const COMPARE_TIMEOUT: Duration = Duration::from_secs(45);

const OFFLINE: &str = "This machine is offline. Sign in once it is back.";
const BOTH_ONLINE: &str = "Both computers have to be online for this, and you have to be signed in \
    on them, so that we can check that it's the same account.";
const STILL_OPEN: &str = "One of them still asks whether it's the same account as on your other \
    computers. Answer that first.";
const NOT_COMPARED: &str = "Your agents on both computers have to check that it's the same account, \
    and they didn't answer in time. Try again in a moment.";
const TWO_ACCOUNTS: &str = "These are two different ChatGPT accounts, so nothing has changed.";
const NOT_OPEN: &str = "This sign-in isn't open any more. Start signing in again.";
const NO_ANSWER: &str =
    "Your agent on this machine isn't answering. Wait a moment, then start signing in again.";
const LEAVING: &str =
    "You are still being signed out of this account on this machine. Try again shortly.";

/// A person's plan on one computer, as they see it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// The same for each computer where they have a login of it.
    id: Uuid,
    /// The person chose it, to tell their accounts apart.
    name: String,
    /// The person's machines where it works.
    machines: Vec<PlanMachine>,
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
    usable: bool,
    /// It reached a limit and hasn't answered since. It still can be asked, and only that shows
    /// when the limit is over.
    limited: bool,
    /// Whether the person still has to say that it is the same account as on their other computers.
    unsure: bool,
    /// Why it can't be used right now, and what to do.
    problem: Option<String>,
}

impl OnComputer for Plan {
    fn plan(&self) -> Uuid {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn is_usable(&self) -> bool {
        self.usable
    }

    fn needs_sign_in(&self) -> bool {
        !self.signed_in && !self.signing_out
    }

    fn machines(&self) -> &[PlanMachine] {
        &self.machines
    }

    fn add_machines(&mut self, more: &[PlanMachine]) {
        self.machines.extend_from_slice(more);
    }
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
    unsure: bool,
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
            unsure: self.unsure,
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
    /// The plan has a login on another computer too, and nobody could tell whether this is the same
    /// account. Only the person knows.
    unsure: bool,
}

/// What recognizes an account without naming it: a code, and the number of the agent daemon that
/// made it. It only passes through here, from one daemon of a person to another one of theirs.
/// Nothing may save, log or show it, so it can't be printed either. See ADR 0075.
#[derive(Serialize)]
struct Whose {
    host: String,
    account: String,
}

impl Whose {
    /// Or nothing if a daemon says something else. An error would repeat what that was.
    fn read(told: &Value) -> Option<Self> {
        let text = |name: &str| {
            let text = told["whose"][name].as_str()?;
            (!text.is_empty() && text.len() <= LONGEST_WHOSE).then(|| text.to_owned())
        };
        Some(Self {
            host: text("host")?,
            account: text("account")?,
        })
    }
}

/// One of the person's own logins.
#[derive(sqlx::FromRow)]
struct Own {
    login_id: Uuid,
    plan_id: Uuid,
    plan_name: String,
    host_id: Uuid,
    agent_id: Uuid,
    signing_out: bool,
    /// Someone signed in to it before, maybe without a login now.
    used: bool,
    /// They have a login now.
    signed_in: bool,
    /// Whether it is the right account is still open, so it says nothing about others.
    unsure: bool,
    /// The page asks them about that now.
    asks: bool,
    /// The person's machines there.
    machines: Vec<String>,
}

impl Own {
    /// Whether it can say whose account another login has to be for.
    fn can_vouch(&self) -> bool {
        self.used && !self.signing_out && !self.unsure
    }
}

/// What a daemon says about that.
#[derive(Deserialize)]
struct Told {
    problem: Option<String>,
    hint: Option<String>,
    same: Option<Uuid>,
    #[serde(default)]
    alike: Vec<Uuid>,
    /// It isn't the account that it had to be, so nothing is saved there.
    #[serde(default)]
    another: bool,
    /// It is certainly the account that it had to be. Older daemons don't look, and don't say this.
    #[serde(default)]
    compared: bool,
}

/// What the person hears who signed in to another account than on these machines of theirs.
fn another_account(machines: &[String]) -> String {
    let there: String = match machines {
        [] => "your other computer".into(),
        [one] => one.clone(),
        [all @ .., last] => format!("{} and {last}", all.join(", ")),
    };
    format!(
        "That is another ChatGPT account than on {there}, so nothing was saved here. Sign in again \
         with the same one, or add this one as an account of its own."
    )
}

impl Plans {
    /// The person's own, with an entry for each computer where they have a login.
    pub async fn chatgpt(&self, of: &SignedIn) -> sqlx::Result<Vec<Plan>> {
        let rows: Vec<PlanRow> = sqlx::query_as(
            "SELECT p.*, coalesce((
                 SELECT jsonb_agg(jsonb_build_object('id', m.id, 'name', m.name)
                     ORDER BY lower(m.name))
                 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = p.host_id AND r.user_id = p.owner_id), '[]') AS machines
             FROM usable_plans p WHERE owner_id = $1 AND provider = 'chatgpt-plan'
             ORDER BY lower(plan_name), login_id",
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
            "INSERT INTO plan_logins (id, plan_id, agent_id, signing_in_until, new_sign_in)
             VALUES ($1, $2, $3, now() + make_interval(mins => $4), true)",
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

    /// Gets ready for signing in to one of the person's own plans, or gives them more time. They
    /// choose one of their machines. If the plan has no login on its host yet, it gets another
    /// one there.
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
        if !lock_own(&mut change, by, CHATGPT, id).await? {
            return Ok(Err(Denied::Missing));
        }
        let leaving: bool = sqlx::query_scalar(
            "INSERT INTO plan_logins AS l (id, plan_id, agent_id, signing_in_until, new_sign_in)
             VALUES ($1, $2, $3, now() + make_interval(mins => $4), true)
             ON CONFLICT (plan_id, agent_id) DO UPDATE SET signing_in_until =
                 CASE WHEN l.signing_out THEN l.signing_in_until ELSE excluded.signing_in_until END,
                 new_sign_in = l.new_sign_in OR NOT l.signed_in
             RETURNING signing_out",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(agent)
        .bind(SIGN_IN_MINUTES)
        .fetch_one(&mut *change)
        .await?;
        if leaving {
            return Ok(Denied::unavailable(LEAVING));
        }
        change.commit().await?;
        self.hosts.sync(host);
        self.agents.look(host).await?;
        if let Err(error) = self.wake_one(by, id, host).await {
            // They are asked instead.
            tracing::warn!(%error, "can't wake an agent daemon to compare ChatGPT accounts");
        }
        Ok(Ok(()))
    }

    /// Has an agent daemon run that has a login of the plan on another host, so that it can say whose
    /// account that is when the person comes back from OpenAI. Without one that is online and has
    /// room, they are asked instead.
    async fn wake_one(&self, by: &SignedIn, plan: Uuid, host: Uuid) -> sqlx::Result<()> {
        let mut own = self.own_chatgpt(by).await?;
        own.retain(|one| one.plan_id == plan && one.host_id != host && one.can_vouch());
        // One that ended still knows it, but most likely the others are fine.
        own.sort_by_key(|one| !one.signed_in);
        for one in &own {
            if self.wake(by, one).await? {
                break;
            }
        }
        Ok(())
    }

    /// Has the agent daemon of a login run for a while, if its host is online and has room.
    async fn wake(&self, by: &SignedIn, one: &Own) -> sqlx::Result<bool> {
        let host = one.host_id;
        if !self.hosts.is_online(host) {
            return Ok(false);
        }
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        lock_host(&mut change, host).await?;
        if let Some(agent) = needs_agent(&mut change, host, by.user_id).await? {
            let direct = sqlx::query_scalar("SELECT backend = $2 FROM agents WHERE id = $1")
                .bind(one.agent_id)
                .bind(ACCOUNTS)
                .fetch_optional(&mut *change)
                .await?;
            let capacity = Capacity::measure(&mut change, &self.hosts, &[host]).await?;
            let refusal = capacity.agent_refusal(host, direct.unwrap_or(false), &agent);
            if refusal.is_some() {
                return Ok(false);
            }
        }
        // The person can get a link until the end of their time, which begins again then.
        sqlx::query(
            "UPDATE plan_logins SET awake_until = now() + make_interval(mins => $2) WHERE id = $1",
        )
        .bind(one.login_id)
        .bind(2 * SIGN_IN_MINUTES)
        .execute(&mut *change)
        .await?;
        change.commit().await?;
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(true)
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
    /// use. If they already had this account there, that one gets the new login instead. If the plan
    /// has a login on another computer, the daemon takes no other account, as far as it can tell.
    pub async fn finish_chatgpt(
        &self,
        by: &SignedIn,
        login: Uuid,
        address: &str,
    ) -> anyhow::Result<Result<Finished, Denied>> {
        let own = self.own_chatgpt(by).await?;
        let this = match own.iter().find(|one| one.login_id == login) {
            None => return Ok(Err(Denied::Missing)),
            Some(this) if this.signing_out => return Ok(Denied::unavailable(LEAVING)),
            Some(this) => this,
        };
        let agent = this.agent_id;
        let others = own
            .iter()
            .filter(|one| one.plan_id == this.plan_id && one.login_id != login && one.can_vouch());
        let others: Vec<&Own> = others.collect();
        let whose = self.ask_soon(&others, START_TIMEOUT, Whose::read).await?;
        let (whose, there) = whose.unzip();
        let body = json!({ "address": address, "whose": whose });
        let told: Told = match self.ask_chatgpt(agent, login, "finish", &body).await {
            Ok(told) => serde_json::from_value(told)?,
            Err(denied) => return Ok(Err(denied)),
        };
        if let Some(there) = there.filter(|_| told.another) {
            return Ok(Err(Denied::Unavailable(another_account(&there.machines))));
        }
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
        let compared = there.is_some() && told.compared;
        let unsure = same.is_none() && self.signed_in(by, this, compared).await?;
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
            unsure,
        }))
    }

    /// All logins that they have.
    async fn own_chatgpt(&self, by: &SignedIn) -> sqlx::Result<Vec<Own>> {
        sqlx::query_as(
            "SELECT login_id, p.plan_id, plan_name, host_id, p.agent_id, p.signing_out,
                 used, p.signed_in, l.unsure, p.unsure AS asks, ARRAY(
                     SELECT m.name FROM machines m JOIN runners r ON r.machine_id = m.id
                     WHERE m.host_id = p.host_id AND r.user_id = p.owner_id ORDER BY lower(m.name))
                     AS machines
             FROM usable_plans p JOIN plan_logins l ON l.id = login_id
             WHERE owner_id = $1 AND provider = 'chatgpt-plan' ORDER BY login_id",
        )
        .bind(by.user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Has the agent daemons find out whether two of the person's own plans are for the same
    /// account. They have to be sure of it.
    pub async fn compare_chatgpt(
        &self,
        by: &SignedIn,
        one: Uuid,
        other: Uuid,
    ) -> sqlx::Result<Result<(), Denied>> {
        let own = self.own_chatgpt(by).await?;
        let of = |plan: Uuid| -> Vec<&Own> {
            let of_plan = own.iter().filter(|own| {
                own.plan_id == plan
                    && own.signed_in
                    && own.can_vouch()
                    && self.hosts.is_online(own.host_id)
            });
            of_plan.collect()
        };
        let (ones, others) = (of(one), of(other));
        if ones.is_empty() || others.is_empty() {
            let of_both = |own: &&Own| own.plan_id == one || own.plan_id == other;
            let is_open = own.iter().filter(of_both).any(|own| own.asks);
            return Ok(Denied::unavailable(if is_open {
                STILL_OPEN
            } else {
                BOTH_ONLINE
            }));
        }
        for one in ones.iter().chain(&others) {
            self.wake(by, one).await?;
        }
        // Older daemons can't do one of the two, and a login that ended can't either.
        let compare = async {
            loop {
                for (from, to) in [(&ones, &others), (&others, &ones)] {
                    if let Ok((whose, _)) = self.ask_each(from, Whose::read).await
                        && let Some(same) = self.is_for(to, &whose).await
                    {
                        return same;
                    }
                }
                sleep(Duration::from_secs(1)).await;
            }
        };
        let same = timeout(COMPARE_TIMEOUT, compare).await;
        self.let_sleep(&[one, other]).await?;
        Ok(match same {
            Ok(true) => Ok(()),
            Ok(false) => Denied::unavailable(TWO_ACCOUNTS),
            Err(_) => Denied::unavailable(NOT_COMPARED),
        })
    }

    /// Nobody has to ask the agent daemons of these plans any more.
    async fn let_sleep(&self, plans: &[Uuid]) -> sqlx::Result<()> {
        sqlx::query("UPDATE plan_logins SET awake_until = NULL WHERE plan_id = ANY($1)")
            .bind(plans)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Saves that someone signed in, which the daemon says too in a moment. Returns whether only the
    /// person can tell that it is the same account as on their other computers. Looks for those
    /// now, because someone can sign in on two at the same time.
    async fn signed_in(&self, by: &SignedIn, own: &Own, compared: bool) -> sqlx::Result<bool> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        lock_own(&mut change, by, CHATGPT, own.plan_id).await?;
        let unsure: Option<bool> = sqlx::query_scalar(
            "UPDATE plan_logins l SET login = true, new_sign_in = false, unsure = NOT $2 AND EXISTS (
                 SELECT 1 FROM usable_plans o WHERE o.plan_id = l.plan_id AND o.login_id <> l.id
                     AND o.used AND NOT o.signing_out)
             WHERE id = $1 RETURNING unsure",
        )
        .bind(own.login_id)
        .bind(compared)
        .fetch_optional(&mut *change)
        .await?;
        change.commit().await?;
        self.let_sleep(&[own.plan_id]).await?;
        Ok(unsure.unwrap_or_default())
    }

    /// What the first daemon says that can, of those with these logins of one plan, and which login
    /// that is. Otherwise the daemons that are silent. One that is offline isn't asked.
    async fn ask_each<'a, T>(
        &self,
        logins: &[&'a Own],
        read: fn(&Value) -> Option<T>,
    ) -> Result<(T, &'a Own), Vec<Uuid>> {
        let mut silent = Vec::new();
        for one in logins {
            if !self.hosts.is_online(one.host_id) {
                continue;
            }
            match self.ask_about(one, "whose", &Value::Null).await {
                Some(told) => {
                    if let Some(told) = read(&told) {
                        return Ok((told, one));
                    }
                }
                None => silent.push(one.agent_id),
            }
        }
        Err(silent)
    }

    /// The same, but also waits for one that was woken and only starts now.
    async fn ask_soon<'a, T>(
        &self,
        logins: &[&'a Own],
        limit: Duration,
        read: fn(&Value) -> Option<T>,
    ) -> sqlx::Result<Option<(T, &'a Own)>> {
        let ask = async {
            loop {
                let silent = match self.ask_each(logins, read).await {
                    Ok(told) => return Ok(Some(told)),
                    Err(silent) => silent,
                };
                // Without room on its host, it wasn't woken.
                let query = "SELECT EXISTS (SELECT 1 FROM active_agents WHERE id = ANY($1))";
                let query = sqlx::query_scalar(query).bind(silent);
                let starts: bool = query.fetch_one(&self.pool).await?;
                if !starts {
                    return Ok(None);
                }
                sleep(Duration::from_secs(1)).await;
            }
        };
        timeout(limit, ask).await.unwrap_or(Ok(None))
    }

    /// Whether these logins of one plan are for this account, as the first daemon says that can.
    async fn is_for(&self, logins: &[&Own], whose: &Whose) -> Option<bool> {
        let body = json!({ "whose": whose });
        for one in logins {
            let told = self.ask_about(one, "is-for", &body).await;
            if let Some(same) = told.and_then(|told| told["same"].as_bool()) {
                return Some(same);
            }
        }
        None
    }

    /// Asks the agent daemon of a login something about its account. Returns null if it can't say
    /// that, such as an older one, and nothing if it doesn't answer.
    async fn ask_about(&self, one: &Own, what: &str, body: &Value) -> Option<Value> {
        if !self.hosts.is_online(one.host_id) {
            return None;
        }
        let path = format!("chatgpt/{}/{what}", one.login_id);
        let asked = self.agents.sign_in(one.agent_id, &path, body);
        let error = match timeout(WHOSE_TIMEOUT, asked).await {
            Ok(Ok(told)) => return Some(told),
            Ok(Err(error)) => error,
            Err(_) => anyhow!("it takes too long"),
        };
        let is_silent = !error.is::<Unwilling>();
        let error = format!("{error:#}");
        tracing::info!(agent = %one.agent_id, error, "can't ask whose ChatGPT account this is");
        (!is_silent).then_some(Value::Null)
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
