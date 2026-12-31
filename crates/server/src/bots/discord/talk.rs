//! Reads and writes in threads and direct messages.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;
use uuid::Uuid;

use super::{
    client::{As, Body, Discord, digits, lock, why},
    form::{self, Written},
    text::{self, MODEL, SMALL, bare, sorted},
};
use crate::bots::service::{Answer, Content, Failure, Place, Said};

/// For a whole file.
const FILE_TIMEOUT: Duration = Duration::from_secs(120);
/// Until it begins to arrive.
const FILE_BEGINS_WITHIN: Duration = Duration::from_secs(15);
const FILES: &str = "cdn.discordapp.com";
const LONGEST_THREAD_NAME: usize = 100;
/// Of a thread or a direct message, when an agent begins there. The newest count.
const MOST_PAGES: usize = 10;
const PAGE: usize = 100;
/// How many threads the server remembers.
const MOST_REMEMBERED: usize = 10_000;
/// The name of a long answer as a file.
const FILE_NAME: &str = "answer.md";

/// The channel of a direct message, if a place is one.
fn direct_of(place: &Place) -> Option<&str> {
    place.channel.strip_prefix('@')
}

/// Where to write. A thread is a channel for Discord.
fn channel_of(place: &Place) -> Answer<&str> {
    digits(direct_of(place).unwrap_or_else(|| bare(&place.thread)))
}

pub fn link(by: As<'_>, place: &Place) -> Answer<String> {
    let channel = channel_of(place)?;
    Ok(match direct_of(place) {
        Some(_) => {
            let first = digits(bare(&place.thread))?;
            format!("https://discord.com/channels/@me/{channel}/{first}")
        }
        None => format!(
            "https://discord.com/channels/{}/{channel}",
            digits(by.home)?
        ),
    })
}

/// The first line that has something in it, as far as Discord takes it.
fn thread_name(text: &str) -> String {
    let mut lines = text.lines().map(str::trim);
    let name = lines.find(|line| !line.is_empty()).unwrap_or("Thread");
    name.chars().take(LONGEST_THREAD_NAME).collect()
}

/// What an agent reads of something in a thread. Nothing for what the bot says about its work.
fn read(message: &Value, by: As<'_>, role: Option<&str>) -> Option<Said> {
    let mut said = text::said(message, by.account, role)?;
    if said.author == by.account {
        if said.text.starts_with(SMALL) {
            return None;
        }
        // What the server added to it.
        if let Some(at) = said.text.rfind(&format!("\n{MODEL}")) {
            said.text.truncate(at);
        }
        // The agent wrote these itself.
        said.files.clear();
    }
    Some(said)
}

impl Discord {
    /// Makes sure that a thread is there. If it begins with a message, Discord gives it the same ID.
    pub async fn open_thread(&self, by: As<'_>, place: &Place, name: &str) -> Answer<()> {
        if direct_of(place).is_some() || lock(&self.threads).contains(&place.thread) {
            return Ok(());
        }
        let (channel, thread) = (digits(&place.channel)?, channel_of(place)?);
        let path = format!("channels/{channel}/messages/{thread}/threads");
        let new = Body::of(&json!({ "name": thread_name(name) }));
        match self.ask(by, Method::POST, &path, Some(&new)).await {
            Ok(_) => {}
            Err(Failure::Refused(why)) if why == why::HAS_THREAD => {}
            // Someone may have made it without a message, or in a forum.
            Err(Failure::Refused(why)) => {
                let found = self.get(by, &format!("channels/{thread}")).await;
                found.map_err(|failure| match failure {
                    Failure::Refused(_) => Failure::Refused(why),
                    other => other,
                })?;
            }
            Err(failure) => return Err(failure),
        }
        let mut threads = lock(&self.threads);
        if threads.len() >= MOST_REMEMBERED {
            threads.clear();
        }
        threads.insert(place.thread.clone());
        Ok(())
    }

    /// What people and the bot wrote in a conversation, the oldest first.
    pub async fn thread(&self, by: As<'_>, place: &Place) -> Answer<Vec<Said>> {
        let channel = channel_of(place)?;
        let mut all: Vec<Value> = Vec::new();
        let mut before = String::new();
        for _ in 0..MOST_PAGES {
            let path = format!("channels/{channel}/messages?limit={PAGE}{before}");
            let Value::Array(page) = self.get(by, &path).await? else {
                return Err(Failure::Unclear);
            };
            let count = page.len();
            all.extend(page);
            let ids = all.iter().filter_map(|one| one["id"].as_str());
            let Some(first) = ids.map(sorted).min() else {
                break;
            };
            // A direct message can have others before this conversation.
            if count < PAGE || direct_of(place).is_some() && first < place.thread {
                break;
            }
            before = format!("&before={}", bare(&first));
        }
        let has_first = |all: &[Value]| {
            let mut ids = all.iter().filter_map(|one| one["id"].as_str());
            ids.any(|id| sorted(id) == place.thread)
        };
        // What a thread began with stays in its channel.
        if direct_of(place).is_none() && !has_first(&all) {
            let path = format!("channels/{}/messages/{channel}", digits(&place.channel)?);
            match self.get(by, &path).await {
                Ok(first) => all.push(first),
                Err(Failure::Refused(_)) => {}
                Err(failure) => return Err(failure),
            }
        }
        let mut role = None;
        if all
            .iter()
            .any(|one| text::called_roles(one).next().is_some())
        {
            role = self.own_role(by).await?;
        }
        let said = all.iter().filter_map(|one| read(one, by, role.as_deref()));
        let mut said: Vec<Said> = said.filter(|one| one.at >= place.thread).collect();
        said.sort_by(|one, other| one.at.cmp(&other.at));
        Ok(said)
    }

    /// Returns the ID of the new message. With the same key, Discord gives back the one from before.
    pub async fn post(
        &self,
        by: As<'_>,
        place: &Place,
        content: &Content,
        key: Uuid,
    ) -> Answer<String> {
        let Written { mut fields, file } = form::message(content);
        // Discord takes 25 characters.
        fields["nonce"] = URL_SAFE_NO_PAD.encode(key).into();
        fields["enforce_nonce"] = true.into();
        let body = match file {
            Some(whole) => Body::with_file(&fields, FILE_NAME, &whole),
            None => Body::of(&fields),
        };
        let path = format!("channels/{}/messages", channel_of(place)?);
        let posted = self.ask(by, Method::POST, &path, Some(&body)).await?;
        posted["id"].as_str().map(sorted).ok_or(Failure::Unclear)
    }

    pub async fn change(
        &self,
        by: As<'_>,
        place: &Place,
        message: &str,
        content: &Content,
    ) -> Answer<()> {
        let channel = channel_of(place)?;
        let path = format!("channels/{channel}/messages/{}", digits(bare(message))?);
        let body = Body::of(&form::message(content).fields);
        match self.ask(by, Method::PATCH, &path, Some(&body)).await {
            Err(Failure::Refused(why)) if why == why::ARCHIVED => {}
            other => return other.map(|_| ()),
        }
        // Writing would open it again, but changing something doesn't.
        let open = Body::of(&json!({ "archived": false }));
        let thread = format!("channels/{channel}");
        self.ask(by, Method::PATCH, &thread, Some(&open)).await?;
        self.ask(by, Method::PATCH, &path, Some(&body)).await?;
        Ok(())
    }

    /// Fetches a file. What is saved of it says which message has it, because Discord's own address for it only works
    /// for a day. Nobody there gets the token.
    pub async fn file(&self, by: As<'_>, address: &str) -> Answer<Response> {
        let refused = |why: &str| Failure::Refused(why.into());
        let mut ids = address.split('/').map(digits);
        let (Some(channel), Some(message), Some(file), None) =
            (ids.next(), ids.next(), ids.next(), ids.next())
        else {
            return Err(refused("no address"));
        };
        let path = format!("channels/{}/messages/{}", channel?, message?);
        let message = self.get(by, &path).await?;
        let passed_on = message["message_snapshots"]
            .as_array()
            .into_iter()
            .flatten();
        let mut files = std::iter::once(&message)
            .chain(passed_on.map(|one| &one["message"]))
            .flat_map(|one| one["attachments"].as_array().into_iter().flatten());
        let file = file?;
        let found = files.find(|one| one["id"] == file);
        let url = found.and_then(|one| one["url"].as_str()?.parse().ok());
        let url: Url = url.ok_or_else(|| refused(why::UNKNOWN_MESSAGE))?;
        let is_discords = match self.is_stand_in() {
            true => url.origin() == self.address.origin(),
            false => {
                url.scheme() == "https" && url.host_str() == Some(FILES) && url.port().is_none()
            }
        };
        if !is_discords {
            return Err(refused("another address"));
        }
        let sent = self.client.get(url).timeout(FILE_TIMEOUT).send();
        let sent = tokio::time::timeout(FILE_BEGINS_WITHIN, sent).await;
        let answer = sent.map_err(|_| Failure::Unclear)?;
        let answer = answer.map_err(|_| Failure::Unclear)?;
        let status = answer.status();
        if status.is_success() {
            Ok(answer)
        } else if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            Err(Failure::Unclear)
        } else {
            Err(refused(status.as_str()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::Secret;

    fn place(channel: &str) -> Place {
        Place {
            bot: Uuid::nil(),
            channel: channel.into(),
            thread: sorted("90"),
        }
    }

    #[test]
    fn a_conversation_has_a_link() {
        let token = Secret::new("x");
        let by = As {
            token: &token,
            account: "9",
            home: "2",
        };
        let all = "https://discord.com/channels";
        assert_eq!(link(by, &place("7")).unwrap(), format!("{all}/2/90"));
        assert_eq!(link(by, &place("@8")).unwrap(), format!("{all}/@me/8/90"));
    }

    #[test]
    fn a_thread_is_named_after_what_someone_wrote() {
        assert_eq!(thread_name("\n fix the login \nmore"), "fix the login");
        assert_eq!(thread_name(" "), "Thread");
        assert_eq!(thread_name(&"é".repeat(300)).chars().count(), 100);
    }

    #[test]
    fn the_bot_reads_its_answers_without_what_was_added() {
        let token = Secret::new("x");
        let by = As {
            token: &token,
            account: "9",
            home: "2",
        };
        let message = |text: &str| {
            let author = json!({ "id": "9", "bot": true });
            json!({ "id": "1", "type": 0, "content": text, "author": author })
        };
        let answer = message("Hello\n-# Model: Small\n-# Send only `new`");
        assert_eq!(read(&answer, by, None).unwrap().text, "Hello");
        assert_eq!(read(&message("-# Done."), by, None), None);
    }
}
