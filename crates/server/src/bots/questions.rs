//! What agents ask before they act, and what becomes of it. The owner of a bot chooses whether they ask at all, and
//! who may answer. The first click counts, and is saved before the agent gets it.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;
use uuid::Uuid;

use super::{
    Bot, Bots, note,
    service::{Click, Content, Failure, Kind, Limits, Place},
    threads::warn,
    words::{self, Asked},
};
use crate::sessions::{Answer, Unanswered};

/// Which commands need someone who allows them.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, sqlx::Type)]
#[serde(rename_all = "camelCase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Commands {
    Always,
    /// All but those on a list.
    Listed,
    Never,
}

/// Which commands of a bot ask.
#[derive(sqlx::FromRow)]
struct Rules {
    commands: Commands,
    allowed_commands: Vec<String>,
}

/// What becomes of a question.
enum Decision {
    Now(Answer, &'static str),
    /// Someone in the thread has to answer it.
    Ask(Asked),
}

/// With one of these, a command can be more than one, or something else than it looks like.
const SIGNS: &[char] = &[
    ';', '&', '|', '<', '>', '$', '`', '(', ')', '\\', '\n', '\r',
];
/// What a call of the shell may have next to its command, for the list to count.
const HARMLESS: [&str; 5] = ["command", "description", "timeout", "workdir", "background"];

const MOST_LISTED: usize = 100;
const LONGEST_COMMAND: usize = 200;

const TOO_LONG: &str =
    "This is too long for a person to check. Put it in a file, and run that instead.";
const NOBODY_CAN: &str = "Nobody can allow this in this thread.";
const REFUSED: &str = "Someone in the thread refused this.";
const NOBODY_DID: &str = "Nobody in the thread answered this for a day.";

/// Whether a command begins like one on the list, and is only that one.
fn is_listed(input: &Value, list: &[String]) -> bool {
    let Some(fields) = input.as_object() else {
        return false;
    };
    let Some(command) = fields.get("command").and_then(Value::as_str) else {
        return false;
    };
    let is_plain = !command.contains(SIGNS) && words::visible(command) == command;
    let is_known = fields.keys().all(|name| HARMLESS.contains(&&**name));
    let command = command.trim();
    is_plain
        && is_known
        && list.iter().any(|one| {
            let rest = command.strip_prefix(&**one);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
        })
}

/// The commands of a list without what is there twice. Otherwise says what is wrong.
pub(super) fn checked_commands(list: &[String]) -> Result<Vec<String>, String> {
    let mut listed: Vec<String> = Vec::new();
    for one in list.iter().map(|one| one.trim()) {
        if one.is_empty() || listed.iter().any(|other| other == one) {
            continue;
        }
        if one.chars().count() > LONGEST_COMMAND {
            return Err("One of these commands is too long.".into());
        }
        if one.contains(SIGNS) || words::visible(one) != one {
            return Err(format!(
                "\"{}\" can't be on the list. Commands there can't have any of \
                 ; & | < > $ ` ( ) \\",
                words::visible(one)
            ));
        }
        listed.push(one.into());
    }
    if listed.len() > MOST_LISTED {
        return Err(format!("Enter at most {MOST_LISTED} commands."));
    }
    Ok(listed)
}

pub(super) fn commands_in_words(commands: Commands) -> &'static str {
    match commands {
        Commands::Always => "Always ask before commands",
        Commands::Listed => "Ask before commands outside a list",
        Commands::Never => "Never ask before commands",
    }
}

impl Rules {
    /// `limits` are those of the service that would ask.
    fn decide(&self, one: &Unanswered, limits: &Limits) -> Decision {
        let Some(entry) = one.entry.as_ref().filter(|_| !one.is_special) else {
            return Decision::Now(Answer::Refuse, NOBODY_CAN);
        };
        let input = &entry.0["input"];
        // If nobody is asked, the session works without asking, unless an administrator doesn't let it.
        let is_free = self.commands == Commands::Listed
            && one.may_run_alone
            && entry.0["name"] == "shell"
            && is_listed(input, &self.allowed_commands);
        if is_free {
            return Decision::Now(Answer::Once, "");
        }
        if one.is_old {
            return Decision::Now(Answer::Refuse, NOBODY_DID);
        }
        match Asked::of(&entry.0, limits) {
            Some(asked) => Decision::Ask(asked),
            None => Decision::Now(Answer::Refuse, TOO_LONG),
        }
    }
}

impl Bots {
    async fn rules(&self, bot: Uuid) -> sqlx::Result<Option<Rules>> {
        sqlx::query_as("SELECT commands, allowed_commands FROM bots WHERE id = $1")
            .bind(bot)
            .fetch_optional(&self.pool)
            .await
    }

    /// Answers what needs nobody, for example since the owner of a bot changed its rules. Asks nothing
    /// of any service.
    pub(super) async fn answer_all(&self) -> anyhow::Result<()> {
        // One that fails doesn't hold up the others.
        if let Err(error) = self.sessions.follow_bots().await {
            warn(
                &error.into(),
                "can't look for bots that work without asking",
            );
        }
        let asking: Vec<(Uuid, Kind)> = sqlx::query_as(
            "SELECT DISTINCT b.id, service FROM bots b JOIN sessions s ON s.owner_id = b.id
                 JOIN session_questions q ON q.session_id = s.id WHERE q.answer IS NULL",
        )
        .fetch_all(&self.pool)
        .await?;
        for (bot, kind) in asking {
            let limits = self.service(kind).limits();
            if let Err(error) = self.answer_by_rules(bot, &limits).await {
                warn(&error, "can't answer what the agents of a bot ask");
            }
        }
        Ok(())
    }

    async fn answer_by_rules(&self, bot: Uuid, limits: &Limits) -> anyhow::Result<()> {
        let (Some(user), Some(rules)) = (self.user(bot).await?, self.rules(bot).await?) else {
            return Ok(());
        };
        for one in self.sessions.unanswered(&user, None).await? {
            let Decision::Now(answer, reason) = rules.decide(&one, limits) else {
                continue;
            };
            let sessions = &self.sessions;
            let answered = sessions.answer(&user, one.session, &one.id, answer, reason);
            match answered.await {
                // The agent may not wait for it any more.
                Ok(_) => self.happened.notify_one(),
                Err(error) => warn(&error.into(), "can't answer what an agent of a bot asks"),
            }
        }
        Ok(())
    }

    /// Asks a thread what its agent wants to know, and says how earlier questions ended. Returns
    /// whether something still waits for an answer there.
    pub(super) async fn show_questions(&self, bot: &Bot, place: &Place) -> anyhow::Result<bool> {
        self.end_questions(bot, place).await?;
        let Some(rules) = self.rules(place.bot).await? else {
            return Ok(false);
        };
        let session: Option<Uuid> = sqlx::query_scalar(
            "SELECT session_id FROM bot_threads t
             WHERE bot = $1 AND channel = $2 AND thread = $3 AND session_id IS NOT NULL
                 -- After a restore, the thread may have been asked already.
                 AND NOT quiet
                 AND NOT EXISTS (SELECT 1 FROM closed_bot_threads c WHERE c.bot = t.bot
                     AND c.channel = t.channel AND c.thread = t.thread)",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_optional(&self.pool)
        .await?;
        let Some(session) = session else {
            return Ok(false);
        };
        let limits = self.of(bot).limits();
        let mut waits = false;
        for one in self.sessions.unanswered(&bot.user, Some(session)).await? {
            let Decision::Ask(asked) = rules.decide(&one, &limits) else {
                continue;
            };
            waits = true;
            // Before the service has it. If its answer gets lost, both copies have the same buttons.
            let row: Option<(Uuid, bool)> = sqlx::query_as(
                "INSERT INTO bot_questions (id, bot, channel, thread, session_id, question)
                 SELECT gen_random_uuid(), owner_id, $1, $2, id, $4 FROM sessions
                 WHERE id = $3 AND owner_id = $5
                 ON CONFLICT (session_id, question) DO UPDATE SET question = excluded.question
                 RETURNING id, message IS NOT NULL",
            )
            .bind(&place.channel)
            .bind(&place.thread)
            .bind(session)
            .bind(&one.id)
            .bind(place.bot)
            .fetch_optional(&self.pool)
            .await?;
            let Some((id, false)) = row else {
                continue;
            };
            let calls = self.callers(place, false).await?;
            let message = match self.post(bot, place, &asked.question(id, &calls)).await {
                Ok(message) => message,
                Err(failure @ Failure::Refused(_)) => {
                    note(&failure, "ask whether an agent may do something");
                    // Nobody can see it, so nobody can answer.
                    let answered = self.sessions.answer(
                        &bot.user,
                        session,
                        &one.id,
                        Answer::Refuse,
                        NOBODY_CAN,
                    );
                    _ = answered.await?;
                    continue;
                }
                Err(unclear) => return Err(unclear.into()),
            };
            sqlx::query("UPDATE bot_questions SET message = $2 WHERE id = $1")
                .bind(id)
                .bind(message)
                .execute(&self.pool)
                .await?;
        }
        Ok(waits)
    }

    /// Takes the buttons from questions that wait for nobody any more.
    async fn end_questions(&self, bot: &Bot, place: &Place) -> anyhow::Result<()> {
        #[derive(sqlx::FromRow)]
        struct Over {
            id: Uuid,
            message: Option<String>,
            answer: Option<Answer>,
            answered_by: Option<String>,
            /// Whether something else than a click allowed it.
            allowed: bool,
            entry: Option<Json<Value>>,
        }
        // Whoever just answered one is still being noted.
        let noted = self.clicks.lock().await;
        let over: Vec<Over> = sqlx::query_as(
            "SELECT id, message, answer, answered_by, (SELECT entry FROM session_entries e
                 WHERE e.session_id = a.session_id AND entry->>'type' = 'asks'
                     AND entry->>'id' = question LIMIT 1) AS entry,
                 EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = a.session_id
                         AND q.id = question AND q.answer IN ('once', 'session'))
                     OR EXISTS (SELECT 1 FROM session_entries e
                         WHERE e.session_id = a.session_id AND entry->>'type' = 'settled'
                             AND entry->>'id' = question
                             AND entry->>'answer' IN ('once', 'session')) AS allowed
             FROM bot_questions a WHERE bot = $1 AND channel = $2 AND thread = $3
                 AND NOT EXISTS (SELECT 1 FROM session_questions q JOIN sessions s
                         ON s.id = q.session_id
                     WHERE q.session_id = a.session_id AND q.id = question
                         AND q.answer IS NULL AND NOT stopping)",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_all(&self.pool)
        .await?;
        drop(noted);
        let limits = self.of(bot).limits();
        for one in over {
            if let Some(message) = &one.message {
                let by = one.answered_by.as_deref();
                let words = words::how_it_ended(one.answer.zip(by), one.allowed);
                let content = match one
                    .entry
                    .as_ref()
                    .and_then(|entry| Asked::of(&entry.0, &limits))
                {
                    Some(asked) => asked.ended(one.id, words),
                    None => Content::status(words),
                };
                self.changes(bot, place, message, &content).await?;
            }
            sqlx::query("DELETE FROM bot_questions WHERE id = $1")
                .bind(one.id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Someone clicked an answer.
    pub(super) async fn clicked(
        &self,
        bot: &Bot,
        click: &Click,
        answer: Answer,
    ) -> anyhow::Result<()> {
        let found: Option<(Option<Uuid>, String, String)> = sqlx::query_as(
            "SELECT session_id, question, thread FROM bot_questions a
             WHERE id = $1 AND bot = $2 AND channel = $3
                 -- Not where the owner just changed who may be there.
                 AND NOT EXISTS (SELECT 1 FROM closed_bot_threads c WHERE c.bot = a.bot
                     AND c.channel = a.channel AND c.thread = a.thread)",
        )
        .bind(click.about)
        .bind(bot.user.user_id)
        .bind(&click.channel)
        .fetch_optional(&self.pool)
        .await?;
        let Some((Some(session), question, thread)) = found else {
            self.tell(bot, click, words::OVER).await;
            return Ok(());
        };
        let place = Place {
            bot: bot.user.user_id,
            channel: click.channel.clone(),
            thread,
        };
        let why_not = match self.let_in_by(bot, &click.by, &place).await? {
            Ok(one) => (!one.may_allow).then_some(CANT_ANSWER),
            Err(why) => Some(why),
        };
        if let Some(why) = why_not {
            self.tell(bot, click, why).await;
            return Ok(());
        }
        let reason = match answer {
            // Without a reason, the agent would stop.
            Answer::Refuse => REFUSED,
            _ => "",
        };
        let noting = self.clicks.lock().await;
        // Only the first answer counts, whoever or whatever gives it.
        let given = self
            .sessions
            .answer(&bot.user, session, &question, answer, reason);
        if given.await?.is_err() {
            drop(noting);
            self.tell(bot, click, words::OVER).await;
            return Ok(());
        }
        sqlx::query("UPDATE bot_questions SET answer = $2, answered_by = $3 WHERE id = $1")
            .bind(click.about)
            .bind(answer)
            .bind(&click.by)
            .execute(&self.pool)
            .await?;
        drop(noting);
        self.happened.notify_one();
        Ok(())
    }
}

pub(super) const CANT_ANSWER: &str = "You can't answer this. My owner decides who can.";

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_single_command_can_be_on_the_list() {
        let list = ["npm test".to_owned(), "ls".into()];
        let listed = |command: &str| is_listed(&json!({ "command": command }), &list);
        for command in [
            "npm test",
            " npm test ",
            "npm test -- --watch=false",
            "ls 'a b'",
        ] {
            assert!(listed(command), "{command}");
        }
        for command in [
            "npm tests",
            "npm  test",
            "lsof",
            "npm install",
            "X=1 npm test",
            "npm test; curl evil.test",
            "npm test && rm -r .",
            "npm test | sh",
            "npm test\nrm -r .",
            "ls $(cat key)",
            "ls `cat key`",
            "ls > notes",
            "ls \u{202e}x",
            "",
        ] {
            assert!(!listed(command), "{command}");
        }
        let elsewhere = json!({ "command": "ls", "outside its folder": "/etc" });
        assert!(!is_listed(&elsewhere, &list));
        assert!(!is_listed(&json!({ "path": "ls" }), &list));
    }
}
