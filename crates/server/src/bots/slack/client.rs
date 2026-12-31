//! Asks Slack for things, as a bot. What it says never goes further than its own error codes,
//! because its answers have people's messages in them.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use anyhow::anyhow;
use reqwest::{Client, Method, Response, StatusCode, header, redirect};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{sync::Mutex as Turn, time::sleep};
use url::Url;

use super::text;
use crate::{
    bots::service::{Answer, Failure, Person, Refusal, Refusals, Said},
    providers::public_tls,
    vault::Secret,
};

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
/// How long the list of everyone counts for whoever looks for someone in it.
const LISTED_FOR: Duration = Duration::from_secs(60);

pub struct Slack {
    client: Client,
    address: Url,
    /// By workspace, and what that calls them.
    people: Mutex<HashMap<(String, String), Known>>,
    /// Everyone in a workspace. Has to be held to read that list, so that only one does.
    lists: Mutex<HashMap<String, Arc<Turn<List>>>>,
    refusals: Refusals,
}

/// The IDs and names of everyone who could use a bot, and since when.
type List = Option<(Instant, Vec<(String, String)>)>;

#[derive(Clone)]
struct Known {
    since: Instant,
    /// Nothing if Slack doesn't know them. Otherwise it would be asked again for each message that names them.
    person: Option<Person>,
}

/// Which workspace is asked, and with what.
#[derive(Clone, Copy)]
pub struct As<'a> {
    pub home: &'a str,
    pub token: &'a Secret,
}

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
    pub is_member: bool,
    #[serde(default)]
    pub is_private: bool,
    #[serde(default)]
    pub is_archived: bool,
    #[serde(default)]
    is_ext_shared: bool,
    #[serde(default)]
    is_pending_ext_shared: bool,
    #[serde(default)]
    is_org_shared: bool,
}

impl Channel {
    /// Whether people from other workspaces can read there.
    pub fn is_shared(&self) -> bool {
        self.is_ext_shared || self.is_pending_ext_shared || self.is_org_shared
    }
}

#[derive(Deserialize)]
struct Member {
    id: String,
    /// Missing in some answers.
    #[serde(default)]
    team_id: String,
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

impl Member {
    /// As someone in this workspace. Whoever is from another one counts like a guest.
    fn in_home(self, home: &str) -> Person {
        let is_elsewhere = !self.team_id.is_empty() && self.team_id != home;
        let names = [self.profile.display_name, self.profile.real_name, self.name];
        let name = names.into_iter().find(|name| !name.trim().is_empty());
        // Would look like the beginning of another message.
        let name = name.unwrap_or_default().replace(['\n', '\r'], " ");
        Person {
            name,
            is_guest: is_elsewhere
                || self.is_restricted
                || self.is_ultra_restricted
                || self.is_stranger
                || self.deleted,
            // Slack's own one doesn't say so.
            is_bot: self.is_bot || self.id == "USLACKBOT",
            roles: Vec::new(),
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
            lists: Mutex::default(),
            refusals: Refusals::default(),
        })
    }

    /// Whether this is one for tests, which has no certificate.
    pub fn is_stand_in(&self) -> bool {
        self.address.scheme() == "http"
    }

    /// Why Slack didn't take this token the last time.
    pub fn refusal(&self, token: &Secret) -> Option<Refusal> {
        self.refusals.get(token)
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
                self.refusals.note(token, None);
                return Ok(answer);
            }
            let why = answer["error"].as_str().unwrap_or("unknown_error");
            return Err(match why {
                "invalid_auth" | "not_authed" | "account_inactive" | "token_revoked"
                | "token_expired" => {
                    self.refusals.note(token, Some(why));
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
    pub async fn myself(&self, token: &Secret) -> Answer<Myself> {
        self.read(token, "auth.test", &[], None).await
    }

    /// The app that a bot token belongs to.
    pub async fn app_of(&self, token: &Secret) -> Answer<String> {
        #[derive(Deserialize)]
        struct Found {
            bot: Named,
        }
        #[derive(Deserialize)]
        struct Named {
            app_id: String,
        }
        let bot = self.myself(token).await?.bot_id.unwrap_or_default();
        let found: Found = self
            .read(token, "bots.info", &[("bot", &bot)], None)
            .await?;
        Ok(found.bot.app_id)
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
    pub async fn channels(&self, token: &Secret) -> Answer<Vec<Channel>> {
        let fields = [
            ("types", "public_channel,private_channel"),
            ("exclude_archived", "true"),
        ];
        let (all, _): (Vec<Channel>, _) = self
            .read_all(
                token,
                "users.conversations",
                &fields,
                "channels",
                MOST_PAGES,
            )
            .await?;
        // Only the bot's own are in this list, and it doesn't always say so.
        let all = all.into_iter().map(|one| Channel {
            is_member: true,
            ..one
        });
        Ok(all.collect())
    }

    pub async fn channel(&self, token: &Secret, id: &str) -> Answer<Channel> {
        let fields = [("channel", id)];
        self.read(token, "conversations.info", &fields, Some("channel"))
            .await
    }

    /// The IDs of everyone in a channel, and whether these are all.
    pub async fn members(&self, token: &Secret, channel: &str) -> Answer<(Vec<String>, bool)> {
        let fields = [("channel", channel)];
        self.read_all(
            token,
            "conversations.members",
            &fields,
            "members",
            MOST_PAGES,
        )
        .await
    }

    fn known(&self) -> MutexGuard<'_, HashMap<(String, String), Known>> {
        self.people.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn unknown<'a>(&self, home: &str, ids: &'a [String]) -> Vec<&'a String> {
        let known = self.known();
        let is_new = |id: &&String| {
            let one = known.get(&(home.to_owned(), (*id).clone()));
            one.is_none_or(|one| one.since.elapsed() > KNOWN_FOR)
        };
        ids.iter().filter(is_new).collect()
    }

    fn keep(&self, home: &str, one: Member) -> Person {
        let key = (home.to_owned(), one.id.clone());
        let since = Instant::now();
        let person = one.in_home(home);
        let known = Known {
            since,
            person: Some(person.clone()),
        };
        self.known().insert(key, known);
        person
    }

    /// Asks who someone is, whatever is known already. Nothing if Slack doesn't know them.
    pub async fn person(&self, by: As<'_>, id: &str) -> Answer<Option<Person>> {
        let fields = [("user", id)];
        let found = self.read(by.token, "users.info", &fields, Some("user"));
        match found.await {
            Ok(one) => Ok(Some(self.keep(by.home, one))),
            Err(Failure::Refused(_)) => {
                let nobody = Known {
                    since: Instant::now(),
                    person: None,
                };
                let mut known = self.known();
                // Anyone can make some up.
                known.retain(|_, one| one.since.elapsed() <= KNOWN_FOR);
                known.insert((by.home.to_owned(), id.to_owned()), nobody);
                Ok(None)
            }
            Err(unclear) => Err(unclear),
        }
    }

    /// Who these are, without those that Slack doesn't know.
    pub async fn people(&self, by: As<'_>, ids: &[String]) -> Answer<HashMap<String, Person>> {
        if self.unknown(by.home, ids).len() > ONE_BY_ONE {
            self.everyone(by).await?;
        }
        for id in self.unknown(by.home, ids) {
            self.person(by, id).await?;
        }
        let known = self.known();
        let found = ids.iter().filter_map(|id| {
            let one = known.get(&(by.home.to_owned(), id.clone()))?;
            Some((id.clone(), one.person.clone()?))
        });
        Ok(found.collect())
    }

    /// The ID and name of everyone who could use a bot, sorted by name.
    pub async fn everyone(&self, by: As<'_>) -> Answer<Vec<(String, String)>> {
        let list = {
            let mut lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
            lists.entry(by.home.to_owned()).or_default().clone()
        };
        let mut list = list.lock().await;
        if let Some((since, all)) = &*list
            && since.elapsed() < LISTED_FOR
        {
            return Ok(all.clone());
        }
        let (all, _): (Vec<Member>, _) = self
            .read_all(by.token, "users.list", &[], "members", MOST_PAGES)
            .await?;
        self.known()
            .retain(|_, one| one.since.elapsed() <= KNOWN_FOR);
        let all = all.into_iter().filter_map(|one| {
            let id = one.id.clone();
            let person = self.keep(by.home, one);
            person.can_use_bots().then_some((id, person.name))
        });
        let mut all: Vec<_> = all.collect();
        all.sort_by_cached_key(|(id, name)| (name.to_lowercase(), id.clone()));
        *list = Some((Instant::now(), all.clone()));
        Ok(all)
    }

    /// What people and the bot wrote in a thread, the oldest first.
    pub async fn thread(&self, token: &Secret, channel: &str, thread: &str) -> Answer<Vec<Said>> {
        let fields = [("channel", channel), ("ts", thread)];
        let (all, _): (Vec<Value>, _) = self
            .read_all(token, "conversations.replies", &fields, "messages", 10)
            .await?;
        Ok(all.iter().filter_map(text::said).collect())
    }

    /// Returns the ID of the new message.
    pub async fn post(
        &self,
        token: &Secret,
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
            .ask(token, "chat.postMessage", &[], Some(&message))
            .await?;
        understand("chat.postMessage", answer["ts"].clone())
    }

    /// Where people in the workspace find a message.
    pub async fn link(&self, token: &Secret, channel: &str, message: &str) -> Answer<String> {
        let fields = [("channel", channel), ("message_ts", message)];
        let answer = self.ask(token, "chat.getPermalink", &fields, None).await?;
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
        token: &Secret,
        channel: &str,
        thread: &str,
        to: &str,
        text: &str,
    ) -> Answer<()> {
        let message = json!({
            "channel": channel, "thread_ts": thread, "user": to, "text": text,
        });
        self.ask(token, "chat.postEphemeral", &[], Some(&message))
            .await?;
        Ok(())
    }

    pub async fn change(
        &self,
        token: &Secret,
        channel: &str,
        message: &str,
        text: &str,
        blocks: &Value,
    ) -> Answer<()> {
        let change = json!({
            "channel": channel, "ts": message, "text": text, "blocks": blocks,
        });
        self.ask(token, "chat.update", &[], Some(&change)).await?;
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
