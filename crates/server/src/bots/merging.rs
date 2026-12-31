//! Merging. An agent only has the thread asked, and the server merges once someone there presses the
//! button. A yes is for one commit, so a later push needs a new one.

use std::{collections::HashSet, sync::MutexGuard, time::Duration};

use serde_json::Value;
use sqlx::types::Json;
use tokio::time::sleep;
use uuid::Uuid;

use super::{
    Bot, Bots,
    code::{Code, NOT_IN_A_THREAD, Work},
    guests::UNKNOWN,
    lock, note,
    questions::CANT_ANSWER,
    rights::{GITHUB_PROBLEM, Shut},
    service::{Click, Content, Failure, Place, Words},
    words,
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

const MAY_NOT: &str = "The owner of the bot doesn't let it merge.";

/// What a thread was asked.
#[derive(sqlx::FromRow)]
struct Question {
    repository: i64,
    pull_request: i64,
    commit: String,
    title: String,
    base: String,
    keeps_messages: bool,
    message: Option<String>,
    /// Where it can be pushed from.
    branch: String,
    thread: String,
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
    /// GitHub or the bot's service has a problem, and nothing is merged yet. Has what to say about that.
    NotNow(&'static str),
    /// Its answer got lost, so it may be merged. Has the link.
    Unknown(Words),
}

impl From<NoPullRequest> for NotMerged {
    fn from(why: NoPullRequest) -> Self {
        match why {
            NoPullRequest::Refused(why) => Self::Refused(why),
            NoPullRequest::Unclear => Self::NotNow(GITHUB_PROBLEM),
        }
    }
}

impl From<Shut> for NotMerged {
    fn from(shut: Shut) -> Self {
        match shut.may_pass() {
            true => Self::NotNow(shut.why()),
            false => Self::Refused(shut.why().into()),
        }
    }
}

/// Takes a question from those that are being answered, also if that fails.
struct Answering<'a>(&'a Bots, Uuid);

impl Drop for Answering<'_> {
    fn drop(&mut self) {
        self.0.merging().remove(&self.1);
    }
}

impl Bots {
    fn merging(&self) -> MutexGuard<'_, HashSet<Uuid>> {
        lock(&self.merging)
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
        let Some(at) = self.place_of(session).await? else {
            return refused(NOT_IN_A_THREAD);
        };
        if at.code != Code::Merge {
            return refused(MAY_NOT);
        }
        let work = match self.work_of(&at, wanted).await? {
            Ok(work) => work,
            Err(problem) => return Ok(Err(problem)),
        };
        let Some(number) = work.pull_request else {
            return refused(
                "This thread has no pull request there. Open one with pull_request first.",
            );
        };
        let place = at.place;
        let found = match self
            .look(place.bot, work.repository, number, &work.branch)
            .await
        {
            Ok(found) => found,
            Err(NotMerged::Refused(why)) => return Ok(Err(why)),
            Err(NotMerged::NotNow(why)) => return refused(why),
            Err(NotMerged::Unknown(_)) => return refused(GITHUB_PROBLEM),
        };
        let name = &found.repository.name;
        let address = address_of(name, number);
        if found.one.is_merged {
            return Ok(Ok(format!(
                "{address} is merged already. Commits that you pushed after that aren't in it. For \
                 those, open a new one with pull_request."
            )));
        }
        let Some(bot) = self.bot(place.bot).await? else {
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
        let at = format!("https://{}/{name}/commit/{commit}", github::HOST);
        let what = Words::default()
            .link(&format!("{name}#{number}"), &address)
            .text(" into ")
            .code(&found.one.base)
            .text(", as of commit ")
            .link(shown(commit), &at);
        let calls = self.callers(&place, true).await?;
        let longest = self.of(&bot).limits().shown;
        let question = words::merge_question(what, &found.one, id, &calls, longest);
        match self.post(&bot, &place, &question).await {
            Ok(message) => {
                sqlx::query("UPDATE bot_merges SET message = $2 WHERE id = $1")
                    .bind(id)
                    .bind(message)
                    .execute(&self.pool)
                    .await?;
                Ok(Ok(asked))
            }
            // The next try posts it again. If only the answer got lost, both have the same buttons.
            Err(failure) => {
                note(&failure, "ask whether to merge");
                refused("The thread didn't take the question. Try again shortly.")
            }
        }
    }

    /// Why a thread isn't asked again, if so. Each question calls people, and an agent that was tricked could ask
    /// until someone gives in.
    async fn is_asked(
        &self,
        place: &Place,
        work: &Work,
        one: &Mergeable,
    ) -> sqlx::Result<Option<&'static str>> {
        let before: Option<bool> = sqlx::query_scalar(
            "SELECT answered_at IS NOT NULL FROM bot_merges
             WHERE bot = $10 AND channel = $1 AND thread = $2 AND repository = $3
                 AND pull_request = $4 AND commit = $5 AND (answered_at > now() - make_interval(mins => $8)
                     OR answered_at IS NULL AND message IS NOT NULL
                         -- With other words or another branch, the thread has to see those soon.
                         AND asked_at > now() - make_interval(mins =>
                             CASE WHEN title = $6 AND base = $7 AND keeps_messages = $11 THEN $9 ELSE $8 END))",
        )
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(work.repository)
        .bind(work.pull_request)
        .bind(&one.commit)
        .bind(&one.title)
        .bind(&one.base)
        .bind(ANSWER_COUNTS_FOR)
        .bind(QUESTION_COUNTS_FOR)
        .bind(place.bot)
        .bind(one.keeps_messages())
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
        place: &Place,
        work: &Work,
        one: &Mergeable,
    ) -> anyhow::Result<Option<Uuid>> {
        let before: Option<(Uuid, Option<String>, bool)> = sqlx::query_as(
            "SELECT id, message, unsaid IS NOT NULL FROM bot_merges
             WHERE bot = $1 AND channel = $2 AND thread = $3 AND repository = $4",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(work.repository)
        .fetch_optional(&self.pool)
        .await?;
        if let Some((id, message, is_unsaid)) = before {
            let Some(_answering) = self.answering(id) else {
                return Ok(None);
            };
            // The thread has to hear first what became of it.
            if is_unsaid {
                return Ok(None);
            }
            if let Some(message) = message {
                let content = Content::status("There is a newer question below.".into());
                let changed = self.of(bot).change(&bot.login, place, &message, &content);
                if let Err(failure) = changed.await {
                    note(&failure, "say that there is a newer question");
                }
            }
            // Last, so that no question with buttons is forgotten.
            sqlx::query("DELETE FROM bot_merges WHERE id = $1")
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        let id = sqlx::query_scalar(
            "INSERT INTO bot_merges
                 (bot, channel, thread, repository, pull_request, commit, title, base,
                  keeps_messages)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(work.repository)
        .bind(work.pull_request)
        .bind(&one.commit)
        .bind(&one.title)
        .bind(&one.base)
        .bind(one.keeps_messages())
        .fetch_one(&self.pool)
        .await?;
        Ok(Some(id))
    }

    /// A thread's question, if the thread may still have that merged. Otherwise says why not.
    async fn question(
        &self,
        bot: Uuid,
        id: Uuid,
        channel: &str,
    ) -> anyhow::Result<Result<Question, &'static str>> {
        if self.hosts().are_closed().await? {
            return Ok(Err(NOT_IN_A_THREAD));
        }
        let found: Option<Question> = sqlx::query_as(
            "SELECT repository, m.pull_request, commit, title, m.base, keeps_messages, message,
                 branch, thread
             FROM bot_merges m JOIN bot_work w USING (bot, channel, thread, repository)
             WHERE m.id = $1 AND bot = $2 AND channel = $3 AND m.pull_request = w.pull_request
                 AND answered_at IS NULL",
        )
        .bind(id)
        .bind(bot)
        .bind(channel)
        .fetch_optional(&self.pool)
        .await?;
        let Some(question) = found else {
            return Ok(Err(words::OVER));
        };
        let may: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bot_thread_repositories r JOIN bots b ON b.id = r.bot
             WHERE r.bot = $1 AND r.channel = $2 AND r.thread = $3 AND r.id = $4 AND code = 'merge'
                 AND NOT EXISTS (SELECT 1 FROM closed_bot_threads c
                     WHERE c.bot = $1 AND c.channel = $2 AND c.thread = $3))",
        )
        .bind(bot)
        .bind(channel)
        .bind(&question.thread)
        .bind(question.repository)
        .fetch_one(&self.pool)
        .await?;
        Ok(if may { Ok(question) } else { Err(MAY_NOT) })
    }

    /// Someone pressed a button of a question about a merge.
    pub(super) async fn decided(&self, bot: &Bot, click: &Click, yes: bool) -> anyhow::Result<()> {
        let (id, by, own) = (click.about, &*click.by, bot.user.user_id);
        let tell = async |why: &str| {
            self.tell(bot, click, why).await;
            Ok(())
        };
        let Some(_answering) = self.answering(id) else {
            return tell("Someone just answered this. That can take a moment.").await;
        };
        // After that, because someone may just have been done with it.
        let question = match self.question(own, id, &click.channel).await? {
            Ok(question) => question,
            Err(why) => return tell(why).await,
        };
        let place = Place {
            bot: own,
            channel: click.channel.clone(),
            thread: question.thread.clone(),
        };
        match self.let_in_by(bot, by, &place).await? {
            Ok(one) if one.may_merge => {}
            Ok(_) => return tell(CANT_ANSWER).await,
            Err(why) => return tell(why).await,
        }
        let how = if yes {
            let merged = self.merge(bot, &place, id, &question, by).await;
            if matches!(merged, Err(_) | Ok(Err(NotMerged::NotNow(_)))) {
                // Nothing is merged, so the question stays.
                self.expect_merge(id, None).await?;
            }
            match merged? {
                Ok(what) => what.text(" ").person(by).text(" allowed it."),
                Err(NotMerged::Refused(why)) => Words::from("Not merged, although ")
                    .person(by)
                    .text(&format!(" allowed it. {why}")),
                Err(NotMerged::Unknown(link)) => Words::default()
                    .person(by)
                    .text(" allowed merging ")
                    .then(link)
                    .text(", but GitHub didn't answer. Look there whether it is merged."),
                Err(NotMerged::NotNow(why)) => return tell(why).await,
            }
        } else {
            Words::from("Not merged. ")
                .person(by)
                .text(" decided that.")
        };
        // Before the thread hears it, or a restart in between could keep it from that.
        sqlx::query("UPDATE bot_merges SET answered_at = now(), unsaid = $2 WHERE id = $1")
            .bind(id)
            .bind(Json(&how))
            .execute(&self.pool)
            .await?;
        let message = match question.message {
            Some(message) => Some(message),
            None => self.message_of(&place, id).await?,
        };
        self.say_merge(bot, &place, id, message, how).await
    }

    /// The message of a question that someone answered before the server had noted which one it is. Whoever asks holds
    /// the thread until then.
    async fn message_of(&self, place: &Place, id: Uuid) -> sqlx::Result<Option<String>> {
        let _turn = self.turn_of(place).lock_owned().await;
        let message = sqlx::query_scalar("SELECT message FROM bot_merges WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(message.flatten())
    }

    /// Notes what a thread hears of a merge if nothing else is noted later.
    async fn expect_merge(&self, id: Uuid, words: Option<&Words>) -> sqlx::Result<()> {
        sqlx::query("UPDATE bot_merges SET unsaid = $2 WHERE id = $1")
            .bind(id)
            .bind(words.map(Json))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Says in a thread what became of merges, where that didn't work at once.
    pub(super) async fn say_merges(&self, bot: &Bot, place: &Place) -> anyhow::Result<()> {
        let all: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM bot_merges
             WHERE bot = $1 AND channel = $2 AND thread = $3 AND unsaid IS NOT NULL",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_all(&self.pool)
        .await?;
        for id in all {
            // Whoever answers it says it too.
            let Some(_answering) = self.answering(id) else {
                continue;
            };
            // They may just have been done with that.
            let unsaid: Option<(Option<String>, Json<Words>)> = sqlx::query_as(
                "SELECT message, unsaid FROM bot_merges WHERE id = $1 AND unsaid IS NOT NULL",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
            if let Some((message, words)) = unsaid {
                self.say_merge(bot, place, id, message, words.0).await?;
            }
        }
        Ok(())
    }

    /// Takes the buttons from a question, and says there how it ended. Everyone has to hear of a merge, so if the
    /// message can't be changed, this writes a new one. After an error, it is tried again later.
    async fn say_merge(
        &self,
        bot: &Bot,
        place: &Place,
        id: Uuid,
        message: Option<String>,
        words: Words,
    ) -> anyhow::Result<()> {
        let content = Content::status(words);
        let is_said = match message {
            Some(message) => self.changes(bot, place, &message, &content).await?,
            None => false,
        };
        if !is_said {
            match self.post(bot, place, &content).await {
                Ok(_) => {}
                Err(failure @ Failure::Refused(_)) => {
                    note(&failure, "say what became of a merge");
                }
                Err(unclear) => return Err(unclear.into()),
            }
        }
        sqlx::query(
            "UPDATE bot_merges SET message = NULL, unsaid = NULL,
                 answered_at = coalesce(answered_at, now())
             WHERE id = $1",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// How a pull request is at GitHub right now, if the bot's owner may merge it themselves.
    async fn look(
        &self,
        bot: Uuid,
        repository: i64,
        number: i64,
        branch: &str,
    ) -> Result<Found, NotMerged> {
        let entered = self
            .enter(bot, repository, May::Merge, Duration::ZERO)
            .await;
        let (login, found) = entered.map_err(|error| {
            super::threads::warn(&error, "can't get a login to merge something");
            NotMerged::NotNow(GITHUB_PROBLEM)
        })??;
        let github = self.git.github();
        let one = github
            .look_before_merge(&login, &found, number, branch)
            .await?;
        Ok(Found {
            login,
            repository: found,
            one,
        })
    }

    /// Merges what a question was about, and nothing that was pushed since. Says what is merged. `by` is who
    /// allowed it.
    async fn merge(
        &self,
        bot: &Bot,
        place: &Place,
        id: Uuid,
        question: &Question,
        by: &str,
    ) -> anyhow::Result<Result<Words, NotMerged>> {
        let number = question.pull_request;
        let look = || self.look(place.bot, question.repository, number, &question.branch);
        let Found {
            login,
            repository,
            one,
        } = match look().await {
            Ok(found) => found,
            Err(why) => return Ok(Err(why)),
        };
        let name = &repository.name;
        let link = Words::default().link(&format!("{name}#{number}"), &address_of(name, number));
        if one.is_merged {
            return Ok(Ok(link.text(" is merged already.")));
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
        if one.keeps_messages() && !question.keeps_messages {
            return refused(
                "The messages of all its commits would come along now, and the question didn't say that. \
                 The agent can ask again in a few minutes.",
            );
        }
        let github = self.git.github();
        if let Err(why) = github.end_draft(&login, &one).await {
            return Ok(Err(why.into()));
        }
        // In case the server ends before it knows more.
        let unknown = Words::default()
            .person(by)
            .text(" allowed merging ")
            .then(link.clone())
            .text(", but my server restarted meanwhile. Look there whether it is merged.");
        self.expect_merge(id, Some(&unknown)).await?;
        for turn in 1..=TRIES {
            // GitHub looks at it again after the end of a draft, and refuses until it has.
            if turn > 1 {
                sleep(BETWEEN_TRIES).await;
            }
            // The owner may have taken it back meanwhile, from the bot or from whoever allowed it.
            if let Err(why) = self.question(place.bot, id, &place.channel).await? {
                return refused(why);
            }
            match self.let_in_by(bot, by, place).await? {
                Ok(one) if one.may_merge => {}
                Err(UNKNOWN) => return Ok(Err(NotMerged::NotNow(UNKNOWN))),
                _ => return refused("They can't do that any more."),
            }
            // The first turn comes right after the look above.
            if turn > 1 {
                let entered =
                    self.enter(place.bot, question.repository, May::Merge, Duration::ZERO);
                if let Err(shut) = entered.await? {
                    return Ok(Err(shut.into()));
                }
            }
            let is_last = turn == TRIES;
            match github
                .merge(&login, &repository, number, &one, is_last)
                .await
            {
                Ok(true) => return Ok(Ok(Words::from("Merged ").then(link).text("."))),
                Ok(false) => {}
                Err(NoPullRequest::Refused(why)) => return refused(&why),
                // Its answer may have got lost on the way.
                Err(NoPullRequest::Unclear) => break,
            }
        }
        Ok(match look().await {
            Ok(found) if found.one.is_merged => Ok(Words::from("Merged ").then(link).text(".")),
            _ => Err(NotMerged::Unknown(link)),
        })
    }
}

fn shown(commit: &str) -> &str {
    commit.get(..SHOWN_OF_A_COMMIT).unwrap_or(commit)
}
