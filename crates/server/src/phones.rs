//! OpenCode Mobile on people's phones, for which the swarm looks like a computer with OpenCode.
//!
//! The server itself is what a phone is paired with. Each phone gets a token of its own, which says
//! whose it is, and only the server knows the way to that person's OpenCode. Nothing here works
//! unless the installation has the container for that.

pub mod keeper;
pub mod rules;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use serde::Serialize;
use sqlx::PgPool;
use tokio::{
    sync::oneshot,
    time::{Instant, timeout},
};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    devices::DeviceName,
    identity::{Client, SignedIn, start_sign_in},
    token::Token,
};
use keeper::Keeper;

/// As long as those of OpenCode.
pub const CODE_WORKS_FOR: Duration = Duration::from_secs(5 * 60);
/// How long the person has to say that the phone is theirs. The app waits for 15 seconds.
const ANSWER_WITHIN: Duration = Duration::from_secs(12);
/// How long the page can still hear what became of a code.
const REMEMBERED_FOR: Duration = Duration::from_secs(10 * 60);

#[derive(Clone)]
pub struct Phones {
    pool: PgPool,
    pub keeper: Keeper,
    /// The last code of each person. A new one replaces it.
    codes: Arc<Mutex<HashMap<Uuid, Code>>>,
}

struct Code {
    id: Uuid,
    /// The browser that shows it. The code ends with that sign-in.
    by: SignedIn,
    until: Instant,
    /// Whether the person is asked before a phone gets in. That isn't needed for a code that never
    /// leaves the phone, and there nobody would see the question.
    asks: bool,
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
}

impl Phones {
    pub fn new(pool: PgPool, keeper: Keeper) -> Self {
        Self {
            pool,
            keeper,
            codes: Arc::default(),
        }
    }

    fn codes(&self) -> MutexGuard<'_, HashMap<Uuid, Code>> {
        let mut codes = self.codes.lock().unwrap_or_else(PoisonError::into_inner);
        codes.retain(|_, code| code.until + REMEMBERED_FOR > Instant::now());
        codes
    }

    /// Makes a code that lets one phone in as this person. Their last one ends, also if a phone
    /// waits with it.
    pub fn offer(&self, by: &SignedIn, asks: bool) -> (Uuid, Token) {
        let (id, token) = (Uuid::new_v4(), Token::new());
        let code = Code {
            id,
            by: by.clone(),
            until: Instant::now() + CODE_WORKS_FOR,
            asks,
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
        Some(Shown {
            id: code.id,
            state,
            expires_in_seconds: left.as_secs(),
        })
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
    pub async fn pair(&self, given: &Token, name: DeviceName) -> anyhow::Result<Option<Token>> {
        let Some((by, waits)) = self.use_up(given.digest()) else {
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
        self.let_in(&by, &name).await
    }

    fn use_up(&self, given: [u8; 32]) -> Option<(SignedIn, Option<Waits>)> {
        let mut codes = self.codes();
        let now = Instant::now();
        let code = codes.values_mut().find(|code| {
            // How long this takes says nothing, because these are hashes.
            matches!(code.state, State::Unused { hash } if hash == given) && code.until > now
        })?;
        code.state = State::Used;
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
        Some((code.by.clone(), waits))
    }

    /// Only if the browser that showed the code is still signed in. A new password, a removed person
    /// or a restored backup may have ended that meanwhile.
    async fn let_in(&self, by: &SignedIn, name: &DeviceName) -> anyhow::Result<Option<Token>> {
        let mut change = self.pool.begin().await?;
        let username: Option<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE id = $1 FOR SHARE")
                .bind(by.user_id)
                .fetch_optional(&mut *change)
                .await?;
        let is_there: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM current_sign_ins WHERE id = $1 AND user_id = $2)
                 AND closed_for_backup IS NULL FROM installation",
        )
        .bind(by.id)
        .bind(by.user_id)
        .fetch_one(&mut *change)
        .await?;
        let Some(username) = username.filter(|_| is_there) else {
            return Ok(None);
        };
        let client = Client::Phone(name.as_str());
        let token = start_sign_in(&mut change, by.user_id, &username, client).await?;
        change.commit().await?;
        Ok(Some(token))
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
        (Phones::new(pool, keeper), by)
    }

    #[tokio::test(start_paused = true)]
    async fn a_code_works_once_and_for_five_minutes() {
        let (phones, by) = phones();
        let state = || phones.shown(&by).map(|shown| shown.state);
        let (_, late) = phones.offer(&by, false);
        tokio::time::advance(CODE_WORKS_FOR).await;
        assert!(phones.use_up(late.digest()).is_none());
        assert_eq!(state(), Some("expired"));

        let (_, first) = phones.offer(&by, false);
        let (_, second) = phones.offer(&by, false);
        assert!(phones.use_up(first.digest()).is_none());
        assert_eq!(state(), Some("unused"));
        assert!(phones.use_up(second.digest()).is_some());
        assert_eq!(state(), Some("used"));
        assert!(phones.use_up(second.digest()).is_none());

        tokio::time::advance(CODE_WORKS_FOR + REMEMBERED_FOR).await;
        assert_eq!(state(), None);
    }

    /// The phone may give up before its person answers, and then nobody gets in later.
    #[tokio::test(start_paused = true)]
    async fn nobody_is_asked_about_a_phone_that_is_gone() {
        let (phones, by) = phones();
        let (id, code) = phones.offer(&by, true);
        let (_, waits) = phones.use_up(code.digest()).unwrap();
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
