//! Files that people attach in a thread. Agents get them like the files of any prompt.

use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{
    Bot, SlackBot,
    client::Failure,
    note,
    text::{Said, visible},
};
use crate::prompt_files::{LARGEST, MOST_FILES, NewFile};

const LONGEST_NAME: usize = 200;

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
            name: visible(&name.replace('/', "_")),
            bytes: file["size"].as_i64().unwrap_or_default().max(0),
            address: address.filter(|_| is_here).map(str::to_owned),
        }
    }
}

impl SlackBot {
    /// Fetches the files of messages, the newest first. Returns what to give the next prompt, and
    /// notes in the messages what the agent doesn't get.
    pub(super) async fn files_of(&self, bot: &Bot, said: &mut [Said]) -> anyhow::Result<Vec<Uuid>> {
        let (mut given, mut total) = (Vec::new(), 0);
        for one in said.iter_mut().rev() {
            for file in std::mem::take(&mut one.files) {
                let is_too_much = given.len() >= MOST_FILES || total + file.bytes > LARGEST;
                let why_not = match &file.address {
                    None => Some("it isn't in Slack itself"),
                    Some(_) if is_too_much => {
                        Some("only 10 files with 20 MB together fit into a message")
                    }
                    Some(address) => {
                        let id = Uuid::new_v4();
                        let why_not = self.fetch(bot, id, &file, address).await?;
                        if why_not.is_none() {
                            given.push(id);
                            total += file.bytes;
                        }
                        why_not
                    }
                };
                one.shown.push((file.name, why_not));
            }
        }
        // In the order in which people sent them.
        given.reverse();
        Ok(given)
    }

    /// Keeps a file until its prompt is sent. Returns why not, for the agent.
    async fn fetch(
        &self,
        bot: &Bot,
        id: Uuid,
        file: &Attached,
        address: &str,
    ) -> anyhow::Result<Option<&'static str>> {
        let refused = "Slack didn't give it to the bot";
        let _place = self.fetching.acquire().await?;
        let answer = match self.slack.file(&bot.token, address).await {
            Ok(answer) => answer,
            Err(Failure::Unclear) => return Err(Failure::Unclear.into()),
            Err(failure) => {
                note(&failure, "fetch a file");
                return Ok(Some(refused));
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
