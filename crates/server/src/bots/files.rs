//! Files that people attach to messages for a bot. Agents get them like the files of any prompt.

use std::time::Duration;

use futures_util::{StreamExt, stream};
use tokio::time::sleep;
use uuid::Uuid;

use super::{
    Bot, Bots, note,
    service::{Attached, Failure, Said},
    words::Shown,
};
use crate::prompt_files::{MOST_FILES, NewFile};

const TRY_AGAIN_AFTER: Duration = Duration::from_secs(3);
/// After that many files without an answer, the others of a message aren't asked for either.
const MOST_UNANSWERED: usize = 3;
/// The same for all together. A service may refuse each one, and a long thread can have hundreds.
const MOST_TRIED: usize = 20;
const NOT_GIVEN: &str = "its service didn't give it to the bot";

/// What becomes of the files of messages.
pub struct Files {
    /// For the next prompt.
    pub given: Vec<Uuid>,
    /// Of each message, with what the agent doesn't get.
    pub shown: Vec<Vec<Shown>>,
}

impl Bots {
    /// Fetches the files of messages, the newest first.
    ///
    /// They get the same IDs if this is done again for the same `prompt`, so a file never waits twice.
    pub(super) async fn files_of(
        &self,
        bot: &Bot,
        prompt: Uuid,
        said: &mut [Said],
    ) -> anyhow::Result<Files> {
        let largest = self.of(bot).limits().bytes;
        let mut all_shown = Vec::new();
        let (mut given, mut total, mut place) = (Vec::new(), 0, 0);
        let (mut unanswered, mut tried) = (0, 0);
        for one in said.iter_mut().rev() {
            // In the order in which people sent them.
            let mut first = 0;
            let mut shown = Vec::new();
            for file in std::mem::take(&mut one.files) {
                let is_too_much = given.len() >= MOST_FILES || total + file.bytes > largest;
                let why_not = match &file.address {
                    None => Some("it isn't in the message itself"),
                    Some(_) if is_too_much => Some("it is too much together with the others"),
                    Some(_) if unanswered >= MOST_UNANSWERED || tried >= MOST_TRIED => {
                        Some(NOT_GIVEN)
                    }
                    Some(address) => {
                        tried += 1;
                        place += 1;
                        let id = Uuid::from_u128(prompt.as_u128().wrapping_add(place));
                        let why_not = self.fetch(bot, id, &file, address, &mut unanswered).await?;
                        if why_not.is_none() {
                            given.insert(first, id);
                            first += 1;
                            total += file.bytes;
                        }
                        why_not
                    }
                };
                shown.push((file.name, why_not));
            }
            all_shown.push(shown);
        }
        all_shown.reverse();
        Ok(Files {
            given,
            shown: all_shown,
        })
    }

    /// Keeps a file until its prompt is sent. Returns why not, for the agent.
    async fn fetch(
        &self,
        bot: &Bot,
        id: Uuid,
        file: &Attached,
        address: &str,
        unanswered: &mut usize,
    ) -> anyhow::Result<Option<&'static str>> {
        let room = self.room_of(bot.user.user_id).files;
        let mut tries = if *unanswered == 0 { 2 } else { 1 };
        // Holds its place until all of the file is here, but not while it waits to try again.
        let (_place, answer) = loop {
            let place = room.acquire().await?;
            let answer = self.of(bot).file(&bot.login, address).await;
            tries -= 1;
            if tries == 0 || !matches!(answer, Err(Failure::Unclear)) {
                break (place, answer);
            }
            drop(place);
            sleep(TRY_AGAIN_AFTER).await;
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(failure) => {
                if matches!(failure, Failure::Unclear) {
                    *unanswered += 1;
                }
                // The agent hears it. Waiting would hold up the whole thread for one file.
                note(&failure, "fetch a file");
                return Ok(Some(NOT_GIVEN));
            }
        };
        let new = NewFile {
            id,
            name: file.name.clone(),
            bytes: file.bytes,
        };
        let parts = stream::unfold(answer, |mut answer| async {
            let part = answer.chunk().await.transpose()?;
            Some((part.map_err(axum::Error::new), answer))
        });
        let received = self.files.receive(&bot.user, new, Box::pin(parts.fuse()));
        Ok(match received.await? {
            Ok(()) => None,
            Err(_) => Some("it didn't arrive whole, or too many files wait already"),
        })
    }
}
