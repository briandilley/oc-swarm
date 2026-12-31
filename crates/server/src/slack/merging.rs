//! Merging. An agent only has the thread asked, and the server merges once someone there presses the
//! button. A yes is for one commit, so a later push needs a new one.

use std::{
    sync::{MutexGuard, PoisonError},
    time::Duration,
};

use serde_json::Value;
use tokio::time::sleep;
use uuid::Uuid;

use super::{
    Bot, Place, SlackBot,
    code::{Code, GITHUB_PROBLEM, NOT_IN_A_THREAD, Work, why_not},
    note, text,
};
use crate::{
    github::{
        self,
        bot::{BotRepository, May, Mergeable, NoPullRequest, address_of},
    },
    vault::Secret,
};

const TRIES: usize = 4;
const BETWEEN_TRIES: Duration = Duration::from_secs(2);
/// How much of a commit's name people see.
const SHOWN_OF_A_COMMIT: usize = 7;

/// How soon an agent can have a thread asked again about what someone just decided. In minutes.
const ANSWER_COUNTS_FOR: i32 = 5;
/// After this, a question may be far up, or someone may have deleted its message. Also in minutes.
const QUESTION_COUNTS_FOR: i32 = 60;

const MAY_NOT: &str = "An administrator doesn't let the bot merge in this channel.";

/// What a thread was asked.
#[derive(sqlx::FromRow)]
struct Question {
    repository: i64,
    pull_request: i64,
    commit: String,
    title: String,
    base: String,
    message: Option<String>,
    /// Where it can be pushed from.
    branch: String,
}

/// What GitHub says about a pull request, and what is needed to merge it.
struct Found {
    login: Secret,
    repository: BotRepository,
    one: Mergeable,
}

/// Why something isn't merged.
enum NotMerged {
    Refused(String),
    /// GitHub has a problem, and wasn't asked to merge yet.
    NotNow,
    /// Its answer got lost, so it may be merged. Has the link.
    Unknown(String),
}

impl From<NoPullRequest> for NotMerged {
    fn from(why: NoPullRequest) -> Self {
        match why {
            NoPullRequest::Refused(why) => Self::Refused(why),
            NoPullRequest::Unclear => Self::NotNow,
        }
    }
}

/// Takes a question from those that are being answered, also if that fails.
struct Answering<'a>(&'a SlackBot, Uuid);

impl Drop for Answering<'_> {
    fn drop(&mut self) {
        self.0.merging().remove(&self.1);
    }
}

impl SlackBot {
    fn merging(&self) -> MutexGuard<'_, std::collections::HashSet<Uuid>> {
        self.merging.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Nothing if someone else answers or replaces this question right now.
    fn answering(&self, id: Uuid) -> Option<Answering<'_>> {
        let is_first = self.merging().insert(id);
        is_first.then(|| Answering(self, id))
    }

    /// Asks a thread whether to merge its own pull request in a repository. Tells the agent how that
    /// went, and not what people answer.
    pub(super) async fn ask_to_merge(
        &self,
        session: Uuid,
        input: &Value,
    ) -> anyhow::Result<Result<String, String>> {
        let refused = |why: &str| Ok(Err(why.to_owned()));
        let wanted = input["repository"].as_str().unwrap_or_default().trim();
        let Some(place) = self.place_of(session).await? else {
            return refused(NOT_IN_A_THREAD);
        };
        if place.code != Code::Merge {
            return refused(MAY_NOT);
        }
        let work = match self.work_of(&place, wanted).await? {
            Ok(work) => work,
            Err(problem) => return Ok(Err(problem)),
        };
        let Some(number) = work.pull_request else {
            return refused(
                "This thread has no pull request there. Open one with pull_request first.",
            );
        };
        let found = match self.look(work.repository, number, &work.branch).await {
            Ok(found) => found,
            Err(NotMerged::Refused(why)) => return Ok(Err(why)),
            Err(NotMerged::NotNow | NotMerged::Unknown(_)) => return refused(GITHUB_PROBLEM),
        };
        let name = &found.repository.name;
        let address = address_of(name, number);
        if found.one.is_merged {
            return Ok(Ok(format!(
                "{address} is merged already. Commits that you pushed after that aren't in it. For \
                 those, open a new one with pull_request."
            )));
        }
        let place = (place.channel, place.thread);
        let (Some(bot), Some(rules)) = (self.bot().await?, self.rules_in(&place.0).await?) else {
            return refused(NOT_IN_A_THREAD);
        };
        let commit = &found.one.commit;
        // Two calls at once would both ask.
        let _turn = self.turn_of(&place).lock_owned().await;
        if let Some(why) = self.is_asked(&place, &work, &found.one).await? {
            return refused(why);
        }
        let asked = format!(
            "The thread now has a button to merge {address}. You don't hear whether someone presses \
             it, so don't wait for that. If you push again, use this tool again, because the button is \
             only for what is there now."
        );
        let Some(id) = self.new_question(&bot, &place, &work, &found.one).await? else {
            return refused("Someone in the thread is just answering that. Look again shortly.");
        };
        let what = format!(
            "<{address}|{name}#{number}> into `{}`, as of commit <https://{}/{name}/commit/{commit}|{}>",
            text::escape(&found.one.base),
            github::HOST,
            shown(commit),
        );
        let only = rules.allow_for.as_deref();
        let (words, blocks) = text::merge_question(&what, &found.one.title, id, only);
        match self.post(&bot, &place, &words, &blocks).await {
            Ok(message) => {
                sqlx::query("UPDATE slack_merges SET message = $2 WHERE id = $1")
                    .bind(id)
                    .bind(message)
                    .execute(&self.pool)
                    .await?;
                Ok(Ok(asked))
            }
            // The next try posts it again. If only the answer got lost, both have the same buttons.
            Err(failure) => {
                note(&failure, "ask whether to merge");
                refused("Slack didn't take the question. Try again shortly.")
            }
        }
    }

    /// Why a thread isn't asked again, if so. Each question calls people, and an agent that was tricked could ask
    /// until someone gives in.
    async fn is_asked(
        &self,
        (channel, thread): &Place,
        work: &Work,
        one: &Mergeable,
    ) -> sqlx::Result<Option<&'static str>> {
        let before: Option<bool> = sqlx::query_scalar(
            "SELECT answered_at IS NOT NULL FROM slack_merges
             WHERE channel = $1 AND thread = $2 AND repository = $3 AND pull_request = $4
                 AND commit = $5 AND (answered_at > now() - make_interval(mins => $8)
                     OR answered_at IS NULL AND message IS NOT NULL
                         -- With other words or another branch, the thread has to see those soon.
                         AND asked_at > now() - make_interval(mins =>
                             CASE WHEN title = $6 AND base = $7 THEN $9 ELSE $8 END))",
        )
        .bind(channel)
        .bind(thread)
        .bind(work.repository)
        .bind(work.pull_request)
        .bind(&one.commit)
        .bind(&one.title)
        .bind(&one.base)
        .bind(ANSWER_COUNTS_FOR)
        .bind(QUESTION_COUNTS_FOR)
        .fetch_optional(&self.pool)
        .await?;
        Ok(before.map(|is_answered| match is_answered {
            true => {
                "Someone in the thread just answered this for the same commit, and the thread shows how that \
                 went. Don't ask again now. That works in a few minutes, or after another push."
            }
            false => {
                "The thread has a button for this already. You don't hear whether someone presses it, so \
                 don't wait for that, and don't ask again."
            }
        }))
    }

    /// Notes what a thread is asked, and ends an older question about the same repository, because
    /// nobody knows whether its buttons are still there. Returns nothing while someone answers that.
    async fn new_question(
        &self,
        bot: &Bot,
        (channel, thread): &Place,
        work: &Work,
        one: &Mergeable,
    ) -> anyhow::Result<Option<Uuid>> {
        let before: Option<(Uuid, Option<String>)> = sqlx::query_as(
            "SELECT id, message FROM slack_merges
             WHERE channel = $1 AND thread = $2 AND repository = $3",
        )
        .bind(channel)
        .bind(thread)
        .bind(work.repository)
        .fetch_optional(&self.pool)
        .await?;
        if let Some((id, message)) = before {
            let Some(_answering) = self.answering(id) else {
                return Ok(None);
            };
            let words = "There is a newer question below.";
            self.end_merge(bot, channel, id, message, words).await?;
            // Last, so that no question with buttons is forgotten.
            sqlx::query("DELETE FROM slack_merges WHERE id = $1")
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        let id = sqlx::query_scalar(
            "INSERT INTO slack_merges
                 (channel, thread, repository, pull_request, commit, title, base)
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
        )
        .bind(channel)
        .bind(thread)
        .bind(work.repository)
        .bind(work.pull_request)
        .bind(&one.commit)
        .bind(&one.title)
        .bind(&one.base)
        .fetch_one(&self.pool)
        .await?;
        Ok(Some(id))
    }

    /// Takes the buttons from a question, and says how it ended. Returns whether Slack took that.
    async fn end_merge(
        &self,
        bot: &Bot,
        channel: &str,
        id: Uuid,
        message: Option<String>,
        words: &str,
    ) -> anyhow::Result<bool> {
        let mut is_said = false;
        if let Some(message) = message {
            let blocks = text::status(words, None);
            let changed = self
                .slack
                .change(&bot.token, channel, &message, words, &blocks);
            match changed.await {
                Ok(()) => is_said = true,
                Err(failure) => note(&failure, "say how a question about a merge ended"),
            }
        }
        sqlx::query("UPDATE slack_merges SET message = NULL, answered_at = now() WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(is_said)
    }

    /// A thread's question, if its channel may still have that merged. Otherwise says why not.
    async fn question(
        &self,
        id: Uuid,
        channel: &str,
    ) -> anyhow::Result<Result<Question, &'static str>> {
        if self.hosts().are_closed().await? {
            return Ok(Err(NOT_IN_A_THREAD));
        }
        let found: Option<Question> = sqlx::query_as(
            "SELECT repository, m.pull_request, commit, title, m.base, message, branch
             FROM slack_merges m JOIN slack_work w USING (channel, thread, repository)
             WHERE m.id = $1 AND channel = $2 AND m.pull_request = w.pull_request
                 AND answered_at IS NULL",
        )
        .bind(id)
        .bind(channel)
        .fetch_optional(&self.pool)
        .await?;
        let Some(question) = found else {
            return Ok(Err(text::OVER));
        };
        let may: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM slack_rules r JOIN slack_channels c ON c.id = r.channel
                 JOIN slack_repositories s ON s.channel = r.channel
             WHERE r.channel = $1 AND s.id = $2 AND code = 'merge' AND problem IS NULL)",
        )
        .bind(channel)
        .bind(question.repository)
        .fetch_one(&self.pool)
        .await?;
        Ok(if may { Ok(question) } else { Err(MAY_NOT) })
    }

    /// Someone pressed a button of a question about a merge.
    pub(super) async fn decided(
        &self,
        id: Uuid,
        yes: bool,
        place: &Place,
        by: &str,
    ) -> anyhow::Result<()> {
        let (channel, thread) = place;
        let (Some(bot), Some(rules)) = (self.bot().await?, self.rules_in(channel).await?) else {
            return Ok(());
        };
        if let Some(why) = self.why_not_answer(&bot, &rules, channel, by).await {
            return self.whisper(channel, thread, by, why).await;
        }
        let Some(_answering) = self.answering(id) else {
            let why = "Someone just answered this. That can take a moment.";
            return self.whisper(channel, thread, by, why).await;
        };
        // After that, because someone may just have been done with it.
        let question = match self.question(id, channel).await? {
            Ok(question) => question,
            Err(why) => return self.whisper(channel, thread, by, why).await,
        };
        let how = if yes {
            match self.merge(id, channel, &question).await? {
                Ok(what) => format!("{what} <@{by}> allowed it."),
                Err(NotMerged::Refused(why)) => {
                    let why = text::escape(&why);
                    format!("Not merged, although <@{by}> allowed it. {why}")
                }
                Err(NotMerged::Unknown(link)) => format!(
                    "<@{by}> allowed merging {link}, but GitHub didn't answer. Look there whether it \
                     is merged."
                ),
                // The question stays.
                Err(NotMerged::NotNow) => {
                    return self.whisper(channel, thread, by, GITHUB_PROBLEM).await;
                }
            }
        } else {
            format!("Not merged. <@{by}> decided that.")
        };
        let ended = self.end_merge(&bot, channel, id, question.message, &how);
        if !ended.await? {
            // Everyone has to hear of a merge.
            self.insist(&bot, place, &how).await;
        }
        Ok(())
    }

    /// How a pull request is at GitHub right now.
    async fn look(&self, repository: i64, number: i64, branch: &str) -> Result<Found, NotMerged> {
        let unknown = |failure: github::Failure| match failure {
            github::Failure::Refused => NotMerged::Refused(why_not(&failure)),
            github::Failure::Unclear => NotMerged::NotNow,
        };
        let login = self.login(repository, May::Merge).await.map_err(|error| {
            super::threads::warn(&error, "can't get a login to merge something");
            NotMerged::NotNow
        })?;
        let login = login.map_err(unknown)?;
        let github = self.git.github();
        let found = match github.bot_repository(&login, repository).await {
            Ok(found) => found,
            Err(failure) => {
                self.forget_login(repository, May::Merge);
                return Err(unknown(failure));
            }
        };
        let one = github
            .look_before_merge(&login, &found, number, branch)
            .await?;
        Ok(Found {
            login,
            repository: found,
            one,
        })
    }

    /// Merges what a question was about, and nothing that was pushed since. Says what is merged, in
    /// Slack's own form.
    async fn merge(
        &self,
        id: Uuid,
        channel: &str,
        question: &Question,
    ) -> anyhow::Result<Result<String, NotMerged>> {
        let number = question.pull_request;
        let look = || self.look(question.repository, number, &question.branch);
        let Found {
            login,
            repository,
            one,
        } = match look().await {
            Ok(found) => found,
            Err(why) => return Ok(Err(why)),
        };
        let name = &repository.name;
        let link = format!("<{}|{name}#{number}>", address_of(name, number));
        if one.is_merged {
            return Ok(Ok(format!("{link} is merged already.")));
        }
        let refused = |why: &str| Ok(Err(NotMerged::Refused(why.into())));
        if one.commit != question.commit {
            return refused(
                "Something else was pushed since the question. Ask for the merge again.",
            );
        }
        if one.base != question.base {
            return refused(
                "It goes into another branch than in the question. The agent can ask again in a few minutes.",
            );
        }
        if one.title != question.title {
            return refused(
                "It has another title than in the question. The agent can ask again in a few minutes.",
            );
        }
        let github = self.git.github();
        if let Err(why) = github.end_draft(&login, &one).await {
            return Ok(Err(why.into()));
        }
        for turn in 1..=TRIES {
            // GitHub looks at it again after the end of a draft, and refuses until it has.
            if turn > 1 {
                sleep(BETWEEN_TRIES).await;
            }
            // An administrator may have taken it back meanwhile.
            if let Err(why) = self.question(id, channel).await? {
                return refused(why);
            }
            let is_last = turn == TRIES;
            match github
                .merge(&login, &repository, number, &one, is_last)
                .await
            {
                Ok(true) => return Ok(Ok(format!("Merged {link}."))),
                Ok(false) => {}
                Err(NoPullRequest::Refused(why)) => return refused(&why),
                // Its answer may have got lost on the way.
                Err(NoPullRequest::Unclear) => break,
            }
        }
        Ok(match look().await {
            Ok(found) if found.one.is_merged => Ok(format!("Merged {link}.")),
            _ => Err(NotMerged::Unknown(link)),
        })
    }
}

fn shown(commit: &str) -> &str {
    commit.get(..SHOWN_OF_A_COMMIT).unwrap_or(commit)
}
