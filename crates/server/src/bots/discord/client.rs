//! Asks Discord for things, as a bot. What it says never goes further than the numbers of its refusals, because its
//! answers have people's messages in them.

use std::{
    collections::{HashMap, HashSet, VecDeque, hash_map::RandomState},
    fmt,
    hash::BuildHasher,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use reqwest::{Client, Method, Response, StatusCode, header, redirect};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::sleep;
use url::Url;
use uuid::Uuid;

use crate::{
    bots::service::{Answer, Failure, Person, Refusal, Refusals},
    providers::public_tls,
    vault::Secret,
};

const ADDRESS: &str = "https://discord.com/api/v10/";
/// In the form that Discord asks for. Without it, its firewall can refuse everything.
const USER_AGENT: &str = "DiscordBot (https://ocswarm.com, 1)";
const TIMEOUT: Duration = Duration::from_secs(15);
const LONGEST_ANSWER: usize = 16 * 1024 * 1024;
/// How often to wait and try again when Discord says that it gets too much.
const PATIENCE: usize = 3;
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// Discord allows 50 in a second for each bot.
const MOST_IN_A_SECOND: usize = 40;
/// Discord shuts out an address after 10,000 refused requests in 10 minutes, for all of its bots together.
const MOST_REFUSED: usize = 2_000;
/// The same for a single bot, which then waits alone.
const MOST_REFUSED_OF_ONE: usize = 500;
const REFUSED_COUNT_FOR: Duration = Duration::from_secs(10 * 60);
/// Someone can have another name at any time. Whether they may do something is always asked anew.
const KNOWN_FOR: Duration = Duration::from_secs(10 * 60);

/// What is sent, with how it is written.
pub struct Body {
    kind: String,
    bytes: Vec<u8>,
}

impl Body {
    pub fn of(fields: &Value) -> Self {
        Self {
            kind: "application/json".into(),
            bytes: fields.to_string().into_bytes(),
        }
    }

    /// With a file. Its name has to be one of ours.
    pub fn with_file(fields: &Value, name: &str, contents: &str) -> Self {
        // Nobody can guess it, so nothing in the file can end its part.
        let border = Uuid::new_v4().simple();
        let bytes = format!(
            "--{border}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\
             Content-Type: application/json\r\n\r\n{fields}\r\n\
             --{border}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{name}\"\r\n\
             Content-Type: text/markdown; charset=utf-8\r\n\r\n{contents}\r\n--{border}--\r\n"
        );
        Self {
            kind: format!("multipart/form-data; boundary={border}"),
            bytes: bytes.into_bytes(),
        }
    }
}

/// Why Discord refuses, by its own numbers.
pub mod why {
    pub const UNKNOWN_CHANNEL: &str = "10003";
    pub const UNKNOWN_MESSAGE: &str = "10008";
    pub const ARCHIVED: &str = "50083";
    pub const HAS_THREAD: &str = "160004";
    pub const UNKNOWN_MEMBER: &str = "10007";
    pub const UNKNOWN_USER: &str = "10013";
}

pub struct Discord {
    pub(super) client: Client,
    pub(super) address: Url,
    pub(super) refusals: Refusals,
    paces: Mutex<HashMap<u64, Pace>>,
    /// So that nothing about a token can be found out from what is in there.
    keys: RandomState,
    refused: Mutex<Refused>,
    /// By server and by who it is.
    people: Mutex<HashMap<(String, String), Known>>,
    /// Threads that are there for sure.
    pub(super) threads: Mutex<HashSet<String>>,
    /// The role that Discord made for each bot, which people can mention in its place.
    roles: Mutex<OwnRoles>,
}

/// By server and by bot, and since when that is known.
type OwnRoles = HashMap<(String, String), (Instant, Option<String>)>;

#[derive(Clone)]
struct Known {
    since: Instant,
    person: Person,
}

/// Who asks.
#[derive(Clone, Copy)]
pub struct As<'a> {
    pub token: &'a Secret,
    /// The bot, for the log.
    pub account: &'a str,
    pub home: &'a str,
}

/// How fast a bot may ask.
#[derive(Default)]
struct Pace {
    /// When it asked in the last second.
    asked: VecDeque<Instant>,
    /// Until when it may not ask for anything.
    until: Option<Instant>,
    /// How often it may still ask for each kind of thing, and until when that counts.
    left: HashMap<String, (u32, Instant)>,
}

impl Pace {
    /// How long to wait before asking for this. If that is nothing, this counts as asked.
    fn ask(&mut self, route: &str, now: Instant) -> Option<Duration> {
        let second = Duration::from_secs(1);
        while self.asked.front().is_some_and(|at| *at + second <= now) {
            self.asked.pop_front();
        }
        self.left.retain(|_, (_, until)| *until > now);
        let mut wait_until = self.until.filter(|until| *until > now);
        if let Some((0, until)) = self.left.get(route) {
            wait_until = wait_until.max(Some(*until));
        }
        if self.asked.len() >= MOST_IN_A_SECOND {
            wait_until = wait_until.max(self.asked.front().map(|at| *at + second));
        }
        if let Some(until) = wait_until {
            return Some(until - now);
        }
        if let Some((left, _)) = self.left.get_mut(route) {
            *left -= 1;
        }
        self.asked.push_back(now);
        None
    }
}

/// What Discord refused lately, of all bots together.
#[derive(Default)]
struct Refused {
    /// When, and of which bot.
    all: VecDeque<(Instant, String)>,
    /// Which bots wait because of that, or everyone's if there is no name.
    waiting: HashSet<Option<String>>,
}

impl Refused {
    fn note(&mut self, account: &str, now: Instant) {
        self.all.push_back((now, account.to_owned()));
    }

    /// Whether this bot may not ask for anything.
    fn are_too_many(&mut self, account: &str, now: Instant) -> bool {
        while (self.all.front()).is_some_and(|(at, _)| *at + REFUSED_COUNT_FOR <= now) {
            self.all.pop_front();
        }
        let own = self.all.iter().filter(|(_, whose)| whose == account);
        let of_one = own.count() >= MOST_REFUSED_OF_ONE;
        let is_new = match of_one {
            true => self.waiting.insert(Some(account.into())),
            false => {
                self.waiting.remove(&Some(account.into()));
                false
            }
        };
        if is_new {
            tracing::error!(account, "Discord refused so much of this bot that it waits");
        }
        let too_many = self.all.len() >= MOST_REFUSED;
        if too_many && self.waiting.insert(None) {
            let mut of_each: HashMap<&str, usize> = HashMap::new();
            for (_, account) in &self.all {
                *of_each.entry(account).or_default() += 1;
            }
            let most = of_each.into_iter().max_by_key(|(_, times)| *times);
            let (account, times) = most.unwrap_or_default();
            tracing::error!(
                account,
                times,
                "Discord refused so much that all of its bots wait. This one had most of that"
            );
        }
        if !too_many {
            self.waiting.remove(&None);
        }
        too_many || of_one
    }
}

/// An ID as Discord has it. These become a part of addresses, and some come from a browser.
pub fn digits(id: &str) -> Answer<&str> {
    if !id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(id)
    } else {
        Err(Failure::Refused("no ID".into()))
    }
}

/// What counts together for how often something may be asked. Discord counts by channel and by server.
fn route(method: &Method, path: &str) -> String {
    let mut route = method.to_string();
    let mut before = "";
    for part in path.split('/') {
        let is_id = part.bytes().all(|byte| byte.is_ascii_digit());
        let counts_apart = matches!(before, "channels" | "guilds");
        route.push('/');
        route.push_str(if is_id && !counts_apart { "*" } else { part });
        before = part;
    }
    route
}

fn header_of<T: std::str::FromStr>(answer: &Response, name: &str) -> Option<T> {
    answer.headers().get(name)?.to_str().ok()?.parse().ok()
}

fn seconds(answer: &Response, name: &str) -> Option<Duration> {
    let seconds: f64 = header_of(answer, name)?;
    Duration::try_from_secs_f64(seconds).ok()
}

fn unclear(path: &str, error: &dyn fmt::Display) -> Failure {
    // The rest can be the key to something.
    let kind = path.split('/').next().unwrap_or_default();
    tracing::warn!(kind, %error, "Discord isn't answering");
    Failure::Unclear
}

impl Discord {
    pub fn new() -> anyhow::Result<Self> {
        let address = Url::parse(&stand_in().unwrap_or_else(|| ADDRESS.into()))?;
        let client = Client::builder()
            .tls_backend_preconfigured(public_tls()?)
            .https_only(address.scheme() == "https")
            .no_proxy()
            .user_agent(USER_AGENT)
            // Nobody else may get a token.
            .redirect(redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()?;
        Ok(Self {
            client,
            address,
            refusals: Refusals::for_good(),
            paces: Mutex::default(),
            keys: RandomState::new(),
            refused: Mutex::default(),
            people: Mutex::default(),
            threads: Mutex::default(),
            roles: Mutex::default(),
        })
    }

    /// Whether this is one for tests, which has no certificate.
    pub fn is_stand_in(&self) -> bool {
        self.address.scheme() == "http"
    }

    /// Why Discord didn't take this token. It isn't asked anything with it until someone enters one again.
    pub fn refusal(&self, token: &Secret) -> Option<Refusal> {
        self.refusals.get(token)
    }

    pub async fn get(&self, by: As<'_>, path: &str) -> Answer<Value> {
        self.ask(by, Method::GET, path, None).await
    }

    /// Asks for something to read, or sends something with a `body`.
    pub async fn ask(
        &self,
        by: As<'_>,
        method: Method,
        path: &str,
        body: Option<&Body>,
    ) -> Answer<Value> {
        let route = route(&method, path.split('?').next().unwrap_or_default());
        for tried in 0.. {
            self.wait_for_turn(by, &route).await?;
            if let Some(refusal) = self.refusals.get(by.token) {
                return Err(Failure::Token(refusal.why));
            }
            if lock(&self.refused).are_too_many(by.account, Instant::now()) {
                return Err(Failure::Away);
            }
            let answer = self.send(Some(by), method.clone(), path, body).await?;
            self.note_limits(by, &route, &answer);
            match self.understand(Some(by), path, answer).await {
                Err(Failure::Away) if tried < PATIENCE => {}
                other => return other,
            }
        }
        Err(Failure::Away)
    }

    /// Answers a click with what came along with it. Nobody else could, so this needs no token. How often a bot asks
    /// doesn't count here.
    pub async fn ask_openly(&self, path: &str, fields: &Value) -> Answer<Value> {
        let body = Body::of(fields);
        let answer = self.send(None, Method::POST, path, Some(&body)).await?;
        self.understand(None, path, answer).await
    }

    async fn send(
        &self,
        by: Option<As<'_>>,
        method: Method,
        path: &str,
        body: Option<&Body>,
    ) -> Answer<Response> {
        let url = self.address.join(path);
        let url = url.map_err(|error| unclear(path, &error))?;
        let mut request = self.client.request(method, url);
        if let Some(by) = by {
            let token = format!("Bot {}", by.token.reveal());
            let mut token = header::HeaderValue::from_str(&token)
                .map_err(|_| Failure::Token("not a token".into()))?;
            token.set_sensitive(true);
            request = request.header(header::AUTHORIZATION, token);
        }
        if let Some(body) = body {
            request = request.header(header::CONTENT_TYPE, &body.kind);
            request = request.body(body.bytes.clone());
        }
        request.send().await.map_err(|error| {
            let never_left = error.is_connect();
            let failure = unclear(path, &error.without_url());
            if never_left { Failure::Away } else { failure }
        })
    }

    /// `Away` means that it was too much, and that nothing happened.
    async fn understand(
        &self,
        by: Option<As<'_>>,
        path: &str,
        mut answer: Response,
    ) -> Answer<Value> {
        let status = answer.status();
        let is_shared = header_of::<String>(&answer, "x-ratelimit-scope")
            .is_some_and(|scope| scope == "shared");
        let counts = match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => true,
            StatusCode::TOO_MANY_REQUESTS => !is_shared,
            _ => false,
        };
        if counts {
            let account = by.map_or("unknown", |by| by.account);
            lock(&self.refused).note(account, Instant::now());
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(Failure::Away);
        }
        if status.is_server_error() {
            return Err(unclear(path, &status));
        }
        if status == StatusCode::UNAUTHORIZED
            && let Some(by) = by
        {
            self.refusals.note(by.token, Some("401"));
            tracing::warn!(
                account = by.account,
                "Discord doesn't take the token of a bot"
            );
            return Err(Failure::Token("401".into()));
        }
        let mut read = Vec::new();
        while let Some(part) = answer
            .chunk()
            .await
            .map_err(|error| unclear(path, &error.without_url()))?
        {
            read.extend(part);
            if read.len() > LONGEST_ANSWER {
                return Err(unclear(path, &"its answer is too long"));
            }
        }
        let answer = serde_json::from_slice(&read);
        if status.is_success() {
            // Some have none.
            if read.is_empty() {
                return Ok(Value::Null);
            }
            return answer.map_err(|error| unclear(path, &error));
        }
        let answer: Value = answer.unwrap_or_default();
        let code = answer["code"].as_u64().filter(|code| *code > 0);
        let why = code.map_or_else(|| status.as_str().to_owned(), |code| code.to_string());
        Err(Failure::Refused(why))
    }

    /// Returns `Away` if that would take too long.
    async fn wait_for_turn(&self, by: As<'_>, route: &str) -> Answer<()> {
        let key = self.keys.hash_one(by.token.reveal());
        let begun = Instant::now();
        loop {
            let wait = {
                let mut paces = lock(&self.paces);
                paces.entry(key).or_default().ask(route, Instant::now())
            };
            let Some(wait) = wait else { return Ok(()) };
            if begun.elapsed() + wait > LONGEST_WAIT {
                return Err(Failure::Away);
            }
            sleep(wait).await;
        }
    }

    /// Keeps what Discord says about how much more it takes.
    fn note_limits(&self, by: As<'_>, route: &str, answer: &Response) {
        let key = self.keys.hash_one(by.token.reveal());
        let now = Instant::now();
        let mut paces = lock(&self.paces);
        let pace = paces.entry(key).or_default();
        if answer.status() == StatusCode::TOO_MANY_REQUESTS {
            let wait = seconds(answer, "retry-after").unwrap_or(Duration::from_secs(5));
            if header_of::<String>(answer, "x-ratelimit-global").is_some() {
                pace.until = Some(now + wait);
            } else {
                pace.left.insert(route.into(), (0, now + wait));
            }
            return;
        }
        let left = header_of(answer, "x-ratelimit-remaining");
        let after = seconds(answer, "x-ratelimit-reset-after");
        if let (Some(left), Some(after)) = (left, after) {
            // Others may be on their way, so it can't get more before that.
            let until = now + after;
            let before = pace.left.get(route).map(|(left, _)| *left);
            let left = before.map_or(left, |before| before.min(left));
            pace.left.insert(route.into(), (left, until));
        }
    }

    /// Asks who someone is, whatever is known already. Nothing if they aren't in the bot's server.
    pub async fn person(&self, by: As<'_>, id: &str) -> Answer<Option<Person>> {
        let Ok(id) = digits(id) else { return Ok(None) };
        let path = format!("guilds/{}/members/{id}", digits(by.home)?);
        match self.get(by, &path).await {
            Ok(member) => Ok(Some(self.keep(by, id, member_of(&member)))),
            Err(Failure::Refused(why))
                if [why::UNKNOWN_MEMBER, why::UNKNOWN_USER].contains(&&*why) =>
            {
                lock(&self.people).remove(&(by.home.into(), id.into()));
                Ok(None)
            }
            Err(failure) => Err(failure),
        }
    }

    /// Who these are, for their names. Without those that Discord doesn't know.
    pub async fn people(&self, by: As<'_>, ids: &[String]) -> Answer<HashMap<String, Person>> {
        lock(&self.people).retain(|_, one| one.since.elapsed() < KNOWN_FOR);
        let mut found = HashMap::new();
        for id in ids {
            let known = lock(&self.people)
                .get(&(by.home.into(), id.clone()))
                .cloned();
            let person = match known {
                Some(known) => Some(known.person),
                None => match self.person(by, id).await? {
                    Some(person) => Some(person),
                    None => self.stranger(by, id).await?,
                },
            };
            if let Some(person) = person {
                found.insert(id.clone(), person);
            }
        }
        Ok(found)
    }

    /// Someone who isn't in the server, or not any more.
    async fn stranger(&self, by: As<'_>, id: &str) -> Answer<Option<Person>> {
        let Ok(id) = digits(id) else { return Ok(None) };
        let user = match self.get(by, &format!("users/{id}")).await {
            Ok(user) => user,
            Err(Failure::Refused(_)) => return Ok(None),
            Err(failure) => return Err(failure),
        };
        let person = Person {
            is_guest: true,
            ..member_of(&json!({ "user": user }))
        };
        Ok(Some(self.keep(by, id, person)))
    }

    fn keep(&self, by: As<'_>, id: &str, person: Person) -> Person {
        let known = Known {
            since: Instant::now(),
            person: person.clone(),
        };
        let mut people = lock(&self.people);
        people.insert((by.home.into(), id.into()), known);
        person
    }

    /// The role that belongs to the bot itself, if it has one.
    pub async fn own_role(&self, by: As<'_>) -> Answer<Option<String>> {
        let key = (by.home.to_owned(), by.account.to_owned());
        if let Some((since, role)) = lock(&self.roles).get(&key)
            && since.elapsed() < KNOWN_FOR
        {
            return Ok(role.clone());
        }
        let path = format!("guilds/{}/roles", digits(by.home)?);
        let all = match self.get(by, &path).await {
            Ok(all) => all,
            Err(Failure::Refused(_)) => Value::Null,
            Err(failure) => return Err(failure),
        };
        let mut all = all.as_array().into_iter().flatten();
        let own = all.find(|role| role["tags"]["bot_id"] == by.account);
        let own = own.and_then(|role| Some(role["id"].as_str()?.to_owned()));
        lock(&self.roles).insert(key, (Instant::now(), own.clone()));
        Ok(own)
    }
}

/// A name could look like the beginning of another message.
pub fn in_one_line(name: &str) -> String {
    name.replace(['\n', '\r'], " ").trim().to_owned()
}

/// Whether someone may only read for now, because a moderator chose that.
pub fn is_silenced(member: &Value) -> bool {
    let until = member["communication_disabled_until"].as_str();
    let until = until.and_then(|until| OffsetDateTime::parse(until, &Rfc3339).ok());
    until.is_some_and(|until| until > OffsetDateTime::now_utc())
}

pub fn member_of(member: &Value) -> Person {
    let user = &member["user"];
    let names = [&member["nick"], &user["global_name"], &user["username"]];
    let mut names = names.into_iter().filter_map(Value::as_str).map(in_one_line);
    let roles = member["roles"].as_array().into_iter().flatten();
    Person {
        name: names.find(|name| !name.is_empty()).unwrap_or_default(),
        // They haven't accepted the rules of the server yet.
        is_guest: member["pending"] == true,
        is_bot: user["bot"] == true || user["system"] == true,
        // Nothing that these allow counts then.
        roles: roles
            .filter(|_| !is_silenced(member))
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    }
}

pub fn lock<T>(one: &Mutex<T>) -> MutexGuard<'_, T> {
    one.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Tests have their own Discord.
#[cfg(debug_assertions)]
fn stand_in() -> Option<String> {
    std::env::var("SWARM_TEST_DISCORD").ok()
}

#[cfg(not(debug_assertions))]
fn stand_in() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_thing_has_its_own_pace() {
        let mut pace = Pace::default();
        let now = Instant::now();
        let soon = now + Duration::from_secs(3);
        pace.left.insert("a".into(), (1, soon));
        assert_eq!(pace.ask("a", now), None);
        assert_eq!(pace.ask("a", now), Some(Duration::from_secs(3)));
        assert_eq!(pace.ask("b", now), None);
        assert_eq!(pace.ask("a", soon), None);
        // For everything.
        pace.until = Some(soon + Duration::from_secs(1));
        assert_eq!(pace.ask("b", soon), Some(Duration::from_secs(1)));
    }

    #[test]
    fn a_bot_asks_only_so_often_in_a_second() {
        let mut pace = Pace::default();
        let now = Instant::now();
        for _ in 0..MOST_IN_A_SECOND {
            assert_eq!(pace.ask("a", now), None);
        }
        let half = Duration::from_millis(500);
        assert_eq!(pace.ask("b", now + half), Some(half));
        assert_eq!(pace.ask("b", now + half * 2), None);
    }

    #[test]
    fn bots_wait_after_too_much_was_refused() {
        let mut refused = Refused::default();
        let now = Instant::now();
        for _ in 0..MOST_REFUSED_OF_ONE {
            assert!(!refused.are_too_many("1", now));
            refused.note("1", now);
        }
        // First only that one, and then all.
        assert!(refused.are_too_many("1", now) && !refused.are_too_many("2", now));
        for other in MOST_REFUSED_OF_ONE..MOST_REFUSED {
            assert!(!refused.are_too_many("2", now));
            refused.note(&format!("of {}", other % 100), now);
        }
        assert!(refused.are_too_many("2", now + REFUSED_COUNT_FOR / 2));
        for account in ["1", "2"] {
            assert!(!refused.are_too_many(account, now + REFUSED_COUNT_FOR));
        }
    }

    #[test]
    fn channels_count_apart_and_messages_dont() {
        let one = route(&Method::PATCH, "channels/12/messages/34");
        assert_eq!(one, "PATCH/channels/12/messages/*");
        assert_eq!(route(&Method::GET, "gateway/bot"), "GET/gateway/bot");
    }

    #[test]
    fn only_numbers_become_a_part_of_an_address() {
        assert!(digits("123").is_ok());
        for wrong in ["", "../1", "1?a", "@me", "123456789012345678901"] {
            assert!(digits(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_member_has_the_name_that_others_see() {
        let mut member = json!({
            "user": { "id": "1", "username": "riley", "global_name": "Riley" },
            "nick": null, "roles": ["5"],
        });
        let person = member_of(&member);
        assert_eq!(
            (&*person.name, &*person.roles),
            ("Riley", &["5".to_owned()][..])
        );
        assert!(person.can_use_bots());
        for (until, counts) in [
            ("2020-01-01T00:00:00+00:00", 1),
            ("2999-01-01T00:00:00.5+00:00", 0),
        ] {
            member["communication_disabled_until"] = until.into();
            assert_eq!(member_of(&member).roles.len(), counts);
        }
        member["nick"] = "R\nR".into();
        member["pending"] = true.into();
        let person = member_of(&member);
        assert!(person.name == "R R" && !person.can_use_bots());
    }
}
