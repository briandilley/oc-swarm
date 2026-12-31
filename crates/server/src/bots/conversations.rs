//! Direct messages of a service that has no threads there. All of them are one conversation with one session, until
//! someone starts another one.

use uuid::Uuid;

use super::{
    Bot, Bots,
    ears::Ears,
    guests::LetIn,
    messages::Waiting,
    service::{Content, Place, Said, Words},
};

/// The whole message that starts another one.
const ANOTHER: &str = "new";
const NEW: &str = "This is a new conversation. I don't look at what we wrote before, and I delete my files from then.";
const STOPPED_OLD: &str = "I stopped what I was working on. ";
const STOPPED: &str = "Stopped, because you started another conversation.";

/// Whether a direct message only starts another conversation.
pub(super) fn starts_another(said: &Said) -> bool {
    said.files.is_empty() && said.text.trim().eq_ignore_ascii_case(ANOTHER)
}

impl Ears {
    /// The conversation that a direct message belongs to, if there is one already.
    pub(super) async fn last_conversation(
        &self,
        channel: &str,
        message: &str,
    ) -> sqlx::Result<Option<String>> {
        sqlx::query_scalar(
            "SELECT max(thread) FROM (
                 SELECT thread FROM bot_threads WHERE bot = $1 AND channel = $2
                 UNION ALL SELECT thread FROM bot_messages WHERE bot = $1 AND channel = $2) x
             WHERE thread <= $3",
        )
        .bind(self.bot.user.user_id)
        .bind(channel)
        .bind(message)
        .fetch_one(&self.bots.pool)
        .await
    }
}

impl Bots {
    /// What the first answer of a conversation says about starting another one, if nobody heard it there yet.
    pub(super) async fn hint(&self, bot: &Bot, place: &Place) -> sqlx::Result<Option<Words>> {
        if self.of(bot).has_direct_threads() {
            return Ok(None);
        }
        let is_missing: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bot_threads
                 WHERE bot = $1 AND channel = $2 AND thread = $3 AND direct AND NOT told_new)",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_one(&self.pool)
        .await?;
        let words = || {
            let words = Words::from("Send only ").code(ANOTHER);
            words.text(" to start another conversation. I delete my files of this one then.")
        };
        Ok(is_missing.then(words))
    }

    /// Ends the conversation before this one, and says so.
    pub(super) async fn start_another(
        &self,
        bot: &Bot,
        place: &Place,
        one: &Waiting,
        let_in: &LetIn,
    ) -> anyhow::Result<()> {
        let before: Vec<Place> = sqlx::query_as(
            "SELECT bot, channel, thread FROM bot_threads
                 WHERE bot = $1 AND channel = $2 AND thread < $3 AND session_id IS NOT NULL
             UNION SELECT bot, channel, thread FROM bot_messages
                 WHERE bot = $1 AND channel = $2 AND thread < $3 AND NOT handled",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .fetch_all(&self.pool)
        .await?;
        let mut stopped = false;
        for old in before {
            stopped |= self.end_conversation(bot, &old).await?;
        }
        // From now on, messages belong to this one. Not if someone just deleted the bot.
        sqlx::query(
            "INSERT INTO bot_threads (bot, channel, thread, direct, let_in_by, let_in_id, asked_by)
             SELECT id, $2, $3, true, $4, $5, $6 FROM bots WHERE id = $1 ON CONFLICT DO NOTHING",
        )
        .bind(place.bot)
        .bind(&place.channel)
        .bind(&place.thread)
        .bind(&let_in.because)
        .bind(&let_in.id)
        .bind(&one.author)
        .execute(&self.pool)
        .await?;
        let words = if stopped { STOPPED_OLD } else { "" };
        let content = Content::status(Words::from(words).text(NEW));
        self.post(bot, place, &content).await?;
        Ok(())
    }

    /// Stops what goes on in a conversation. Returns whether there was something.
    async fn end_conversation(&self, bot: &Bot, old: &Place) -> anyhow::Result<bool> {
        // An agent may just be getting a message from there.
        let _turn = self.turn_of(old).lock_owned().await;
        // First, so that the bot's owner can't go on there either. Its files go once nothing runs there any more and
        // the conversation says so.
        sqlx::query(
            "UPDATE bot_threads SET ended = true WHERE bot = $1 AND channel = $2 AND thread = $3",
        )
        .bind(old.bot)
        .bind(&old.channel)
        .bind(&old.thread)
        .execute(&self.pool)
        .await?;
        // Whoever reads along in OpenCode or a browser can't any more.
        self.hosts().say_changed();
        let dropped = sqlx::query(
            "UPDATE bot_messages SET handled = true, text = '', files = '[]'
             WHERE bot = $1 AND channel = $2 AND thread = $3 AND NOT handled",
        )
        .bind(old.bot)
        .bind(&old.channel)
        .bind(&old.thread)
        .execute(&self.pool)
        .await?;
        let working: Option<Uuid> = sqlx::query_scalar(
            "SELECT s.id FROM bot_threads t JOIN sessions s ON s.id = session_id
             WHERE bot = $1 AND channel = $2 AND thread = $3 AND NOT lost AND NOT stopping
                 AND (working OR helping OR waits_since IS NOT NULL
                     OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id))",
        )
        .bind(old.bot)
        .bind(&old.channel)
        .bind(&old.thread)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(session) = working {
            self.stop(&bot.user, session, &STOPPED.into()).await?;
        }
        Ok(working.is_some() || dropped.rows_affected() > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_that_one_word_starts_another_conversation() {
        let starts = |text: &str| {
            starts_another(&Said {
                at: "1".into(),
                author: "U1".into(),
                text: text.into(),
                files: Vec::new(),
            })
        };
        for text in ["new", "New", " NEW \n"] {
            assert!(starts(text), "{text:?}");
        }
        for text in ["", "new!", "new one", "something new", "/new", "ne w"] {
            assert!(!starts(text), "{text:?}");
        }
    }
}
