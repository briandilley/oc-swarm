//! Asks Slack for things, as the bot. What it says never goes further than its own error codes,
//! because its answers have people's messages in them.

use std::{
    collections::HashMap,
    fmt,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use anyhow::anyhow;
use reqwest::{Client, Method, Response, StatusCode, header, redirect};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{sync::Mutex as Turn, time::sleep};
use url::Url;

use super::text::{Person, Said};
use crate::{providers::public_tls, vault::Secret};

const ADDRESS: &str = "https://slack.com/api/";
const TIMEOUT: Duration = Duration::from_secs(15);
/// For a whole file.
const FILE_TIMEOUT: Duration = Duration::from_secs(120);
/// Until it begins to arrive.
const FILE_BEGINS_WITHIN: Duration = Duration::from_secs(15);
const FILES: &str = "files.slack.com";
const LONGEST_ANSWER: usize = 8 * 1024 * 1024;
/// How often to wait and try again when Slack says that it gets too much.
const PATIENCE: usize = 3;
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const PAGE: &str = "999";
/// Stops a list that never ends.
const MOST_PAGES: usize = 200;
/// Someone can become a guest at any time.
const KNOWN_FOR: Duration = Duration::from_secs(10 * 60);
/// Asking for more people than this one by one takes longer than reading the whole list.
const ONE_BY_ONE: usize = 20;
/// How soon to try again after Slack refused a token.
const HOLD_OFF: Duration = Duration::from_secs(60);

/// The block of a message that says how far the agent is.
pub const STATUS: &str = "swarm-status";
pub const STOP: &str = "swarm-stop";
pub const ALLOW: &str = "swarm-allow";
pub const ALLOW_ALL: &str = "swarm-allow-thread";
pub const REFUSE: &str = "swarm-refuse";
pub const MERGE: &str = "swarm-merge";
pub const DONT_MERGE: &str = "swarm-dont-merge";

pub struct Slack {
    client: Client,
    address: Url,
    people: Mutex<HashMap<String, Known>>,
    /// Has to be held to read the list of everyone, so that only one does.
    listing: Turn<()>,
    /// The token that Slack refused last, and when.
    refused: Mutex<Option<Refused>>,
}

#[derive(Clone)]
struct Known {
    since: Instant,
    person: Person,
}

struct Refused {
    token: Secret,
    since: Instant,
    why: String,
}

#[derive(Debug)]
pub enum Failure {
    /// Slack won't do that, with its own word for why.
    Refused(String),
    /// Slack doesn't take the token any more. Everything can go on once it has another.
    Token(String),
    /// It didn't answer, or had some problem of its own. It may still have done what we asked.
    Unclear,
    /// The same, but it surely did nothing.
    Away,
}

impl fmt::Display for Failure {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) | Self::Token(why) => write!(to, "Slack refused: {why}"),
            Self::Unclear | Self::Away => write!(to, "Slack isn't answering"),
        }
    }
}

impl std::error::Error for Failure {}

impl Failure {
    /// For the administrator who sets it up.
    pub fn explain(&self) -> String {
        let why = match self {
            Self::Unclear | Self::Away => {
                return "The server can't reach Slack. Try again later, and check that it may \
                        connect to slack.com and its subdomains."
                    .into();
            }
            Self::Token(_) => {
                return "Slack doesn't accept this token, or not any more. Copy it again.".into();
            }
            Self::Refused(why) => why.as_str(),
        };
        match why {
            "missing_scope" | "not_allowed_token_type" | "no_permission" => {
                "This token may not do what the bot needs. Create the app from the text on this \
                 page, and install it again."
                    .into()
            }
            "channel_not_found" | "not_in_channel" => {
                "The bot isn't in this channel. Invite it there first.".into()
            }
            _ => format!("Slack refused this. It said: {why}"),
        }
    }
}

type Answer<T> = Result<T, Failure>;

/// Whose token it is.
#[derive(Deserialize)]
pub struct Myself {
    pub team_id: String,
    pub team: String,
    pub user_id: String,
    /// Missing if it belongs to a person.
    pub bot_id: Option<String>,
}

#[derive(Deserialize)]
pub struct Channel {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    is_member: bool,
    #[serde(default)]
    is_archived: bool,
    #[serde(default)]
    is_ext_shared: bool,
    #[serde(default)]
    is_pending_ext_shared: bool,
    #[serde(default)]
    is_org_shared: bool,
}

impl Channel {
    /// Why the bot can't answer there, going by the channel alone.
    pub fn problem(&self) -> Option<&'static str> {
        if self.is_ext_shared || self.is_pending_ext_shared || self.is_org_shared {
            Some("This channel is shared with others outside of this workspace.")
        } else if self.is_archived {
            Some("This channel is archived.")
        } else if !self.is_member {
            Some("The bot isn't in this channel. Invite it there first.")
        } else {
            None
        }
    }
}

#[derive(Deserialize)]
struct Member {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    is_restricted: bool,
    #[serde(default)]
    is_ultra_restricted: bool,
    #[serde(default)]
    is_stranger: bool,
    #[serde(default)]
    is_bot: bool,
    #[serde(default)]
    deleted: bool,
    #[serde(default)]
    profile: Profile,
}

#[derive(Default, Deserialize)]
struct Profile {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    real_name: String,
}

impl From<Member> for Person {
    fn from(one: Member) -> Self {
        let names = [one.profile.display_name, one.profile.real_name, one.name];
        let name = names.into_iter().find(|name| !name.trim().is_empty());
        // Would look like the beginning of another message.
        let name = name.unwrap_or_default().replace(['\n', '\r'], " ");
        Self {
            name,
            is_guest: one.is_restricted || one.is_ultra_restricted || one.is_stranger,
        }
    }
}

#[derive(Deserialize)]
struct Next {
    #[serde(default)]
    response_metadata: Cursor,
}

#[derive(Default, Deserialize)]
struct Cursor {
    #[serde(default)]
    next_cursor: String,
}

impl Slack {
    pub fn new() -> anyhow::Result<Self> {
        let address = Url::parse(&stand_in().unwrap_or_else(|| ADDRESS.into()))?;
        let client = Client::builder()
            .tls_backend_preconfigured(public_tls()?)
            .https_only(address.scheme() == "https")
            .no_proxy()
            // Nobody else may get a token.
            .redirect(redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()?;
        Ok(Self {
            client,
            address,
            people: Mutex::default(),
            listing: Turn::default(),
            refused: Mutex::default(),
        })
    }

    /// Whether this is one for tests, which has no certificate.
    pub fn is_stand_in(&self) -> bool {
        self.address.scheme() == "http"
    }

    /// Why Slack doesn't take this token, for an administrator.
    pub fn refusal_of(&self, token: &Secret) -> Option<String> {
        let refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        let refused = refused.as_ref()?;
        let is_this = refused.token.reveal() == token.reveal();
        is_this.then(|| Failure::Token(refused.why.clone()).explain())
    }

    /// Whether Slack just refused this token, so that asking again now is of no use.
    pub fn holds_off(&self, token: &Secret) -> bool {
        let refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        refused.as_ref().is_some_and(|refused| {
            refused.token.reveal() == token.reveal() && refused.since.elapsed() < HOLD_OFF
        })
    }

    /// Keeps whether Slack takes a token.
    fn note_token(&self, token: &Secret, why: Option<&str>) {
        let mut refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        let is_this = |refused: &Refused| refused.token.reveal() == token.reveal();
        if let Some(why) = why {
            *refused = Some(Refused {
                token: Secret::new(token.reveal()),
                since: Instant::now(),
                why: why.into(),
            });
        } else if refused.as_ref().is_some_and(is_this) {
            *refused = None;
        }
    }

    /// Asks for something to read, or sends something with a `body`.
    async fn ask(
        &self,
        token: &Secret,
        method: &str,
        fields: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Answer<Value> {
        let unclear = |error: &dyn fmt::Display| {
            tracing::warn!(method, %error, "Slack isn't answering");
            Failure::Unclear
        };
        let mut url = self.address.join(method).map_err(|error| unclear(&error))?;
        if !fields.is_empty() {
            url.query_pairs_mut().extend_pairs(fields);
        }
        for tried in 0.. {
            let request = match body {
                None => self.client.request(Method::GET, url.clone()),
                Some(body) => self
                    .client
                    .request(Method::POST, url.clone())
                    .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
                    .body(body.to_string()),
            };
            let sent = request.bearer_auth(token.reveal()).send().await;
            let mut answer = sent.map_err(|error| {
                let never_left = error.is_connect();
                let failure = unclear(&error.without_url());
                if never_left { Failure::Away } else { failure }
            })?;
            let status = answer.status();
            if status == StatusCode::TOO_MANY_REQUESTS && tried < PATIENCE {
                let wait = answer.headers().get(header::RETRY_AFTER);
                let wait = wait.and_then(|wait| wait.to_str().ok()?.parse().ok());
                sleep(Duration::from_secs(wait.unwrap_or(5)).min(LONGEST_WAIT)).await;
                continue;
            }
            if status == StatusCode::TOO_MANY_REQUESTS {
                unclear(&status);
                return Err(Failure::Away);
            }
            if !status.is_success() {
                return Err(unclear(&status));
            }
            let mut read = Vec::new();
            while let Some(part) = answer
                .chunk()
                .await
                .map_err(|error| unclear(&error.without_url()))?
            {
                read.extend(part);
                if read.len() > LONGEST_ANSWER {
                    return Err(unclear(&"its answer is too long"));
                }
            }
            let answer: Value = serde_json::from_slice(&read).map_err(|error| unclear(&error))?;
            if answer["ok"] == true {
                self.note_token(token, None);
                return Ok(answer);
            }
            let why = answer["error"].as_str().unwrap_or("unknown_error");
            return Err(match why {
                "invalid_auth" | "not_authed" | "account_inactive" | "token_revoked"
                | "token_expired" => {
                    self.note_token(token, Some(why));
                    Failure::Token(why.into())
                }
                "ratelimited" | "rate_limited" => {
                    unclear(&why);
                    Failure::Away
                }
                "internal_error" | "fatal_error" | "service_unavailable" | "request_timeout" => {
                    unclear(&why)
                }
                _ => Failure::Refused(why.into()),
            });
        }
        Err(Failure::Away)
    }

    /// Fetches a file that someone attached. Its address comes with a message, so nobody but Slack
    /// may get the token there.
    pub async fn file(&self, token: &Secret, address: &str) -> Answer<Response> {
        let refused = |why: &str| Failure::Refused(why.into());
        let url = Url::parse(address).map_err(|_| refused("no address"))?;
        let is_slack = match self.is_stand_in() {
            true => url.origin() == self.address.origin(),
            false => {
                url.scheme() == "https" && url.host_str() == Some(FILES) && url.port().is_none()
            }
        };
        if !is_slack {
            return Err(refused("another address"));
        }
        let request = self.client.get(url).timeout(FILE_TIMEOUT);
        let sent = request.bearer_auth(token.reveal()).send();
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

    async fn read<T: DeserializeOwned>(
        &self,
        token: &Secret,
        method: &str,
        fields: &[(&str, &str)],
        field: Option<&str>,
    ) -> Answer<T> {
        let mut answer = self.ask(token, method, fields, None).await?;
        let found = match field {
            Some(field) => answer[field].take(),
            None => answer,
        };
        understand(method, found)
    }

    /// Everything in a list that comes in pages, and whether that is all.
    async fn read_all<T: DeserializeOwned>(
        &self,
        token: &Secret,
        method: &str,
        fields: &[(&str, &str)],
        field: &str,
        most_pages: usize,
    ) -> Answer<(Vec<T>, bool)> {
        let mut all = Vec::new();
        let mut cursor = String::new();
        for _ in 0..most_pages {
            let mut fields = [fields, &[("limit", PAGE)]].concat();
            if !cursor.is_empty() {
                fields.push(("cursor", &cursor));
            }
            let mut answer = self.ask(token, method, &fields, None).await?;
            let page: Vec<T> = understand(method, answer[field].take())?;
            all.extend(page);
            let next: Next = understand(method, answer)?;
            cursor = next.response_metadata.next_cursor;
            if cursor.is_empty() {
                return Ok((all, true));
            }
        }
        Ok((all, false))
    }

    /// Whose bot token this is.
    pub async fn myself(&self, bot: &Secret) -> Answer<Myself> {
        self.read(bot, "auth.test", &[], None).await
    }

    /// Where to connect to hear what happens. Works once, and soon.
    pub async fn open(&self, app: &Secret) -> Answer<Url> {
        let answer = self
            .ask(app, "apps.connections.open", &[], Some(&json!({})))
            .await?;
        let url: Url = understand("apps.connections.open", answer["url"].clone())?;
        if url.scheme() == "wss" || self.is_stand_in() {
            Ok(url)
        } else {
            Err(Failure::Unclear)
        }
    }

    /// The channels that the bot is in.
    pub async fn channels(&self, bot: &Secret) -> Answer<Vec<Channel>> {
        let fields = [
            ("types", "public_channel,private_channel"),
            ("exclude_archived", "true"),
        ];
        let (all, _): (Vec<Channel>, _) = self
            .read_all(bot, "users.conversations", &fields, "channels", MOST_PAGES)
            .await?;
        // Only the bot's own are in this list, and it doesn't always say so.
        let all = all.into_iter().map(|one| Channel {
            is_member: true,
            ..one
        });
        Ok(all.collect())
    }

    pub async fn channel(&self, bot: &Secret, id: &str) -> Answer<Channel> {
        let fields = [("channel", id)];
        self.read(bot, "conversations.info", &fields, Some("channel"))
            .await
    }

    /// Why the bot may not answer in a channel right now, if so. Asks Slack each time, because
    /// anyone there can invite a guest.
    pub async fn why_not_in(
        &self,
        bot: &Secret,
        channel: &str,
    ) -> Answer<(Channel, Option<&'static str>)> {
        let (found, problem, _) = self.look_into(bot, channel).await?;
        Ok((found, problem))
    }

    /// Why someone may not decide anything in a channel right now, if so.
    pub async fn why_not_by(
        &self,
        bot: &Secret,
        channel: &str,
        who: &str,
    ) -> Answer<Option<&'static str>> {
        let (_, problem, members) = self.look_into(bot, channel).await?;
        let is_there = members.iter().any(|one| one == who);
        let not_there = "Only people in this channel can answer this. Join it first.";
        Ok(problem.or((!is_there).then_some(not_there)))
    }

    /// A channel, why the bot may not be there, and who is.
    async fn look_into(
        &self,
        bot: &Secret,
        channel: &str,
    ) -> Answer<(Channel, Option<&'static str>, Vec<String>)> {
        let found = self.channel(bot, channel).await?;
        if let Some(problem) = found.problem() {
            return Ok((found, Some(problem), Vec::new()));
        }
        let fields = [("channel", channel)];
        let (members, is_all): (Vec<String>, _) = self
            .read_all(bot, "conversations.members", &fields, "members", MOST_PAGES)
            .await?;
        if !is_all {
            return Ok((
                found,
                Some("This channel has too many people to look for guests."),
                members,
            ));
        }
        let people = self.people(bot, &members).await?;
        // Whoever nobody knows could be one.
        let is_guest = |id| people.get(id).is_none_or(|person| person.is_guest);
        let guests = members.iter().any(is_guest);
        let problem = "This channel has guests, who could then use the bot.";
        Ok((found, guests.then_some(problem), members))
    }

    fn known(&self) -> MutexGuard<'_, HashMap<String, Known>> {
        self.people.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forgets who is a guest.
    pub fn forget_people(&self) {
        self.known().clear();
    }

    pub fn forget_person(&self, id: &str) {
        self.known().remove(id);
    }

    fn unknown<'a>(&self, ids: &'a [String]) -> Vec<&'a String> {
        let known = self.known();
        let is_new = |id: &&String| {
            let one = known.get(*id);
            one.is_none_or(|one| one.since.elapsed() > KNOWN_FOR)
        };
        ids.iter().filter(is_new).collect()
    }

    fn keep(&self, one: Member) {
        let id = one.id.clone();
        let since = Instant::now();
        let person = one.into();
        self.known().insert(id, Known { since, person });
    }

    /// Who these are, without those that Slack doesn't know.
    pub async fn people(&self, bot: &Secret, ids: &[String]) -> Answer<HashMap<String, Person>> {
        if self.unknown(ids).len() > ONE_BY_ONE {
            let _turn = self.listing.lock().await;
            // Someone else may just have done it.
            if self.unknown(ids).len() > ONE_BY_ONE {
                let (all, _): (Vec<Member>, _) = self
                    .read_all(bot, "users.list", &[], "members", MOST_PAGES)
                    .await?;
                self.known()
                    .retain(|_, one| one.since.elapsed() <= KNOWN_FOR);
                for one in all {
                    self.keep(one);
                }
            }
        }
        for id in self.unknown(ids) {
            let fields = [("user", id.as_str())];
            match self.read(bot, "users.info", &fields, Some("user")).await {
                Ok(one) => self.keep(one),
                // Nobody, as far as anyone knows now.
                Err(Failure::Refused(_)) => self.forget_person(id),
                Err(unclear) => return Err(unclear),
            }
        }
        let known = self.known();
        let found = ids.iter().filter_map(|id| {
            let one = known.get(id)?;
            Some((id.clone(), one.person.clone()))
        });
        Ok(found.collect())
    }

    /// The ID and name of everyone who could use the bot.
    pub async fn everyone(&self, bot: &Secret) -> Answer<Vec<(String, String)>> {
        let _turn = self.listing.lock().await;
        let (all, _): (Vec<Member>, _) = self
            .read_all(bot, "users.list", &[], "members", MOST_PAGES)
            .await?;
        let all = all.into_iter().filter_map(|one| {
            // Slack's own one doesn't say that it is a bot.
            if one.is_bot || one.deleted || one.id == "USLACKBOT" {
                return None;
            }
            let id = one.id.clone();
            let person = Person::from(one);
            (!person.is_guest).then_some((id, person.name))
        });
        Ok(all.collect())
    }

    /// What people and the bot wrote in a thread, the oldest first.
    pub async fn thread(&self, bot: &Secret, channel: &str, thread: &str) -> Answer<Vec<Said>> {
        let fields = [("channel", channel), ("ts", thread)];
        let (all, _): (Vec<Value>, _) = self
            .read_all(bot, "conversations.replies", &fields, "messages", 10)
            .await?;
        Ok(all.iter().filter_map(Said::of).collect())
    }

    /// Returns the ID of the new message.
    pub async fn post(
        &self,
        bot: &Secret,
        channel: &str,
        thread: &str,
        text: &str,
        blocks: &Value,
    ) -> Answer<String> {
        let message = json!({
            "channel": channel, "thread_ts": thread, "text": text, "blocks": blocks,
            // Slack would open links, and an agent could put what it read into one.
            "unfurl_links": false, "unfurl_media": false,
        });
        let answer = self
            .ask(bot, "chat.postMessage", &[], Some(&message))
            .await?;
        understand("chat.postMessage", answer["ts"].clone())
    }

    /// Where people in the workspace find a message.
    pub async fn link(&self, bot: &Secret, channel: &str, message: &str) -> Answer<String> {
        let fields = [("channel", channel), ("message_ts", message)];
        let answer = self.ask(bot, "chat.getPermalink", &fields, None).await?;
        let link: String = understand("chat.getPermalink", answer["permalink"].clone())?;
        // It becomes a part of something in Markdown.
        let is_link = Url::parse(&link).is_ok_and(|link| link.scheme() == "https");
        if is_link && !link.contains([')', ' ', '<']) {
            Ok(link)
        } else {
            Err(Failure::Refused("Slack gave no link.".into()))
        }
    }

    /// Says something that only one person sees, and that Slack doesn't keep.
    pub async fn whisper(
        &self,
        bot: &Secret,
        channel: &str,
        thread: &str,
        to: &str,
        text: &str,
    ) -> Answer<()> {
        let message = json!({
            "channel": channel, "thread_ts": thread, "user": to, "text": text,
        });
        self.ask(bot, "chat.postEphemeral", &[], Some(&message))
            .await?;
        Ok(())
    }

    pub async fn change(
        &self,
        bot: &Secret,
        channel: &str,
        message: &str,
        text: &str,
        blocks: &Value,
    ) -> Answer<()> {
        let change = json!({
            "channel": channel, "ts": message, "text": text, "blocks": blocks,
        });
        self.ask(bot, "chat.update", &[], Some(&change)).await?;
        Ok(())
    }
}

fn understand<T: DeserializeOwned>(method: &str, answer: Value) -> Answer<T> {
    serde_json::from_value(answer).map_err(|error| {
        let error = anyhow!(error);
        tracing::warn!(method, %error, "Slack answered something unknown");
        Failure::Unclear
    })
}

/// Tests have their own Slack.
#[cfg(debug_assertions)]
fn stand_in() -> Option<String> {
    std::env::var("SWARM_TEST_SLACK").ok()
}

#[cfg(not(debug_assertions))]
fn stand_in() -> Option<String> {
    None
}
