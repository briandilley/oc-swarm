//! Work that goes on because of a role, or because of a channel that someone reaches through one. Services don't tell
//! when people lose a role, so this asks again and again. Only for services that have roles.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{StreamExt, stream};
use tokio::{
    task::{AbortHandle, JoinSet},
    time::{sleep, timeout},
};
use uuid::Uuid;

use super::{
    Bot, Bots,
    guests::LetIn,
    lock,
    messages::try_for,
    note,
    service::{Failure, Place, Words},
    threads::warn,
};

const LOOK_EVERY: Duration = Duration::from_secs(60);
/// How many threads of a bot are looked at at once.
const AT_ONCE: usize = 8;
/// After that, the service counts as one that doesn't say it.
const ANSWERS_WITHIN: Duration = Duration::from_secs(30);

const NO_ROLE: &str = "Stopped, because whoever asked me doesn't have the role for it any more, or can't write \
                       right now.";
const NO_CHANNEL: &str = "Stopped, because whoever asked me can't write in this channel any more.";
const UNKNOWN: &str =
    "Stopped, because I couldn't find out for a while whether whoever asked me may still do that.";

/// Since when the service doesn't say whether someone may still go on, by session and by who it is.
pub type Silent = HashMap<(Uuid, String), Instant>;

#[derive(sqlx::FromRow)]
struct Working {
    #[sqlx(flatten)]
    place: Place,
    direct: bool,
    let_in_by: String,
    asked_by: String,
    session_id: Uuid,
}

impl Bots {
    pub(super) async fn look_at_roles_always(self) {
        // Each bot by itself, so one whose service is slow doesn't hold up the others. All end with this.
        let mut tasks = JoinSet::new();
        let mut looking = HashMap::new();
        loop {
            self.presence.begins().await;
            while tasks.try_join_next().is_some() {}
            if let Err(error) = self.look_at_roles(&mut tasks, &mut looking).await {
                warn(&error, "can't look who may still have a bot work");
            }
            sleep(look_every()).await;
        }
    }

    async fn look_at_roles(
        &self,
        tasks: &mut JoinSet<()>,
        looking: &mut HashMap<Uuid, AbortHandle>,
    ) -> anyhow::Result<()> {
        if self.hosts().are_closed().await? {
            return Ok(());
        }
        let working: Vec<Working> = sqlx::query_as(
            "SELECT bot, channel, thread, direct, let_in_by, asked_by, session_id
             FROM bot_threads JOIN sessions s ON s.id = session_id
             WHERE let_in_by IN ('role', 'channel') AND asked_by IS NOT NULL
                 AND NOT lost AND NOT stopping
                 AND (working OR helping OR waits_since IS NOT NULL
                     OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id))",
        )
        .fetch_all(&self.pool)
        .await?;
        lock(&self.silent).retain(|(session, who), _| {
            let is_it = |one: &Working| one.session_id == *session && one.asked_by == *who;
            working.iter().any(is_it)
        });
        if working.is_empty() {
            return Ok(());
        }
        // Also those whose service refuses their secrets, because then nobody knows either.
        let bots = self.load(None).await?;
        let mut of_each: HashMap<Uuid, Vec<Working>> = HashMap::new();
        for one in working {
            of_each.entry(one.place.bot).or_default().push(one);
        }
        looking.retain(|_, task| !task.is_finished());
        for (id, all) in of_each {
            let bot = bots.get(&id).filter(|bot| self.of(bot).has_roles());
            if let Some(bot) = bot
                && !looking.contains_key(&id)
            {
                let task = tasks.spawn(self.clone().look_at_roles_of(bot.clone(), all));
                looking.insert(id, task);
            }
        }
        Ok(())
    }

    async fn look_at_roles_of(self, bot: Arc<Bot>, all: Vec<Working>) {
        let look = async |one: Working| {
            if let Err(error) = self.look_at_role(&bot, &one).await {
                let what = "can't look whether someone may still have a bot work";
                warn(&error, what);
            }
        };
        stream::iter(all).for_each_concurrent(AT_ONCE, look).await;
    }

    /// Stops the work in a thread if whoever asked for it may not do that any more, or if nobody can say so for long.
    async fn look_at_role(&self, bot: &Bot, one: &Working) -> anyhow::Result<()> {
        let key = (one.session_id, one.asked_by.clone());
        let asking = timeout(ANSWERS_WITHIN, self.still_let_in(bot, one));
        let why = match asking.await.unwrap_or(Ok(Err(Failure::Away)))? {
            Ok(Some(let_in)) => {
                lock(&self.silent).remove(&key);
                // Such as another role. Someone else may have written there since.
                sqlx::query(
                    "UPDATE bot_threads SET let_in_by = $4, let_in_id = $5
                     WHERE bot = $1 AND channel = $2 AND thread = $3 AND asked_by = $6",
                )
                .bind(one.place.bot)
                .bind(&one.place.channel)
                .bind(&one.place.thread)
                .bind(&let_in.because)
                .bind(&let_in.id)
                .bind(&one.asked_by)
                .execute(&self.pool)
                .await?;
                return Ok(());
            }
            Ok(None) if one.let_in_by == "channel" => NO_CHANNEL,
            Ok(None) => NO_ROLE,
            Err(failure) => {
                note(&failure, "look whether someone may still have a bot work");
                let now = Instant::now();
                let since = *lock(&self.silent).entry(key).or_insert(now);
                if since.elapsed() < try_for() {
                    return Ok(());
                }
                UNKNOWN
            }
        };
        let is_theirs: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bot_threads WHERE session_id = $1 AND asked_by = $2)",
        )
        .bind(one.session_id)
        .bind(&one.asked_by)
        .fetch_one(&self.pool)
        .await?;
        if is_theirs {
            let words = Words::from(why);
            self.stop(&bot.user, one.session_id, &words).await?;
        }
        Ok(())
    }

    /// Why the bot would listen right now to whoever asked last.
    async fn still_let_in(
        &self,
        bot: &Bot,
        one: &Working,
    ) -> sqlx::Result<Result<Option<LetIn>, Failure>> {
        let (service, who, place) = (self.of(bot), &one.asked_by, &one.place);
        let person = match service.person(&bot.login, who).await {
            Ok(Some(person)) => person,
            Ok(None) => return Ok(Ok(None)),
            Err(failure) => return Ok(Err(failure)),
        };
        let found = self.let_in(place.bot, who, &person, &place.channel, one.direct);
        let found = found.await?;
        if !found.as_ref().is_some_and(LetIn::is_by_place) {
            return Ok(Ok(found));
        }
        match service.is_in(&bot.login, who, &place.channel).await {
            Ok(true) => Ok(Ok(found)),
            // They may still have a role that counts everywhere.
            Ok(false) => {
                let elsewhere = self.let_in(place.bot, who, &person, "", one.direct);
                Ok(Ok(elsewhere.await?))
            }
            Err(failure) => Ok(Err(failure)),
        }
    }
}

/// Tests don't wait that long.
#[cfg(debug_assertions)]
fn look_every() -> Duration {
    let seconds = std::env::var("SWARM_TEST_BOT_ROLE_LOOKS").ok();
    let seconds = seconds.and_then(|seconds| seconds.parse().ok());
    seconds.map_or(LOOK_EVERY, Duration::from_secs)
}

#[cfg(not(debug_assertions))]
fn look_every() -> Duration {
    LOOK_EVERY
}
