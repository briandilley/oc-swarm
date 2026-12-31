//! What a channel may use in a day, and settings that count only there.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    NOT_CONNECTED, SlackBot,
    code::Code,
    note,
    questions::{Rules, checked_commands, commands_in_words, people_in_words},
    text,
};
use crate::{
    audit::{Action, Entry},
    hosts::Saved,
    identity::SignedIn,
};

/// Any more is as good as no limit.
const LARGEST: i64 = 1_000_000_000_000;
/// When a channel hears of it, in percent.
const WARN_AT: [i64; 2] = [90, 75];

pub(super) const USED_UP: &str = "this channel has used its tokens for today. Mention me here again \
     tomorrow, or ask an administrator of the swarm for more.";

/// What counts in a channel instead of the bot's settings.
#[derive(Clone, Debug, Deserialize, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[sqlx(flatten)]
    #[serde(flatten)]
    pub rules: Rules,
    pub code: Code,
    /// `None` is no limit.
    pub daily_tokens: Option<i64>,
}

/// How a channel is set up, as administrators see it.
#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Chosen {
    /// If it has any of its own.
    #[sqlx(skip)]
    settings: Option<Settings>,
    /// Missing if its own was disconnected.
    ai_connection_id: Option<Uuid>,
    /// Empty if it uses the bot's.
    model: String,
    /// The last day that is over in every time zone, and what it used then. Administrators would learn
    /// from today's when people work.
    day: String,
    tokens: i64,
}

fn why_not(daily_tokens: Option<i64>) -> Option<String> {
    let is_fine = daily_tokens.is_none_or(|limit| (1..=LARGEST).contains(&limit));
    (!is_fine).then(|| "Enter a number of tokens, or nothing for no limit.".into())
}

/// Such as 2,000,000.
fn number(count: i64) -> String {
    let digits = count.to_string();
    let mut shown = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            shown.push(',');
        }
        shown.push(digit);
    }
    shown
}

fn limit_in_words(daily_tokens: Option<i64>) -> String {
    match daily_tokens {
        Some(limit) => format!("{} tokens a day", number(limit)),
        None => "No limit of tokens".into(),
    }
}

impl SlackBot {
    /// How a channel is set up.
    pub(super) async fn chosen_in(&self, channel: &str) -> sqlx::Result<Option<Chosen>> {
        let chosen: Option<Chosen> = sqlx::query_as(
            "SELECT ai_connection_id, coalesce(model, '') AS model, day::text AS day,
                 least(coalesce((SELECT tokens FROM slack_spent p
                     WHERE p.channel = c.id AND p.day = d.day), 0) + coalesce((
                     SELECT sum(input + output + reasoning + cache_read + cache_write)
                     FROM usage u JOIN slack_threads t ON t.session_id = u.session_id
                     WHERE t.channel = c.id AND u.day = d.day), 0), 1000000000000000)::bigint AS tokens
             FROM slack_channels c
                 CROSS JOIN (SELECT (now() AT TIME ZONE 'Etc/GMT+12')::date - 1 AS day) d
                 LEFT JOIN slack_settings s ON s.channel = c.id WHERE c.id = $1",
        )
        .bind(channel)
        .fetch_optional(&self.pool)
        .await?;
        let Some(mut chosen) = chosen else {
            return Ok(None);
        };
        chosen.settings = sqlx::query_as(
            "SELECT commands, allowed_commands, work_for, allow_for, code, daily_tokens
             FROM slack_settings WHERE channel = $1 AND own",
        )
        .bind(channel)
        .fetch_optional(&self.pool)
        .await?;
        Ok(Some(chosen))
    }

    /// Chooses what a channel may use in a day, unless it has settings of its own.
    pub async fn choose_limit(
        &self,
        by: &SignedIn,
        daily_tokens: Option<i64>,
    ) -> sqlx::Result<Saved> {
        if let Some(why) = why_not(daily_tokens) {
            return Ok(Saved::Refused(why));
        }
        let detail = format!("For each channel: {}", limit_in_words(daily_tokens));
        // Another limit has its own warnings, and may already be used up.
        let query = sqlx::query(
            "WITH warned AS (UPDATE slack_spent SET warned = 0 WHERE channel NOT IN (
                 SELECT channel FROM slack_settings WHERE own))
             UPDATE slack_bot SET daily_tokens = $1",
        )
        .bind(daily_tokens);
        let saved = self.choose(by, query, &detail).await?;
        self.closed.notify_one();
        Ok(saved)
    }

    /// Gives a channel settings of its own, or the bot's again.
    pub async fn choose_settings(
        &self,
        by: &SignedIn,
        channel: &str,
        settings: Option<Settings>,
        model: Option<(Uuid, &str)>,
    ) -> anyhow::Result<Saved> {
        let Some(before) = self.chosen_in(channel).await? else {
            return Ok(Saved::Missing);
        };
        let mut settings = settings;
        if let Some(new) = &mut settings {
            if let Some(why) = why_not(new.daily_tokens) {
                return Ok(Saved::Refused(why));
            }
            new.rules.allowed_commands = match checked_commands(&new.rules.allowed_commands) {
                Ok(list) => list,
                Err(why) => return Ok(Saved::Refused(why)),
            };
            let Some(bots) = self.rules().await? else {
                return Ok(Saved::Refused(NOT_CONNECTED.into()));
            };
            let before = before.settings.map(|settings| settings.rules);
            let rules = &new.rules;
            let known: Vec<_> = [Some(bots), before].into_iter().flatten().collect();
            let people = [&rules.work_for, &rules.allow_for];
            if let Err(why) = self.checked_people(people, &known).await? {
                return Ok(Saved::Refused(why));
            }
        }
        let mut change = self.pool.begin().await?;
        let limit = "SELECT daily_tokens FROM slack_rules WHERE channel = $1";
        let limit_before: Option<Option<i64>> = sqlx::query_scalar(limit)
            .bind(channel)
            .fetch_optional(&mut *change)
            .await?;
        if let Some((connection, _)) = model {
            // In the order of whoever disconnects it right now.
            let is_its = sqlx::query(
                "SELECT 1 FROM ai_connections JOIN slack_bot ON user_id = owner_id
                 WHERE id = $1 FOR KEY SHARE OF ai_connections",
            )
            .bind(connection)
            .fetch_optional(&mut *change)
            .await?;
            if is_its.is_none() {
                return Ok(Saved::Refused("Choose a model of the bot.".into()));
            }
        }
        let name: Option<String> =
            sqlx::query_scalar("SELECT name FROM slack_channels WHERE id = $1 FOR UPDATE")
                .bind(channel)
                .fetch_optional(&mut *change)
                .await?;
        let Some(name) = name else {
            return Ok(Saved::Missing);
        };
        sqlx::query(
            "INSERT INTO slack_settings (channel, own, ai_connection_id, model)
             VALUES ($1, $2, $3, $4) ON CONFLICT (channel) DO UPDATE
             SET own = $2, ai_connection_id = $3, model = $4",
        )
        .bind(channel)
        .bind(settings.is_some())
        .bind(model.map(|(connection, _)| connection))
        .bind(model.map_or("", |(_, name)| name))
        .execute(&mut *change)
        .await?;
        let mut detail = match &settings {
            None => "The bot's settings".to_owned(),
            Some(Settings {
                rules,
                code,
                daily_tokens,
            }) => {
                sqlx::query(
                    "UPDATE slack_settings SET commands = $2, allowed_commands = $3, work_for = $4,
                         allow_for = $5, code = $6, daily_tokens = $7 WHERE channel = $1",
                )
                .bind(channel)
                .bind(rules.commands)
                .bind(&rules.allowed_commands)
                .bind(&rules.work_for)
                .bind(&rules.allow_for)
                .bind(code)
                .bind(daily_tokens)
                .execute(&mut *change)
                .await?;
                format!(
                    "Own settings. {}. {}. {}. {}",
                    commands_in_words(rules.commands),
                    people_in_words(&rules.work_for, &rules.allow_for),
                    code.in_words(),
                    limit_in_words(*daily_tokens)
                )
            }
        };
        if model.is_some() {
            detail.push_str(". Its own model");
        }
        let limit_now: Option<Option<i64>> = sqlx::query_scalar(limit)
            .bind(channel)
            .fetch_optional(&mut *change)
            .await?;
        if limit_now != limit_before {
            sqlx::query("UPDATE slack_spent SET warned = 0 WHERE channel = $1")
                .bind(channel)
                .execute(&mut *change)
                .await?;
        }
        Entry::new(Action::SlackBotChanged)
            .by(&by.username)
            .about(&format!("#{name}"))
            .detail(&detail)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        // What waits may not need anyone any more, and what works may have to stop.
        self.closed.notify_one();
        Ok(Saved::Done)
    }

    /// Whether a channel has used all that it may today.
    pub(super) async fn is_used_up(&self, channel: &str) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM slack_today
                 WHERE channel = $1 AND tokens >= daily_tokens)",
        )
        .bind(channel)
        .fetch_one(&self.pool)
        .await
    }

    /// Tells channels that they have used most of what they may today.
    pub(super) async fn warn_of_limits(&self) -> anyhow::Result<()> {
        if self.hosts().are_closed().await? {
            return Ok(());
        }
        let Some(bot) = self.bot().await? else {
            return Ok(());
        };
        if self.slack.holds_off(&bot.token) {
            return Ok(());
        }
        let all: Vec<(String, i64, i64, i64)> = sqlx::query_as(
            "SELECT channel, tokens, t.daily_tokens, warned::bigint
             FROM slack_today t JOIN slack_channels c ON c.id = channel
             WHERE problem IS NULL AND tokens < t.daily_tokens
                 AND tokens * 100 >= t.daily_tokens * $1",
        )
        .bind(WARN_AT[1])
        .fetch_all(&self.pool)
        .await?;
        for (channel, tokens, limit, warned) in all {
            let reached = WARN_AT
                .into_iter()
                .find(|part| tokens * 100 >= limit * part)
                .filter(|part| *part > warned);
            let Some(reached) = reached else { continue };
            // Where people are right now.
            let thread: Option<String> = sqlx::query_scalar(
                "SELECT thread FROM slack_threads WHERE channel = $1 AND session_id IS NOT NULL
                 ORDER BY status IS NOT NULL DESC, used_at DESC LIMIT 1",
            )
            .bind(&channel)
            .fetch_optional(&self.pool)
            .await?;
            let Some(thread) = thread else { continue };
            // Before Slack has it. Rather one warning too few than the same one again and again.
            sqlx::query(
                "INSERT INTO slack_spent (channel, day, warned)
                 SELECT channel, day, $2 FROM slack_today WHERE channel = $1
                 ON CONFLICT (channel, day) DO UPDATE SET warned = excluded.warned",
            )
            .bind(&channel)
            .bind(i32::try_from(reached).unwrap_or_default())
            .execute(&self.pool)
            .await?;
            let words = format!(
                "This channel has used more than {reached}% of its {} for today. Once they are \
                 used up, I stop here until tomorrow.",
                limit_in_words(Some(limit)).replace(" a day", "")
            );
            let blocks = text::status(&words, None);
            let posted = self
                .slack
                .post(&bot.token, &channel, &thread, &words, &blocks);
            if let Err(failure) = posted.await {
                note(&failure, "warn of a limit");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_easy_to_read() {
        assert_eq!(number(7), "7");
        assert_eq!(number(1_000), "1,000");
        assert_eq!(number(123_456_789), "123,456,789");
    }
}
