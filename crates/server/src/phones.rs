//! OpenCode Mobile on people's phones, for which the swarm looks like a computer with OpenCode.
//!
//! The server itself is what a phone is paired with. Each phone gets a token of its own, which says
//! whose it is, and only the server knows the way to that person's OpenCode. Nothing here works
//! unless the installation has the container for that.

pub mod keeper;
pub mod notifications;
pub mod own_port;
pub mod rules;

use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use serde::Serialize;
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::{
    sync::oneshot,
    time::{Instant, sleep, timeout, timeout_at},
};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    devices::{DeviceName, PAGE},
    identity::{Client, Identity, SignedIn, start_sign_in},
    token::Token,
};
use keeper::{Keeper, NotOpened, Opened};
use own_port::OwnPort;

/// As long as those of OpenCode.
pub const CODE_WORKS_FOR: Duration = Duration::from_secs(5 * 60);
/// How long the person has to say that the phone is theirs. The app waits for 15 seconds.
const ANSWER_WITHIN: Duration = Duration::from_secs(12);
/// How long the page can still hear what became of a code.
const REMEMBERED_FOR: Duration = Duration::from_secs(10 * 60);
/// How long the page says that a phone has to wait. The app tries again after half a minute, as long as
/// someone looks at it.
const WAITS_FOR: Duration = Duration::from_secs(90);
/// How long a session says why a file from a phone isn't there.
const SAYS_WHY_FOR: Duration = Duration::from_secs(60 * 60);
/// How often to have the container delete what is there of people without a phone. That also finds phones
/// that nobody used for 30 days.
const CLEAR_EVERY: Duration = Duration::from_secs(10 * 60);
/// The container may be away, or something in it didn't end.
const CLEAR_AGAIN_AFTER: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Phones {
    pool: PgPool,
    keeper: Keeper,
    /// Where phones connect, unless they trust the certificate of the swarm's usual address.
    pub own_port: Option<OwnPort>,
    /// The last code of each person. A new one replaces it.
    codes: Arc<Mutex<HashMap<Uuid, Code>>>,
    /// Whose phones couldn't get to their OpenCode just now, and why.
    waiting: Arc<Mutex<HashMap<Uuid, (NotOpened, Instant)>>>,
    /// Everyone who may have something in the container.
    known: Arc<Mutex<HashSet<Uuid>>>,
    /// The last file of each person, if it wasn't taken.
    not_taken: Arc<Mutex<HashMap<Uuid, NotTaken>>>,
}

struct NotTaken {
    /// The folder of the machine it was for.
    machine: String,
    why: String,
    since: Instant,
}

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Code {
    id: Uuid,
    /// The browser that shows it. The code ends with that sign-in.
    by: SignedIn,
    until: Instant,
    /// Whether the person is asked before a phone gets in. That isn't needed for a code that never
    /// leaves the phone, and there nobody would see the question.
    asks: bool,
    /// Whether it is for a phone without encryption. It works for no other.
    unencrypted: bool,
    /// Which version of the page its owner saw, as for devices.
    page: Option<i32>,
    state: State,
}

enum State {
    Unused {
        hash: [u8; 32],
    },
    /// A phone read it, and waits for the person.
    Asking {
        answer: oneshot::Sender<Said>,
    },
    /// The phone gets in, or the person took too long, or said no.
    Used,
}

/// Whether the phone is theirs, and what to call it.
pub enum Said {
    Yes(Option<DeviceName>),
    No,
}

/// What the page shows about a code.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    id: Uuid,
    state: &'static str,
    expires_in_seconds: u64,
    /// Whether a phone reached the server since then, and broke off before it asked anything. Only for
    /// a code that waits, and only if it can be because the phone doesn't trust the certificate.
    refused_certificate: bool,
}

impl Phones {
    pub fn new(pool: PgPool, keeper: Keeper, own_port: Option<OwnPort>) -> Self {
        Self {
            pool,
            keeper,
            own_port,
            codes: Arc::default(),
            waiting: Arc::default(),
            known: Arc::default(),
            not_taken: Arc::default(),
        }
    }

    /// Remembers why a file from a phone wasn't taken, or that one was. The app has the same words for
    /// everything, and says only on which machine the session is that the file was for.
    pub fn note_file(&self, person: Uuid, folder: &str, why: Option<String>) {
        let mut not_taken = locked(&self.not_taken);
        not_taken.retain(|_, one| one.since.elapsed() < SAYS_WHY_FOR);
        match why {
            Some(why) => {
                let machine = folder.rsplit('/').next().unwrap_or_default().to_owned();
                let since = Instant::now();
                not_taken.insert(
                    person,
                    NotTaken {
                        machine,
                        why,
                        since,
                    },
                );
            }
            None => _ = not_taken.remove(&person),
        }
    }

    /// Why the person's last file for this machine wasn't taken, if it wasn't.
    pub fn file_not_taken(&self, person: Uuid, machine: &str) -> Option<String> {
        let not_taken = locked(&self.not_taken);
        let one = not_taken.get(&person)?;
        let is_there = one.machine == folder_of(machine) && one.since.elapsed() < SAYS_WHY_FOR;
        is_there.then(|| one.why.clone())
    }

    /// The version of OpenCode in the container. The app asks this before anything else.
    pub async fn version(&self, person: Uuid) -> Option<String> {
        let version = self.keeper.version().await;
        match version {
            None => self.note(person, Some(NotOpened::Away)),
            // It says nothing about whether there is room.
            Some(_) if self.waits(person) == Some(NotOpened::Away) => self.note(person, None),
            Some(_) => {}
        }
        version
    }

    /// A connection to the person's OpenCode, for one request of a phone.
    pub async fn open(&self, person: Uuid) -> Result<Opened, NotOpened> {
        // First, so that it is deleted again if the phone is signed out meanwhile.
        locked(&self.known).insert(person);
        let opened = self.keeper.open(person).await;
        self.note(person, opened.as_ref().err().copied());
        opened
    }

    fn note(&self, person: Uuid, why: Option<NotOpened>) {
        let mut waiting = locked(&self.waiting);
        waiting.retain(|_, (_, since)| since.elapsed() < WAITS_FOR);
        match why {
            Some(why) => _ = waiting.insert(person, (why, Instant::now())),
            None => _ = waiting.remove(&person),
        }
    }

    /// Why the person's phones have to wait right now, if they do.
    pub fn waits(&self, person: Uuid) -> Option<NotOpened> {
        let waiting = locked(&self.waiting);
        let (why, since) = waiting.get(&person)?;
        (since.elapsed() < WAITS_FOR).then_some(*why)
    }

    /// Has the container end and delete what it has of people who have no phone any more: at once when
    /// their last one is signed out or they are removed, and of everyone else after a start or if that
    /// didn't work.
    pub async fn look_after(self, identity: Identity) -> Infallible {
        // With a domain, no phone needs to go without encryption any more. Their tokens don't work there
        // anyway.
        while self.own_port.is_none()
            && let Err(error) = self.turn_unencrypted(false, None, &identity).await
        {
            tracing::debug!(%error, "can't end phones without encryption yet");
            sleep(CLEAR_AGAIN_AFTER).await;
        }
        let mut changes = identity.sign_in_changes();
        let mut is_told = false;
        loop {
            changes.mark_unchanged();
            let until = Instant::now() + CLEAR_EVERY;
            let mut is_clear = self.keep_owners(&identity).await;
            while is_clear && timeout_at(until, changes.changed()).await.is_ok() {
                is_clear = self.forget_others(&identity).await;
            }
            if is_clear {
                is_told = false;
                continue;
            }
            // Once is enough, because it can be away for days.
            if !std::mem::replace(&mut is_told, true) {
                tracing::warn!(
                    "the container for phones didn't delete what it has of people without one"
                );
            }
            sleep(CLEAR_AGAIN_AFTER).await;
        }
    }

    async fn keep_owners(&self, identity: &Identity) -> bool {
        let Ok(owners) = identity.phone_owners().await else {
            return false;
        };
        // Their OpenCodes may run since before the server started.
        locked(&self.known).extend(&owners);
        self.keeper.keep(owners).await
    }

    async fn forget_others(&self, identity: &Identity) -> bool {
        let Ok(owners) = identity.phone_owners().await else {
            return false;
        };
        // Taken out first, because they could add a phone again meanwhile.
        let gone: Vec<_> = {
            let mut known = locked(&self.known);
            known
                .extract_if(|person| !owners.contains(person))
                .collect()
        };
        let mut is_clear = true;
        for person in gone {
            is_clear &= self.keeper.forget(person).await;
        }
        is_clear
    }

    fn codes(&self) -> MutexGuard<'_, HashMap<Uuid, Code>> {
        let mut codes = locked(&self.codes);
        codes.retain(|_, code| code.until + REMEMBERED_FOR > Instant::now());
        codes
    }

    /// Makes a code that lets one phone in as this person. Their last one ends, also if a phone
    /// waits with it.
    pub fn offer(
        &self,
        by: &SignedIn,
        asks: bool,
        unencrypted: bool,
        page: Option<i32>,
    ) -> (Uuid, Token) {
        let (id, token) = (Uuid::new_v4(), Token::new());
        let code = Code {
            id,
            by: by.clone(),
            until: Instant::now() + CODE_WORKS_FOR,
            asks,
            unencrypted,
            page: page.map(|page| page.min(PAGE)),
            state: State::Unused {
                hash: token.digest(),
            },
        };
        self.codes().insert(by.user_id, code);
        (id, token)
    }

    /// What became of the last code that this browser made.
    pub fn shown(&self, by: &SignedIn) -> Option<Shown> {
        let codes = self.codes();
        let code = codes.get(&by.user_id).filter(|code| code.by.id == by.id)?;
        let left = code.until.saturating_duration_since(Instant::now());
        let state = match code.state {
            State::Unused { .. } if left.is_zero() => "expired",
            State::Unused { .. } => "unused",
            State::Asking { .. } => "asking",
            State::Used => "used",
        };
        let own_port = self.own_port.as_ref();
        let own_port =
            own_port.filter(|_| !code.unencrypted && matches!(code.state, State::Unused { .. }));
        Some(Shown {
            id: code.id,
            state,
            expires_in_seconds: left.as_secs(),
            refused_certificate: own_port
                .is_some_and(|port| port.was_refused(code.until - CODE_WORKS_FOR)),
        })
    }

    /// Whether the person has phones, but used none since then.
    pub async fn used_none_since(&self, person: Uuid, at: OffsetDateTime) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT coalesce(max(last_used_at) < $2, false) FROM current_sign_ins
             WHERE user_id = $1 AND phone AND NOT unencrypted",
        )
        .bind(person)
        .bind(at)
        .fetch_one(&self.pool)
        .await
    }

    /// Says whether the phone that waits is theirs. Returns false if none does any more.
    pub fn answer(&self, by: &SignedIn, id: Uuid, said: Said) -> bool {
        let mut codes = self.codes();
        let code = codes.get_mut(&by.user_id);
        let Some(code) = code.filter(|code| code.id == id && code.by.id == by.id) else {
            return false;
        };
        match std::mem::replace(&mut code.state, State::Used) {
            State::Asking { answer } => answer.send(said).is_ok(),
            before => {
                code.state = before;
                false
            }
        }
    }

    /// Gives a phone its own token for a code. The code is used up before anything else happens, so
    /// that two phones never both get in with it.
    pub async fn pair(
        &self,
        given: &Token,
        name: DeviceName,
        unencrypted: bool,
    ) -> anyhow::Result<Option<Token>> {
        let Some((by, page, waits)) = self.use_up(given.digest(), unencrypted) else {
            return Ok(None);
        };
        let name = match waits {
            None => name,
            Some(mut waits) => match timeout(ANSWER_WITHIN, &mut waits.answer).await {
                Ok(Ok(Said::Yes(chosen))) => chosen.unwrap_or(name),
                Ok(Ok(Said::No)) => {
                    let refused = Entry::new(Action::DeviceRefused).by(&by.username);
                    refused.record(&self.pool).await?;
                    return Ok(None);
                }
                Ok(Err(_)) | Err(_) => return Ok(None),
            },
        };
        self.let_in(&by, &name, unencrypted, page).await
    }

    fn use_up(
        &self,
        given: [u8; 32],
        unencrypted: bool,
    ) -> Option<(SignedIn, Option<i32>, Option<Waits>)> {
        let mut codes = self.codes();
        let now = Instant::now();
        let code = codes.values_mut().find(|code| {
            // How long this takes says nothing, because these are hashes.
            matches!(code.state, State::Unused { hash } if hash == given) && code.until > now
        })?;
        code.state = State::Used;
        // Others may have read it on its way, so it's also of no use for the right one any more.
        if code.unencrypted != unencrypted {
            return None;
        }
        let waits = code.asks.then(|| {
            let (sender, answer) = oneshot::channel();
            code.state = State::Asking { answer: sender };
            Waits {
                phones: self.clone(),
                person: code.by.user_id,
                id: code.id,
                answer,
            }
        });
        Some((code.by.clone(), code.page, waits))
    }

    /// Only if the browser that showed the code is still signed in. A new password, a removed person
    /// or a restored backup may have ended that meanwhile.
    async fn let_in(
        &self,
        by: &SignedIn,
        name: &DeviceName,
        unencrypted: bool,
        agreed_to: Option<i32>,
    ) -> anyhow::Result<Option<Token>> {
        let mut change = self.pool.begin().await?;
        let username: Option<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE id = $1 FOR SHARE")
                .bind(by.user_id)
                .fetch_optional(&mut *change)
                .await?;
        // An administrator who doesn't want such phones any more waits for this, and then ends it.
        let is_there: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM current_sign_ins WHERE id = $1 AND user_id = $2)
                 AND closed_for_backup IS NULL AND (allows_unencrypted_phones OR NOT $3)
             FROM installation FOR SHARE",
        )
        .bind(by.id)
        .bind(by.user_id)
        .bind(unencrypted)
        .fetch_one(&mut *change)
        .await?;
        let Some(username) = username.filter(|_| is_there) else {
            return Ok(None);
        };
        let client = Client::Phone {
            name: name.as_str(),
            unencrypted,
            agreed_to,
        };
        let token = start_sign_in(&mut change, by.user_id, &username, client).await?;
        change.commit().await?;
        Ok(Some(token))
    }

    /// Whether people can add phones without encryption, and how many there are. Nothing if that can't be,
    /// because the swarm has a domain.
    pub async fn unencrypted(&self) -> sqlx::Result<Option<(bool, i64)>> {
        if self.own_port.is_none() {
            return Ok(None);
        }
        let found = sqlx::query_as(
            "SELECT allows_unencrypted_phones,
                 (SELECT count(*) FROM current_sign_ins WHERE unencrypted) FROM installation",
        );
        found.fetch_one(&self.pool).await.map(Some)
    }

    /// Turning them off also signs out all of them, and ends what they have open. `by` is nobody if the
    /// swarm got a domain.
    pub async fn turn_unencrypted(
        &self,
        on: bool,
        by: Option<&SignedIn>,
        identity: &Identity,
    ) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let changed = sqlx::query(
            "UPDATE installation SET allows_unencrypted_phones = $1
             WHERE allows_unencrypted_phones <> $1",
        );
        let changed = changed.bind(on).execute(&mut *change).await?;
        if changed.rows_affected() == 0 {
            return Ok(());
        }
        let action = if on {
            Action::UnencryptedPhonesOn
        } else {
            sqlx::query("DELETE FROM sign_ins WHERE unencrypted")
                .execute(&mut *change)
                .await?;
            Action::UnencryptedPhonesOff
        };
        let mut entry = Entry::new(action);
        if let Some(by) = by {
            entry = entry.by(&by.username);
        }
        entry.record(&mut *change).await?;
        change.commit().await?;
        if !on {
            self.codes().retain(|_, code| !code.unencrypted);
            identity.check_sign_ins();
        }
        Ok(())
    }

    /// When the person's sessions were last used, in milliseconds. That OpenCode only knows when it
    /// copied them.
    pub async fn last_used(
        &self,
        person: Uuid,
        sessions: &[Uuid],
    ) -> sqlx::Result<HashMap<Uuid, i64>> {
        let all: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT id, (extract(epoch FROM active_at) * 1000)::bigint FROM sessions
             WHERE owner_id = $1 AND id = ANY($2)",
        )
        .bind(person)
        .bind(sessions)
        .fetch_all(&self.pool)
        .await?;
        Ok(all.into_iter().collect())
    }

    /// The machines that the person may use, and those where they have sessions from before.
    pub async fn machines(&self, person: Uuid) -> sqlx::Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT name FROM machines JOIN runners ON machine_id = id WHERE user_id = $1
             UNION SELECT machine_name FROM sessions WHERE owner_id = $1",
        )
        .bind(person)
        .fetch_all(&self.pool)
        .await
    }
}

/// A phone that waits for its person. The page stops asking once the phone gives up.
struct Waits {
    phones: Phones,
    person: Uuid,
    id: Uuid,
    answer: oneshot::Receiver<Said>,
}

impl Drop for Waits {
    fn drop(&mut self) {
        let mut codes = self.phones.codes();
        let code = codes.get_mut(&self.person);
        if let Some(code) = code.filter(|code| code.id == self.id) {
            code.state = State::Used;
        }
    }
}

/// The folder of a machine in that OpenCode. `agentOf` in `plugin/src/native-session.ts` names it in
/// the same way, and a test there has the same examples.
pub fn folder_of(machine: &str) -> String {
    use sha2::{Digest, Sha256};
    let is_plain = |c: char| c.is_ascii_alphanumeric() || " _-".contains(c);
    if machine.chars().all(is_plain) {
        return machine.to_owned();
    }
    let mut plain = String::new();
    for c in machine.chars() {
        if is_plain(c) {
            plain.push(c);
        } else {
            // JavaScript counts what is outside of the usual characters as two.
            plain.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    let hash = Sha256::digest(machine);
    let mark: String = hash[..6].iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{plain}.{mark}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app isn't there, and neither is a database.
    fn phones() -> (Phones, SignedIn) {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
        let by = SignedIn {
            id: Uuid::new_v4(),
            user_id: Uuid::new_v4(),
            username: "alex".into(),
            administrator: true,
            may_add_models: true,
        };
        let keeper = Keeper::new("/nowhere".into());
        (Phones::new(pool, keeper, None), by)
    }

    #[tokio::test(start_paused = true)]
    async fn a_code_works_once_and_for_five_minutes() {
        let (phones, by) = phones();
        let state = || phones.shown(&by).map(|shown| shown.state);
        let (_, late) = phones.offer(&by, false, false, None);
        tokio::time::advance(CODE_WORKS_FOR).await;
        assert!(phones.use_up(late.digest(), false).is_none());
        assert_eq!(state(), Some("expired"));

        let (_, first) = phones.offer(&by, false, false, None);
        let (_, second) = phones.offer(&by, false, false, None);
        assert!(phones.use_up(first.digest(), false).is_none());
        assert_eq!(state(), Some("unused"));
        assert!(phones.use_up(second.digest(), false).is_some());
        assert_eq!(state(), Some("used"));
        assert!(phones.use_up(second.digest(), false).is_none());

        tokio::time::advance(CODE_WORKS_FOR + REMEMBERED_FOR).await;
        assert_eq!(state(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_code_that_came_in_another_way_is_used_up() {
        let (phones, by) = phones();
        for unencrypted in [false, true] {
            let (_, code) = phones.offer(&by, false, unencrypted, None);
            assert!(phones.use_up(code.digest(), !unencrypted).is_none());
            assert_eq!(phones.shown(&by).unwrap().state, "used");
            assert!(phones.use_up(code.digest(), unencrypted).is_none());
            let (_, code) = phones.offer(&by, false, unencrypted, None);
            assert!(phones.use_up(code.digest(), unencrypted).is_some());
        }
    }

    /// The phone may give up before its person answers, and then nobody gets in later.
    #[tokio::test(start_paused = true)]
    async fn nobody_is_asked_about_a_phone_that_is_gone() {
        let (phones, by) = phones();
        let (id, code) = phones.offer(&by, true, false, None);
        let (_, _, waits) = phones.use_up(code.digest(), false).unwrap();
        assert_eq!(phones.shown(&by).unwrap().state, "asking");
        drop(waits);
        assert_eq!(phones.shown(&by).unwrap().state, "used");
        assert!(!phones.answer(&by, id, Said::Yes(None)));
    }

    #[test]
    fn folders_have_the_names_that_the_plugin_gives_them() {
        for (machine, folder) in [
            ("Linux containers", "Linux containers"),
            ("dev.one", "dev-one.7761912419e3"),
            ("Büro 🐟", "B-ro --.55099291d238"),
        ] {
            assert_eq!(folder_of(machine), folder);
        }
    }
}
