//! What has to go on also while a service is slow or away: ending work that may not go on any more, and passing
//! answers on to agents.

use std::time::Duration;

use tokio::time::{sleep, timeout};
use uuid::Uuid;

use super::{
    Bots,
    limits::USED_UP,
    service::Words,
    threads::{news, warn, why_closed},
    works_as,
};

const LOOK_EVERY: Duration = Duration::from_secs(3);
const LOOK_AFTER_EVERY: Duration = Duration::from_secs(5);
const CLEAN_EVERY: Duration = Duration::from_secs(10 * 60);

impl Bots {
    /// Asks nothing of any service, so nothing there can hold it up.
    pub async fn allow_always(self) {
        loop {
            self.presence.begins().await;
            let mut happens = self.sessions.agents.live().everything();
            while self.presence.is_there() {
                if let Err(error) = self.stop_and_allow().await {
                    warn(&error, "can't look after the agents of bots");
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
    }

    async fn stop_and_allow(&self) -> anyhow::Result<()> {
        if self.hosts().are_closed().await? {
            return Ok(());
        }
        self.stop_where_closed().await?;
        self.answer_all().await
    }

    /// Ends the work of threads whose owner changed who may talk to the bot, or that used up their tokens. It looks
    /// at what is there each time, so it also finds what only began while someone changed that.
    async fn stop_where_closed(&self) -> anyhow::Result<()> {
        // Whether it is a limit. Then whether it is that of a channel, or else whether the bot is turned off.
        let working: Vec<(Uuid, String, Uuid, bool, bool)> = sqlx::query_as(
            "SELECT x.bot, username, session_id, is_limit, which FROM (
                 SELECT bot, session_id, false AS is_limit, turned_off AS which
                 FROM closed_bot_threads
                 UNION ALL
                 SELECT t.bot, session_id, true, d.channel <> ''
                 FROM bot_threads t JOIN bot_today d
                     ON d.bot = t.bot AND d.channel IN ('', t.channel)
                 WHERE tokens >= d.daily_tokens AND session_id IS NOT NULL) x
             JOIN users u ON u.id = x.bot
             WHERE EXISTS (SELECT 1 FROM sessions s WHERE s.id = session_id
                 AND NOT lost AND NOT stopping
                 AND (working OR helping OR waits_since IS NOT NULL
                     OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)))",
        )
        .fetch_all(&self.pool)
        .await?;
        for (bot, username, session, is_limit, which) in working {
            let why = match (is_limit, which) {
                (false, off) => why_closed(off).to_owned(),
                (true, true) => format!("Stopped, because this channel {USED_UP}"),
                (true, false) => format!("Stopped, because I {USED_UP}"),
            };
            let user = works_as(bot, username);
            if let Err(error) = self.stop(&user, session, &Words::from(&*why)).await {
                warn(&error, "can't stop an agent of a bot yet");
            }
        }
        Ok(())
    }

    /// Warns of limits, deletes what nobody uses, and looks who may still have work done. None waits for another.
    pub async fn watch_always(self) {
        let warns = async {
            loop {
                self.presence.begins().await;
                if let Err(error) = self.warn_of_limits().await {
                    warn(&error, "can't warn of a bot's limit");
                }
                sleep(LOOK_AFTER_EVERY).await;
            }
        };
        let cleans = async {
            loop {
                self.presence.begins().await;
                if let Err(error) = self.clean_up().await {
                    warn(&error, "can't clean up what bots left");
                }
                sleep(CLEAN_EVERY).await;
            }
        };
        tokio::join!(warns, cleans, self.clone().look_at_roles_always());
    }
}
