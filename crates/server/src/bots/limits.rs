//! What a bot may use in a day, all in all and in a channel.

use std::time::Duration;

use tokio::time::timeout;

use super::{
    Bots, note,
    service::{Content, Place, Words},
};

/// Any more is as good as no limit.
const LARGEST: i64 = 1_000_000_000_000;
/// When a thread hears of it, in percent.
const WARN_AT: [i64; 2] = [90, 75];
const WARN_WITHIN: Duration = Duration::from_secs(20);

/// After "I" or "this channel".
pub(super) const USED_UP: &str = "used up all tokens for today. Write here again tomorrow.";

pub(super) fn why_not_limit(daily_tokens: Option<i64>) -> Option<String> {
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

pub(super) fn limit_in_words(daily_tokens: Option<i64>) -> String {
    match daily_tokens {
        Some(limit) => format!("{} tokens a day", number(limit)),
        None => "No limit of tokens".into(),
    }
}

impl Bots {
    /// Whose limit is used up today, if it is that of the bot or the channel.
    pub(super) async fn is_used_up(&self, place: &Place) -> sqlx::Result<Option<&'static str>> {
        let channel: Option<String> = sqlx::query_scalar(
            "SELECT channel FROM bot_today
             WHERE bot = $1 AND channel IN ('', $2) AND tokens >= daily_tokens
             ORDER BY channel LIMIT 1",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .fetch_optional(&self.pool)
        .await?;
        Ok(channel.map(|channel| {
            if channel.is_empty() {
                "I"
            } else {
                "this channel"
            }
        }))
    }

    /// Tells people that most of what may be used today is gone.
    pub(super) async fn warn_of_limits(&self) -> anyhow::Result<()> {
        let all: Vec<(Place, i64, i64, i64)> = {
            let rows: Vec<(uuid::Uuid, String, i64, i64, i64)> = sqlx::query_as(
                "SELECT bot, channel, tokens, daily_tokens, warned::bigint FROM bot_today
                 WHERE tokens < daily_tokens AND tokens * 100 >= daily_tokens * $1",
            )
            .bind(WARN_AT[1])
            .fetch_all(&self.pool)
            .await?;
            let place = |bot, channel| Place {
                bot,
                channel,
                thread: String::new(),
            };
            let rows = rows.into_iter();
            rows.map(|(bot, channel, used, limit, warned)| {
                (place(bot, channel), used, limit, warned)
            })
            .collect()
        };
        if all.is_empty() {
            return Ok(());
        }
        let bots = self.at_work().await?;
        for (about, tokens, limit, warned) in all {
            let Some(bot) = bots.get(&about.bot) else {
                continue;
            };
            let reached = WARN_AT
                .into_iter()
                .find(|part| tokens * 100 >= limit * part)
                .filter(|part| *part > warned);
            let Some(reached) = reached else { continue };
            // Where people are right now.
            let place: Option<Place> = sqlx::query_as(
                "SELECT bot, channel, thread FROM bot_threads
                 WHERE bot = $1 AND $2 IN ('', channel) AND session_id IS NOT NULL
                 ORDER BY status IS NOT NULL DESC, used_at DESC LIMIT 1",
            )
            .bind(about.bot)
            .bind(&about.channel)
            .fetch_optional(&self.pool)
            .await?;
            let Some(place) = place else { continue };
            // Before the service has it. Rather one warning too few than the same one again and again.
            sqlx::query(
                "INSERT INTO bot_spent (bot, channel, day, warned)
                 SELECT bot, channel, day, $3 FROM bot_today WHERE bot = $1 AND channel = $2
                 ON CONFLICT (bot, channel, day) DO UPDATE SET warned = excluded.warned",
            )
            .bind(about.bot)
            .bind(&about.channel)
            .bind(i32::try_from(reached).unwrap_or_default())
            .execute(&self.pool)
            .await?;
            let (who, whose, stops) = if about.channel.is_empty() {
                ("I", "my", "I stop until tomorrow.")
            } else {
                ("This channel", "its", "I stop here until tomorrow.")
            };
            let words = format!(
                "{who} used more than {reached}% of {whose} {} for today. Once they are used up, {stops}",
                limit_in_words(Some(limit)).replace(" a day", "")
            );
            let content = Content::status(Words::from(&*words));
            // The warnings of other bots don't wait for a service that is slow with this one.
            match timeout(WARN_WITHIN, self.post(bot, &place, &content)).await {
                Ok(Ok(_)) => {}
                Ok(Err(failure)) => note(&failure, "warn of a limit"),
                Err(_) => tracing::warn!("a service took too long to warn of a limit"),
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
