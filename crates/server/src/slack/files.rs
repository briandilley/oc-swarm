//! Files that people attach in a thread. Agents get them like the files of any prompt.

use std::time::Duration;

use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::sleep;
use uuid::Uuid;

use super::{
    Bot, SlackBot,
    client::Failure,
    note,
    text::{Said, visible},
};
use crate::prompt_files::{MOST_FILES, NewFile};

/// Of one message, together. Less than people can add on the page, because each thread's agent gets them without
/// anyone asking for that.
const LARGEST: i64 = 20 << 20;
const LONGEST_NAME: usize = 200;
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(3);
/// After that many files without an answer, the others of a message aren't asked for either.
const MOST_UNANSWERED: usize = 3;
/// The same for all together. Slack may refuse each one, and a long thread can have hundreds.
const MOST_TRIED: usize = 20;
const NOT_GIVEN: &str = "Slack didn't give it to the bot";

/// A file in a message.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Attached {
    pub name: String,
    pub bytes: i64,
    /// Where Slack keeps it. Missing if it is somewhere else, or gone.
    pub address: Option<String>,
}

impl Attached {
    pub fn of(file: &Value) -> Self {
        let name = file["name"].as_str().or(file["title"].as_str());
        let name: String = name.unwrap_or("file").chars().take(LONGEST_NAME).collect();
        // Others are links to files elsewhere, or were deleted.
        let is_here = matches!(file["mode"].as_str(), Some("hosted" | "snippet"));
        let address = file["url_private_download"].as_str();
        let address = address.or(file["url_private"].as_str());
        Self {
            // Macs put a narrow space into the names of screenshots.
            name: visible(&name.replace('/', "_").replace(['\u{202f}', '\n'], " ")),
            bytes: file["size"].as_i64().unwrap_or_default().max(0),
            address: address.filter(|_| is_here).map(str::to_owned),
        }
    }
}

impl SlackBot {
    /// Fetches the files of messages, the newest first. Returns what to give the next prompt, and
    /// notes in the messages what the agent doesn't get.
    ///
    /// They get the same IDs if this is done again for the same `prompt`, so a file never waits twice.
    pub(super) async fn files_of(
        &self,
        bot: &Bot,
        prompt: Uuid,
        said: &mut [Said],
    ) -> anyhow::Result<Vec<Uuid>> {
        let (mut given, mut total, mut place) = (Vec::new(), 0, 0);
        let (mut unanswered, mut tried) = (0, 0);
        for one in said.iter_mut().rev() {
            // In the order in which people sent them.
            let mut first = 0;
            for file in std::mem::take(&mut one.files) {
                let is_too_much = given.len() >= MOST_FILES || total + file.bytes > LARGEST;
                let why_not = match &file.address {
                    None => Some("it isn't in Slack itself"),
                    Some(_) if is_too_much => {
                        Some("only 10 files with 20 MB together fit into a message")
                    }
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
                one.shown.push((file.name, why_not));
            }
        }
        Ok(given)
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
        let mut tries = if *unanswered == 0 { 2 } else { 1 };
        // Holds its place until all of the file is here, but not while it waits to try again.
        let (_place, answer) = loop {
            let place = self.fetching.acquire().await?;
            let answer = self.slack.file(&bot.token, address).await;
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_files_in_slack_itself_have_an_address() {
        let address = "https://files.slack.com/files-pri/T1-F1/download/a.png";
        let file = |mode: &str| {
            Attached::of(&json!({
                "name": "../a.png", "mode": mode, "size": 3, "url_private_download": address
            }))
        };
        let hosted = file("hosted");
        assert_eq!((&*hosted.name, hosted.bytes), (".._a.png", 3));
        assert_eq!(hosted.address.as_deref(), Some(address));
        assert_eq!(file("external").address, None);
        assert_eq!(file("tombstone").address, None);
    }
}
