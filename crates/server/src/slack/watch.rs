//! What has to go on also while Slack is slow or away: ending work where the bot may not be any
//! more, and answering its agents. And looking who is in a channel after someone joined.

use std::time::{Duration, Instant};

use tokio::time::timeout;
use uuid::Uuid;

use super::{
    SlackBot,
    client::Failure,
    note,
    threads::{news, warn},
};
use crate::sessions::{Answer, Unanswered};

const LOOK_EVERY: Duration = Duration::from_secs(3);
/// Also how soon Slack is asked again if it didn't say who is in a channel.
const ASK_EVERY: Duration = Duration::from_secs(5);
const CLEAN_EVERY: Duration = Duration::from_secs(10 * 60);

impl SlackBot {
    /// Asks nothing of Slack, so nothing there can hold it up.
    pub async fn allow_always(self) {
        let mut happens = self.sessions.agents.live().everything();
        loop {
            if let Err(error) = self.stop_and_allow().await {
                warn(&error, "can't look after the agents of the bot in Slack");
            }
            let any = async {
                tokio::select! {
                    () = news(&mut happens) => {}
                    () = self.closed.notified() => {}
                }
            };
            let _ = timeout(LOOK_EVERY, any).await;
        }
    }

    async fn stop_and_allow(&self) -> anyhow::Result<()> {
        if self.hosts().are_closed().await? {
            return Ok(());
        }
        self.stop_where_closed().await?;
        self.allow_all().await
    }

    /// Ends the work in channels where the bot is off, or where a guest is. It looks at what is
    /// there each time, so it also finds what only began while someone closed the channel.
    async fn stop_where_closed(&self) -> anyhow::Result<()> {
        let working: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT session_id, why FROM closed_slack_threads
             WHERE EXISTS (SELECT 1 FROM sessions s WHERE s.id = session_id
                 AND NOT lost AND NOT stopping
                 AND (working OR helping OR waits_since IS NOT NULL
                     OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)))",
        )
        .fetch_all(&self.pool)
        .await?;
        for (session, why) in working {
            if let Err(error) = self.stop(session, &why).await {
                warn(&error, "can't stop an agent of the bot in Slack yet");
            }
        }
        Ok(())
    }

    /// Agents ask before they run a command. The bot has nobody to ask, so its agents may.
    async fn allow_all(&self) -> anyhow::Result<()> {
        let Some(user) = self.user().await? else {
            return Ok(());
        };
        for asked in self.sessions.unanswered(&user).await? {
            let Unanswered { session, id, .. } = asked;
            let (answer, reason) = if asked.is_special {
                (Answer::Refuse, "Nobody can allow this in Slack.")
            } else {
                (Answer::Once, "")
            };
            let answered = self.sessions.answer(&user, session, &id, answer, reason);
            // The agent may not wait for it any more.
            _ = answered.await?;
        }
        Ok(())
    }

    /// Looks who is in a channel after someone joined, and deletes what nobody uses.
    pub async fn watch_always(self) {
        let mut cleaned: Option<Instant> = None;
        loop {
            if let Err(error) = self.look_who_joined().await {
                warn(&error, "can't look who is in a channel in Slack yet");
            }
            if cleaned.is_none_or(|at| at.elapsed() > CLEAN_EVERY) {
                if let Err(error) = self.clean_up().await {
                    warn(&error, "can't clean up what the bot in Slack left");
                }
                cleaned = Some(Instant::now());
            }
            let _ = timeout(ASK_EVERY, self.joined.notified()).await;
        }
    }

    async fn look_who_joined(&self) -> anyhow::Result<()> {
        if self.hosts().are_closed().await? {
            return Ok(());
        }
        let Some(bot) = self.bot().await? else {
            return Ok(());
        };
        if self.slack.holds_off(&bot.token) {
            return Ok(());
        }
        let changed: Vec<(String, i64)> =
            sqlx::query_as("SELECT id, joins FROM slack_channels WHERE joins > looked")
                .fetch_all(&self.pool)
                .await?;
        for (channel, joins) in changed {
            let problem = match self.slack.why_not_in(&bot.token, &channel).await {
                Ok((_, problem)) => problem,
                Err(failure @ Failure::Refused(_)) => {
                    note(&failure, "look at a channel");
                    Some("Slack doesn't tell me who is here.")
                }
                // Stays as it is, and comes again.
                Err(_) => continue,
            };
            if let Some(problem) = problem {
                self.close(&channel, problem).await?;
            }
            sqlx::query("UPDATE slack_channels SET looked = $2 WHERE id = $1")
                .bind(&channel)
                .bind(joins)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Nobody may work in this channel until someone writes there without that problem.
    pub(super) async fn close(&self, channel: &str, problem: &str) -> sqlx::Result<()> {
        sqlx::query("UPDATE slack_channels SET problem = $2 WHERE id = $1")
            .bind(channel)
            .bind(problem)
            .execute(&self.pool)
            .await?;
        self.closed.notify_one();
        Ok(())
    }
}
