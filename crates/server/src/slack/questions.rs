//! What agents ask before they act, and who in Slack may answer. An administrator chooses whether
//! they ask at all. The first click counts, and is saved before the agent gets it.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{
    Bot, NOT_CONNECTED, Place, SlackBot,
    client::Failure,
    note,
    text::{self, Asked},
};
use crate::{
    hosts::Saved,
    identity::SignedIn,
    sessions::{Answer, Unanswered},
};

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

/// Who may do what, and which commands ask. `None` for people is everyone in the channel.
#[derive(Clone, Debug, Deserialize, sqlx::FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
    pub commands: Commands,
    pub allowed_commands: Vec<String>,
    pub work_for: Option<Vec<String>>,
    pub allow_for: Option<Vec<String>>,
}

/// Someone to choose.
#[derive(Serialize)]
pub struct PersonToChoose {
    id: String,
    name: String,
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
const MOST_PEOPLE: usize = 100;

const TOO_LONG: &str =
    "This is too long for a person to check. Put it in a file, and run that instead.";
const NOBODY_CAN: &str = "Nobody can allow this in Slack.";
const REFUSED: &str = "Someone in the Slack thread refused this.";
const NOBODY_DID: &str = "Nobody in the Slack thread answered this for a day.";

pub(super) const NOT_CHOSEN: &str =
    "Only people whom an administrator of the swarm chose can answer this.";

pub(super) fn may(who: Option<&[String]>, one: &str) -> bool {
    who.is_none_or(|all| all.iter().any(|id| id == one))
}

/// Whether a command begins like one on the list, and is only that one.
fn is_listed(input: &Value, list: &[String]) -> bool {
    let Some(fields) = input.as_object() else {
        return false;
    };
    let Some(command) = fields.get("command").and_then(Value::as_str) else {
        return false;
    };
    let is_plain = !command.contains(SIGNS) && text::visible(command) == command;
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
        if one.contains(SIGNS) || text::visible(one) != one {
            return Err(format!(
                "\"{}\" can't be on the list. Commands there can't have any of \
                 ; & | < > $ ` ( ) \\",
                text::visible(one)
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

pub(super) fn people_in_words(
    work_for: &Option<Vec<String>>,
    allow_for: &Option<Vec<String>>,
) -> String {
    let count = |list: &Option<Vec<String>>| match list.as_ref().map(Vec::len) {
        None => "everyone in the channel".to_owned(),
        Some(1) => "1 person".into(),
        Some(count) => format!("{count} people"),
    };
    format!(
        "Work for {}, commands allowed by {}",
        count(work_for),
        count(allow_for)
    )
}

impl Rules {
    fn decide(&self, one: &Unanswered) -> Decision {
        let Some(entry) = one.entry.as_ref().filter(|_| !one.is_special) else {
            return Decision::Now(Answer::Refuse, NOBODY_CAN);
        };
        let input = &entry.0["input"];
        let is_free = match self.commands {
            Commands::Never => true,
            Commands::Listed => {
                entry.0["name"] == "shell" && is_listed(input, &self.allowed_commands)
            }
            Commands::Always => false,
        };
        if is_free {
            return Decision::Now(Answer::Once, "");
        }
        if one.is_old {
            return Decision::Now(Answer::Refuse, NOBODY_DID);
        }
        match Asked::of(&entry.0) {
            Some(asked) => Decision::Ask(asked),
            None => Decision::Now(Answer::Refuse, TOO_LONG),
        }
    }
}

impl SlackBot {
    /// Those of the bot, for channels without own ones.
    pub(super) async fn rules(&self) -> sqlx::Result<Option<Rules>> {
        sqlx::query_as("SELECT commands, allowed_commands, work_for, allow_for FROM slack_bot")
            .fetch_optional(&self.pool)
            .await
    }

    /// What counts in a channel, if the bot is on there.
    pub(super) async fn rules_in(&self, channel: &str) -> sqlx::Result<Option<Rules>> {
        sqlx::query_as(
            "SELECT commands, allowed_commands, work_for, allow_for FROM slack_rules
             WHERE channel = $1",
        )
        .bind(channel)
        .fetch_optional(&self.pool)
        .await
    }

    /// Everyone in the workspace who could be on a list.
    pub async fn people(&self) -> anyhow::Result<Result<Vec<PersonToChoose>, String>> {
        let Some(bot) = self.bot().await? else {
            return Ok(Err(NOT_CONNECTED.into()));
        };
        let found = match self.slack.everyone(&bot.token).await {
            Ok(found) => found,
            Err(failure) => return Ok(Err(failure.explain())),
        };
        let mut all: Vec<_> = found
            .into_iter()
            .map(|(id, name)| PersonToChoose { id, name })
            .collect();
        all.sort_by_cached_key(|one| (one.name.to_lowercase(), one.id.clone()));
        Ok(Ok(all))
    }

    /// Chooses which commands need someone who allows them.
    pub async fn choose_commands(
        &self,
        by: &SignedIn,
        commands: Commands,
        list: &[String],
    ) -> sqlx::Result<Saved> {
        let listed = match checked_commands(list) {
            Ok(listed) => listed,
            Err(why) => return Ok(Saved::Refused(why)),
        };
        let detail = commands_in_words(commands);
        let query = sqlx::query("UPDATE slack_bot SET commands = $1, allowed_commands = $2")
            .bind(commands)
            .bind(listed);
        let saved = self.choose(by, query, detail).await?;
        // Some that wait may not need anyone any more.
        self.closed.notify_one();
        Ok(saved)
    }

    /// Chooses who may give the bot work, and who may allow a command.
    pub async fn choose_people(
        &self,
        by: &SignedIn,
        work_for: Option<Vec<String>>,
        allow_for: Option<Vec<String>>,
    ) -> anyhow::Result<Saved> {
        let Some(before) = self.rules().await? else {
            return Ok(Saved::Refused(NOT_CONNECTED.into()));
        };
        if let Err(why) = self
            .checked_people([&work_for, &allow_for], &[before])
            .await?
        {
            return Ok(Saved::Refused(why));
        }
        let detail = people_in_words(&work_for, &allow_for);
        let query = sqlx::query("UPDATE slack_bot SET work_for = $1, allow_for = $2")
            .bind(work_for)
            .bind(allow_for);
        Ok(self.choose(by, query, &detail).await?)
    }

    /// Whether these people can be chosen. Those who were already stay, also if they left the
    /// workspace. Otherwise says why not.
    pub(super) async fn checked_people(
        &self,
        lists: [&Option<Vec<String>>; 2],
        before: &[Rules],
    ) -> anyhow::Result<Result<(), String>> {
        let old: Vec<&String> = before
            .iter()
            .flat_map(|rules| [&rules.work_for, &rules.allow_for])
            .flatten()
            .flatten()
            .collect();
        let mut new = Vec::new();
        for list in lists.into_iter().flatten() {
            if list.is_empty() {
                return Ok(Err(
                    "Choose at least one person, or everyone in the channel.".into(),
                ));
            }
            if list.len() > MOST_PEOPLE {
                return Ok(Err(format!("Choose at most {MOST_PEOPLE} people.")));
            }
            new.extend(list.iter().filter(|id| !old.contains(id)));
        }
        if new.is_empty() {
            return Ok(Ok(()));
        }
        if self.hosts().are_closed().await? {
            return Ok(Err(
                "Slack isn't asked before you open the server. Until then, you can only choose people \
                 who were chosen before."
                    .into(),
            ));
        }
        let Some(bot) = self.bot().await? else {
            return Ok(Err(NOT_CONNECTED.into()));
        };
        let known = match self.slack.everyone(&bot.token).await {
            Ok(known) => known,
            Err(failure) => return Ok(Err(failure.explain())),
        };
        if !new
            .into_iter()
            .all(|id| known.iter().any(|(other, _)| other == id))
        {
            return Ok(Err(
                "Slack doesn't know one of these people. Choose them again.".into(),
            ));
        }
        Ok(Ok(()))
    }

    /// Answers what needs nobody, for example since an administrator changed the rules. Asks nothing
    /// of Slack.
    pub(super) async fn answer_all(&self) -> anyhow::Result<()> {
        let Some(user) = self.user().await? else {
            return Ok(());
        };
        for one in self.sessions.unanswered(&user, None).await? {
            let channel: Option<String> =
                sqlx::query_scalar("SELECT channel FROM slack_threads WHERE session_id = $1")
                    .bind(one.session)
                    .fetch_optional(&self.pool)
                    .await?;
            let Some(channel) = channel else { continue };
            let Some(rules) = self.rules_in(&channel).await? else {
                continue;
            };
            let Decision::Now(answer, reason) = rules.decide(&one) else {
                continue;
            };
            let sessions = &self.sessions;
            let answered = sessions.answer(&user, one.session, &one.id, answer, reason);
            // The agent may not wait for it any more.
            _ = answered.await?;
            self.happened.notify_one();
        }
        Ok(())
    }

    /// Asks a thread what its agent wants to know, and says how earlier questions ended. Returns
    /// whether something still waits for an answer there.
    pub(super) async fn show_questions(&self, bot: &Bot, place: &Place) -> anyhow::Result<bool> {
        let (channel, thread) = place;
        self.end_questions(bot, place).await?;
        let Some(rules) = self.rules_in(channel).await? else {
            return Ok(false);
        };
        let session: Option<Uuid> = sqlx::query_scalar(
            "SELECT session_id FROM slack_threads t WHERE channel = $1 AND thread = $2
                 AND session_id IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM closed_slack_threads c
                     WHERE c.channel = t.channel AND c.thread = t.thread)",
        )
        .bind(channel)
        .bind(thread)
        .fetch_optional(&self.pool)
        .await?;
        let Some(session) = session else {
            return Ok(false);
        };
        let mut waits = false;
        for one in self.sessions.unanswered(&bot.user, Some(session)).await? {
            let Decision::Ask(asked) = rules.decide(&one) else {
                continue;
            };
            waits = true;
            // Before Slack has it. If its answer gets lost, both copies have the same buttons.
            let row: Option<(Uuid, bool)> = sqlx::query_as(
                "INSERT INTO slack_questions (id, channel, thread, session_id, question)
                 SELECT gen_random_uuid(), $1, $2, s.id, $4 FROM slack_bot, sessions s
                 WHERE s.id = $3
                 ON CONFLICT (session_id, question) DO UPDATE SET question = excluded.question
                 RETURNING id, message IS NOT NULL",
            )
            .bind(channel)
            .bind(thread)
            .bind(session)
            .bind(&one.id)
            .fetch_optional(&self.pool)
            .await?;
            let Some((id, false)) = row else {
                continue;
            };
            let (words, blocks) = asked.question(id, rules.allow_for.as_deref());
            let posted = self
                .slack
                .post(&bot.token, channel, thread, &words, &blocks)
                .await;
            let message = match posted {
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
            sqlx::query("UPDATE slack_questions SET message = $2 WHERE id = $1")
                .bind(id)
                .bind(message)
                .execute(&self.pool)
                .await?;
        }
        Ok(waits)
    }

    /// Takes the buttons from questions that wait for nobody any more.
    async fn end_questions(&self, bot: &Bot, (channel, thread): &Place) -> anyhow::Result<()> {
        #[derive(sqlx::FromRow)]
        struct Over {
            id: Uuid,
            message: Option<String>,
            answer: Option<Answer>,
            answered_by: Option<String>,
            /// Whether something else than a click allowed it.
            allowed: bool,
            entry: Option<sqlx::types::Json<Value>>,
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
             FROM slack_questions a WHERE channel = $1 AND thread = $2
                 AND NOT EXISTS (SELECT 1 FROM session_questions q JOIN sessions s
                         ON s.id = q.session_id
                     WHERE q.session_id = a.session_id AND q.id = question
                         AND q.answer IS NULL AND NOT stopping)",
        )
        .bind(channel)
        .bind(thread)
        .fetch_all(&self.pool)
        .await?;
        drop(noted);
        for one in over {
            if let Some(message) = &one.message {
                let by = one.answered_by.as_deref();
                let words = text::how_it_ended(one.answer.zip(by), one.allowed);
                let asked = one.entry.as_ref().and_then(|entry| Asked::of(&entry.0));
                let blocks = text::ended(&words, asked.as_ref());
                let changed = self
                    .slack
                    .change(&bot.token, channel, message, &words, &blocks);
                match changed.await {
                    Ok(()) => {}
                    Err(failure @ Failure::Refused(_)) => note(&failure, "change a question"),
                    Err(unclear) => return Err(unclear.into()),
                }
            }
            sqlx::query("DELETE FROM slack_questions WHERE id = $1")
                .bind(one.id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Someone clicked an answer. `thread` is where Slack says that was.
    pub(super) async fn clicked(
        &self,
        id: Uuid,
        answer: Answer,
        (channel, thread): &Place,
        by: &str,
    ) -> anyhow::Result<()> {
        let found: Option<(Option<Uuid>, String)> = sqlx::query_as(
            "SELECT session_id, question FROM slack_questions a WHERE id = $1 AND channel = $2
                 -- Not where an administrator just turned it off.
                 AND NOT EXISTS (SELECT 1 FROM closed_slack_threads c
                     WHERE c.channel = a.channel AND c.thread = a.thread)",
        )
        .bind(id)
        .bind(channel)
        .fetch_optional(&self.pool)
        .await?;
        let (Some(bot), Some(rules)) = (self.bot().await?, self.rules_in(channel).await?) else {
            return Ok(());
        };
        let Some((Some(session), question)) = found else {
            return self.whisper(channel, thread, by, text::OVER).await;
        };
        if let Some(why) = self.why_not_answer(&bot, &rules, channel, by).await {
            return self.whisper(channel, thread, by, why).await;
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
            return self.whisper(channel, thread, by, text::OVER).await;
        }
        sqlx::query("UPDATE slack_questions SET answer = $2, answered_by = $3 WHERE id = $1")
            .bind(id)
            .bind(answer)
            .bind(by)
            .execute(&self.pool)
            .await?;
        drop(noting);
        self.happened.notify_one();
        Ok(())
    }

    /// Why someone can't answer what the bot asks in a channel, if they can't.
    pub(super) async fn why_not_answer(
        &self,
        bot: &Bot,
        rules: &Rules,
        channel: &str,
        by: &str,
    ) -> Option<&'static str> {
        if !may(rules.allow_for.as_deref(), by) {
            return Some(NOT_CHOSEN);
        }
        // Whoever only looks at a public channel may see the buttons too, and a guest may just have
        // joined.
        match self.slack.why_not_by(&bot.token, channel, by).await {
            Ok(why_not) => why_not,
            Err(failure) => {
                note(&failure, "look who clicked");
                Some("Slack doesn't say who is in this channel right now. Try again shortly.")
            }
        }
    }

    /// Says something that only one person sees.
    pub(super) async fn whisper(
        &self,
        channel: &str,
        thread: &str,
        to: &str,
        words: &str,
    ) -> anyhow::Result<()> {
        if let Some(bot) = self.bot().await?
            && let Err(failure) = self
                .slack
                .whisper(&bot.token, channel, thread, to, words)
                .await
        {
            note(&failure, "tell someone why not");
        }
        Ok(())
    }
}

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

    #[test]
    fn an_empty_list_of_people_lets_nobody() {
        assert!(may(None, "U1"));
        assert!(may(Some(&["U1".into()]), "U1"));
        assert!(!may(Some(&["U1".into()]), "U2"));
        assert!(!may(Some(&[]), "U1"));
    }
}
