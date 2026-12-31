//! What a bot may do in a repository: never more than its owner may at that moment. The server keeps no login of
//! theirs. It asks GitHub with the bot's app what they may do, before it gives a login of the app to anything.

use std::{
    collections::HashMap,
    sync::MutexGuard,
    time::{Duration, Instant},
};

use uuid::Uuid;

use super::{Bots, lock};
use crate::{
    github::{
        Failure,
        bot::{BotKey, BotRepository, May, Right},
    },
    vault::Secret,
};

/// How long a yes of GitHub counts for what only reads. Before each push, pull request and merge, GitHub is asked anew.
pub(super) const REMEMBERED: Duration = Duration::from_secs(5 * 60);
/// Logins work for an hour. A long push has to finish with one.
const LOGIN_KEPT_FOR: Duration = Duration::from_secs(25 * 60);
/// GitHub may refuse for another reason than the login. One that is as new as this isn't asked for
/// again, or a sandbox could use up what the bot may ask of GitHub.
const LOGIN_IS_NEW: Duration = Duration::from_secs(10);

pub(super) const GITHUB_PROBLEM: &str = "GitHub isn't answering right now. Try again shortly.";

/// Logins by bot, repository and what they are for, and since when. The bot has to be a part of it, because each
/// has an app of its own, which may reach something else.
pub(super) type Logins = HashMap<(Uuid, i64, May), (Secret, Instant)>;

/// What GitHub said that a person may do in a repository, and when. Only what allowed something.
pub(super) type Rights = HashMap<(Uuid, i64, i64), (Right, Instant)>;

/// Why a bot doesn't get into a repository.
pub(super) enum Shut {
    /// Its app has no access, or there is none.
    Refused,
    Unclear,
    /// Its owner hasn't shown who they are at GitHub.
    NobodyKnown,
    /// Its owner may not do that themselves.
    NotOwner(Right),
    /// GitHub didn't say whether they may.
    NotSaid,
}

impl From<Failure> for Shut {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Refused => Self::Refused,
            Failure::Unclear => Self::Unclear,
        }
    }
}

impl Shut {
    /// Whether trying again shortly can help.
    pub fn may_pass(&self) -> bool {
        matches!(self, Self::Unclear | Self::NotSaid)
    }

    /// For the agent, and for people in a thread.
    pub fn why(&self) -> &'static str {
        match self {
            Self::Refused => {
                "GitHub doesn't let the bot into this repository. Its owner has to look at that on its page."
            }
            Self::Unclear => GITHUB_PROBLEM,
            Self::NobodyKnown => {
                "The bot can't use repositories before its owner has shown on its page who they are at \
                 GitHub."
            }
            Self::NotOwner(Right::Write) => {
                "The bot can only change what its owner can change, and at GitHub they can't change this \
                 repository."
            }
            Self::NotOwner(_) => {
                "The bot can only read what its owner can read, and at GitHub they can't read this \
                 repository."
            }
            Self::NotSaid => {
                "The server couldn't find out whether the bot's owner may do that at GitHub, so the bot \
                 can't do it right now. That doesn't mean that they lost access. Try again shortly."
            }
        }
    }
}

impl Bots {
    /// The only way to a login for a repository. Gives one that never leaves this server, and how the repository is
    /// right now, if the owner of the bot may do the same there. `counts_for` is how old GitHub's yes may be.
    pub(super) async fn enter(
        &self,
        bot: Uuid,
        repository: i64,
        may: May,
        counts_for: Duration,
    ) -> anyhow::Result<Result<(Secret, BotRepository), Shut>> {
        let Some(row) = self.app_row(bot).await? else {
            return Ok(Err(Shut::Refused));
        };
        let Some(key) = self.key_in(&row)? else {
            return Ok(Err(Shut::Refused));
        };
        let Some(person) = row.person else {
            return Ok(Err(Shut::NobodyKnown));
        };
        let github = self.git.github();
        let login = match self.login(bot, &key, repository, may).await {
            Ok(login) => login,
            Err(failure) => return Ok(Err(failure.into())),
        };
        // It may have another name or main branch by now.
        let found = match github.bot_repository(&login, repository).await {
            Ok(found) => found,
            Err(failure) => {
                self.forget_login(bot, repository, may);
                return Ok(Err(failure.into()));
            }
        };
        // Agents hear this name, and give it back.
        sqlx::query(
            "UPDATE bot_repositories SET name = $3, private = $4
             WHERE bot = $1 AND id = $2 AND (name, private) IS DISTINCT FROM ($3, $4)",
        )
        .bind(bot)
        .bind(repository)
        .bind(&found.name)
        .bind(found.private)
        .execute(&self.pool)
        .await?;
        let of = (bot, repository, person);
        let known = self.rights().get(&of).copied();
        let is_known = known
            .is_some_and(|(right, since)| right >= may.needs() && since.elapsed() < counts_for);
        if is_known {
            return Ok(Ok((login, found)));
        }
        let Ok(right) = github.right_of(&login, person, &found.name).await else {
            return Ok(Err(Shut::NotSaid));
        };
        let mut rights = self.rights();
        rights.retain(|_, (_, since)| since.elapsed() < REMEMBERED);
        match right {
            Right::Nothing => _ = rights.remove(&of),
            right => _ = rights.insert(of, (right, Instant::now())),
        }
        Ok(if right >= may.needs() {
            Ok((login, found))
        } else {
            Err(Shut::NotOwner(may.needs()))
        })
    }

    async fn login(
        &self,
        bot: Uuid,
        key: &BotKey,
        repository: i64,
        may: May,
    ) -> Result<Secret, Failure> {
        let kept = {
            let mut logins = self.logins();
            logins.retain(|_, (_, since)| since.elapsed() < LOGIN_KEPT_FOR);
            let kept = logins.get(&(bot, repository, may));
            kept.map(|(login, _)| Secret::new(login.reveal()))
        };
        if let Some(login) = kept {
            return Ok(login);
        }
        let login = self
            .git
            .github()
            .bot_login(key, Some((repository, may)))
            .await?;
        let kept = (Secret::new(login.reveal()), Instant::now());
        self.logins().insert((bot, repository, may), kept);
        Ok(login)
    }

    pub(super) fn forget_logins(&self, bot: Uuid) {
        self.logins().retain(|(of, ..), _| *of != bot);
        self.rights().retain(|(of, ..), _| *of != bot);
    }

    /// After GitHub refused one, for example because someone installed the app anew.
    pub(super) fn forget_login(&self, bot: Uuid, repository: i64, may: May) {
        let mut logins = self.logins();
        let key = (bot, repository, may);
        if logins
            .get(&key)
            .is_some_and(|(_, since)| since.elapsed() > LOGIN_IS_NEW)
        {
            logins.remove(&key);
        }
    }

    fn logins(&self) -> MutexGuard<'_, Logins> {
        lock(&self.logins)
    }

    fn rights(&self) -> MutexGuard<'_, Rights> {
        lock(&self.rights)
    }
}
