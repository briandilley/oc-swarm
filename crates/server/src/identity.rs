//! Who people are and how they sign in.

pub mod passkeys;
pub mod ways;

use std::collections::HashSet;

use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use tokio::sync::watch;
use uuid::Uuid;
use webauthn_rs::prelude::RegisterPublicKeyCredential;

use crate::{
    audit::{Action, Entry, listed, sentences},
    backup,
    lasting::lost,
    name::Name,
    password::Password,
    sign_in_provider::accounts::{self, Found, link_found},
    token::Token,
};
use passkeys::{Answer, NewPasskey, Owner, Passkeys, Purpose, Question};
use ways::Change;

/// Whoever can read the server's console can make another.
const LINK_FROM_SERVER_HOURS: u32 = 1;

/// Also counts one whose passkeys only work at an earlier address, and one who only comes through
/// the sign-in provider. Otherwise the next person to start the server elsewhere would set it up
/// again.
const HAS_ADMINISTRATOR: &str = "SELECT EXISTS (SELECT 1 FROM users u WHERE administrator
    AND (password_hash IS NOT NULL OR EXISTS (SELECT 1 FROM passkeys WHERE user_id = u.id)
        OR EXISTS (SELECT 1 FROM linked_accounts WHERE user_id = u.id)))";

/// Returns the username in its stored form, or nothing if it breaks the rules.
pub fn parse_username(text: &str) -> Option<String> {
    let name = text.trim().to_ascii_lowercase();
    let valid = name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    valid.then_some(name)
}

#[derive(Clone)]
pub struct Identity {
    pool: PgPool,
    /// Missing if they can't work at the server's address.
    pub passkeys: Option<Passkeys>,
    /// Says whenever sign-ins ended. Some also end because of their age, without this.
    sign_ins_changed: watch::Sender<()>,
}

/// The person behind a request, and the browser or device they signed in with.
#[derive(Clone, sqlx::FromRow)]
pub struct SignedIn {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    /// Never for a device, whoever it belongs to.
    pub administrator: bool,
    /// Whether they may add model servers. Administrators may, and devices never.
    pub may_add_models: bool,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInSummary {
    pub id: Uuid,
    /// What a device calls itself, or nothing for a browser.
    pub device: Option<String>,
    /// Whether that is a phone with OpenCode Mobile.
    pub phone: bool,
    /// Whether it gets notifications.
    pub notified: bool,
    /// Whether that phone connects without encryption.
    pub unencrypted: bool,
    pub user_agent: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_used_at: OffsetDateTime,
}

/// What someone signs in with.
#[derive(Clone, Copy)]
pub enum Client<'a> {
    /// With what it says about itself.
    Browser(&'a str),
    /// The same, for someone who came through the sign-in provider.
    Through {
        user_agent: &'a str,
        provider: Uuid,
        name: &'a str,
        /// When they proved to the provider who they are. Missing if it doesn't say.
        proved_at: Option<OffsetDateTime>,
    },
    /// With its name, and the version of the page where its owner approved it.
    Device { name: &'a str, agreed_to: i32 },
    /// OpenCode Mobile, with a name for the phone.
    Phone {
        name: &'a str,
        unencrypted: bool,
        agreed_to: Option<i32>,
    },
}

/// What a token was given to. None of them can use what is for the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Browser,
    Device,
    Phone,
    /// Others may have read this one on its way.
    UnencryptedPhone,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Device => "device",
            Self::Phone => "phone",
            Self::UnencryptedPhone => "unencrypted phone",
        }
    }
}

/// Who a private link is for.
pub enum Invited {
    FirstAdministrator,
    Person {
        username: String,
        /// They had a way to sign in before, which ends now.
        starts_over: bool,
    },
}

/// What someone with a link wants to sign in with.
pub enum Chosen {
    Password(Password),
    Passkey(Box<NewPasskey>, Name),
    /// The account at the sign-in provider that the browser with this token came back with.
    Account(Token),
}

struct Prepared {
    password_hash: Option<String>,
    passkey: Option<(Box<NewPasskey>, Name)>,
    account: Option<Token>,
}

impl Chosen {
    async fn prepare(self) -> anyhow::Result<Prepared> {
        let nothing = Prepared {
            password_hash: None,
            passkey: None,
            account: None,
        };
        Ok(match self {
            Self::Password(password) => Prepared {
                password_hash: Some(password.hash().await?),
                ..nothing
            },
            Self::Passkey(new, name) => Prepared {
                passkey: Some((new, name)),
                ..nothing
            },
            Self::Account(token) => Prepared {
                account: Some(token),
                ..nothing
            },
        })
    }
}

pub enum SetUp {
    Done(Token),
    LinkInvalid,
    UsernameTaken,
    PasskeyTaken,
    /// They took too long to say that the account is theirs.
    AccountExpired,
    /// Someone else here has linked it.
    AccountTaken,
    /// No administrator would have a password or passkey any more.
    LastAdministrator,
}

pub enum Attempt<T = Token> {
    Done(T),
    Wrong,
    /// Only administrators can sign in until one of them opens the server.
    Closed,
    TooManyAttempts,
    /// They took too long with their passkey, or it isn't the browser that was asked.
    Expired,
}

/// Whether someone knows a password.
enum Checked {
    Right(Person),
    Wrong,
    TooManyAttempts,
}

/// Someone who gave the right password.
struct Person {
    id: Uuid,
    administrator: bool,
    password_hash: Option<String>,
}

impl Identity {
    pub fn new(pool: PgPool, passkeys: Option<Passkeys>) -> Self {
        Self {
            pool,
            passkeys,
            sign_ins_changed: watch::Sender::new(()),
        }
    }

    /// Remembers what passkeys belong to from now on, so that queries can tell which ones work.
    pub async fn remember_name(&self) -> sqlx::Result<()> {
        sqlx::query("UPDATE installation SET passkey_name = $1")
            .bind(self.passkeys.as_ref().map(|passkeys| &passkeys.name))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn is_set_up(&self) -> sqlx::Result<bool> {
        sqlx::query_scalar(HAS_ADMINISTRATOR)
            .fetch_one(&self.pool)
            .await
    }

    /// Creates a link for the first administrator, replacing any earlier one.
    /// Returns nothing if an administrator can already sign in.
    pub async fn offer_setup(&self) -> sqlx::Result<Option<Token>> {
        let mut change = self.pool.begin().await?;
        lock_administrators(&mut change).await?;
        sqlx::query("DELETE FROM setup_links WHERE user_id IS NULL")
            .execute(&mut *change)
            .await?;
        let set_up: bool = sqlx::query_scalar(HAS_ADMINISTRATOR)
            .fetch_one(&mut *change)
            .await?;
        let token = (!set_up).then(Token::new);
        if let Some(token) = &token {
            sqlx::query("INSERT INTO setup_links (token_hash, expires_at) VALUES ($1, now() + interval '1 hour')")
                .bind(token.hash())
                .execute(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(token)
    }

    /// Returns nothing if the link is wrong, used or expired.
    pub async fn invited(&self, link: &Token) -> sqlx::Result<Option<Invited>> {
        self.invited_with(link.digest()).await
    }

    /// The same for a link of which only the hash is known.
    pub async fn invited_with(&self, link: [u8; 32]) -> sqlx::Result<Option<Invited>> {
        let invited: Option<(Option<String>, bool)> = sqlx::query_as(
            "SELECT username, password_hash IS NOT NULL
                 OR EXISTS (SELECT 1 FROM passkeys p WHERE p.user_id = u.id)
                 OR EXISTS (SELECT 1 FROM linked_accounts a WHERE a.user_id = u.id)
             FROM setup_links l LEFT JOIN users u ON u.id = l.user_id
             WHERE token_hash = $1 AND expires_at > now()",
        )
        .bind(&link[..])
        .fetch_optional(&self.pool)
        .await?;
        Ok(invited.map(|(username, starts_over)| match username {
            None => Invited::FirstAdministrator,
            Some(username) => Invited::Person {
                username,
                starts_over,
            },
        }))
    }

    /// Asks the browser with a link for a passkey. The first administrator also chooses a
    /// username, which nobody has yet. Returns nothing if the link no longer works.
    pub async fn ask_with_link(
        &self,
        link: &Token,
        username: &str,
    ) -> anyhow::Result<Change<Question>> {
        let Some(passkeys) = &self.passkeys else {
            return Ok(Change::NoPasskeys);
        };
        let invited: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as(
            "SELECT u.id, username FROM setup_links l LEFT JOIN users u ON u.id = l.user_id
             WHERE token_hash = $1 AND expires_at > now()",
        )
        .bind(link.hash())
        .fetch_optional(&self.pool)
        .await?;
        let owner = match invited {
            None => return Ok(Change::Missing),
            Some((Some(id), Some(username))) => Owner { id, username },
            Some(_) => Owner {
                id: Uuid::new_v4(),
                username: username.to_owned(),
            },
        };
        // Their earlier ones end with the link, so the same device may make another.
        let question = passkeys.ask_for_new(Purpose::SetUp(link), owner, Vec::new());
        Ok(Change::Done(question.await?))
    }

    pub async fn check_with_link(
        &self,
        link: &Token,
        token: &Token,
        answer: &RegisterPublicKeyCredential,
    ) -> anyhow::Result<Change<NewPasskey>> {
        let Some(passkeys) = &self.passkeys else {
            return Ok(Change::NoPasskeys);
        };
        let purpose = Purpose::SetUp(link);
        Ok(match passkeys.check_new(purpose, token, answer).await? {
            Answer::Right(new) => Change::Done(new),
            Answer::Wrong => Change::Wrong,
            Answer::Expired => Change::Expired,
        })
    }

    /// Uses up a person's link and signs them in. What they chose replaces every earlier way in,
    /// because someone else may know or have it, and their earlier sign-ins end.
    pub async fn start_over(
        &self,
        link: [u8; 32],
        chosen: Chosen,
        user_agent: &str,
    ) -> anyhow::Result<SetUp> {
        let chosen = chosen.prepare().await?;
        let mut change = self.pool.begin().await?;
        if chosen.account.is_some() {
            lock_administrators(&mut change).await?;
        }
        // Every change holds the person's row first, so that none wait for each other.
        let user: Option<(Uuid, String, bool)> = sqlx::query_as(
            "SELECT u.id, username, password_hash IS NOT NULL
             FROM users u JOIN setup_links l ON l.user_id = u.id
             WHERE token_hash = $1 FOR UPDATE OF u",
        )
        .bind(&link[..])
        .fetch_optional(&mut *change)
        .await?;
        let Some((id, username, had_password)) = user else {
            return Ok(SetUp::LinkInvalid);
        };
        let used =
            sqlx::query("DELETE FROM setup_links WHERE token_hash = $1 AND expires_at > now()")
                .bind(&link[..])
                .execute(&mut *change)
                .await?;
        if used.rows_affected() == 0 {
            return Ok(SetUp::LinkInvalid);
        }
        let managed = has_administrator(&mut change).await?;
        if chosen.account.is_some() {
            sqlx::query("SELECT 1 FROM sign_in_provider FOR SHARE")
                .execute(&mut *change)
                .await?;
        }
        let passkeys = sqlx::query("DELETE FROM passkeys WHERE user_id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        let linked = sqlx::query("DELETE FROM linked_accounts WHERE user_id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
            .bind(id)
            .bind(&chosen.password_hash)
            .execute(&mut *change)
            .await?;
        sqlx::query("DELETE FROM sign_ins WHERE user_id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        sqlx::query("DELETE FROM sign_in_attempts WHERE username = $1")
            .bind(&username)
            .execute(&mut *change)
            .await?;
        let ended = [
            (had_password && chosen.password_hash.is_none()).then_some("password"),
            (passkeys.rows_affected() > 0).then_some("passkeys"),
            (linked.rows_affected() > 0).then_some("linked account"),
        ];
        let ended: Vec<String> = ended.into_iter().flatten().map(str::to_owned).collect();
        let mut detail = listed("Ended their earlier", &ended);
        let mut client = Client::Browser(user_agent);
        let provider;
        let action = if let Some(token) = &chosen.account {
            let purpose = accounts::Purpose::SetUp(link);
            provider = match link_found(&mut change, token, purpose, id).await? {
                Found::Linked(provider) => provider,
                Found::Expired => return Ok(SetUp::AccountExpired),
                Found::Taken => return Ok(SetUp::AccountTaken),
            };
            // One who only comes through the provider can't be the last one, because it may break.
            if managed && !has_administrator(&mut change).await? {
                return Ok(SetUp::LastAdministrator);
            }
            detail = sentences([format!("At {}", provider.name), detail]);
            client = Client::Through {
                user_agent,
                provider: provider.id,
                name: &provider.name,
                // The link proves as much as for a new password.
                proved_at: Some(OffsetDateTime::now_utc()),
            };
            Action::AccountLinked
        } else if chosen.password_hash.is_some() {
            Action::PasswordChosen
        } else {
            Action::PasskeyAdded
        };
        if !self.save_chosen(&mut change, id, &chosen).await? {
            return Ok(SetUp::PasskeyTaken);
        }
        Entry::new(action)
            .by(&username)
            .detail(&detail)
            .record(&mut *change)
            .await?;
        let token = start_sign_in(&mut change, id, &username, client).await?;
        change.commit().await?;
        self.check_sign_ins();
        Ok(SetUp::Done(token))
    }

    /// Uses up the link, creates the first administrator and signs them in.
    pub async fn set_up(
        &self,
        link: &Token,
        username: &str,
        chosen: Chosen,
        user_agent: &str,
    ) -> anyhow::Result<SetUp> {
        let chosen = chosen.prepare().await?;

        let mut change = self.pool.begin().await?;
        lock_administrators(&mut change).await?;
        let used =
            sqlx::query("DELETE FROM setup_links WHERE token_hash = $1 AND expires_at > now() AND user_id IS NULL")
                .bind(link.hash())
                .execute(&mut *change)
                .await?;
        if used.rows_affected() == 0 {
            return Ok(SetUp::LinkInvalid);
        }
        // A passkey already has the ID of its owner.
        let id = match &chosen.passkey {
            Some((new, _)) => new.owner.id,
            None => Uuid::new_v4(),
        };
        let added = sqlx::query(
            "INSERT INTO users (id, username, administrator, password_hash)
             VALUES ($1, $2, true, $3) ON CONFLICT (username) DO NOTHING",
        )
        .bind(id)
        .bind(username)
        .bind(&chosen.password_hash)
        .execute(&mut *change)
        .await?;
        if added.rows_affected() == 0 {
            // Rolls back, so the link still works.
            return Ok(SetUp::UsernameTaken);
        }
        Entry::new(Action::InstallationSetUp)
            .by(username)
            .record(&mut *change)
            .await?;
        if chosen.passkey.is_some() {
            if !self.save_chosen(&mut change, id, &chosen).await? {
                return Ok(SetUp::PasskeyTaken);
            }
            Entry::new(Action::PasskeyAdded)
                .by(username)
                .record(&mut *change)
                .await?;
        }
        let token = start_sign_in(&mut change, id, username, Client::Browser(user_agent)).await?;
        change.commit().await?;
        Ok(SetUp::Done(token))
    }

    /// Returns false if the passkey is someone else's already.
    async fn save_chosen(
        &self,
        change: &mut sqlx::PgConnection,
        id: Uuid,
        chosen: &Prepared,
    ) -> sqlx::Result<bool> {
        match (&self.passkeys, &chosen.passkey) {
            (Some(passkeys), Some((new, name))) if new.owner.id == id => {
                passkeys.save(change, new, name).await
            }
            (_, Some(_)) => Ok(false),
            (_, None) => Ok(true),
        }
    }

    /// Makes a link for someone who can't sign in any more. Only for whoever runs the server
    /// itself, and may do anything with it anyway. Returns nothing if there is no such person.
    pub async fn offer_link(&self, username: &str) -> sqlx::Result<Option<Token>> {
        let mut change = self.pool.begin().await?;
        let id: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM users WHERE username = $1 AND NOT bot FOR UPDATE")
                .bind(username)
                .fetch_optional(&mut *change)
                .await?;
        let Some(id) = id else {
            return Ok(None);
        };
        let link = new_link(&mut change, id, LINK_FROM_SERVER_HOURS).await?;
        Entry::new(Action::LinkCreated)
            .about(username)
            .detail("On the server itself")
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Some(link))
    }

    /// Whether nobody could manage the server by themselves at the address that it has now.
    pub async fn lacks_administrator(&self) -> anyhow::Result<bool> {
        let mut connection = self.pool.acquire().await?;
        Ok(!has_administrator(&mut connection).await?)
    }

    pub async fn sign_in(
        &self,
        username: &str,
        password: Password,
        user_agent: &str,
    ) -> anyhow::Result<Attempt> {
        let person = match self.check_password(username, password).await? {
            Checked::Right(person) => person,
            Checked::Wrong => return Ok(Attempt::Wrong),
            Checked::TooManyAttempts => return Ok(Attempt::TooManyAttempts),
        };
        if !person.administrator && backup::closed_for(&self.pool).await?.is_some() {
            return Ok(Attempt::Closed);
        }
        let Some(mut change) = self.begin_as(&person).await? else {
            return Ok(Attempt::Wrong);
        };
        let token = start_sign_in(
            &mut change,
            person.id,
            username,
            Client::Browser(user_agent),
        )
        .await?;
        change.commit().await?;
        Ok(Attempt::Done(token))
    }

    async fn check_password(&self, username: &str, password: Password) -> anyhow::Result<Checked> {
        if !self.may_attempt(username).await? {
            self.record_failure(username, true).await?;
            return Ok(Checked::TooManyAttempts);
        }
        let user: Option<(Uuid, Option<String>, bool)> = sqlx::query_as(
            "SELECT id, password_hash, administrator FROM users WHERE username = $1",
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        let password_hash = user.as_ref().and_then(|(_, hash, _)| hash.clone());
        let matches = password.matches(password_hash).await?;
        let Some((id, password_hash, administrator)) = user.filter(|_| matches) else {
            self.record_failure(username, false).await?;
            return Ok(Checked::Wrong);
        };
        sqlx::query("DELETE FROM sign_in_attempts WHERE username = $1")
            .bind(username)
            .execute(&self.pool)
            .await?;
        Ok(Checked::Right(Person {
            id,
            administrator,
            password_hash,
        }))
    }

    /// Begins a change for someone who gave their password, unless that has changed since. A new
    /// one ends all sign-ins, so the old one can't start another.
    async fn begin_as(
        &self,
        person: &Person,
    ) -> sqlx::Result<Option<Transaction<'static, Postgres>>> {
        let mut change = self.pool.begin().await?;
        let current: Option<Option<String>> =
            sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1 FOR SHARE")
                .bind(person.id)
                .fetch_optional(&mut *change)
                .await?;
        Ok((current.flatten() == person.password_hash).then_some(change))
    }

    /// An unknown username may be a mistyped password, so it is left out.
    pub async fn record_failure(&self, username: &str, had_to_wait: bool) -> sqlx::Result<()> {
        let known: Option<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE username = $1")
                .bind(username)
                .fetch_optional(&self.pool)
                .await?;
        let entry = Entry::new(Action::SignInFailed);
        match known {
            // Checking a password is slow, and there are only so many tries.
            Some(name) if !had_to_wait => entry.about(&name).record(&self.pool).await,
            Some(name) => {
                let entry = entry.about(&name).detail("Too many attempts");
                entry.record_occasionally(&self.pool).await
            }
            None => {
                let entry = entry.detail("Unknown username");
                entry.record_occasionally(&self.pool).await
            }
        }
    }

    /// Counts an attempt before checking it, so simultaneous guesses can't slip
    /// through. The fifth and later attempts in a day each start a longer wait,
    /// up to a minute.
    async fn may_attempt(&self, username: &str) -> sqlx::Result<bool> {
        sqlx::query("DELETE FROM sign_in_attempts WHERE last_at < now() - interval '1 day'")
            .execute(&self.pool)
            .await?;
        let counted = sqlx::query(
            "INSERT INTO sign_in_attempts AS a VALUES ($1, 1, now(), now())
             ON CONFLICT (username) DO UPDATE SET
                 attempts = a.attempts + 1,
                 last_at = now(),
                 retry_at = now() + CASE WHEN a.attempts < 4 THEN interval '0'
                     ELSE least(interval '1 minute', interval '8 seconds' * 2 ^ least(a.attempts - 4, 3))
                 END
             WHERE a.retry_at <= now()",
        )
        .bind(username)
        .execute(&self.pool)
        .await?;
        Ok(counted.rows_affected() == 1)
    }

    /// Finds who sent a request. A token only works for the kind that it was given to. While the
    /// server is closed after a restore, only the browsers of administrators get in.
    pub async fn signed_in(&self, token: &Token, kind: Kind) -> sqlx::Result<Option<SignedIn>> {
        let signed_in: Option<SignedIn> = sqlx::query_as(
            "SELECT s.id, s.user_id, u.username, u.administrator AND device IS NULL AS administrator,
                 (u.administrator OR u.may_add_models) AND device IS NULL AS may_add_models
             FROM current_sign_ins s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1
                 AND $2 = CASE WHEN unencrypted THEN 'unencrypted phone' WHEN phone THEN 'phone'
                     WHEN device IS NULL THEN 'browser' ELSE 'device' END
                 AND (u.administrator AND device IS NULL
                     OR (SELECT closed_for_backup IS NULL FROM installation))",
        )
        .bind(token.hash())
        .bind(kind.key())
        .fetch_optional(&self.pool)
        .await?;
        if let Some(signed_in) = &signed_in {
            sqlx::query(
                "UPDATE sign_ins SET last_used_at = now()
                 WHERE id = $1 AND last_used_at < now() - interval '1 minute'",
            )
            .bind(signed_in.id)
            .execute(&self.pool)
            .await?;
        }
        Ok(signed_in)
    }

    /// Has everything that depends on a sign-in look again whether it is still there.
    pub fn check_sign_ins(&self) {
        self.sign_ins_changed.send_replace(());
    }

    /// Returns once a sign-in has ended, for answers that go on for long. See [`lost`].
    pub async fn ended(&self, sign_in: Uuid) {
        lost(self.sign_ins_changed.subscribe(), || async {
            let found = sqlx::query("SELECT 1 FROM current_sign_ins WHERE id = $1")
                .bind(sign_in)
                .fetch_optional(&self.pool)
                .await?;
            Ok(found.is_none().then_some(()))
        })
        .await;
    }

    /// The person whose phones an OpenCode in the container serves, as the phone that they used last.
    /// Nobody if they have none, or while the server is closed after a restore.
    pub async fn with_a_phone(&self, person: Uuid) -> sqlx::Result<Option<SignedIn>> {
        sqlx::query_as(
            "SELECT s.id, s.user_id, u.username, false AS administrator, false AS may_add_models
             FROM current_sign_ins s JOIN users u ON u.id = s.user_id
             WHERE s.user_id = $1 AND phone
                 AND (SELECT closed_for_backup IS NULL FROM installation)
             ORDER BY last_used_at DESC, s.id LIMIT 1",
        )
        .bind(person)
        .fetch_optional(&self.pool)
        .await
    }

    /// Everyone who has a phone.
    pub async fn phone_owners(&self) -> sqlx::Result<HashSet<Uuid>> {
        let all: Vec<Uuid> =
            sqlx::query_scalar("SELECT DISTINCT user_id FROM current_sign_ins WHERE phone")
                .fetch_all(&self.pool)
                .await?;
        Ok(all.into_iter().collect())
    }

    /// Says whenever a sign-in may have ended.
    pub fn sign_in_changes(&self) -> watch::Receiver<()> {
        self.sign_ins_changed.subscribe()
    }

    /// Returns once the person has no phone any more. See [`lost`].
    pub async fn phones_ended(&self, person: Uuid) {
        lost(self.sign_ins_changed.subscribe(), || async {
            let found = self.with_a_phone(person).await?;
            Ok(found.is_none().then_some(()))
        })
        .await;
    }

    /// Where the person is signed in, most recently used first.
    pub async fn sign_ins(&self, of: &SignedIn) -> sqlx::Result<Vec<SignInSummary>> {
        sqlx::query_as(
            "SELECT id, device, phone, unencrypted, user_agent, created_at, last_used_at,
                 EXISTS (SELECT 1 FROM phone_notifications WHERE sign_in_id = id) AS notified
             FROM current_sign_ins WHERE user_id = $1
             ORDER BY last_used_at DESC, created_at DESC",
        )
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Ends one of the person's own sign-ins. Any other ID does nothing.
    pub async fn end_sign_in(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let was_device: Option<bool> = sqlx::query_scalar(
            "DELETE FROM sign_ins WHERE id = $1 AND user_id = $2 RETURNING device IS NOT NULL",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        if let Some(was_device) = was_device {
            let action = if was_device {
                Action::DeviceSignedOut
            } else if id == by.id {
                Action::SignedOut
            } else {
                Action::SignInEnded
            };
            Entry::new(action)
                .by(&by.username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        self.check_sign_ins();
        Ok(())
    }
}

/// Changes to who is an administrator take turns, so that the last one stays. So does whatever
/// takes away a way to sign in, or a linked account that someone else may count on meanwhile.
///
/// This lock comes first. After it come a person's row, the sign-in provider's row, and then
/// linked accounts and sign-ins. Leave out what a change doesn't need, but keep this order.
pub async fn lock_administrators(change: &mut sqlx::PgConnection) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(7305)")
        .execute(change)
        .await?;
    Ok(())
}

/// Whether someone can still manage the server, also when the sign-in provider is away or lets the
/// wrong people in. So a password or passkey counts, and a linked account doesn't.
pub async fn has_administrator(change: &mut sqlx::PgConnection) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM users JOIN able_without_provider USING (id) WHERE administrator)",
    )
    .fetch_one(change)
    .await
}

/// Whether someone can manage the server after an administrator went. `managed` is what
/// [`has_administrator`] said before. If nobody could do it by themselves then either, whoever
/// comes through the sign-in provider may go on, but one of them has to stay. Otherwise the next
/// person to start the server would set it up again.
pub async fn stays_managed(change: &mut sqlx::PgConnection, managed: bool) -> sqlx::Result<bool> {
    if managed {
        return has_administrator(change).await;
    }
    sqlx::query_scalar(HAS_ADMINISTRATOR)
        .fetch_one(change)
        .await
}

/// Replaces any earlier link of this person, whose row the change holds.
pub async fn new_link(
    change: &mut sqlx::PgConnection,
    person: Uuid,
    hours: u32,
) -> sqlx::Result<Token> {
    let link = Token::new();
    sqlx::query(
        "INSERT INTO setup_links (token_hash, expires_at, user_id)
         VALUES ($1, now() + $3 * interval '1 hour', $2)
         ON CONFLICT (user_id) DO UPDATE
         SET token_hash = excluded.token_hash, expires_at = excluded.expires_at",
    )
    .bind(link.hash())
    .bind(person)
    .bind(f64::from(hours))
    .execute(change)
    .await?;
    Ok(link)
}

pub async fn start_sign_in(
    change: &mut sqlx::PgConnection,
    user_id: Uuid,
    username: &str,
    client: Client<'_>,
) -> sqlx::Result<Token> {
    sqlx::query("DELETE FROM sign_ins WHERE id NOT IN (SELECT id FROM current_sign_ins)")
        .execute(&mut *change)
        .await?;
    let (action, user_agent, device) = match client {
        Client::Browser(user_agent) | Client::Through { user_agent, .. } => {
            (Action::SignedIn, user_agent, None)
        }
        Client::Device { name, .. } => (Action::DeviceSignedIn, "", Some(name)),
        Client::Phone { name, .. } => (Action::PhoneAdded, "", Some(name)),
    };
    let phone = matches!(client, Client::Phone { .. });
    let agreed_to = match client {
        Client::Device { agreed_to, .. } => Some(agreed_to),
        Client::Phone { agreed_to, .. } => agreed_to,
        _ => None,
    };
    let unencrypted = matches!(
        client,
        Client::Phone {
            unencrypted: true,
            ..
        }
    );
    let token = if phone {
        Token::for_phone()
    } else {
        Token::new()
    };
    // The provider may have known them for days, and then they didn't prove anything now.
    let (provider, confirmed_at, detail) = match client {
        Client::Through {
            provider,
            name,
            proved_at,
            ..
        } => {
            let long_ago = OffsetDateTime::UNIX_EPOCH;
            let proved_at = proved_at.unwrap_or(long_ago);
            (Some(provider), Some(proved_at), format!("Through {name}"))
        }
        _ if unencrypted => (None, None, "Without encryption".to_owned()),
        _ => (None, None, String::new()),
    };
    sqlx::query(
        "INSERT INTO sign_ins
             (token_hash, user_id, user_agent, device, provider_id, confirmed_at, phone, unencrypted,
              agreed_to)
         VALUES ($1, $2, $3, $4, $5, least($6, now()), $7, $8, $9)",
    )
    .bind(token.hash())
    .bind(user_id)
    .bind(user_agent)
    .bind(device)
    .bind(provider)
    .bind(confirmed_at)
    .bind(phone)
    .bind(unencrypted)
    .bind(agreed_to)
    .execute(&mut *change)
    .await?;
    Entry::new(action)
        .by(username)
        .detail(&detail)
        .record(&mut *change)
        .await?;
    Ok(token)
}
