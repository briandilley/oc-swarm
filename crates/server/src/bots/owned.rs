//! The sessions of bots, for their owners. An owner reads and writes there from OpenCode or a browser, and the thread
//! sees what they write. Nobody else can, also no administrator.

use std::collections::HashMap;

use serde::Serialize;
use sqlx::types::Json;
use uuid::Uuid;

use super::{Bot, Bots, Kind, Place, service::Words, words, works_as};
use crate::{
    identity::SignedIn,
    sandboxes::Denied,
    session::Session,
    sessions::{Answer, Author, NewPrompt},
    stops::StoppedBy,
};

const MOST_LISTED: i64 = 200;
/// What every service shows in a few messages.
const LONGEST_TEXT: usize = 10_000;

/// A session of a bot, for the bot's owner. Only [`Bots::session_of`] makes one, so whoever has it may use the session
/// right now.
pub struct Owned {
    pub session: Uuid,
    /// What the bot does its work as.
    pub user: SignedIn,
    pub about: About,
    place: Place,
    owner_account: Option<String>,
    owner_name: String,
}

/// Whose session it is, and who reads there.
#[derive(Clone, Serialize)]
pub struct About {
    id: Uuid,
    name: String,
    /// As people call it.
    service: &'static str,
    /// Whether it is a direct message. Otherwise everyone in the channel reads along.
    direct: bool,
}

/// A session in the list.
#[derive(Serialize)]
pub struct Listed {
    #[serde(flatten)]
    session: Session,
    bot: About,
}

/// Where an owner writes from.
#[derive(Clone, Copy)]
pub enum WrittenFrom {
    OpenCode,
    Browser,
}

#[derive(sqlx::FromRow)]
struct Row {
    session: Uuid,
    bot: Uuid,
    username: String,
    name: String,
    service: Kind,
    direct: bool,
    channel: String,
    thread: String,
    owner_account: Option<String>,
    owner_account_name: String,
}

/// Whoever this doesn't find has no access. `runners` only has a bot while it may work, and only on machines of its
/// owner, so access ends along with either. A conversation that ended is as good as deleted, and an answer there would
/// come in the middle of the next one.
const OWNED: &str =
    "SELECT s.id AS session, b.id AS bot, username, b.name, service, direct, channel, thread,
         owner_account, owner_account_name
     FROM sessions s JOIN bots b ON b.id = s.owner_id JOIN users u ON u.id = b.id
         JOIN bot_threads t ON t.session_id = s.id AND t.bot = b.id
         JOIN runners r ON r.user_id = b.id AND r.machine_id = s.machine_id
     WHERE b.owner_id = $1 AND NOT t.ended";

/// What someone wrote, as the thread shows it. Their name can have no signs of Markdown.
fn shown(name: &str, from: WrittenFrom, text: &str) -> String {
    let mut safe = String::new();
    for one in name.chars() {
        if one.is_ascii_punctuation() {
            safe.push('\\');
        }
        safe.push(one);
    }
    let safe = words::visible(&safe);
    let from = match from {
        WrittenFrom::OpenCode => "from OpenCode",
        WrittenFrom::Browser => "on the swarm's web page",
    };
    format!("**{safe} wrote {from}:**\n\n{text}")
}

impl Bots {
    /// Says as which bot someone may use a session, if they may at all. This is the only place that decides that.
    pub async fn session_of(&self, by: &SignedIn, session: Uuid) -> sqlx::Result<Option<Owned>> {
        let query = format!("{OWNED} AND s.id = $2");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(by.user_id)
            .bind(session)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|row| Owned {
            session: row.session,
            about: self.about(&row),
            user: works_as(row.bot, row.username),
            place: Place {
                bot: row.bot,
                channel: row.channel,
                thread: row.thread,
            },
            owner_account: row.owner_account,
            owner_name: row.owner_account_name,
        }))
    }

    fn about(&self, row: &Row) -> About {
        About {
            id: row.bot,
            name: row.name.clone(),
            service: self.service(row.service).name(),
            direct: row.direct,
        }
    }

    /// The sessions of all bots of someone, or of one, the latest first.
    pub async fn sessions_of_all(
        &self,
        by: &SignedIn,
        bot: Option<Uuid>,
    ) -> sqlx::Result<Vec<Listed>> {
        let query =
            format!("{OWNED} AND ($3::uuid IS NULL OR b.id = $3) ORDER BY active_at DESC LIMIT $2");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(by.user_id)
            .bind(MOST_LISTED)
            .bind(bot)
            .fetch_all(&self.pool)
            .await?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.session).collect();
        let sessions = self.sessions.these(&ids).await?.into_iter();
        let listed = sessions.filter_map(|session| {
            let row = rows.iter().find(|row| row.session == session.id())?;
            Some(Listed {
                bot: self.about(row),
                session,
            })
        });
        Ok(listed.collect())
    }

    /// Whose sessions these are, without any that someone may not use.
    pub async fn whose(
        &self,
        by: &SignedIn,
        sessions: &[Uuid],
    ) -> sqlx::Result<HashMap<Uuid, About>> {
        let query = format!("{OWNED} AND s.id = ANY($2)");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(by.user_id)
            .bind(sessions)
            .fetch_all(&self.pool)
            .await?;
        let about = rows.iter().map(|row| (row.session, self.about(row)));
        Ok(about.collect())
    }

    pub async fn has_some(&self, by: &SignedIn) -> sqlx::Result<bool> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bots WHERE owner_id = $1)")
            .bind(by.user_id)
            .fetch_one(&self.pool)
            .await
    }

    /// Returns once someone may not use a session of a bot any more.
    pub async fn session_lost(self, by: SignedIn, session: Uuid) {
        let changes = self.hosts().changes();
        crate::lasting::lost(changes, || async {
            let found = self.session_of(&by, session).await?;
            Ok(found.is_none().then_some(()))
        })
        .await;
    }

    /// Where a prompt of someone arrived, if that is a session of one of their bots.
    pub async fn arrived(
        &self,
        by: &SignedIn,
        prompt: Uuid,
    ) -> sqlx::Result<Option<(Uuid, Option<String>)>> {
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT session_id FROM bot_written w JOIN sessions s ON s.id = session_id
                 JOIN bots b ON b.id = s.owner_id
             WHERE prompt_id = $1 AND b.owner_id = $2 LIMIT 1",
        )
        .bind(prompt)
        .bind(by.user_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(session) = found else {
            return Ok(None);
        };
        match self.session_of(by, session).await? {
            Some(owned) => self.sessions.arrived(&owned.user, prompt).await,
            None => Ok(None),
        }
    }

    /// Has a session go on with what the bot's owner writes. The thread shows that before the answer.
    pub async fn write(
        &self,
        owned: &Owned,
        id: Option<Uuid>,
        text: &str,
        from: WrittenFrom,
    ) -> anyhow::Result<Result<(), Denied>> {
        let (user, session, place) = (&owned.user, owned.session, &owned.place);
        // First, because it may be too late for another one.
        if self.sessions.with_prompt(user, id).await? == Some(session) {
            return Ok(Ok(()));
        }
        if text.chars().count() > LONGEST_TEXT {
            return Ok(Denied::unavailable(
                "That is too long for the thread. Write at most 10,000 characters.",
            ));
        }
        let service = owned.about.service;
        let bot = self.bot(place.bot).await?;
        let bot = bot.filter(|bot| {
            let refusal = self.of(bot).refusal(&bot.login);
            refusal.is_none_or(|refusal| !refusal.holds_off())
        });
        let Some(bot) = bot else {
            return Ok(Denied::unavailable(&format!(
                "{service} doesn't let the bot in right now, so nobody there would see this. Its page \
                 says what to do."
            )));
        };
        let Some(account) = &owned.owner_account else {
            return Ok(Denied::unavailable(&format!(
                "First, say on the bot's page who you are in {service}."
            )));
        };
        let work = match self.ready(place).await? {
            Ok(work) => work,
            Err(not) => return Ok(Denied::unavailable(&not.for_owner)),
        };
        if !self.can_go_on(&bot, session, work.machine).await? {
            return Ok(Denied::unavailable(&format!(
                "This session can't go on. Write in {service}, and the bot begins a new one there."
            )));
        }
        let chosen = self.use_model(&bot, session, work.connection, &work.model);
        if let Err(denied) = chosen.await? {
            return Ok(Err(denied));
        }
        let name = match owned.owner_name.trim() {
            "" => "My owner",
            name => name,
        };
        let prompt = NewPrompt {
            id: Some(id.unwrap_or_else(Uuid::new_v4)),
            text: words::message(Some(name), false, true, text, &[]),
            files: Vec::new(),
            author: Author::OwnerOfBot {
                account: account.clone(),
                shown: shown(name, from, text),
            },
        };
        if let Err(denied) = self.sessions.prompt(user, session, &prompt).await? {
            return Ok(Err(denied));
        }
        sqlx::query(
            "UPDATE bot_threads SET note = NULL, warned_at = NULL, used_at = now()
             WHERE session_id = $1",
        )
        .bind(session)
        .execute(&self.pool)
        .await?;
        self.state(place.bot, |state| state.trouble = None);
        self.happened.notify_one();
        Ok(Ok(()))
    }

    /// Answers what an agent asks, as if the bot's owner had pressed the button in the thread.
    pub async fn answer_for(
        &self,
        owned: &Owned,
        question: &str,
        answer: Answer,
        reason: &str,
    ) -> sqlx::Result<Result<(), Denied>> {
        // Until it is noted whose answer it was, the thread doesn't look.
        let noting = self.clicks.lock().await;
        let (user, session) = (&owned.user, owned.session);
        let given = self
            .sessions
            .answer(user, session, question, answer, reason);
        if let Err(denied) = given.await? {
            return Ok(Err(denied));
        }
        sqlx::query(
            "UPDATE bot_questions SET answer = $3, answered_by = $4
             WHERE session_id = $1 AND question = $2",
        )
        .bind(session)
        .bind(question)
        .bind(answer)
        .bind(&owned.owner_account)
        .execute(&self.pool)
        .await?;
        drop(noting);
        self.happened.notify_one();
        Ok(Ok(()))
    }

    /// Stops the agent, as if the bot's owner had pressed the button in the thread. The rest is as in
    /// [`crate::sessions::Sessions::stop`].
    pub async fn stop_as_owner(
        &self,
        owned: &Owned,
        last: Option<Uuid>,
    ) -> anyhow::Result<Result<Option<String>, Denied>> {
        let by = match &owned.owner_account {
            Some(account) => Words::from("Stopped by ").person(account),
            None => "Stopped by my owner".into(),
        };
        let (user, session) = (&owned.user, owned.session);
        // Otherwise it would be about whatever the agent does next.
        sqlx::query(
            "UPDATE bot_threads SET note = $2 WHERE session_id = $1 AND (status IS NOT NULL
                 OR EXISTS (SELECT 1 FROM busy_sessions b WHERE b.id = session_id))",
        )
        .bind(session)
        .bind(Json(by.text(". Write here to go on.")))
        .execute(&self.pool)
        .await?;
        let stopped = self.sessions.stop(user, session, StoppedBy::Owner, last);
        let stopped = stopped.await?;
        self.happened.notify_one();
        Ok(stopped)
    }

    /// Posts what the bot's owner wrote in a session, if the thread hasn't seen it yet. With `entry`, only the prompt
    /// that has this ID in the conversation.
    pub(super) async fn show_written(
        &self,
        bot: &Bot,
        place: &Place,
        session: Uuid,
        entry: Option<&str>,
    ) -> anyhow::Result<()> {
        let written: Vec<(Uuid, String, i32)> = sqlx::query_as(
            "SELECT prompt_id, text, parts FROM bot_written w
             WHERE session_id = $1 AND NOT posted AND ($2 IS NULL OR EXISTS (SELECT 1 FROM prompt_ids p
                 WHERE p.id = prompt_id AND p.session_id = w.session_id AND entry_id = $2))
             ORDER BY created_at, prompt_id",
        )
        .bind(session)
        .bind(entry)
        .fetch_all(&self.pool)
        .await?;
        for (prompt, text, had) in written {
            let parts = self.of(bot).parts(&text).into_iter();
            for part in parts.skip(usize::try_from(had).unwrap_or_default()) {
                if self.closed(place).await? != Some(None) {
                    return Ok(());
                }
                if let Err(why) = self.post_formed(bot, place, part, None, None).await? {
                    let service = self.of(bot).name();
                    self.has_trouble(
                        place.bot,
                        &format!("{service} didn't show what you wrote: {why}"),
                    );
                    break;
                }
                sqlx::query(
                    "UPDATE bot_written SET parts = parts + 1
                     WHERE session_id = $1 AND prompt_id = $2",
                )
                .bind(session)
                .bind(prompt)
                .execute(&self.pool)
                .await?;
            }
            sqlx::query(
                "UPDATE bot_written SET posted = true, text = ''
                 WHERE session_id = $1 AND prompt_id = $2",
            )
            .bind(session)
            .bind(prompt)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_no_signs_of_its_own() {
        let shown = shown("*Alex* [x](y)\u{202e}", WrittenFrom::OpenCode, "Hi *there*");
        assert_eq!(
            shown,
            "**\\*Alex\\* \\[x\\]\\(y\\)⟨U+202E⟩ wrote from OpenCode:**\n\nHi *there*"
        );
    }
}
