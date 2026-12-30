//! What people see of their own usage, and nobody else.

use serde::Serialize;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::totals::Used;

/// Longer tables say that they leave something out.
const MOST_ROWS: usize = 100;
const MOST_EXPORTED: i64 = 200_000;
const HOUR: i64 = 60 * 60 * 1000;

/// Everything that someone used in some days, up to today. Time and tools have rows of their
/// own, because no model or connection belongs to them.
const MINE: &str = "
    WITH parts AS (
        SELECT day, session_id, true AS answered, connection_id, provider,
            shown_model(user_id, model) AS model, answers,
            unfinished, input, output, reasoning, cache_read, cache_write, cost, unpriced,
            0 AS worked, 0 AS waited, 0 AS tools_ran, 0 AS tools_failed, 0 AS tools_refused
        FROM usage WHERE user_id = $1
        UNION ALL
        SELECT day, session_id, false, NULL, NULL, NULL, 0, 0, 0, 0, 0, 0, 0, NULL, false,
            worked, waited, tools_ran, tools_failed, tools_refused
        FROM usage_activity WHERE user_id = $1
    ), mine AS (
        SELECT parts.*, coalesce(parts.provider, 'unknown') AS service, c.name AS connection,
            coalesce(s.id::text, 'deleted') AS session, title, repository,
            coalesce(m.name, machine_name) AS machine
        FROM installation, parts LEFT JOIN sessions s ON s.id = session_id
            LEFT JOIN machines m ON m.id = machine_id
            LEFT JOIN ai_connections c ON c.id = connection_id
        WHERE day BETWEEN (now() AT TIME ZONE time_zone)::date - $2 + 1
            AND (now() AT TIME ZONE time_zone)::date
    )";

/// The numbers of some rows, up to the largest one that pages can show exactly.
const USED: &str = "
    least(coalesce(sum(input), 0), 9007199254740991)::bigint AS input,
    least(coalesce(sum(output), 0), 9007199254740991)::bigint AS output,
    least(coalesce(sum(reasoning), 0), 9007199254740991)::bigint AS reasoning,
    least(coalesce(sum(cache_read), 0), 9007199254740991)::bigint AS cache_read,
    least(coalesce(sum(cache_write), 0), 9007199254740991)::bigint AS cache_write,
    sum(cost) AS cost, coalesce(bool_or(unpriced), false) AS unpriced";
const SUMS: &str = "
    least(coalesce(sum(answers), 0), 9007199254740991)::bigint AS answers,
    least(coalesce(sum(unfinished), 0), 9007199254740991)::bigint AS unfinished,
    least(coalesce(sum(worked), 0), 9007199254740991)::bigint AS worked,
    least(coalesce(sum(waited), 0), 9007199254740991)::bigint AS waited,
    least(coalesce(sum(tools_ran), 0), 9007199254740991)::bigint AS tools_ran,
    least(coalesce(sum(tools_failed), 0), 9007199254740991)::bigint AS tools_failed,
    least(coalesce(sum(tools_refused), 0), 9007199254740991)::bigint AS tools_refused";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnUsage {
    /// The first and the last day, which is today.
    from: String,
    to: String,
    time_zone: String,
    total: Sums,
    stands_out: Vec<Fact>,
    /// The latest first. All others begin with those that used most.
    days: Vec<Row>,
    models: Vec<Row>,
    connections: Vec<Row>,
    machines: Vec<Row>,
    repositories: Vec<Row>,
    sessions: Vec<Row>,
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Sums {
    #[serde(flatten)]
    #[sqlx(flatten)]
    used: Used,
    answers: i64,
    /// Answers that ended early. What they used isn't known.
    unfinished: i64,
    /// In milliseconds. Working includes waiting.
    worked: i64,
    waited: i64,
    tools_ran: i64,
    /// Among those that ran.
    tools_failed: i64,
    tools_refused: i64,
}

/// One line of a table.
#[derive(Serialize, sqlx::FromRow)]
struct Row {
    /// What tells it apart: a session or connection, or an AI service. `deleted` stands for all
    /// deleted sessions, and `removed` for all removed connections of an AI service.
    id: Option<String>,
    name: Option<String>,
    /// The AI service of a connection.
    of: Option<String>,
    #[serde(flatten)]
    #[sqlx(flatten)]
    sums: Sums,
}

/// What one session used so far.
#[derive(Serialize, sqlx::FromRow)]
pub struct SessionUsage {
    #[serde(flatten)]
    #[sqlx(flatten)]
    used: Used,
    /// Whether a plan is part of it, which has no cost.
    plan: bool,
}

/// Something that stands out. These only state what happened.
#[derive(Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Fact {
    /// More than three times as much as on the usual day.
    Day {
        day: String,
        tokens: i64,
        usual: i64,
    },
    /// More than half of all tokens.
    Session {
        id: String,
        title: String,
        tokens: i64,
        all: i64,
    },
    Tools {
        failed: i64,
        ran: i64,
    },
    /// The agents waited for longer than they worked.
    Waited {
        waited: i64,
        worked: i64,
    },
    /// A Claude plan can't be used until then.
    Limit {
        plan: String,
        /// The person's own machines on that computer. They don't know its host.
        machines: Vec<String>,
        #[serde(with = "time::serde::rfc3339")]
        until: OffsetDateTime,
    },
}

/// How to group one of the tables.
struct Table {
    id: &'static str,
    name: &'static str,
    of: &'static str,
    /// Time and tools have no model or connection.
    only_answers: bool,
}

impl Table {
    const fn new(id: &'static str, name: &'static str, of: &'static str) -> Self {
        Self {
            id,
            name,
            of,
            only_answers: false,
        }
    }

    const fn of_answers(self) -> Self {
        Self {
            only_answers: true,
            ..self
        }
    }

    async fn read(
        self,
        change: &mut PgConnection,
        person: Uuid,
        days: i32,
    ) -> sqlx::Result<Vec<Row>> {
        let Self {
            id,
            name,
            of,
            only_answers,
        } = self;
        // Nothing in here comes from anyone.
        let sql = format!(
            "{MINE} SELECT {id} AS id, {name} AS name, {of} AS of, {USED}, {SUMS} FROM mine
             WHERE answered OR NOT {only_answers} GROUP BY 1, 2, 3
             ORDER BY sum(input::numeric + output + reasoning + cache_read + cache_write) DESC,
                 1, 2, 3 LIMIT $3"
        );
        sqlx::query_as(AssertSqlSafe(sql))
            .bind(person)
            .bind(days)
            // One more, to tell that there are more.
            .bind(i64::try_from(MOST_ROWS + 1).unwrap_or(i64::MAX))
            .fetch_all(change)
            .await
    }
}

pub async fn read(pool: &PgPool, person: Uuid, days: i32) -> sqlx::Result<OwnUsage> {
    let mut change = pool.begin().await?;
    // So that all tables have the same numbers.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *change)
        .await?;
    let (from, to, time_zone) = sqlx::query_as(
        "SELECT (today - $1 + 1)::text, today::text, time_zone
         FROM installation, LATERAL (SELECT (now() AT TIME ZONE time_zone)::date AS today) AS t",
    )
    .bind(days)
    .fetch_one(&mut *change)
    .await?;
    let total: Sums = sqlx::query_as(AssertSqlSafe(format!(
        "{MINE} SELECT {USED}, {SUMS} FROM mine"
    )))
    .bind(person)
    .bind(days)
    .fetch_one(&mut *change)
    .await?;
    let day = Table::new("NULL", "day::text", "NULL");
    let model = Table::new("service", "model", "NULL").of_answers();
    // Without their names, nobody could tell the removed ones of an AI service apart.
    let id = "CASE WHEN connection_id IS NOT NULL AND connection IS NULL THEN 'removed'
         ELSE connection_id::text END";
    let connection = Table::new(id, "connection", "service").of_answers();
    let machine = Table::new("nullif(session, session_id::text)", "machine", "NULL");
    let repository = Table::new("nullif(session, session_id::text)", "repository", "NULL");
    let session = Table::new("session", "title", "NULL");
    let mut days_read = day.read(&mut change, person, days).await?;
    days_read.sort_by(|one, other| other.name.cmp(&one.name));
    let sessions = session.read(&mut change, person, days).await?;
    let limits: Vec<(String, Vec<String>, OffsetDateTime)> = sqlx::query_as(
        "SELECT plan_name, ARRAY(
             SELECT m.name FROM machines m JOIN runners r ON r.machine_id = m.id
             WHERE m.host_id = p.host_id AND r.user_id = p.owner_id ORDER BY lower(m.name)),
             limited_until FROM usable_plans p
         WHERE owner_id = $1 AND limited_until IS NOT NULL ORDER BY limited_until DESC LIMIT 1",
    )
    .bind(person)
    .fetch_all(&mut *change)
    .await?;
    let mut stands_out = facts(&total, &days_read, &sessions);
    stands_out.extend(
        limits
            .into_iter()
            .map(|(plan, machines, until)| Fact::Limit {
                plan,
                machines,
                until,
            }),
    );
    Ok(OwnUsage {
        from,
        to,
        time_zone,
        stands_out,
        models: model.read(&mut change, person, days).await?,
        connections: connection.read(&mut change, person, days).await?,
        machines: machine.read(&mut change, person, days).await?,
        repositories: repository.read(&mut change, person, days).await?,
        days: days_read,
        sessions,
        total,
    })
}

/// For the owner of the session, and nobody else.
pub async fn of_session(pool: &PgPool, session: Uuid) -> sqlx::Result<SessionUsage> {
    let sql = format!(
        "SELECT {USED}, coalesce(bool_or(provider IN ('claude-plan', 'chatgpt-plan')), false) AS plan
         FROM usage WHERE session_id = $1"
    );
    sqlx::query_as(AssertSqlSafe(sql))
        .bind(session)
        .fetch_one(pool)
        .await
}

/// At most one of each kind. With only a little usage, everything would stand out.
fn facts(total: &Sums, days: &[Row], sessions: &[Row]) -> Vec<Fact> {
    let mut facts = Vec::new();
    let mut active: Vec<i64> = days
        .iter()
        .map(Row::tokens)
        .filter(|all| *all > 0)
        .collect();
    active.sort_unstable();
    if active.len() >= 7 {
        let middle = active.len() / 2;
        let usual = if active.len().is_multiple_of(2) {
            (active[middle - 1] + active[middle]) / 2
        } else {
            active[middle]
        };
        let most = days.iter().max_by_key(|day| day.tokens());
        if let Some(most) = most.filter(|day| day.tokens() > usual.saturating_mul(3)) {
            facts.push(Fact::Day {
                day: most.name.clone().unwrap_or_default(),
                tokens: most.tokens(),
                usual,
            });
        }
    }
    let all = total.used.tokens();
    let mut known = sessions
        .iter()
        .filter(|one| one.id.as_deref() != Some("deleted"));
    if known.clone().count() >= 5
        && let Some(most) = known.next().filter(|one| one.tokens() > all / 2)
    {
        facts.push(Fact::Session {
            id: most.id.clone().unwrap_or_default(),
            title: most.name.clone().unwrap_or_default(),
            tokens: most.tokens(),
            all,
        });
    }
    let Sums {
        worked,
        waited,
        tools_ran: ran,
        tools_failed: failed,
        ..
    } = *total;
    if ran >= 20 && failed > ran / 4 {
        facts.push(Fact::Tools { failed, ran });
    }
    let worked = (worked - waited).max(0);
    if waited >= HOUR && waited > worked {
        facts.push(Fact::Waited { waited, worked });
    }
    facts
}

impl Row {
    fn tokens(&self) -> i64 {
        self.sums.used.tokens()
    }
}

/// All of it as a table for other programs.
pub async fn export(pool: &PgPool, person: Uuid, days: i32) -> sqlx::Result<String> {
    #[derive(sqlx::FromRow)]
    struct Line {
        names: Vec<Option<String>>,
        numbers: Vec<String>,
    }
    let sql = format!(
        "{MINE} SELECT ARRAY[day::text, CASE session WHEN 'deleted' THEN 'Deleted sessions'
                 ELSE title END, repository, machine,
                 CASE WHEN answered THEN service END, connection, model] AS names,
             ARRAY[answers, unfinished, input, output, reasoning, cache_read, cache_write,
                 worked / 1000, waited / 1000, tools_ran, tools_failed, tools_refused]::text[]
                 || coalesce(cost::numeric::text, '')
                 || CASE WHEN unpriced THEN 'yes' ELSE '' END AS numbers
         FROM mine ORDER BY day, session, answered DESC, service, connection_id, model LIMIT $3"
    );
    let lines: Vec<Line> = sqlx::query_as(AssertSqlSafe(sql))
        .bind(person)
        .bind(days)
        .bind(MOST_EXPORTED)
        .fetch_all(pool)
        .await?;
    let mut text = String::from(
        "Day,Session,Repository,Machine,AI service,AI connection,Model,Answers,\
         Answers that ended early,Input tokens,Output tokens,Reasoning tokens,\
         Tokens read from cache,Tokens written to cache,Seconds worked,Seconds waited,\
         Tools that ran,Tools that failed,Tools refused,Estimated cost in US dollars,\
         Has no known price\r\n",
    );
    for Line { names, numbers } in lines {
        let names = names.iter().map(|name| field(name.as_deref()));
        let all: Vec<String> = names.chain(numbers).collect();
        text.push_str(&all.join(","));
        text.push_str("\r\n");
    }
    Ok(text)
}

/// Programs for tables would run a name that begins like a formula.
fn field(text: Option<&str>) -> String {
    let text = text.unwrap_or_default();
    let is_formula = text
        .trim_start()
        .starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
        || text.starts_with(['\t', '\r', '\n']);
    let harmless = if is_formula { "'" } else { "" };
    format!("\"{harmless}{}\"", text.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sums(tokens: i64) -> Sums {
        Sums {
            used: Used::of(tokens),
            answers: 1,
            unfinished: 0,
            worked: 0,
            waited: 0,
            tools_ran: 0,
            tools_failed: 0,
            tools_refused: 0,
        }
    }

    fn rows(tokens: &[i64]) -> Vec<Row> {
        let row = |(n, tokens): (usize, &i64)| Row {
            id: Some(n.to_string()),
            name: Some(format!("name {n}")),
            of: None,
            sums: sums(*tokens),
        };
        tokens.iter().enumerate().map(row).collect()
    }

    #[test]
    fn only_what_is_unusual_stands_out() {
        let none = |total: Sums, days: &[i64], sessions: &[i64]| {
            assert_eq!(facts(&total, &rows(days), &rows(sessions)), []);
        };
        none(sums(0), &[], &[]);
        // Too few days or sessions, and not more than three times or half.
        none(sums(900), &[1, 1, 1, 1, 1, 900], &[800, 1, 1, 1]);
        none(
            sums(100),
            &[10, 10, 10, 10, 30, 10, 10],
            &[50, 20, 10, 10, 10],
        );
        let days = rows(&[10, 0, 10, 10, 41, 10, 10, 12]);
        let day = facts(&sums(103), &days, &[]);
        let expected = Fact::Day {
            day: "name 4".into(),
            tokens: 41,
            usual: 10,
        };
        assert_eq!(day, [expected]);
        let sessions = rows(&[51, 20, 10, 10, 9]);
        let session = facts(&sums(100), &[], &sessions);
        assert!(matches!(
            &session[..],
            [Fact::Session {
                tokens: 51,
                all: 100,
                ..
            }]
        ));
        // All deleted ones together aren't one session.
        let mut deleted = rows(&[60, 10, 10, 10, 5, 5]);
        deleted[0].id = Some("deleted".into());
        assert_eq!(facts(&sums(100), &[], &deleted), []);
    }

    #[test]
    fn tools_and_waiting_stand_out() {
        let with = |ran, failed, worked, waited| Sums {
            tools_ran: ran,
            tools_failed: failed,
            worked,
            waited,
            ..sums(1)
        };
        assert_eq!(facts(&with(19, 19, HOUR, HOUR - 1), &[], &[]), []);
        assert_eq!(facts(&with(20, 5, 4 * HOUR, 2 * HOUR), &[], &[]), []);
        let found = facts(&with(20, 6, 3 * HOUR, 2 * HOUR), &[], &[]);
        let waited = Fact::Waited {
            waited: 2 * HOUR,
            worked: HOUR,
        };
        assert_eq!(found, [Fact::Tools { failed: 6, ran: 20 }, waited]);
    }

    #[test]
    fn names_are_never_formulas() {
        assert_eq!(field(None), "\"\"");
        assert_eq!(
            field(Some("Say \"hi\", then go")),
            "\"Say \"\"hi\"\", then go\""
        );
        for text in ["=1+1", "+1", "-1", "@A1", " =1", "\t=1", "\r=1", "＝1"] {
            assert_eq!(field(Some(text)), format!("\"'{text}\""));
        }
    }
}
