//! Which account in the service is that of a bot's owner. They write a code from the bot's page to the bot, and
//! then say on the page that it was them. Until then, the bot works for nobody.

use std::sync::Arc;

use serde::Serialize;
use time::OffsetDateTime;

use super::{
    Bot, Bots, Mine, note,
    service::{Content, Failure, Place, Said, Words},
    settings::{NO_SECRETS, gone},
};
use crate::{
    devices::{CODE_WORKS_FOR_SECONDS, Code},
    hosts::Saved,
};

/// By one account, for one code. After that, even the right one doesn't count from there, and nobody hears that.
const MOST_WRONG: i32 = 5;

/// What someone hears in a direct message before the bot knows its owner.
pub(super) const SEND_CODE: &str =
    "First, send me the code from my page here. It counts for ten minutes.";
const NOW_CONFIRM: &str = "Thanks. Now say on my page that this is you.";
const SEEN: &str = "Someone wrote the bot's code in a channel, so it doesn't count any more. Make a new one, and send \
     it only in a direct message.";
const NOT_SENT: &str = "This account didn't send the code. Make a new one.";
const CANT: &str = "Guests, bots and people from elsewhere can't use a bot.";

/// To show once.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewCode {
    code: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

/// Whoever sent the code, for the owner to look at.
#[derive(Serialize)]
pub struct Claim {
    account: String,
    name: String,
}

impl Bots {
    /// Makes a code for a bot, in place of the one before. Nothing if the bot can't hear it.
    pub async fn new_code(&self, mine: &Mine) -> anyhow::Result<Option<NewCode>> {
        if self.bot(mine.bot()).await?.is_none() {
            return Ok(None);
        }
        let code = Code::new();
        let mut change = self.pool.begin().await?;
        // With the wrong tries for it.
        sqlx::query("DELETE FROM bot_codes WHERE bot = $1")
            .bind(mine.bot())
            .execute(&mut *change)
            .await?;
        let expires_at = sqlx::query_scalar(
            "INSERT INTO bot_codes (bot, code_hash, expires_at)
             VALUES ($1, $2, now() + make_interval(secs => $3))
             ON CONFLICT (bot) DO UPDATE SET code_hash = excluded.code_hash,
                 expires_at = excluded.expires_at, account = NULL
             RETURNING expires_at",
        )
        .bind(mine.bot())
        .bind(code.hash())
        .bind(f64::from(CODE_WORKS_FOR_SECONDS))
        .fetch_one(&mut *change)
        .await?;
        change.commit().await?;
        self.state(mine.bot(), |state| state.trouble = None);
        Ok(Some(NewCode {
            code: code.shown(),
            expires_at,
        }))
    }

    /// Forgets the code of a bot, and who sent it.
    pub async fn drop_code(&self, mine: &Mine) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM bot_codes WHERE bot = $1")
            .bind(mine.bot())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Looks whether a message has the code of a bot. Returns whether that is all there is to do about it.
    pub(super) async fn heard_code(
        &self,
        bot: &Arc<Bot>,
        place: Place,
        said: &Said,
        direct: bool,
    ) -> sqlx::Result<bool> {
        let mut written = Code::written_in(&said.text);
        if !direct {
            // Whoever read it there could send it now. Nothing counts as wrong there, so ordinary words may be in this.
            written.extend(Code::maybe_in(&said.text));
        }
        if written.is_empty() {
            return Ok(false);
        }
        let code: Option<(Vec<u8>, Option<String>)> = sqlx::query_as(
            "SELECT code_hash, account FROM bot_codes WHERE bot = $1 AND expires_at > now()",
        )
        .bind(place.bot)
        .fetch_optional(&self.pool)
        .await?;
        let Some((hash, account)) = code else {
            return Ok(false);
        };
        let is_right = written.iter().any(|one| one.hash() == hash);
        if let Some(account) = account {
            // The service may say it twice.
            return Ok(is_right && direct && account == said.author);
        }
        if !direct {
            if is_right {
                // Anyone there could send it now.
                sqlx::query("DELETE FROM bot_codes WHERE bot = $1 AND code_hash = $2")
                    .bind(place.bot)
                    .bind(&hash)
                    .execute(&self.pool)
                    .await?;
                self.has_trouble(place.bot, SEEN);
            }
            return Ok(false);
        }
        if !is_right {
            sqlx::query(
                "INSERT INTO bot_code_tries (bot, account) SELECT bot, $2 FROM bot_codes WHERE bot = $1
                 ON CONFLICT (bot, account) DO UPDATE SET wrong = bot_code_tries.wrong + 1",
            )
            .bind(place.bot)
            .bind(&said.author)
            .execute(&self.pool)
            .await?;
            return Ok(false);
        }
        let taken = sqlx::query(
            "UPDATE bot_codes c SET account = $2
             WHERE bot = $1 AND code_hash = $3 AND account IS NULL AND expires_at > now()
                 AND NOT EXISTS (SELECT 1 FROM bot_code_tries t
                     WHERE t.bot = c.bot AND t.account = $2 AND wrong >= $4)",
        )
        .bind(place.bot)
        .bind(&said.author)
        .bind(&hash)
        .bind(MOST_WRONG)
        .execute(&self.pool)
        .await?;
        if taken.rows_affected() == 0 {
            return Ok(false);
        }
        let (this, bot) = (self.clone(), bot.clone());
        // Their page says the same, so it doesn't matter if this gets lost.
        tokio::spawn(async move {
            let content = Content::status(Words::from(NOW_CONFIRM));
            if let Err(failure) = this.post(&bot, &place, &content).await {
                note(&failure, "thank for a code");
            }
        });
        Ok(true)
    }

    /// Who sent the right code, if someone did.
    pub(super) async fn claim(&self, mine: &Mine) -> anyhow::Result<Option<Claim>> {
        let account: Option<String> = sqlx::query_scalar(
            "SELECT account FROM bot_codes WHERE bot = $1 AND account IS NOT NULL",
        )
        .bind(mine.bot())
        .fetch_optional(&self.pool)
        .await?;
        let (Some(account), Some(bot)) = (account, self.bot(mine.bot()).await?) else {
            return Ok(None);
        };
        let ids = [account];
        let found = self.of(&bot).people(&bot.login, &ids).await;
        let [account] = ids;
        let person = found.ok().and_then(|mut found| found.remove(&account));
        Ok(Some(Claim {
            // Its ID also says who it is.
            name: person.map_or_else(|| account.clone(), |person| person.name),
            account,
        }))
    }

    /// The owner says that they sent the code from this account.
    pub async fn confirm_account(&self, mine: &Mine, account: &str) -> anyhow::Result<Saved> {
        let Some(bot) = self.bot(mine.bot()).await? else {
            return Ok(Saved::Refused(NO_SECRETS.into()));
        };
        let service = self.of(&bot);
        let name = match service.person(&bot.login, account).await {
            Ok(Some(person)) if person.can_use_bots() => person.name,
            Ok(_) => return Ok(Saved::Refused(CANT.into())),
            Err(failure @ Failure::Refused(_)) => {
                note(&failure, "look who sent a code");
                return Ok(Saved::Refused(CANT.into()));
            }
            Err(failure) => return Ok(Saved::Refused(service.explain(&failure))),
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
        // So that it can only be whoever sent the code.
        let sent = sqlx::query("DELETE FROM bot_codes WHERE bot = $1 AND account = $2")
            .bind(mine.bot())
            .bind(account)
            .execute(&mut *change)
            .await?;
        if sent.rows_affected() == 0 {
            return Ok(Saved::Refused(NOT_SENT.into()));
        }
        sqlx::query("UPDATE bots SET owner_account = $2, owner_account_name = $3 WHERE id = $1")
            .bind(mine.bot())
            .bind(account)
            .bind(name)
            .execute(&mut *change)
            .await?;
        self.changed_by(mine, "Chose their own account")
            .record(&mut *change)
            .await?;
        change.commit().await?;
        // What works for the account before has to stop.
        self.closed.notify_one();
        Ok(Saved::Done)
    }
}
