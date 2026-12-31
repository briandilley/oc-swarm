//! What the services say that happened. A message is saved before its service hears that it arrived, so nothing is
//! lost if the server stops right then.

use std::{collections::HashMap, sync::Arc, time::Duration};

use sqlx::types::Json;
use tokio::{
    task::AbortHandle,
    time::{sleep, timeout},
};
use uuid::Uuid;

use super::{
    Bot, Bots,
    conversations::starts_another,
    service::{Event, Place, Said, Unfit},
};

/// How often to look for a change if nobody says so.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// How many conversations are read after a service was away for long. The newest count.
const MOST_CONVERSATIONS: i64 = 300;

/// Where a service says what happened to one bot.
#[derive(Clone)]
pub struct Ears {
    pub(super) bots: Bots,
    pub(super) bot: Arc<Bot>,
}

impl Ears {
    /// Only returns an error if the service has to say it again.
    pub async fn heard(&self, event: Event) -> anyhow::Result<()> {
        match event {
            Event::Written {
                channel,
                thread,
                said,
                calls,
                direct,
            } => {
                let service = self.bots.of(&self.bot);
                let thread = if direct && !service.has_direct_threads() && !starts_another(&said) {
                    let last = self.last_conversation(&channel, &said.at).await?;
                    last.unwrap_or(thread)
                } else {
                    thread
                };
                let place = Place {
                    bot: self.bot.user.user_id,
                    channel,
                    thread,
                };
                let (bots, about) = (&self.bots, place.clone());
                if bots.heard_code(&self.bot, about, &said, direct).await? {
                    return Ok(());
                }
                self.keep(&place, &said, calls, direct).await
            }
            Event::Clicked(click) => {
                let (bots, bot) = (self.bots.clone(), self.bot.clone());
                // If this gets lost, they press it again.
                tokio::spawn(async move { bots.pressed(&bot, click).await });
                Ok(())
            }
        }
    }

    /// Whether the bot hears what happens, and otherwise why not, for its owner.
    pub fn say_state(&self, connected: bool, problem: Option<String>) {
        self.bots.state(self.bot.user.user_id, |state| {
            state.connected = connected;
            state.problem = problem;
            state.link = None;
            state.hint = None;
        });
    }

    /// It can't hear anything, and its owner can do something about it.
    pub fn say_unfit(&self, unfit: Unfit) {
        self.bots.state(self.bot.user.user_id, |state| {
            state.connected = false;
            state.problem = Some(unfit.why);
            state.link = unfit.link;
            state.hint = None;
        });
    }

    /// It hears everything, but its owner should still look at something. Or not any more.
    pub fn say_hint(&self, hint: Option<Unfit>) {
        self.bots.state(self.bot.user.user_id, |state| {
            state.hint = hint.filter(|_| state.connected);
        });
    }

    /// Up to where the server knows what happened, as the service itself noted it.
    pub async fn got_to(&self) -> sqlx::Result<Option<String>> {
        sqlx::query_scalar("SELECT got_to FROM bots WHERE id = $1")
            .bind(self.bot.user.user_id)
            .fetch_one(&self.bots.pool)
            .await
    }

    pub async fn note_got_to(&self, place: &str) -> sqlx::Result<()> {
        sqlx::query("UPDATE bots SET got_to = $2 WHERE id = $1")
            .bind(self.bot.user.user_id)
            .bind(place)
            .execute(&self.bots.pool)
            .await?;
        Ok(())
    }

    /// The channels of all conversations that someone may have written in since the server last heard of them, with the
    /// thread if it isn't a direct message.
    pub async fn conversations(&self) -> sqlx::Result<Vec<(String, Option<String>)>> {
        sqlx::query_as(
            "SELECT channel, thread FROM (
                 SELECT channel, CASE WHEN NOT direct THEN thread END AS thread, max(used_at) AS last
                     FROM bot_threads
                     -- Services end threads that nobody uses for a week.
                     WHERE bot = $1 AND (direct OR used_at > now() - interval '9 days') GROUP BY 1, 2
                 UNION ALL SELECT channel, NULL, max(received_at) FROM bot_messages
                     WHERE bot = $1 AND direct GROUP BY 1) x
             GROUP BY 1, 2 ORDER BY max(last) DESC LIMIT $2",
        )
        .bind(self.bot.user.user_id)
        .bind(MOST_CONVERSATIONS)
        .fetch_all(&self.bots.pool)
        .await
    }

    /// Whether something is kept that was written later in a thread.
    pub async fn has_later(
        &self,
        channel: &str,
        thread: &str,
        message: &str,
    ) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bot_messages
                 WHERE bot = $1 AND channel = $2 AND thread = $3 AND message > $4)",
        )
        .bind(self.bot.user.user_id)
        .bind(channel)
        .bind(thread)
        .bind(message)
        .fetch_one(&self.bots.pool)
        .await
    }

    /// Keeps a message if it is for the bot. The service may send the same one again.
    async fn keep(
        &self,
        place: &Place,
        said: &Said,
        calls: bool,
        direct: bool,
    ) -> anyhow::Result<()> {
        let saved = sqlx::query(
            "INSERT INTO bot_messages (bot, channel, message, thread, direct, calls, author, text, files)
             SELECT id, $2, $3, $4, $5, $6, $7, $8, $9 FROM bots
             WHERE id = $1 AND ($6 OR EXISTS (
                 SELECT 1 FROM bot_threads WHERE bot = $1 AND channel = $2 AND thread = $4)
                 -- The mention before it may still wait.
                 OR EXISTS (SELECT 1 FROM bot_messages
                     WHERE bot = $1 AND channel = $2 AND thread = $4 AND NOT handled))
             ON CONFLICT DO NOTHING",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&said.at)
        .bind(&place.thread)
        .bind(direct)
        .bind(calls)
        .bind(&said.author)
        // PostgreSQL can't keep these.
        .bind(said.text.replace('\0', ""))
        .bind(Json(&said.files))
        .execute(&self.bots.pool)
        .await?;
        if saved.rows_affected() == 1 {
            self.bots.arrived.notify_one();
        }
        Ok(())
    }
}

/// Ends when this is dropped.
struct Listening {
    /// Changes with the secrets.
    version: String,
    task: AbortHandle,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Bots {
    /// Has each bot hear what happens, for as long as the server runs.
    pub async fn listen_always(self) {
        let mut changes = self.changed.subscribe();
        let mut listening = HashMap::new();
        loop {
            if !self.presence.is_there() {
                // Someone deleted the last one, and its connection has its secrets.
                listening.clear();
            }
            self.presence.begins().await;
            changes.borrow_and_update();
            if let Err(error) = self.listen_with_all(&mut listening).await {
                let error = format!("{error:#}");
                tracing::warn!(error, "can't look which bots there are");
                sleep(LOOK_EVERY).await;
            }
            let _ = timeout(LOOK_EVERY, changes.changed()).await;
        }
    }

    async fn listen_with_all(&self, all: &mut HashMap<Uuid, Listening>) -> anyhow::Result<()> {
        // Two servers could answer after a restore.
        let wanted: HashMap<Uuid, String> = if self.hosts().are_closed().await? {
            HashMap::new()
        } else {
            let found: Vec<(Uuid, String)> = sqlx::query_as(
                "SELECT id, md5(secrets) FROM bots WHERE secrets IS NOT NULL AND owner_id IS NOT NULL",
            )
            .fetch_all(&self.pool)
            .await?;
            found.into_iter().collect()
        };
        all.retain(|id, one| {
            let stays = wanted.get(id) == Some(&one.version) && !one.task.is_finished();
            if !stays {
                self.state(*id, |state| {
                    state.connected = false;
                    state.problem = None;
                    state.link = None;
                    state.hint = None;
                });
            }
            stays
        });
        for (id, version) in wanted {
            if all.contains_key(&id) {
                continue;
            }
            let Some(bot) = self.bot(id).await? else {
                continue;
            };
            let ears = Ears {
                bots: self.clone(),
                bot: bot.clone(),
            };
            let this = self.clone();
            let task = tokio::spawn(async move {
                this.of(&bot).listen(bot.login.clone(), ears).await;
            });
            let task = task.abort_handle();
            all.insert(id, Listening { version, task });
        }
        Ok(())
    }
}
