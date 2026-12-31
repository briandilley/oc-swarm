//! Tells phones that an agent asks something, is done or goes on for hours, while the app is closed.
//!
//! Only a service of the app's maker can reach a closed app. It gets a box that only the phone can
//! open, and nothing else. ADR 0060 says what it learns anyway. These are hints: nothing waits for
//! them, and the ones that don't arrive within minutes are dropped.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    convert::Infallible,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::anyhow;
use aws_lc_rs::{
    aead::{AES_256_GCM, Aad, RandomizedNonceKey},
    agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral},
    hkdf::{HKDF_SHA256, Salt},
    rand::SystemRandom,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::{Client, StatusCode, header, redirect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgExecutor, PgPool};
use tokio::{
    sync::{broadcast, watch},
    task::AbortHandle,
    time::{Instant, sleep},
};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    identity::{Identity, SignedIn},
    live::{Happened, Live},
    long_work::Due,
    providers::public_tls,
    vault::{Secret, Vault},
};

/// The only place where notifications ever go. A phone can't name another one.
const SERVICE: &str = "https://opencode-notify-relay.anomalyco.workers.dev";
const NOTIFY: &str = "/v2/notify/";
/// Both ends work out the same key with it, and a box only opens with it.
const CONTEXT: &str = "OpenCode mobile notifications v2";
/// As the service has it.
const LONGEST_ADDRESS: usize = 1024;
/// Every text is filled up to this, so that the size of a box says nothing about it.
const TEXT_SIZE: usize = 1024;
const LONGEST_TITLE: usize = 100;

const TIMEOUT: Duration = Duration::from_secs(15);
/// Someone who is there answers a question sooner than a notification would help.
const QUESTIONS_AFTER: Duration = Duration::from_secs(5);
const TRIES_FOR: Duration = Duration::from_secs(5 * 60);
const FIRST_PAUSE: Duration = Duration::from_secs(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// Sessions that one phone may ask about.
const MOST_SESSIONS: i64 = 1000;
/// For each phone. The service takes no more in a minute either.
const MOST_WAITING: usize = 20;
const MOST_IN_A_MINUTE: usize = 20;
const MINUTE: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Notifications {
    pool: PgPool,
    vault: Arc<Vault>,
    client: Client,
    waiting: Arc<Mutex<Vec<Waiting>>>,
    turns: Turns,
    turned_off: watch::Sender<()>,
    long_work: watch::Sender<()>,
}

/// When each phone got its last ones.
#[derive(Clone, Default)]
struct Turns(Arc<Mutex<HashMap<Uuid, VecDeque<Instant>>>>);

impl Turns {
    /// Waits until the phone may get one more.
    async fn next(&self, phone: Uuid) {
        loop {
            let wait = {
                let mut all = lock(&self.0);
                all.retain(|_, times| {
                    times.retain(|at| at.elapsed() < MINUTE);
                    !times.is_empty()
                });
                let times = all.entry(phone).or_default();
                if times.len() < MOST_IN_A_MINUTE {
                    times.push_back(Instant::now());
                    return;
                }
                let first = times.front().map_or(Duration::ZERO, Instant::elapsed);
                MINUTE.saturating_sub(first)
            };
            sleep(wait).await;
        }
    }
}

/// One that is on its way.
struct Waiting {
    id: Uuid,
    phone: Uuid,
    session: Uuid,
    news: News,
    task: AbortHandle,
}

#[derive(Clone, PartialEq, Eq)]
enum News {
    Asks(String),
    Done,
    Failed,
    /// It has worked for so long without its owner. If others reached that at the same moment, this is
    /// about all of them.
    GoesOn {
        agents: i32,
        hours: i32,
    },
}

impl News {
    fn text(&self) -> String {
        match self {
            Self::Asks(_) => "The agent has a question".into(),
            Self::Done => "The agent is done".into(),
            Self::Failed => "The agent stopped with an error".into(),
            Self::GoesOn { agents, hours } => {
                let who = match agents {
                    1 => "The agent has".into(),
                    _ => format!("{agents} agents have"),
                };
                let hours = match hours {
                    1 => "an hour".into(),
                    _ => format!("{hours} hours"),
                };
                format!("{who} worked for {hours}")
            }
        }
    }

    fn question(&self) -> Option<&str> {
        match self {
            Self::Asks(question) => Some(question),
            Self::Done | Self::Failed | Self::GoesOn { .. } => None,
        }
    }
}

/// What a phone sends to get notifications.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pairing {
    #[serde(rename = "callbackURL")]
    callback_url: String,
    r#ref: String,
    public_key: String,
    /// Only Android has one. An iPhone names each session.
    #[serde(skip)]
    level: Option<Level>,
}

/// The same from an Android phone. It also sends what model it is, which nobody here needs.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Registration {
    #[serde(rename = "callbackURL")]
    callback_url: String,
    public_key: String,
    #[serde(rename = "platform")]
    _platform: Platform,
    settings: Settings,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Platform {
    Android,
}

#[derive(Deserialize)]
struct Settings {
    default: Level,
}

/// Of which sessions an Android phone wants to hear, besides those that it muted.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Level {
    All,
    /// Only of questions.
    Attention,
}

impl Level {
    /// In the app and in the database.
    fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Attention => "attention",
        }
    }
}

impl Registration {
    /// The ID that the app has for itself comes in the address of its request.
    pub fn of(self, id: String) -> Pairing {
        Pairing {
            callback_url: self.callback_url,
            r#ref: id,
            public_key: self.public_key,
            level: Some(self.settings.default),
        }
    }
}

/// What is saved of that.
#[derive(Serialize, Deserialize)]
struct Paired {
    r#ref: String,
    key: String,
    address: String,
}

/// Has no `Debug`, like a [`Secret`].
struct Target {
    paired: Paired,
    /// As it is saved, to delete only this one.
    saved: Vec<u8>,
    title: String,
    app_session: String,
    is_android: bool,
}

pub enum Pairs {
    /// The public key that the phone needs.
    Yes(String),
    /// An administrator turned notifications off, or this phone connects without encryption.
    Off,
    /// What it sent isn't right.
    No,
}

#[derive(Debug, PartialEq, Eq)]
enum Sent {
    Arrived,
    /// It is busy or away.
    Later,
    /// The phone has another address by now, or none.
    Gone,
}

impl Notifications {
    pub fn new(pool: PgPool, vault: Arc<Vault>) -> anyhow::Result<Self> {
        let client = Client::builder()
            .tls_backend_preconfigured(public_tls()?)
            .https_only(cfg!(not(debug_assertions)))
            .no_proxy()
            .redirect(redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()?;
        Ok(Self {
            pool,
            vault,
            client,
            waiting: Arc::default(),
            turns: Turns::default(),
            turned_off: watch::Sender::new(()),
            long_work: watch::Sender::new(()),
        })
    }

    pub async fn are_on(&self) -> sqlx::Result<bool> {
        sqlx::query_scalar("SELECT notifies_phones FROM installation")
            .fetch_one(&self.pool)
            .await
    }

    /// Turning them off also deletes what every phone needs for them.
    pub async fn turn(&self, on: bool, by: &SignedIn) -> anyhow::Result<()> {
        let mut change = self.pool.begin().await?;
        let changed =
            sqlx::query("UPDATE installation SET notifies_phones = $1 WHERE notifies_phones <> $1")
                .bind(on)
                .execute(&mut *change)
                .await?;
        if changed.rows_affected() == 0 {
            return Ok(());
        }
        let action = if on {
            Action::PhoneNotificationsOn
        } else {
            sqlx::query("DELETE FROM phone_notifications")
                .execute(&mut *change)
                .await?;
            Action::PhoneNotificationsOff
        };
        Entry::new(action)
            .by(&by.username)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.turned_off.send_replace(());
        Ok(())
    }

    /// Lets a phone get notifications. Whoever used the swarm on it before gets none there any more,
    /// because the app can't open them with its new key. They stay signed in.
    pub async fn pair(&self, phone: Uuid, wanted: &Pairing) -> anyhow::Result<Pairs> {
        let Some((paired, public)) = agree(wanted) else {
            return Ok(Pairs::No);
        };
        let secret = Secret::new(&serde_json::to_string(&paired)?);
        let secret = self.vault.encrypt(&secret, &belongs_to(phone))?;
        let app = Sha256::digest(&wanted.r#ref).to_vec();
        let address = Sha256::digest(&paired.address).to_vec();
        // Waits for a change that turns them off, so that none is saved after it. And for others that
        // pair, so that of two for the same phone, the last one sees the first.
        let mut change = self.pool.begin().await?;
        let on = "SELECT notifies_phones FROM installation FOR NO KEY UPDATE";
        let on: bool = sqlx::query_scalar(on).fetch_one(&mut *change).await?;
        if !on {
            return Ok(Pairs::Off);
        }
        // Never without encryption, because someone in the network could then put their key in the
        // place of ours.
        let saved = sqlx::query(
            "INSERT INTO phone_notifications (sign_in_id, secret, app, address, level)
             SELECT id, $2, $3, $4, $5 FROM sign_ins WHERE id = $1 AND NOT unencrypted
             ON CONFLICT (sign_in_id) DO UPDATE SET secret = excluded.secret, app = excluded.app,
                 address = excluded.address, level = excluded.level",
        )
        .bind(phone)
        .bind(secret)
        .bind(&app)
        .bind(address)
        .bind(wanted.level.map(Level::name))
        .execute(&mut *change)
        .await?;
        if saved.rows_affected() == 0 {
            return Ok(Pairs::Off);
        }
        let before: Vec<Uuid> = sqlx::query_scalar(
            "DELETE FROM phone_notifications WHERE app = $1 AND sign_in_id <> $2
             RETURNING sign_in_id",
        )
        .bind(&app)
        .bind(phone)
        .fetch_all(&mut *change)
        .await?;
        change.commit().await?;
        self.drop_if(|one| before.contains(&one.phone));
        Ok(Pairs::Yes(public))
    }

    /// Ends the notifications of whoever used the swarm on this phone before. The app may only agree on
    /// a new key a day later, and could open theirs until then.
    pub async fn take_over(&self, phone: Uuid, callback_url: &str) -> sqlx::Result<()> {
        let Some(address) = address_in(callback_url) else {
            return Ok(());
        };
        let before: Vec<Uuid> = sqlx::query_scalar(
            "DELETE FROM phone_notifications WHERE address = $1 AND sign_in_id <> $2
             RETURNING sign_in_id",
        )
        .bind(Sha256::digest(address).to_vec())
        .bind(phone)
        .fetch_all(&self.pool)
        .await?;
        self.drop_if(|one| before.contains(&one.phone));
        Ok(())
    }

    /// What an Android phone has asked for, in the form that its app knows. Nothing if it hasn't.
    pub async fn registered(&self, phone: Uuid) -> anyhow::Result<Option<Value>> {
        let found: Option<(Vec<u8>, String, Vec<String>)> = sqlx::query_as(
            "SELECT secret, level, ARRAY(SELECT app_session FROM phone_muted_sessions m
                 WHERE m.sign_in_id = n.sign_in_id)
             FROM phone_notifications n WHERE sign_in_id = $1 AND level IS NOT NULL",
        )
        .bind(phone)
        .fetch_optional(&self.pool)
        .await?;
        let Some((saved, level, muted)) = found else {
            return Ok(None);
        };
        let muted = muted.into_iter().map(|id| (id, json!({ "level": "none" })));
        Ok(Some(json!({
            "id": self.paired(phone, &saved)?.r#ref,
            "platform": "android",
            "settings": { "default": level },
            "paused": false,
            "sessions": muted.collect::<serde_json::Map<_, _>>(),
        })))
    }

    /// Someone turned notifications off in the app, or removed the swarm there. That is for the phone, so
    /// it also counts for whoever used the swarm on it before.
    pub async fn unregister(&self, id: &str) -> sqlx::Result<()> {
        let ended: Vec<Uuid> = sqlx::query_scalar(
            "DELETE FROM phone_notifications WHERE app = $1 RETURNING sign_in_id",
        )
        .bind(Sha256::digest(id).to_vec())
        .fetch_all(&self.pool)
        .await?;
        self.drop_if(|one| ended.contains(&one.phone));
        Ok(())
    }

    /// Returns whether it is saved. The phone has to ask for notifications first.
    pub async fn mute(&self, phone: Uuid, id: &str, session: &str) -> sqlx::Result<bool> {
        let muted = sqlx::query(
            "INSERT INTO phone_muted_sessions (sign_in_id, app_session)
             SELECT sign_in_id, $3 FROM phone_notifications n
             WHERE sign_in_id = $1 AND app = $2 AND level IS NOT NULL
                 AND $4 > (SELECT count(*) FROM phone_muted_sessions m
                     WHERE m.sign_in_id = n.sign_in_id)
             ON CONFLICT (sign_in_id, app_session)
                 DO UPDATE SET app_session = excluded.app_session",
        )
        .bind(phone)
        .bind(Sha256::digest(id).to_vec())
        .bind(session)
        .bind(MOST_SESSIONS)
        .execute(&self.pool)
        .await?;
        Ok(muted.rows_affected() > 0)
    }

    pub async fn unmute(&self, phone: Uuid, session: &str) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM phone_muted_sessions WHERE sign_in_id = $1 AND app_session = $2")
            .bind(phone)
            .bind(session)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Notes that a phone wants to hear of a session: of everything, or how its prompt goes on.
    pub async fn follow(&self, phone: Uuid, session: &str, always: bool) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO phone_sessions (sign_in_id, app_session, always)
             SELECT $1, $2, $3
             WHERE $4 > (SELECT count(*) FROM phone_sessions WHERE sign_in_id = $1)
             ON CONFLICT (sign_in_id, app_session)
                 DO UPDATE SET always = phone_sessions.always OR excluded.always",
        )
        .bind(phone)
        .bind(session)
        .bind(always)
        .bind(MOST_SESSIONS)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn leave(&self, phone: Uuid, session: &str) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM phone_sessions WHERE sign_in_id = $1 AND app_session = $2")
            .bind(phone)
            .bind(session)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The sessions of which the phone hears everything, as the app calls them.
    pub async fn followed(&self, phone: Uuid) -> sqlx::Result<HashSet<String>> {
        let all: Vec<String> = sqlx::query_scalar(
            "SELECT app_session FROM phone_sessions WHERE sign_in_id = $1 AND always",
        )
        .bind(phone)
        .fetch_all(&self.pool)
        .await?;
        Ok(all.into_iter().collect())
    }

    /// Sends them for as long as the server runs.
    pub async fn look_after(self, live: Arc<Live>, identity: Identity) -> Infallible {
        let mut events = live.everything();
        let mut sign_ins = identity.sign_in_changes();
        let mut turned_off = self.turned_off.subscribe();
        let mut long_work = self.long_work.subscribe();
        loop {
            let done = tokio::select! {
                happened = events.recv() => match happened {
                    Ok((session, happened)) => self.happened(session, happened).await,
                    // Only hints were lost.
                    Err(broadcast::error::RecvError::Lagged(_)) => Ok(()),
                    // The server ends.
                    Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
                },
                _ = sign_ins.changed() => self.drop_others().await,
                _ = turned_off.changed() => self.drop_others().await,
                _ = long_work.changed() => self.send_long_work().await,
            };
            if let Err(error) = done {
                tracing::warn!(%error, "can't tell phones what happened");
            }
        }
    }

    async fn happened(&self, session: Uuid, happened: Happened) -> sqlx::Result<()> {
        let news = match happened {
            Happened::Deleted => {
                self.drop_if(|one| one.session == session);
                return Ok(());
            }
            Happened::Settled(question) => {
                self.drop_if(|one| {
                    one.session == session && one.news.question() == Some(&question)
                });
                return Ok(());
            }
            Happened::Stopped => return self.forget_prompts(session).await,
            Happened::Asks(question) => News::Asks(question),
            Happened::Ended { failed: true } => News::Failed,
            Happened::Ended { failed: false } => News::Done,
        };
        let phones = who_hears(&self.pool, session, news.question().is_some()).await?;
        if news.question().is_none() {
            self.forget_prompts(session).await?;
        }
        for phone in phones {
            self.begin(phone, session, news.clone());
        }
        Ok(())
    }

    /// The agent is done with a prompt, and the next one says again whether its phone wants to hear of
    /// it. If one waits already, that has said so.
    async fn forget_prompts(&self, session: Uuid) -> sqlx::Result<()> {
        sqlx::query(
            "DELETE FROM phone_sessions p USING sessions s, sign_ins i
             WHERE s.id = $1 AND NOT always AND p.app_session = coalesce(s.app_session, $2)
                 AND i.id = p.sign_in_id AND i.user_id = s.owner_id
                 AND NOT EXISTS (SELECT 1 FROM session_prompts WHERE session_id = s.id)",
        )
        .bind(session)
        .bind(app_session(session))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Has phones hear that agents go on for long, as `phones_to_tell` says.
    pub fn tell_long_work(&self) {
        self.long_work.send_replace(());
    }

    async fn send_long_work(&self) -> sqlx::Result<()> {
        // Later, it's no news any more.
        sqlx::query(
            "DELETE FROM phones_to_tell WHERE (sign_in_id, session_id) IN (
                 SELECT sign_in_id, session_id FROM phones_to_tell
                 WHERE since < now() - interval '1 hour' FOR UPDATE SKIP LOCKED)",
        )
        .execute(&self.pool)
        .await?;
        let left: Vec<(Uuid, Uuid, i32, i32)> =
            sqlx::query_as("SELECT sign_in_id, session_id, agents, hours FROM phones_to_tell")
                .fetch_all(&self.pool)
                .await?;
        for (phone, session, agents, hours) in left {
            let news = News::GoesOn { agents, hours };
            let is_same =
                |one: &Waiting| (one.phone, one.session, &one.news) == (phone, session, &news);
            let is_on_its_way = self.waiting().iter().any(is_same);
            if !is_on_its_way {
                self.begin(phone, session, news);
            }
        }
        Ok(())
    }

    fn begin(&self, phone: Uuid, session: Uuid, news: News) {
        let id = Uuid::new_v4();
        // Until it is in the list, so that it can't be done before.
        let mut waiting = self.waiting();
        let before = waiting.iter().filter(|one| one.phone == phone).count();
        if before >= MOST_WAITING
            && let Some(oldest) = waiting.iter().position(|one| one.phone == phone)
        {
            waiting.remove(oldest).task.abort();
        }
        let all = self.clone();
        let about = news.clone();
        let task = tokio::spawn(async move {
            if let Err(error) = all.deliver(phone, session, &about).await {
                // Without what it was about.
                tracing::warn!(error = format!("{error:#}"), "can't send a notification");
            }
            all.waiting().retain(|one| one.id != id);
        });
        waiting.push(Waiting {
            id,
            phone,
            session,
            news,
            task: task.abort_handle(),
        });
    }

    async fn deliver(&self, phone: Uuid, session: Uuid, news: &News) -> anyhow::Result<()> {
        let is_over = self.try_to_send(phone, session, news).await?;
        if is_over && matches!(news, News::GoesOn { .. }) {
            // Until here, it begins again after the next look, also after a restart. While the server is
            // closed for a backup, nobody was told.
            sqlx::query(
                "DELETE FROM phones_to_tell WHERE sign_in_id = $1 AND session_id = $2
                     AND (SELECT closed_for_backup IS NULL FROM installation)",
            )
            .bind(phone)
            .bind(session)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Returns whether it arrived or is of no use any more. If not, the service was away for too long.
    async fn try_to_send(&self, phone: Uuid, session: Uuid, news: &News) -> anyhow::Result<bool> {
        if news.question().is_some() {
            sleep(QUESTIONS_AFTER).await;
        }
        let until = Instant::now() + tries_for();
        // The app shows the last one for each session, even if an earlier one arrives after it.
        let at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let at = u64::try_from(at)?;
        let mut pause = FIRST_PAUSE;
        loop {
            self.turns.next(phone).await;
            // Everything can have changed since the last try.
            let Some(target) = self.target(phone, session, news).await? else {
                return Ok(true);
            };
            match self.send(&target, news, at).await? {
                Sent::Arrived => return Ok(true),
                Sent::Gone => {
                    sqlx::query(
                        "DELETE FROM phone_notifications WHERE sign_in_id = $1 AND secret = $2",
                    )
                    .bind(phone)
                    .bind(&target.saved)
                    .execute(&self.pool)
                    .await?;
                    return Ok(true);
                }
                Sent::Later if Instant::now() + pause >= until => return Ok(false),
                Sent::Later => {
                    sleep(pause).await;
                    pause = (pause * 2).min(LONGEST_PAUSE);
                }
            }
        }
    }

    /// What this phone needs to hear of it. Nothing if it may not or need not any more.
    async fn target(
        &self,
        phone: Uuid,
        session: Uuid,
        news: &News,
    ) -> anyhow::Result<Option<Target>> {
        let found: Option<(Vec<u8>, String, String, bool)> = sqlx::query_as(
            "SELECT n.secret, coalesce(s.title, ''), coalesce(s.app_session, $4), level IS NOT NULL
             FROM phone_notifications n
             JOIN current_sign_ins i ON i.id = n.sign_in_id AND i.phone
             JOIN sessions s ON s.owner_id = i.user_id
             CROSS JOIN installation
             WHERE n.sign_in_id = $1 AND s.id = $2 AND notifies_phones AND closed_for_backup IS NULL
                 AND ($3::text IS NULL OR EXISTS (
                     SELECT 1 FROM session_questions q
                     WHERE q.session_id = s.id AND q.id = $3 AND q.answer IS NULL))
                 -- Its owner may have written to it since, or it is done.
                 AND (NOT $5 OR s.id IN (SELECT id FROM unfinished_sessions) AND EXISTS (
                     SELECT 1 FROM phones_to_tell t
                     WHERE t.session_id = s.id AND t.sign_in_id = n.sign_in_id))",
        )
        .bind(phone)
        .bind(session)
        .bind(news.question())
        .bind(app_session(session))
        .bind(matches!(news, News::GoesOn { .. }))
        .fetch_optional(&self.pool)
        .await?;
        let Some((saved, title, app_session, is_android)) = found else {
            return Ok(None);
        };
        Ok(Some(Target {
            paired: self.paired(phone, &saved)?,
            saved,
            title,
            app_session,
            is_android,
        }))
    }

    fn paired(&self, phone: Uuid, saved: &[u8]) -> anyhow::Result<Paired> {
        let paired = self.vault.decrypt(saved, &belongs_to(phone))?;
        // The error could quote it.
        serde_json::from_str(paired.reveal())
            .map_err(|_| anyhow!("what a phone needs for notifications is damaged"))
    }

    async fn send(&self, target: &Target, news: &News, at: u64) -> anyhow::Result<Sent> {
        let content = seal(&target.paired, &text_of(target, news, at))?;
        let address = format!("{}{NOTIFY}{}", service(), target.paired.address);
        let answer = self
            .client
            .post(address)
            .header(header::CONTENT_TYPE, "application/json")
            .body(json!({ "box": content }).to_string())
            .send()
            .await;
        // Its reason would have the address in it. What it says besides the status isn't read.
        Ok(match answer.map(|answer| answer.status()) {
            Ok(status) if status.is_success() => Sent::Arrived,
            Ok(StatusCode::GONE | StatusCode::NOT_FOUND) => Sent::Gone,
            Ok(status) if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() => {
                Sent::Later
            }
            Ok(status) => {
                tracing::warn!(%status, "the service for notifications refuses one");
                Sent::Arrived
            }
            Err(_) => Sent::Later,
        })
    }

    /// Ends all that are for phones which don't get any now.
    async fn drop_others(&self) -> sqlx::Result<()> {
        if self.waiting().is_empty() {
            return Ok(());
        }
        let phones: Vec<Uuid> = sqlx::query_scalar(
            "SELECT i.id FROM phone_notifications n
             JOIN current_sign_ins i ON i.id = n.sign_in_id",
        )
        .fetch_all(&self.pool)
        .await?;
        self.drop_if(|one| !phones.contains(&one.phone));
        Ok(())
    }

    fn drop_if(&self, over: impl Fn(&Waiting) -> bool) {
        self.waiting().retain(|one| {
            let over = over(one);
            if over {
                one.task.abort();
            }
            !over
        });
    }

    fn waiting(&self) -> MutexGuard<'_, Vec<Waiting>> {
        lock(&self.waiting)
    }
}

/// The phones that hear of something in a session.
async fn who_hears(
    from: impl PgExecutor<'_>,
    session: Uuid,
    is_question: bool,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT i.id FROM phone_notifications n
         JOIN current_sign_ins i ON i.id = n.sign_in_id AND i.phone
         JOIN sessions s ON s.owner_id = i.user_id
         WHERE s.id = $1 AND CASE
             WHEN level IS NULL THEN EXISTS (
                 SELECT 1 FROM phone_sessions p WHERE p.sign_in_id = i.id
                     AND p.app_session = coalesce(s.app_session, $2))
             ELSE (level = 'all' OR $3) AND NOT EXISTS (
                 SELECT 1 FROM phone_muted_sessions m WHERE m.sign_in_id = i.id
                     AND m.app_session = coalesce(s.app_session, $2))
         END",
    )
    .bind(session)
    .bind(app_session(session))
    .bind(is_question)
    .fetch_all(from)
    .await
}

/// Saves which phones have to hear of these sessions, the first one first. Each phone gets one
/// notification for all of them.
pub async fn note_long_work(change: &mut PgConnection, due: &[Due]) -> sqlx::Result<()> {
    let mut all: HashMap<Uuid, (Uuid, i32, i32)> = HashMap::new();
    for one in due {
        for phone in who_hears(&mut *change, one.session, false).await? {
            let (_, agents, hours) = all.entry(phone).or_insert((one.session, 0, one.hours));
            *agents += 1;
            // That is true for all of them.
            *hours = one.hours.min(*hours);
        }
    }
    for (phone, (session, agents, hours)) in all {
        // One that is being signed out hears nothing more, and holds up nobody.
        sqlx::query(
            "INSERT INTO phones_to_tell (sign_in_id, session_id, agents, hours)
             SELECT sign_in_id, $2, $3, $4 FROM phone_notifications WHERE sign_in_id = $1
             FOR KEY SHARE SKIP LOCKED
             ON CONFLICT (sign_in_id, session_id) DO UPDATE
                 SET agents = excluded.agents, hours = excluded.hours, since = excluded.since",
        )
        .bind(phone)
        .bind(session)
        .bind(agents)
        .bind(hours)
        .execute(&mut *change)
        .await?;
    }
    Ok(())
}

/// Tests can't wait that long.
fn tries_for() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(seconds) = std::env::var("SWARM_TEST_NOTIFY_FOR")
        .ok()
        .and_then(|text| text.parse().ok())
    {
        return Duration::from_secs(seconds);
    }
    TRIES_FOR
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// So that nobody can use one phone's secret for another by moving it in the database.
fn belongs_to(phone: Uuid) -> String {
    format!("notifications of phone {phone}")
}

/// The ID of a copied session in the app. `localId` in `plugin/src/phones.ts` makes the same.
fn app_session(session: Uuid) -> String {
    let hash = Sha256::digest(session.to_string());
    let hash: String = hash[..13]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("ses_{hash}")
}

/// The part that only the service can read. Nothing if the rest isn't exactly its address.
fn address_in(callback_url: &str) -> Option<&str> {
    let address = callback_url.strip_prefix(SERVICE)?.strip_prefix(NOTIFY)?;
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_".contains(&byte);
    let fits = (1..=LONGEST_ADDRESS).contains(&address.len()) && address.bytes().all(is_plain);
    fits.then_some(address)
}

/// Works out the key for one phone, and what it needs to do the same.
fn agree(wanted: &Pairing) -> Option<(Paired, String)> {
    let address = address_in(&wanted.callback_url)?;
    let id: Uuid = wanted.r#ref.parse().ok()?;
    if id.to_string() != wanted.r#ref {
        return None;
    }
    let theirs = BASE64_STANDARD.decode(&wanted.public_key).ok()?;
    // A point that isn't compressed.
    if theirs.len() != 65 || theirs[0] != 4 {
        return None;
    }
    let ours = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).ok()?;
    let public = BASE64_STANDARD.encode(ours.compute_public_key().ok()?);
    let theirs = UnparsedPublicKey::new(&ECDH_P256, theirs);
    let key = agree_ephemeral(ours, &theirs, (), |shared| {
        let mut key = [0; 32];
        Salt::new(HKDF_SHA256, wanted.r#ref.as_bytes())
            .extract(shared)
            .expand(&[CONTEXT.as_bytes()], HKDF_SHA256)
            .and_then(|made| made.fill(&mut key))
            .map_err(drop)?;
        Ok(key)
    });
    let paired = Paired {
        r#ref: wanted.r#ref.clone(),
        key: BASE64_STANDARD.encode(key.ok()?),
        address: address.to_owned(),
    };
    Some((paired, public))
}

/// All that the phone gets to read. `at` is in milliseconds since 1970.
fn text_of(target: &Target, news: &News, at: u64) -> String {
    let title = target.title.chars().filter(|c| !c.is_control());
    let mut title: String = title.take(LONGEST_TITLE).collect();
    if title.trim().is_empty() {
        title = "A session".to_owned();
    }
    let status = if *news == News::Failed {
        "failed"
    } else {
        "succeeded"
    };
    let mut text = json!({
        "title": title, "body": news.text(), "sessionID": target.app_session,
    });
    if target.is_android {
        // A type that the app doesn't know, so it shows the text and offers nothing else. For the ones
        // that it knows, people could answer from there without seeing what the agent did.
        text["v"] = 1.into();
        text["type"] = "swarm".into();
        text["time"] = at.into();
    } else {
        text["status"] = status.into();
    }
    let mut text = text.to_string();
    // In bytes, because a character can take several.
    let missing = TEXT_SIZE.saturating_sub(text.len());
    text.extend(std::iter::repeat_n(' ', missing));
    text
}

fn seal(paired: &Paired, text: &str) -> anyhow::Result<String> {
    let failed = || anyhow!("can't encrypt a notification");
    let key = BASE64_STANDARD.decode(&paired.key).map_err(|_| failed())?;
    let key = RandomizedNonceKey::new(&AES_256_GCM, &key).map_err(|_| failed())?;
    let mut bytes = text.as_bytes().to_vec();
    let about = format!("{CONTEXT}:{}", paired.r#ref);
    let nonce = key.seal_in_place_append_tag(Aad::from(about), &mut bytes);
    let nonce = nonce.map_err(|_| failed())?;
    Ok(BASE64_STANDARD.encode([nonce.as_ref().as_slice(), &bytes].concat()))
}

/// Tests have their own service. One that forgot it must not reach the real one, and has to fail.
/// Ending only this task would go unnoticed, so all of the server ends.
#[cfg(debug_assertions)]
fn service() -> String {
    std::env::var("SWARM_TEST_NOTIFY").unwrap_or_else(|_| {
        tracing::error!("a build for tests was about to send a real notification");
        std::process::exit(101)
    })
}

#[cfg(not(debug_assertions))]
fn service() -> &'static str {
    SERVICE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_has_the_same_size() {
        let titles = [
            "",
            "Fish",
            "\u{0}\n",
            &"\u{1f41f}".repeat(300),
            &"\"".repeat(300),
        ];
        for title in titles {
            let mut target = Target {
                paired: Paired {
                    r#ref: String::new(),
                    key: String::new(),
                    address: String::new(),
                },
                saved: Vec::new(),
                title: title.to_owned(),
                // As long as one can be.
                app_session: "s".repeat(200),
                is_android: false,
            };
            for is_android in [false, true] {
                target.is_android = is_android;
                let long = News::GoesOn {
                    agents: 100,
                    hours: 24,
                };
                for news in [News::Asks("x".to_owned()), News::Done, News::Failed, long] {
                    let text = text_of(&target, &news, 1_798_000_000_000);
                    assert_eq!(text.len(), TEXT_SIZE, "{text}");
                    let text: Value = serde_json::from_str(&text).unwrap();
                    assert!(!text["title"].as_str().unwrap().trim().is_empty());
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_phone_gets_no_more_than_the_service_takes() {
        let turns = Turns::default();
        let start = Instant::now();
        let (one, other) = (Uuid::new_v4(), Uuid::new_v4());
        for _ in 0..MOST_IN_A_MINUTE {
            turns.next(one).await;
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
        turns.next(one).await;
        assert!(start.elapsed() >= MINUTE);
        // Others don't wait for it.
        let start = Instant::now();
        turns.next(other).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    /// The plugin works it out in the same way, for sessions that it copies.
    #[test]
    fn copied_sessions_have_the_id_that_the_plugin_gives_them() {
        let session = "0b9f6c1e-6a43-4d53-9f0e-0d3b1a5c7e21".parse().unwrap();
        assert_eq!(app_session(session), "ses_b78c47c0ff0697a57fd62f0dba");
    }
}
