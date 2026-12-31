//! What agents used, as their daemons report it. A person controls their own daemon, so these
//! numbers may be wrong, and no person is limited by them. Only the bot in Slack is, whose daemons belong to nobody. They must not harm anyone else.

use std::collections::{HashMap, HashSet};

use anyhow::bail;
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    agent_models,
    history::lock_session,
    people::lock_owner,
    plans::{CLAUDE, is_plan},
};

/// The number of the last event that is counted of each log.
pub type Counted = HashMap<String, i64>;

/// The daemon stops before these.
const MOST_ITEMS: usize = 1000;
const MOST_LOGS: usize = 100;
/// Of one session, with its subagents.
const MOST_LOGS_EVER: usize = 2000;
const LONGEST_LOG: usize = 100;
/// The rest of a session's models count as unknown.
const MOST_MODELS: usize = 50;
/// Of all sessions that someone deleted.
const MOST_MODELS_OF_DELETED: usize = 500;
const LONGEST_MODEL: usize = 200;
/// Of one answer. Real ones are far below that.
const MOST_TOKENS: i64 = 1_000_000_000;
const MOST_COST: f64 = 10_000.0;
/// Where a day of a session stops counting. Pages can show numbers up to this exactly.
const LARGEST: i64 = (1 << 53) - 1;
/// Agents say something more often than that.
const LONGEST_WORK: Duration = Duration::days(2);

/// What a daemon says that the server hasn't counted yet.
#[derive(Deserialize)]
pub struct Portion {
    counted: Counted,
    used: Vec<Used>,
    worked: Vec<Worked>,
    tools: Vec<Tool>,
    /// Whether there is more to ask for.
    pub more: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Used {
    at: i64,
    connection: Option<Uuid>,
    /// Whether it was the Claude plan that has no ID in its daemon.
    plan: bool,
    model: Option<String>,
    input: i64,
    output: i64,
    reasoning: i64,
    cache_read: i64,
    cache_write: i64,
    cost: f64,
    unfinished: bool,
}

#[derive(Deserialize)]
struct Worked {
    from: i64,
    to: i64,
}

#[derive(Deserialize)]
struct Tool {
    at: i64,
    result: ToolResult,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum ToolResult {
    Ran,
    Failed,
    Refused,
}

impl Used {
    fn tokens(&self) -> [i64; 5] {
        [
            self.input,
            self.output,
            self.reasoning,
            self.cache_read,
            self.cache_write,
        ]
    }

    fn is_possible(&self) -> bool {
        let tokens = self.tokens();
        tokens.iter().all(|count| (0..=MOST_TOKENS).contains(count))
            && (0.0..=MOST_COST).contains(&self.cost)
    }
}

/// Days begin in this time zone from now on. Those that are counted stay as they are.
pub async fn set_time_zone(pool: &PgPool, name: &str) -> sqlx::Result<()> {
    let known = sqlx::query("SELECT 1 FROM pg_timezone_names WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await?;
    let zone = if known.is_some() {
        name
    } else {
        tracing::warn!(name, "SWARM_TIME_ZONE isn't a known time zone, using UTC");
        "UTC"
    };
    sqlx::query("UPDATE installation SET time_zone = $1")
        .bind(zone)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn counted(pool: &PgPool, session: Uuid) -> sqlx::Result<Counted> {
    let counted = sqlx::query_as("SELECT log, number FROM usage_counted WHERE session_id = $1")
        .bind(session)
        .fetch_all(pool)
        .await?;
    Ok(counted.into_iter().collect())
}

/// Adds up two rows of the same day.
macro_rules! merge_used {
    ($largest:literal) => {
        concat!(
            " ON CONFLICT (user_id, day, session_id, connection_id, provider, model) DO UPDATE SET
             answers = least(u.answers + excluded.answers, ",
            $largest,
            "),
             unfinished = least(u.unfinished + excluded.unfinished, ",
            $largest,
            "),
             input = least(u.input + excluded.input, ",
            $largest,
            "),
             output = least(u.output + excluded.output, ",
            $largest,
            "),
             reasoning = least(u.reasoning + excluded.reasoning, ",
            $largest,
            "),
             cache_read = least(u.cache_read + excluded.cache_read, ",
            $largest,
            "),
             cache_write = least(u.cache_write + excluded.cache_write, ",
            $largest,
            "),
             cost = CASE WHEN u.cost IS NULL THEN excluded.cost
                 ELSE u.cost + coalesce(excluded.cost, 0) END,
             unpriced = u.unpriced OR excluded.unpriced"
        )
    };
}

macro_rules! merge_activity {
    () => {
        " ON CONFLICT (user_id, day, session_id) DO UPDATE SET
             worked = u.worked + excluded.worked, waited = u.waited + excluded.waited,
             tools_ran = u.tools_ran + excluded.tools_ran,
             tools_failed = u.tools_failed + excluded.tools_failed,
             tools_refused = u.tools_refused + excluded.tools_refused"
    };
}

/// Keeps the numbers of a session that is about to be deleted, without anything that points to
/// it. Returns whether its daemon may have more to say.
pub async fn keep(change: &mut PgConnection, session: Uuid) -> sqlx::Result<bool> {
    end_wait(change, session).await?;
    // The limit of a channel in Slack still counts them.
    sqlx::query(
        "INSERT INTO slack_spent AS p (channel, day, tokens)
         SELECT channel, day,
             least(sum(input + output + reasoning + cache_read + cache_write), $2)::bigint
         FROM usage JOIN slack_threads USING (session_id) WHERE session_id = $1
         GROUP BY channel, day
         ON CONFLICT (channel, day) DO UPDATE SET tokens = least(p.tokens + excluded.tokens, $2)",
    )
    .bind(session)
    .bind(LARGEST)
    .execute(&mut *change)
    .await?;
    sqlx::query(concat!(
        "WITH gone AS (DELETE FROM usage WHERE session_id = $1 RETURNING *)
         INSERT INTO usage AS u (user_id, session_id, day, connection_id, provider, model,
             answers, unfinished, input, output, reasoning, cache_read, cache_write, cost,
             unpriced)
         SELECT user_id, NULL, day, connection_id, provider, model, answers, unfinished, input,
             output, reasoning, cache_read, cache_write, cost, unpriced FROM gone",
        merge_used!("$2")
    ))
    .bind(session)
    .bind(LARGEST)
    .execute(&mut *change)
    .await?;
    sqlx::query(concat!(
        "WITH gone AS (DELETE FROM usage_activity WHERE session_id = $1 RETURNING *)
         INSERT INTO usage_activity AS u (user_id, session_id, day, worked, waited, tools_ran,
             tools_failed, tools_refused)
         SELECT user_id, NULL, day, worked, waited, tools_ran, tools_failed, tools_refused
         FROM gone",
        merge_activity!()
    ))
    .bind(session)
    .execute(&mut *change)
    .await?;
    // An agent that was active in the last 15 minutes may have used what nobody told the server
    // yet, such as for a title. The log of the session itself is always counted last.
    sqlx::query_scalar(
        "SELECT NOT lost AND (
             a.reported = 'running' AND s.id IN (SELECT id FROM active_sessions)
             OR coalesce((SELECT max(source) FROM session_entries WHERE session_id = s.id), 0)
                 > coalesce((SELECT number FROM usage_counted
                     WHERE session_id = s.id AND log = 'ses_' || s.id), 0)) IS TRUE
         FROM sessions s JOIN agents a ON a.id = agent_id WHERE s.id = $1",
    )
    .bind(session)
    .fetch_optional(change)
    .await
    .map(|uncounted| uncounted.unwrap_or(false))
}

/// Counts what was used with one plan for another one from now on. If there is an agent daemon, only
/// what its sessions used. A session can have used both on the same day.
pub async fn count_for(
    change: &mut PgConnection,
    old: Uuid,
    new: Uuid,
    agent: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(concat!(
        "WITH moved AS (DELETE FROM usage WHERE connection_id = $1 AND ($3::uuid IS NULL
             OR session_id IN (SELECT id FROM sessions WHERE agent_id = $3)) RETURNING *)
         INSERT INTO usage AS u (user_id, session_id, day, connection_id, provider, model,
             answers, unfinished, input, output, reasoning, cache_read, cache_write, cost,
             unpriced)
         SELECT user_id, session_id, day, $2, provider, model, answers, unfinished, input,
             output, reasoning, cache_read, cache_write, cost, unpriced FROM moved",
        merge_used!("$4")
    ))
    .bind(old)
    .bind(new)
    .bind(agent)
    .bind(LARGEST)
    .execute(change)
    .await?;
    Ok(())
}

/// Adds a portion that a daemon sent after what was counted `before`. All of it or nothing, so
/// that asking again can't count it twice. What a deleted session used counts without it.
pub async fn add(
    pool: &PgPool,
    owner: Uuid,
    agent: Uuid,
    session: Uuid,
    before: &Counted,
    portion: Portion,
    deleted: bool,
) -> anyhow::Result<()> {
    let Portion {
        counted,
        used,
        worked,
        tools,
        ..
    } = portion;
    if [used.len(), worked.len(), tools.len()].map(|count| count > MOST_ITEMS) != [false; 3]
        || counted.len() > MOST_LOGS
    {
        bail!("it sent too much usage at once");
    }
    let mut change = pool.begin().await?;
    lock_owner(&mut change, owner).await?;
    if !deleted && !lock_session(&mut change, session).await? {
        return Ok(());
    }
    let since = if deleted {
        "SELECT began_at FROM deleted_sessions WHERE id = $1 AND agent_id = $2
             AND began_at IS NOT NULL FOR UPDATE"
    } else {
        "SELECT created_at FROM sessions WHERE id = $1 AND agent_id = $2"
    };
    let since: Option<OffsetDateTime> = sqlx::query_scalar(since)
        .bind(session)
        .bind(agent)
        .fetch_optional(&mut *change)
        .await?;
    let Some(since) = since else {
        return Ok(());
    };
    count(&mut change, agent, session, before, &counted).await?;

    let possible = used.len();
    let used: Vec<Used> = used.into_iter().filter(Used::is_possible).collect();
    if used.len() < possible {
        tracing::warn!(%agent, "an agent daemon reported impossible usage, leaving that out");
    }
    // The clock of the host can be wrong.
    let period = (since, OffsetDateTime::now_utc().max(since));
    let row = (!deleted).then_some(session);
    add_used(&mut change, owner, agent, row, period, used).await?;
    add_activity(&mut change, owner, row, period, &worked, &tools).await?;
    change.commit().await?;
    Ok(())
}

/// Moves on in the logs, unless someone else did so since.
async fn count(
    change: &mut PgConnection,
    agent: Uuid,
    session: Uuid,
    before: &Counted,
    after: &Counted,
) -> anyhow::Result<()> {
    let now: Vec<(String, i64)> =
        sqlx::query_as("SELECT log, number FROM usage_counted WHERE session_id = $1")
            .bind(session)
            .fetch_all(&mut *change)
            .await?;
    let now: Counted = now.into_iter().collect();
    if now != *before {
        bail!("its usage was counted in the meantime");
    }
    let is_new = |log: &&String| !now.contains_key(*log);
    if now.len() + after.keys().filter(is_new).count() > MOST_LOGS_EVER {
        bail!("it has too many subagents to count");
    }
    for (log, number) in after {
        if log.is_empty() || log.len() > LONGEST_LOG || log.chars().any(char::is_control) {
            bail!("it sent an impossible log");
        }
        if *number <= now.get(log).copied().unwrap_or(0) {
            bail!("it went back in a log");
        }
    }
    let (logs, numbers): (Vec<&str>, Vec<i64>) =
        after.iter().map(|(log, number)| (&**log, *number)).unzip();
    sqlx::query(
        "INSERT INTO usage_counted (session_id, agent_id, log, number)
         SELECT $1, $2, log, number FROM unnest($3::text[], $4::bigint[]) AS new (log, number)
         ON CONFLICT (session_id, log) DO UPDATE SET number = excluded.number",
    )
    .bind(session)
    .bind(agent)
    .bind(logs)
    .bind(numbers)
    .execute(change)
    .await?;
    Ok(())
}

type Period = (OffsetDateTime, OffsetDateTime);

fn time_in((since, until): Period, milliseconds: i64) -> OffsetDateTime {
    let nanoseconds = i128::from(milliseconds) * 1_000_000;
    let time = OffsetDateTime::from_unix_timestamp_nanos(nanoseconds).unwrap_or(until);
    time.clamp(since, until)
}

async fn add_used(
    change: &mut PgConnection,
    owner: Uuid,
    agent: Uuid,
    session: Option<Uuid>,
    period: Period,
    used: Vec<Used>,
) -> sqlx::Result<()> {
    if used.is_empty() {
        return Ok(());
    }
    // What the daemon calls it, and what it counts for. For a plan, the daemon only knows its own
    // login. Numbers of one that is gone still say what it was.
    let known: Vec<(Uuid, Uuid, String, bool)> = sqlx::query_as(
        "WITH logins AS (
             SELECT l.id, plan_id, provider, NOT own_folder AS without_id
             FROM plan_logins l JOIN ai_connections c ON c.id = plan_id WHERE agent_id = $3
             UNION ALL SELECT id, plan_id, provider, false FROM former_logins f
             WHERE agent_id = $3 AND NOT EXISTS (SELECT 1 FROM plan_logins l WHERE l.id = f.id))
         SELECT * FROM logins
         UNION SELECT id, id, provider, false FROM ai_connections
         WHERE owner_id = $1 AND provider NOT IN ('claude-plan', 'chatgpt-plan')
         UNION SELECT connection_id, connection_id, provider, false FROM usage
         WHERE user_id = $1 AND connection_id = ANY($2) AND provider IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM ai_connections WHERE id = connection_id)
             AND NOT EXISTS (SELECT 1 FROM logins WHERE id = connection_id)",
    )
    .bind(owner)
    .bind(
        used.iter()
            .filter_map(|one| one.connection)
            .collect::<Vec<_>>(),
    )
    .bind(agent)
    .fetch_all(&mut *change)
    .await?;
    // The daemon has no ID for this Claude login, but there is only one like that.
    let plan = known.iter().find(|(.., without_id)| *without_id);
    let plan = plan.map(|(_, plan, ..)| *plan);
    let known: HashMap<Uuid, (Uuid, String)> = known
        .into_iter()
        .map(|(id, connection, provider, _)| (id, (connection, provider)))
        .collect();
    let most_models = if session.is_some() {
        MOST_MODELS
    } else {
        MOST_MODELS_OF_DELETED
    };
    let models: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT model FROM usage
         WHERE user_id = $1 AND session_id IS NOT DISTINCT FROM $2 AND model IS NOT NULL",
    )
    .bind(owner)
    .bind(session)
    .fetch_all(&mut *change)
    .await?;
    let mut models: HashSet<String> = models.into_iter().collect();
    let mut model = |name: &Option<String>| {
        let name = name.as_deref()?;
        if name.is_empty() || name.len() > LONGEST_MODEL || name.chars().any(char::is_control) {
            return None;
        }
        if !models.contains(name) {
            if models.len() >= most_models {
                return None;
            }
            models.insert(name.to_owned());
        }
        Some(name.to_owned())
    };

    // One list for each column.
    let mut times = Vec::new();
    let (mut connections, mut services, mut names) = (Vec::new(), Vec::new(), Vec::new());
    let (mut costs, mut unfinished) = (Vec::new(), Vec::new());
    let mut unpriced = Vec::new();
    let mut tokens: [Vec<i64>; 5] = Default::default();
    for one in &used {
        let (connection, provider) = if one.plan {
            (plan, Some(CLAUDE))
        } else {
            let known = one.connection.and_then(|id| known.get(&id));
            known.map_or((None, None), |(connection, provider)| {
                (Some(*connection), Some(&**provider))
            })
        };
        times.push(time_in(period, one.at));
        connections.push(connection);
        services.push(provider);
        names.push(model(&one.model));
        // OpenCode has 0 for models without a price. Plans aren't billed like that, and nobody
        // bills for shared models.
        let is_free = provider.is_some_and(|one| is_plan(one) || one == agent_models::PROVIDER);
        let cost = (one.cost > 0.0 && !is_free).then_some(one.cost);
        let has_tokens = one.tokens().iter().any(|count| *count > 0);
        costs.push(cost);
        unpriced.push(has_tokens && cost.is_none() && !is_free);
        unfinished.push(one.unfinished);
        for (column, count) in tokens.iter_mut().zip(one.tokens()) {
            column.push(count);
        }
    }
    let [input, output, reasoning, cache_read, cache_write] = tokens;
    sqlx::query(concat!(
        "INSERT INTO usage AS u (user_id, session_id, day, connection_id, provider, model,
             answers, unfinished, input, output, reasoning, cache_read, cache_write, cost,
             unpriced)
         SELECT $1, $2, (at AT TIME ZONE time_zone)::date AS day, connection, service, name,
             count(*) FILTER (WHERE NOT early), count(*) FILTER (WHERE early),
             sum(input)::bigint, sum(output)::bigint, sum(reasoning)::bigint,
             sum(cache_read)::bigint, sum(cache_write)::bigint, sum(cost), bool_or(unpriced)
         FROM installation, unnest($3::timestamptz[], $4::uuid[], $5::text[], $6::text[],
             $7::boolean[], $8::bigint[], $9::bigint[], $10::bigint[], $11::bigint[],
             $12::bigint[], $13::double precision[], $14::boolean[])
             AS new (at, connection, service, name, early, input, output, reasoning, cache_read,
                 cache_write, cost, unpriced)
         GROUP BY day, connection, service, name ORDER BY day, connection, service, name",
        merge_used!("$15")
    ))
    .bind(owner)
    .bind(session)
    .bind(times)
    .bind(connections)
    .bind(services)
    .bind(names)
    .bind(unfinished)
    .bind(input)
    .bind(output)
    .bind(reasoning)
    .bind(cache_read)
    .bind(cache_write)
    .bind(costs)
    .bind(unpriced)
    .bind(LARGEST)
    .execute(change)
    .await?;
    Ok(())
}

async fn add_activity(
    change: &mut PgConnection,
    owner: Uuid,
    session: Option<Uuid>,
    period: Period,
    worked: &[Worked],
    tools: &[Tool],
) -> sqlx::Result<()> {
    if worked.is_empty() && tools.is_empty() {
        return Ok(());
    }
    let until: Vec<_> = worked.iter().map(|one| time_in(period, one.to)).collect();
    let from = worked.iter().zip(&until);
    let from: Vec<_> = from
        .map(|(one, until)| time_in(period, one.from).max(*until - LONGEST_WORK))
        .collect();
    let used: Vec<_> = tools.iter().map(|one| time_in(period, one.at)).collect();
    let is = |result: ToolResult| {
        tools
            .iter()
            .map(|one| one.result == result)
            .collect::<Vec<_>>()
    };
    sqlx::query(concat!(
        "INSERT INTO usage_activity AS u
             (user_id, session_id, day, worked, tools_ran, tools_failed, tools_refused)
         SELECT $1, $2, day, sum(worked)::bigint, sum(ran)::bigint, sum(failed)::bigint,
             sum(refused)::bigint
         FROM (
             SELECT day, milliseconds AS worked, 0 AS ran, 0 AS failed, 0 AS refused
             FROM unnest($3::timestamptz[], $4::timestamptz[]) AS new (since, until),
                 days_between(since, until)
             UNION ALL
             SELECT (at AT TIME ZONE time_zone)::date, 0, (NOT refused)::int, failed::int,
                 refused::int
             FROM installation, unnest($5::timestamptz[], $6::boolean[], $7::boolean[])
                 AS new (at, failed, refused)
         ) AS parts
         GROUP BY day ORDER BY day",
        merge_activity!()
    ))
    .bind(owner)
    .bind(session)
    .bind(from)
    .bind(until)
    .bind(used)
    .bind(is(ToolResult::Failed))
    .bind(is(ToolResult::Refused))
    .execute(change)
    .await?;
    Ok(())
}

/// Counts how long the agent waits for its owner. Call this after a question came or went in a
/// session that is locked. Several questions at once are one wait.
pub async fn wait(change: &mut PgConnection, session: Uuid) -> sqlx::Result<()> {
    let waits = sqlx::query(
        "SELECT 1 FROM session_questions WHERE session_id = $1 AND answer IS NULL LIMIT 1",
    )
    .bind(session)
    .fetch_optional(&mut *change)
    .await?;
    if waits.is_some() {
        sqlx::query(
            "UPDATE sessions SET waiting_since = now() WHERE id = $1 AND waiting_since IS NULL",
        )
        .bind(session)
        .execute(change)
        .await?;
        return Ok(());
    }
    end_wait(change, session).await
}

async fn end_wait(change: &mut PgConnection, session: Uuid) -> sqlx::Result<()> {
    sqlx::query(concat!(
        "WITH waited AS (
             SELECT owner_id, waiting_since FROM sessions
             WHERE id = $1 AND waiting_since IS NOT NULL
         ), over AS (
             UPDATE sessions SET waiting_since = NULL WHERE id = $1 AND waiting_since IS NOT NULL
         )
         INSERT INTO usage_activity AS u (user_id, session_id, day, waited)
         SELECT owner_id, $1, day, milliseconds
         FROM waited, days_between(waiting_since, now()) ORDER BY day",
        merge_activity!()
    ))
    .bind(session)
    .execute(change)
    .await?;
    Ok(())
}
