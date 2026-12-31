//! What administrators see of people's usage: totals for each person by day, AI service and
//! model, and nothing else. Everyone sees the same about themselves, from the same query.
//!
//! Only days that are over in every time zone are in here, so their numbers are final. Someone
//! who watches a day grow would learn when a person works. With only the server's time zone, that
//! could still happen right after midnight, or by choosing another one during a day.

use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

/// Administrators can go back this far.
pub const MOST_DAYS: i32 = 90;

/// All that anyone may add here is in ADR 0028.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    /// The first and the last day, both included.
    from: String,
    to: String,
    time_zone: String,
    days: Vec<Day>,
    bots: Vec<BotTotal>,
}

/// What a bot of this person used in the same days.
#[derive(Serialize)]
struct BotTotal {
    name: String,
    #[serde(flatten)]
    used: Used,
}

/// What one person used on one day, with one model of one AI service.
#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Day {
    #[serde(skip)]
    user_id: Uuid,
    day: String,
    /// A service under a person's own address is only `other`.
    service: String,
    /// Missing for those, if nobody knows, and for those that someone used least of very many.
    model: Option<String>,
    #[serde(flatten)]
    #[sqlx(flatten)]
    used: Used,
}

#[derive(Clone, Default, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Used {
    input: i64,
    output: i64,
    reasoning: i64,
    cache_read: i64,
    cache_write: i64,
    /// An estimate in US dollars.
    cost: Option<f64>,
    /// Whether some of this has no known price, which the cost leaves out.
    unpriced: bool,
}

/// One line of the list of everyone.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonTotal {
    id: Uuid,
    username: String,
    /// Whether it is someone's bot, which has no page like a person.
    bot: bool,
    #[serde(flatten)]
    used: Used,
}

/// The largest number that pages can show exactly. People can fake their own numbers, and
/// that may not break a page for anyone else.
const LARGEST: i64 = (1 << 53) - 1;

impl Used {
    pub fn tokens(&self) -> i64 {
        self.input + self.output + self.reasoning + self.cache_read + self.cache_write
    }

    #[cfg(test)]
    pub fn of(input: i64) -> Self {
        Self {
            input,
            ..Self::default()
        }
    }

    fn add(&mut self, other: &Self) {
        let add = |sum: &mut i64, more: i64| *sum = sum.saturating_add(more).min(LARGEST);
        add(&mut self.input, other.input);
        add(&mut self.output, other.output);
        add(&mut self.reasoning, other.reasoning);
        add(&mut self.cache_read, other.cache_read);
        add(&mut self.cache_write, other.cache_write);
        if let Some(cost) = other.cost {
            *self.cost.get_or_insert_default() += cost;
        }
        self.unpriced |= other.unpriced;
    }
}

/// What administrators see about one person.
pub async fn of(pool: &PgPool, person: Uuid, days: i32) -> sqlx::Result<Totals> {
    let (from, to, time_zone) = sqlx::query_as(
        "SELECT (today - $1)::text, (today - 1)::text, time_zone
         FROM installation, (SELECT (now() AT TIME ZONE 'Etc/GMT+12')::date AS today) AS last_place",
    )
    .bind(days)
    .fetch_one(pool)
    .await?;
    let mut bots = Vec::new();
    let of_person: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM bots WHERE owner_id = $1 ORDER BY lower(name), id")
            .bind(person)
            .fetch_all(pool)
            .await?;
    for (id, name) in of_person {
        let used = read(pool, Some(id), days).await?;
        let used = sum(used.iter());
        bots.push(BotTotal { name, used });
    }
    Ok(Totals {
        from,
        to,
        time_zone,
        days: read(pool, Some(person), days).await?,
        bots,
    })
}

/// What administrators see about everyone, also about those who used nothing.
pub async fn of_everyone(pool: &PgPool, days: i32) -> sqlx::Result<Vec<PersonTotal>> {
    let people: Vec<(Uuid, String, bool)> =
        sqlx::query_as("SELECT id, username, bot FROM users ORDER BY username")
            .fetch_all(pool)
            .await?;
    let all = read(pool, None, days).await?;
    let of_one = |(id, username, bot): (Uuid, String, bool)| PersonTotal {
        id,
        username,
        bot,
        used: sum(all.iter().filter(|day| day.user_id == id)),
    };
    Ok(people.into_iter().map(of_one).collect())
}

fn sum<'a>(days: impl Iterator<Item = &'a Day>) -> Used {
    let mut used = Used::default();
    for day in days {
        used.add(&day.used);
    }
    used
}

/// Someone may have reported thousands of models, or names that nobody can read. So this names
/// only the twenty that each person used most.
async fn read(pool: &PgPool, person: Option<Uuid>, days: i32) -> sqlx::Result<Vec<Day>> {
    sqlx::query_as(
        "WITH shown AS (
             SELECT user_id, day, input, output, reasoning, cache_read, cache_write, cost, unpriced,
                 CASE WHEN provider = 'compatible' THEN 'other'
                     ELSE coalesce(provider, 'unknown') END AS service,
                 -- Not of a service that is unknown, because it may have been such an address.
                 CASE WHEN provider <> 'compatible' AND model ~ '^[!-~]{1,100}$'
                     THEN shown_model(user_id, model) END AS model
             FROM usage
             WHERE day BETWEEN (now() AT TIME ZONE 'Etc/GMT+12')::date - $2
                     AND (now() AT TIME ZONE 'Etc/GMT+12')::date - 1
                 AND ($1::uuid IS NULL OR user_id = $1)
         ), named AS (
             SELECT user_id, model, row_number() OVER (PARTITION BY user_id
                 ORDER BY sum(input::numeric + output + reasoning + cache_read + cache_write) DESC,
                     model) AS place
             FROM shown WHERE model IS NOT NULL GROUP BY user_id, model
         )
         SELECT s.user_id, day::text AS day, service, n.model,
             least(sum(input), $3)::bigint AS input,
             least(sum(output), $3)::bigint AS output,
             least(sum(reasoning), $3)::bigint AS reasoning,
             least(sum(cache_read), $3)::bigint AS cache_read,
             least(sum(cache_write), $3)::bigint AS cache_write,
             sum(cost) AS cost, bool_or(unpriced) AS unpriced
         FROM shown s LEFT JOIN named n
             ON n.user_id = s.user_id AND n.model = s.model AND place <= 20
         GROUP BY s.user_id, day, service, n.model
         -- Without tokens, there was only an answer that ended early.
         HAVING sum(input::numeric + output + reasoning + cache_read + cache_write) > 0
         ORDER BY s.user_id, day DESC, service, n.model",
    )
    .bind(person)
    .bind(days)
    .bind(LARGEST)
    .fetch_all(pool)
    .await
}
