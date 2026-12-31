//! What a service such as Slack does for bots. Everything else about bots knows no service: it saves what
//! arrives, gives it to agents, and says what should be written where. How that looks, and how the service is
//! asked, is up to the module of each service.

use std::{
    collections::{BTreeMap, HashMap, hash_map::RandomState},
    fmt,
    hash::BuildHasher,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Ears, discord::Discord, slack::Slack};
use crate::{sessions::Answer as Choice, vault::Secret};

/// How soon to try again after a service refused what a bot signs in with.
const HOLD_OFF: Duration = Duration::from_secs(60);

pub type Answer<T> = Result<T, Failure>;
pub type Soon<'a, T> = BoxFuture<'a, T>;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Kind {
    Slack,
    Discord,
}

/// All services, each once for the whole server.
pub struct Services {
    slack: Slack,
    discord: Discord,
}

impl Services {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            slack: Slack::new()?,
            discord: Discord::new()?,
        })
    }

    pub fn get(&self, kind: Kind) -> &dyn Service {
        match kind {
            Kind::Slack => &self.slack,
            Kind::Discord => &self.discord,
        }
    }
}

/// Why a service didn't do something.
#[derive(Debug)]
pub enum Failure {
    /// It won't do that, with its own word for why.
    Refused(String),
    /// It doesn't take the bot's secrets any more. Everything can go on once it has others.
    Token(String),
    /// It didn't answer, or had some problem of its own. It may still have done what we asked.
    Unclear,
    /// The same, but it surely did nothing.
    Away,
}

impl fmt::Display for Failure {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) | Self::Token(why) => write!(to, "the service refused: {why}"),
            Self::Unclear | Self::Away => write!(to, "the service isn't answering"),
        }
    }
}

impl std::error::Error for Failure {}

/// What a bot signs in with, by what its service calls each. Has no `Debug`.
#[derive(Default)]
pub struct Secrets(BTreeMap<String, Secret>);

impl Secrets {
    pub fn read(text: &Secret) -> anyhow::Result<Self> {
        let all: BTreeMap<String, String> = serde_json::from_str(text.reveal())
            // The error could have a part of them.
            .map_err(|_| anyhow::anyhow!("can't read the secrets of a bot"))?;
        let all = all
            .iter()
            .map(|(name, one)| (name.clone(), Secret::new(one)));
        Ok(Self(all.collect()))
    }

    pub fn write(&self) -> anyhow::Result<Secret> {
        let all: BTreeMap<&str, &str> = self
            .0
            .iter()
            .map(|(name, one)| (&**name, one.reveal()))
            .collect();
        Ok(Secret::new(&serde_json::to_string(&all)?))
    }

    pub fn set(&mut self, name: &str, secret: Secret) {
        self.0.insert(name.into(), secret);
    }

    /// Only asked for what the service said that it needs, and never saved without all of that.
    pub fn get(&self, name: &str) -> Answer<&Secret> {
        let one = self.0.get(name);
        one.ok_or_else(|| Failure::Token(format!("{name} is missing")))
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
}

/// One of the secrets that a service needs.
#[derive(Serialize)]
pub struct SecretField {
    pub name: &'static str,
    /// As the service calls it.
    pub label: &'static str,
    /// How each of them begins, or empty.
    pub begins: &'static str,
}

/// As whom a service is asked.
pub struct Login {
    pub secrets: Secrets,
    /// What the service calls the bot.
    pub account: String,
    /// The workspace or server that it is in.
    pub home: String,
}

/// Whose secrets these are.
pub struct Myself {
    /// The same for the same bot, and different for each other one of this service.
    pub identity: String,
    pub account: String,
    pub home: String,
    pub home_name: String,
}

/// Why a service won't do for a bot yet, with what its owner can do.
pub struct Unfit {
    pub why: String,
    /// Where they can do it, if there is such a place.
    pub link: Option<String>,
}

impl From<String> for Unfit {
    fn from(why: String) -> Self {
        Self { why, link: None }
    }
}

/// Where people talk with a bot.
#[derive(Clone, Debug, Eq, Hash, PartialEq, sqlx::FromRow)]
pub struct Place {
    pub bot: Uuid,
    pub channel: String,
    /// What the service calls the conversation. If a message begins it, this is the ID of that message.
    pub thread: String,
}

/// A message, as the service has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    /// Its ID. Later ones have to sort after earlier ones, as text.
    pub at: String,
    pub author: String,
    /// With the signs of the service.
    pub text: String,
    pub files: Vec<Attached>,
}

/// A file in a message.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Attached {
    pub name: String,
    pub bytes: i64,
    /// Where the service keeps it. Missing if it is somewhere else, or gone.
    pub address: Option<String>,
}

/// Something that a service says happened.
pub enum Event {
    /// Someone wrote something that the bot may have to know of. Never what a bot wrote.
    Written {
        channel: String,
        thread: String,
        said: Said,
        /// Whether it names the bot. In a direct message, everything does.
        calls: bool,
        /// Whether nobody else can read what is written there.
        direct: bool,
    },
    Clicked(Click),
}

/// Someone pressed a button.
pub struct Click {
    pub channel: String,
    pub thread: String,
    pub by: String,
    pub button: Button,
    pub about: Uuid,
    /// Something of the service, for answering only them.
    #[expect(dead_code, reason = "Slack needs none, but Discord does")]
    pub token: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    /// Stops the agent.
    Stop,
    Answer(Choice),
    /// Whether to merge.
    Merge(bool),
}

impl Button {
    const ALL: [Self; 6] = [
        Self::Stop,
        Self::Answer(Choice::Once),
        Self::Answer(Choice::Session),
        Self::Answer(Choice::Refuse),
        Self::Merge(true),
        Self::Merge(false),
    ];

    /// What it is called where nobody reads it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Stop => "swarm-stop",
            Self::Answer(Choice::Once) => "swarm-allow",
            Self::Answer(Choice::Session) => "swarm-allow-thread",
            Self::Answer(Choice::Refuse) => "swarm-refuse",
            Self::Merge(true) => "swarm-merge",
            Self::Merge(false) => "swarm-dont-merge",
        }
    }

    pub fn of(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|one| one.name() == name)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Stop => "Stop",
            Self::Answer(Choice::Once) => "Allow once",
            Self::Answer(Choice::Session) => "Allow for this thread",
            Self::Answer(Choice::Refuse) => "Refuse",
            Self::Merge(true) => "Merge",
            Self::Merge(false) => "Don't merge",
        }
    }
}

/// Words of ours, in the form of no service. Only what is `Text` may come from someone else, because the service
/// takes every sign out of it.
#[derive(Clone, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct Words(pub Vec<Bit>);

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Bit {
    Text(String),
    /// Calls someone, by their ID.
    Person(String),
    /// Its words and its address.
    Link(String, String),
    /// Something short, as it is.
    Code(String),
}

impl Words {
    pub fn text(mut self, text: &str) -> Self {
        self.0.push(Bit::Text(text.into()));
        self
    }

    pub fn person(mut self, id: &str) -> Self {
        self.0.push(Bit::Person(id.into()));
        self
    }

    pub fn link(mut self, words: &str, address: &str) -> Self {
        self.0.push(Bit::Link(words.into(), address.into()));
        self
    }

    pub fn code(mut self, text: &str) -> Self {
        self.0.push(Bit::Code(text.into()));
        self
    }

    pub fn then(mut self, other: Self) -> Self {
        self.0.extend(other.0);
        self
    }
}

impl From<&str> for Words {
    fn from(text: &str) -> Self {
        Self::default().text(text)
    }
}

/// A message of a bot.
#[derive(Clone, Debug, Hash, PartialEq)]
pub enum Content {
    /// Something about the work, such as how far the agent is. With `stops`, it has a button to stop that session.
    Status { words: Words, stops: Option<Uuid> },
    /// A part of what an agent wrote, in Markdown. The service has made it from the whole answer.
    Answer {
        part: Part,
        /// Which model wrote it. Only the last part says that.
        model: Option<String>,
        /// Something about the conversation that people should know. Also only with the last part.
        hint: Option<Words>,
        /// Without any form, because the service didn't take it before.
        plain: bool,
    },
    /// Something that people have to know exactly, and maybe answer.
    Question {
        words: Words,
        /// As they are, whatever signs they have. The words are what comes before each.
        shown: Vec<(Option<&'static str>, String)>,
        buttons: Vec<Button>,
        about: Uuid,
    },
}

impl std::hash::Hash for Button {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name().hash(state);
    }
}

impl Content {
    pub fn status(words: Words) -> Self {
        Self::Status { words, stops: None }
    }
}

/// A part of an answer that is too long for one message.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Part {
    Words(String),
    /// A whole answer that is too long even for several messages, as a file, and how it begins.
    #[expect(dead_code, reason = "Slack takes long answers, but Discord doesn't")]
    File {
        begins: String,
        whole: String,
    },
}

/// Who someone is right now.
#[derive(Clone, Debug, Default)]
pub struct Person {
    pub name: String,
    /// Whether they aren't quite one of the others, or from elsewhere. They can never use a bot.
    pub is_guest: bool,
    /// Bots can't use one either.
    pub is_bot: bool,
    /// The IDs of their roles, if the service has any.
    pub roles: Vec<String>,
}

impl Person {
    /// Nobody else is listened to, whatever a bot's owner added.
    pub fn can_use_bots(&self) -> bool {
        !self.is_guest && !self.is_bot
    }
}

/// Someone or something to choose, by the service's ID.
#[derive(Serialize)]
pub struct Choosable {
    pub id: String,
    pub name: String,
}

/// A channel that a bot is in.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: String,
    pub name: String,
    /// Why it can't be added, if so.
    pub problem: Option<&'static str>,
    /// Who can read there, or come in, as far as the service says. For the bot's owner, before they add it.
    pub warnings: Vec<String>,
}

/// How long and how much a service takes.
pub struct Limits {
    /// Of a file that the bot fetches, and of all those of a message together.
    pub bytes: i64,
    /// How many characters a question can show as they are.
    pub shown: usize,
    /// How many of those a text needs, with what the service puts into it.
    pub needed: fn(&str) -> usize,
}

impl Limits {
    /// Whether a question can show all of this.
    pub fn can_show(&self, texts: &[&str]) -> bool {
        texts.iter().map(|text| (self.needed)(text)).sum::<usize>() <= self.shown
    }
}

/// What a service refused lately, so that it isn't asked again and again.
#[derive(Default)]
pub struct Refusals {
    all: Mutex<HashMap<u64, Refusal>>,
    /// Whether to only ask again after someone entered the secret anew.
    for_good: bool,
    /// So that nothing about a secret can be found out from what is in here.
    keys: RandomState,
}

#[derive(Clone)]
pub struct Refusal {
    pub why: String,
    since: Instant,
    for_good: bool,
}

impl Refusal {
    /// Whether asking again now is of no use.
    pub fn holds_off(&self) -> bool {
        self.for_good || self.since.elapsed() < HOLD_OFF
    }
}

impl Refusals {
    /// For a service that punishes everyone who asks again with what it refused.
    pub fn for_good() -> Self {
        Self {
            for_good: true,
            ..Self::default()
        }
    }

    fn all(&self) -> MutexGuard<'_, HashMap<u64, Refusal>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps whether the service takes a secret, with why not.
    pub fn note(&self, secret: &Secret, why: Option<&str>) {
        let key = self.keys.hash_one(secret.reveal());
        match why {
            Some(why) => {
                let refusal = Refusal {
                    why: why.into(),
                    since: Instant::now(),
                    for_good: self.for_good,
                };
                self.all().insert(key, refusal);
            }
            None => _ = self.all().remove(&key),
        }
    }

    pub fn get(&self, secret: &Secret) -> Option<Refusal> {
        self.all()
            .get(&self.keys.hash_one(secret.reveal()))
            .cloned()
    }
}

/// Whoever asks tries again after `Unclear` and `Away`. A service has to tell those two apart, or a thread could
/// hear something twice.
pub trait Service: Send + Sync {
    /// As people call it.
    fn name(&self) -> &'static str;

    fn secrets(&self) -> &'static [SecretField];

    /// What the page shows someone who makes the bot there, in a form that only this page knows.
    fn setup(&self, name: &str) -> serde_json::Value;

    fn limits(&self) -> Limits;

    /// Whether people have roles there, which can also decide who reaches a channel. Someone can lose one at any
    /// time, so work that goes on because of that is looked at again and again.
    fn has_roles(&self) -> bool {
        false
    }

    /// Whether direct messages have threads. Otherwise, all of them are one conversation, until someone starts
    /// another one.
    fn has_direct_threads(&self) -> bool {
        true
    }

    /// Looks whose secrets these are.
    fn check<'a>(&'a self, secrets: &'a Secrets) -> Soon<'a, Result<Myself, Unfit>>;

    /// What the bot's owner can do about a failure.
    fn explain(&self, failure: &Failure) -> String;

    /// If the service didn't take the bot's secrets the last time, with what the bot's owner can do.
    fn refusal(&self, login: &Login) -> Option<Refusal>;

    /// Passes on what happens, for as long as it can. Connects again by itself. It may only tell the service that
    /// something arrived once `ears` has taken it. Whoever calls this ends it whenever something changes.
    fn listen<'a>(&'a self, login: Arc<Login>, ears: Ears) -> Soon<'a, ()>;

    /// Makes sure that a conversation is there which begins with a message. Does nothing if it is.
    fn open_thread<'a>(
        &'a self,
        _: &'a Login,
        _: &'a Place,
        _name: &'a str,
    ) -> Soon<'a, Answer<()>> {
        Box::pin(async { Ok(()) })
    }

    /// What people and the bot wrote in a thread, the oldest first. Without what the bot says about its work.
    fn thread<'a>(&'a self, login: &'a Login, place: &'a Place) -> Soon<'a, Answer<Vec<Said>>>;

    /// Returns the ID of the new message. With the same `key`, it is the same message, if the service can tell.
    fn post<'a>(
        &'a self,
        login: &'a Login,
        place: &'a Place,
        content: &'a Content,
        key: Uuid,
    ) -> Soon<'a, Answer<String>>;

    fn change<'a>(
        &'a self,
        login: &'a Login,
        place: &'a Place,
        message: &'a str,
        content: &'a Content,
    ) -> Soon<'a, Answer<()>>;

    /// Says something that only one person reads.
    fn tell<'a>(
        &'a self,
        login: &'a Login,
        click: &'a Click,
        text: &'a str,
    ) -> Soon<'a, Answer<()>>;

    /// Who someone is, asked anew. Nothing if the service doesn't know them.
    fn person<'a>(&'a self, login: &'a Login, id: &'a str) -> Soon<'a, Answer<Option<Person>>>;

    /// Whether someone is in a channel, and doesn't only look at it.
    fn is_in<'a>(
        &'a self,
        login: &'a Login,
        id: &'a str,
        channel: &'a str,
    ) -> Soon<'a, Answer<bool>>;

    /// Who these are, by their IDs, for their names. That may be a few minutes old.
    fn people<'a>(
        &'a self,
        login: &'a Login,
        ids: &'a [String],
    ) -> Soon<'a, Answer<HashMap<String, Person>>>;

    /// People who could talk to the bot, if their name has this in it.
    fn find_people<'a>(
        &'a self,
        login: &'a Login,
        name: &'a str,
    ) -> Soon<'a, Answer<Vec<Choosable>>>;

    /// The channels that the bot is in, without their warnings.
    fn channels<'a>(&'a self, login: &'a Login) -> Soon<'a, Answer<Vec<Channel>>>;

    /// One of them, asked anew, with its warnings.
    fn channel<'a>(&'a self, login: &'a Login, id: &'a str) -> Soon<'a, Answer<Channel>>;

    /// Those that someone can have there. None if the service has no such thing.
    fn roles<'a>(&'a self, _: &'a Login) -> Soon<'a, Answer<Vec<Choosable>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Fetches a file from an address that came with a message. That could be anywhere, so the service looks
    /// whether it is its own.
    fn file<'a>(
        &'a self,
        login: &'a Login,
        address: &'a str,
    ) -> Soon<'a, Answer<reqwest::Response>>;

    /// Where people find a conversation.
    fn link<'a>(&'a self, login: &'a Login, place: &'a Place) -> Soon<'a, Answer<String>>;

    /// The IDs of everyone whom a text names.
    fn named(&self, text: &str) -> Vec<String>;

    /// Takes the signs of the service out of a text, and mentions of the bot itself.
    fn in_words(&self, login: &Login, text: &str, people: &HashMap<String, Person>) -> String;

    /// An answer in as many messages as it needs, and as many as a thread can bear.
    fn parts(&self, answer: &str) -> Vec<Part>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_isnt_asked_again_with_what_it_refused() {
        let refusals = Refusals::default();
        let (one, other) = (Secret::new("one"), Secret::new("other"));
        refusals.note(&one, Some("revoked"));
        let refusal = refusals.get(&one).unwrap();
        assert!(refusal.holds_off() && refusal.why == "revoked");
        assert!(refusals.get(&other).is_none());
        refusals.note(&one, None);
        assert!(refusals.get(&one).is_none());
    }

    #[test]
    fn every_button_is_known_by_its_name() {
        for one in Button::ALL {
            assert_eq!(Button::of(one.name()), Some(one));
        }
        assert_eq!(Button::of("other"), None);
    }

    #[test]
    fn secrets_stay_the_same_when_saved() {
        let mut secrets = Secrets::default();
        secrets.set("bot", Secret::new("a \"b\""));
        let read = Secrets::read(&secrets.write().unwrap()).unwrap();
        assert_eq!(read.get("bot").unwrap().reveal(), "a \"b\"");
        assert!(!read.has("app") && read.get("app").is_err());
    }
}
