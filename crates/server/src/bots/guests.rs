//! Who may talk to a bot. Its owner can always do that. Everyone else has to be added: by name, by the channel that
//! they write in, or by a role. That is looked at again for each message and each button.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    Bot, Bots, Mine,
    administrators::OFF,
    limits::why_not_limit,
    plans::{OTHER_CONNECTION_FIRST, is_own_plan},
    service::{Failure, Person, Place},
    settings::gone,
};
use crate::hosts::Saved;

const MOST_GUESTS: i64 = 200;
/// The service didn't say who someone is.
pub(super) const UNKNOWN: &str =
    "I can't find out right now whether you may do this. Try again shortly.";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum GuestKind {
    Person,
    /// Everyone who writes there.
    Channel,
    /// Everyone who has it.
    Role,
}

/// Someone that the owner of a bot added.
#[derive(sqlx::FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Guest {
    kind: GuestKind,
    id: String,
    name: String,
    #[sqlx(flatten)]
    #[serde(flatten)]
    rights: Rights,
    /// What a channel used today.
    tokens: Option<i64>,
    /// By GitHub's ID, if a channel has only some of the bot's.
    repositories: Vec<i64>,
}

/// What guests may do besides giving the bot work.
#[derive(Clone, Debug, Default, Deserialize, sqlx::FromRow, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Rights {
    /// Answer what its agents ask before they act.
    pub may_allow: bool,
    pub may_merge: bool,
    /// Of a channel, in a day. Missing if only the bot's own limit counts.
    pub daily_tokens: Option<i64>,
    /// Whether a channel has only some of the bot's repositories.
    pub own_repositories: bool,
}

/// Why the bot listens to someone, and what they may do.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct LetIn {
    /// `owner`, or a kind of guest.
    pub because: String,
    pub id: String,
    pub may_allow: bool,
    pub may_merge: bool,
    /// Without what everyone in the channel may do.
    own_allow: bool,
    own_merge: bool,
}

impl LetIn {
    /// Whether they may do something only because of where they are.
    fn needs_place(&self) -> bool {
        self.is_by_place() || self.may_allow != self.own_allow || self.may_merge != self.own_merge
    }

    /// Whether that is because of where they write.
    pub(super) fn is_by_place(&self) -> bool {
        self.because == "channel"
    }
}

impl Bots {
    pub(super) async fn guests(&self, bot: Uuid) -> sqlx::Result<Vec<Guest>> {
        sqlx::query_as(
            "SELECT kind, id, name, may_allow, may_merge, g.daily_tokens, own_repositories, tokens,
                 ARRAY(SELECT id FROM bot_channel_repositories r
                     WHERE r.bot = g.bot AND kind = 'channel' AND r.channel = g.id) AS repositories
             FROM bot_guests g LEFT JOIN bot_today t
                 ON t.bot = g.bot AND kind = 'channel' AND t.channel = g.id
             WHERE g.bot = $1 ORDER BY kind, lower(name), id",
        )
        .bind(bot)
        .fetch_all(&self.pool)
        .await
    }

    /// Adds someone, or changes what they may do.
    pub async fn set_guest(
        &self,
        mine: &Mine,
        kind: GuestKind,
        id: &str,
        rights: &Rights,
    ) -> anyhow::Result<Saved> {
        let refused = |why: &str| Ok(Saved::Refused(why.into()));
        if let Some(why) = why_not_limit(rights.daily_tokens) {
            return Ok(Saved::Refused(why));
        }
        let is_channel = kind == GuestKind::Channel;
        if !is_channel && (rights.daily_tokens.is_some() || rights.own_repositories) {
            return refused("Only channels can have a limit or repositories of their own.");
        }
        let known: Option<String> = sqlx::query_scalar(
            "SELECT name FROM bot_guests WHERE bot = $1 AND kind = $2 AND id = $3",
        )
        .bind(mine.bot())
        .bind(kind)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let is_new = known.is_none();
        let name = match known {
            Some(name) => name,
            None if self.hosts().are_closed().await? => {
                return refused("Until the server is open again, you can't add anyone.");
            }
            None => match self.name_of(mine, kind, id).await? {
                Ok(name) => name,
                Err(why) => return Ok(Saved::Refused(why)),
            },
        };
        let mut change = self.pool.begin().await?;
        let found = sqlx::query("SELECT 1 FROM bots WHERE id = $1 AND owner_id = $2 FOR UPDATE")
            .bind(mine.bot())
            .bind(mine.by.user_id)
            .fetch_optional(&mut *change)
            .await?;
        if found.is_none() {
            return Ok(gone());
        }
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_guests WHERE bot = $1")
            .bind(mine.bot())
            .fetch_one(&mut *change)
            .await?;
        if is_new && count >= MOST_GUESTS {
            return Ok(Saved::Refused(format!(
                "A bot can have at most {MOST_GUESTS} people, channels and roles together."
            )));
        }
        if is_new {
            let connection: Option<Uuid> =
                sqlx::query_scalar("SELECT ai_connection_id FROM bots WHERE id = $1")
                    .bind(mine.bot())
                    .fetch_one(&mut *change)
                    .await?;
            if let Some(connection) = connection
                && is_own_plan(&mut change, connection).await?
            {
                return refused(OTHER_CONNECTION_FIRST);
            }
        }
        // Another limit has its own warnings, and may already be used up.
        sqlx::query(
            "UPDATE bot_spent SET warned = 0 WHERE bot = $1 AND channel = $2 AND $3
                 AND (SELECT daily_tokens FROM bot_guests
                     WHERE bot = $1 AND kind = 'channel' AND id = $2) IS DISTINCT FROM $4",
        )
        .bind(mine.bot())
        .bind(id)
        .bind(is_channel)
        .bind(rights.daily_tokens)
        .execute(&mut *change)
        .await?;
        sqlx::query(
            "INSERT INTO bot_guests
                 (bot, kind, id, name, may_allow, may_merge, daily_tokens, own_repositories)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (bot, kind, id) DO UPDATE
             SET may_allow = $5, may_merge = $6, daily_tokens = $7, own_repositories = $8",
        )
        .bind(mine.bot())
        .bind(kind)
        .bind(id)
        .bind(&name)
        .bind(rights.may_allow)
        .bind(rights.may_merge)
        .bind(rights.daily_tokens)
        .bind(rights.own_repositories)
        .execute(&mut *change)
        .await?;
        let detail = match (is_new, kind) {
            (true, GuestKind::Person) => "Added a person",
            (true, GuestKind::Channel) => "Added a channel",
            (true, GuestKind::Role) => "Added a role",
            (false, GuestKind::Person) => "Changed what a person may do",
            (false, GuestKind::Channel) => "Changed what counts in a channel",
            (false, GuestKind::Role) => "Changed what a role may do",
        };
        self.changed_by(mine, detail).record(&mut *change).await?;
        change.commit().await?;
        // What works may have to stop.
        self.say_closed();
        Ok(Saved::Done)
    }

    /// What the service calls someone or something that can be added. Otherwise says why not.
    async fn name_of(
        &self,
        mine: &Mine,
        kind: GuestKind,
        id: &str,
    ) -> anyhow::Result<Result<String, String>> {
        let Some(bot) = self.bot(mine.bot()).await? else {
            return Ok(Err("Connect the bot first.".into()));
        };
        let service = self.of(&bot);
        let unknown = || Err(format!("{} doesn't know that any more.", service.name()));
        let found = match kind {
            GuestKind::Person => service
                .person(&bot.login, id)
                .await
                .map(|found| match found {
                    Some(person) if person.can_use_bots() => Ok(person.name),
                    Some(_) => {
                        Err("Guests, bots and people from elsewhere can't use a bot.".into())
                    }
                    None => unknown(),
                }),
            GuestKind::Channel => {
                service
                    .channel(&bot.login, id)
                    .await
                    .map(|one| match one.problem {
                        Some(problem) => Err(problem.into()),
                        None => Ok(one.name),
                    })
            }
            GuestKind::Role => service.roles(&bot.login).await.map(|all| {
                let found = all.into_iter().find(|one| one.id == id);
                found.map_or_else(unknown, |one| Ok(one.name))
            }),
        };
        Ok(found.unwrap_or_else(|failure| Err(service.explain(&failure))))
    }

    /// Whatever an agent does because of them ends soon.
    pub async fn remove_guest(
        &self,
        mine: &Mine,
        kind: GuestKind,
        id: &str,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let gone = sqlx::query("DELETE FROM bot_guests WHERE bot = $1 AND kind = $2 AND id = $3")
            .bind(mine.bot())
            .bind(kind)
            .bind(id)
            .execute(&mut *change)
            .await?;
        if gone.rows_affected() == 0 {
            return Ok(Saved::Missing);
        }
        let detail = match kind {
            GuestKind::Person => "Removed a person",
            GuestKind::Channel => "Removed a channel",
            GuestKind::Role => "Removed a role",
        };
        self.changed_by(mine, detail).record(&mut *change).await?;
        change.commit().await?;
        self.say_closed();
        Ok(Saved::Done)
    }

    /// Why a bot listens to someone in a place right now, or nothing if it doesn't. `person` is what its service says
    /// about them. This is the only place that decides that.
    pub(super) async fn let_in(
        &self,
        bot: Uuid,
        who: &str,
        person: &Person,
        channel: &str,
        direct: bool,
    ) -> sqlx::Result<Option<LetIn>> {
        if !person.can_use_bots() {
            return Ok(None);
        }
        sqlx::query_as(
            "WITH reasons AS (
                 SELECT 0 AS position, 'owner' AS because, owner_account AS id,
                     true AS may_allow, true AS may_merge
                 FROM bots WHERE id = $1 AND owner_account = $2
                 UNION ALL
                 SELECT CASE kind WHEN 'person' THEN 1 WHEN 'channel' THEN 2 ELSE 3 END, kind, id,
                     may_allow, may_merge
                 FROM bot_guests WHERE bot = $1 AND (kind = 'person' AND id = $2
                     -- Direct messages are only for people whom the owner knows by name.
                     OR NOT $4 AND (kind = 'channel' AND id = $3 OR kind = 'role' AND id = ANY ($5))))
             SELECT because, id, (SELECT bool_or(may_allow) FROM reasons) AS may_allow,
                 (SELECT bool_or(may_merge) FROM reasons) AS may_merge,
                 (SELECT bool_or(may_allow AND because <> 'channel') FROM reasons) AS own_allow,
                 (SELECT bool_or(may_merge AND because <> 'channel') FROM reasons) AS own_merge
             FROM reasons ORDER BY position, id LIMIT 1",
        )
        .bind(bot)
        .bind(who)
        .bind(channel)
        .bind(direct)
        .bind(&person.roles)
        .fetch_optional(&self.pool)
        .await
    }

    /// The same for someone who presses a button. The error says why not, or that nobody knows right now.
    pub(super) async fn let_in_by(
        &self,
        bot: &Bot,
        who: &str,
        place: &Place,
    ) -> anyhow::Result<Result<LetIn, &'static str>> {
        const NOT_YOU: &str = "You can't do this. My owner decides who can.";
        let direct: Option<bool> = sqlx::query_scalar(
            "SELECT direct FROM bot_threads WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_optional(&self.pool)
        .await?;
        let service = self.of(bot);
        let failed = |failure: Failure| {
            super::note(&failure, "look who clicked");
            Ok(Err(UNKNOWN))
        };
        let person = match service.person(&bot.login, who).await {
            Ok(person) => person.unwrap_or_else(|| Person {
                is_guest: true,
                ..Person::default()
            }),
            Err(failure) => return failed(failure),
        };
        let direct = direct.unwrap_or_default();
        let id = bot.user.user_id;
        let Some(mut found) = self
            .let_in(id, who, &person, &place.channel, direct)
            .await?
        else {
            return Ok(Err(NOT_YOU));
        };
        // Such as a merge that it asked about before.
        if self.is_off(id).await? {
            return Ok(Err(OFF));
        }
        // Whoever only looks at a channel may see the buttons too.
        if found.needs_place() {
            match service.is_in(&bot.login, who, &place.channel).await {
                Ok(true) => {}
                Ok(false) if !found.is_by_place() => {
                    found.may_allow = found.own_allow;
                    found.may_merge = found.own_merge;
                }
                Ok(false) => {
                    return Ok(Err(if service.has_roles() {
                        "Only people who can write in this channel can do this."
                    } else {
                        "Only people in this channel can do this. Join it first."
                    }));
                }
                Err(failure) => return failed(failure),
            }
        }
        Ok(Ok(found))
    }

    /// Whom to call when a thread has to answer something. Nobody if everyone there can.
    pub(super) async fn callers(&self, place: &Place, merges: bool) -> sqlx::Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT id FROM (
                 SELECT owner_account AS id, 0 AS position FROM bots
                 WHERE id = $1 AND owner_account IS NOT NULL
                 UNION
                 SELECT id, 1 FROM bot_guests WHERE bot = $1 AND kind = 'person'
                     AND CASE WHEN $3 THEN may_merge ELSE may_allow END) x
             WHERE NOT EXISTS (SELECT 1 FROM bot_guests
                 WHERE bot = $1 AND kind = 'channel' AND id = $2
                     AND CASE WHEN $3 THEN may_merge ELSE may_allow END)
                 -- Whoever is there hears everything anyway, and nobody else can be called.
                 AND NOT EXISTS (SELECT 1 FROM bot_threads
                     WHERE bot = $1 AND channel = $2 AND direct)
             ORDER BY position, id",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(merges)
        .fetch_all(&self.pool)
        .await
    }
}
