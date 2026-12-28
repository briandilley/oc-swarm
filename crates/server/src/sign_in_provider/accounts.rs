//! Sends people to the sign-in provider and finds out which account they came back with. Then they
//! are signed in, have proved again who they are, or can link that account.

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use sqlx::{PgConnection, types::Json};
use url::Url;
use uuid::Uuid;

use super::{
    Certificates, SignInProvider,
    id_token::{self, Account, Expected, Proved},
    requests::{Asker, Client, Places},
    secret_of,
};
use crate::{
    audit::{Action, Entry},
    backup,
    identity::{
        self, SignedIn, start_sign_in,
        ways::{Change, RECENT_MINUTES, finish_removing},
    },
    token::Token,
    vault::Secret,
};

/// People may have to find their password or phone there.
pub const ANSWER_WITHIN_MINUTES: u32 = 10;
/// How long someone may think about whether an account is theirs.
const AGREE_WITHIN_MINUTES: u32 = 5;
const VERIFIER: &str = "sign-in provider's question";
const SIGN_IN: &str = "sign-in";
const SET_UP: &str = "set-up ";
/// Anyone who reaches the server can ask, so this keeps them from filling the database.
const MOST_WAITING: i64 = 1000;

/// What an answer is for. It counts for nothing else.
#[derive(Clone, Copy)]
pub enum Purpose {
    SignIn,
    /// Proving again who someone is, in this sign-in.
    Confirm(Uuid),
    /// Linking an account, in this sign-in.
    Link(Uuid),
    /// Using a sign-in link with this hash. The browser doesn't need the link itself afterward.
    SetUp([u8; 32]),
}

impl Purpose {
    fn text(self) -> String {
        match self {
            Self::SignIn => SIGN_IN.into(),
            Self::Confirm(sign_in) => format!("confirm {sign_in}"),
            Self::Link(sign_in) => format!("link {sign_in}"),
            Self::SetUp(link) => format!("{SET_UP}{}", BASE64_URL_SAFE_NO_PAD.encode(link)),
        }
    }

    /// Only for a link, because the other ones depend on who is there.
    fn of_link(text: &str) -> Option<Self> {
        let link = text.strip_prefix(SET_UP)?;
        let link = BASE64_URL_SAFE_NO_PAD.decode(link).ok()?;
        Some(Self::SetUp(link.try_into().ok()?))
    }
}

/// Where to send a browser, and the token that proves later that it's the same one.
pub struct Question {
    pub token: Token,
    pub address: Url,
}

/// What a browser brings back from the provider, or from anywhere else.
#[derive(serde::Deserialize)]
pub struct Returned {
    #[serde(default)]
    state: String,
    code: Option<String>,
    error: Option<String>,
    iss: Option<String>,
}

/// Why nobody came back. Our page explains it. Administrators see more on the provider's page.
#[derive(Clone, Copy)]
pub enum Trouble {
    /// Already used, too old, or from another browser.
    Expired,
    Canceled,
    /// The provider doesn't answer, or refuses to.
    Silent,
    /// Its answer isn't right.
    Wrong,
    Closed,
    /// Nobody here linked this account.
    Unknown,
    /// It isn't the account that this person linked.
    Another,
    /// The provider didn't ask them again, or doesn't say when it did.
    NotAgain,
}

/// How someone came back.
pub enum Came {
    /// They are signed in now, with this.
    In(Token),
    Confirmed,
    /// With an account that they can link now.
    WithAccount,
}

/// Where someone had left from.
#[derive(Clone, Copy)]
pub enum Page {
    SignIn,
    Ways,
    /// For whoever uses a sign-in link.
    SetUp,
}

impl Page {
    /// The best guess if nobody knows what they had left for.
    pub fn without_question(by: Option<&SignedIn>) -> Self {
        match by {
            Some(_) => Self::Ways,
            None => Self::SignIn,
        }
    }
}

pub struct Back {
    pub page: Page,
    pub outcome: Result<Came, Trouble>,
}

/// How someone's attempt to link an account ended.
pub enum Linked {
    Done,
    NotConfirmed,
    Expired,
    /// It belongs to someone else here.
    Taken,
    /// They have another one.
    HasOne,
}

/// What the provider has to do with how someone signs in.
#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnAccount {
    /// Of the provider.
    provider: String,
    /// Not while its client secret is missing.
    works: bool,
    linked: bool,
    /// Of the account, if it has one.
    name: Option<String>,
}

/// The account that someone came back with.
#[derive(sqlx::FromRow, serde::Serialize)]
pub struct FoundAccount {
    provider: String,
    name: Option<String>,
}

/// How linking a found account ended.
pub enum Found {
    Linked(Provider),
    Expired,
    /// It belongs to someone else here.
    Taken,
}

#[derive(sqlx::FromRow)]
pub struct Provider {
    pub id: Uuid,
    pub name: String,
}

#[derive(sqlx::FromRow)]
struct Connection {
    id: Uuid,
    issuer: String,
    client_id: String,
    client_secret: Option<Vec<u8>>,
    certificates: Vec<Vec<u8>>,
}

/// A question that someone came back with.
#[derive(sqlx::FromRow)]
struct Asked {
    purpose: String,
    provider_id: Uuid,
    nonce_hash: Vec<u8>,
    verifier: Vec<u8>,
    places: Json<Places>,
}

impl SignInProvider {
    pub async fn own_account(&self, by: &SignedIn) -> sqlx::Result<Option<OwnAccount>> {
        sqlx::query_as(
            "SELECT p.name AS provider, client_secret IS NOT NULL AS works,
                 user_id IS NOT NULL AS linked, a.name
             FROM sign_in_provider p LEFT JOIN linked_accounts a
                 ON provider_id = p.id AND user_id = $1",
        )
        .bind(by.user_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Sends someone to the provider who just proved here who they are. Asks it for a new sign-in,
    /// because someone else may still be signed in there.
    pub async fn start_linking(
        &self,
        by: &SignedIn,
    ) -> anyhow::Result<Change<Result<Question, Trouble>>> {
        if self.identity.begin_own(by, RECENT_MINUTES).await?.is_none() {
            return Ok(Change::NotConfirmed);
        }
        let Some(asked) = self.ask(Purpose::Link(by.id)).await? else {
            return Ok(Change::Missing);
        };
        Ok(Change::Done(asked))
    }

    /// Sends a stranger to the provider. Returns nothing if there is none that works.
    pub async fn start_signing_in(&self) -> anyhow::Result<Option<Result<Question, Trouble>>> {
        self.ask(Purpose::SignIn).await
    }

    /// Returns nothing if there is no provider that works.
    async fn ask(&self, purpose: Purpose) -> anyhow::Result<Option<Result<Question, Trouble>>> {
        let Some((provider, _)) = self.connection().await? else {
            return Ok(None);
        };
        let certificates = Certificates::saved(provider.certificates);
        let address = Url::parse(&provider.issuer)?;
        let places = match purpose {
            Purpose::SignIn => {
                let described = self
                    .requests
                    .described(provider.id, &address, &certificates);
                described.await?
            }
            Purpose::Confirm(_) | Purpose::Link(_) | Purpose::SetUp(_) => {
                let asker = Asker::SignedIn;
                let described = self.requests.describe(asker, &address, &certificates);
                described.await?
            }
        };
        let places = places.and_then(|places| {
            // Not even a slash more, because it signs exactly this.
            let same = places.issuer == provider.issuer;
            same.then_some(places)
                .ok_or_else(|| id_token::Wrong::Issuer.text().into())
        });
        let places = match places {
            Ok(places) => places,
            Err(problem) => {
                self.remember(provider.id, &problem, true).await?;
                return Ok(Some(Err(Trouble::Silent)));
            }
        };
        let [token, state, nonce, verifier] = [(); 4].map(|()| Token::new());
        let mut address = Url::parse(&places.authorize)?;
        address
            .query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &provider.client_id)
            .append_pair("redirect_uri", &self.returns_to)
            .append_pair("scope", "openid profile")
            .append_pair("state", state.reveal())
            .append_pair("nonce", nonce.reveal())
            .append_pair("code_challenge", &verifier.challenge())
            .append_pair("code_challenge_method", "S256");
        // To sign in, it's enough that the provider still knows them. That's what it is for.
        // `max_age` has it say when they did. It is what counts here, and not 0, because Authelia
        // 4.39 then refuses every password.
        if !matches!(purpose, Purpose::SignIn) {
            let recent = (RECENT_MINUTES * 60).to_string();
            address
                .query_pairs_mut()
                .append_pair("prompt", "login")
                .append_pair("max_age", &recent);
        }
        // Everyone who is signed in or has a link has one for each purpose. Making room for strangers
        // instead of refusing them means that a flood can't keep people out for long.
        sqlx::query(
            "DELETE FROM provider_questions WHERE expires_at <= now()
                 OR (purpose = $1 AND purpose <> $2)
                 OR token_hash IN (SELECT token_hash FROM provider_questions WHERE purpose = $2
                     ORDER BY created_at DESC OFFSET $3)",
        )
        .bind(purpose.text())
        .bind(SIGN_IN)
        .bind(MOST_WAITING - 1)
        .execute(&self.pool)
        .await?;
        let verifier = Secret::new(verifier.reveal());
        sqlx::query(
            "INSERT INTO provider_questions
                 (token_hash, state_hash, provider_id, purpose, nonce_hash, verifier, places,
                  expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, now() + $8 * interval '1 minute')",
        )
        .bind(token.hash())
        .bind(state.hash())
        .bind(provider.id)
        .bind(purpose.text())
        .bind(nonce.hash())
        .bind(self.vault.encrypt(&verifier, VERIFIER)?)
        .bind(Json(&places))
        .bind(f64::from(ANSWER_WITHIN_MINUTES))
        .execute(&self.pool)
        .await?;
        Ok(Some(Ok(Question { token, address })))
    }

    /// Finds out who came back, and does what they had left for.
    pub async fn returned(
        &self,
        by: Option<&SignedIn>,
        token: &Token,
        answer: &Returned,
        user_agent: &str,
    ) -> anyhow::Result<Back> {
        let Some((purpose, question)) = self.take(by, token, &answer.state).await? else {
            return Ok(Back {
                page: Page::without_question(by),
                outcome: Err(Trouble::Expired),
            });
        };
        let (page, outcome) = match (purpose, by) {
            (Purpose::Confirm(_), Some(by)) => {
                (Page::Ways, self.confirm(by, question, answer).await?)
            }
            (Purpose::Confirm(_), None) => (Page::SignIn, Err(Trouble::Expired)),
            (Purpose::Link(_), _) => {
                // Comes before anything uses the code.
                let closed = backup::closed_for(&self.pool).await?.is_some();
                let outcome = if closed {
                    Err(Trouble::Closed)
                } else {
                    self.find(purpose, token, question, answer).await?
                };
                (Page::Ways, outcome)
            }
            (Purpose::SetUp(_), _) => {
                let outcome = self.find(purpose, token, question, answer).await?;
                (Page::SetUp, outcome)
            }
            (Purpose::SignIn, _) => {
                let outcome = self.sign_in(question, answer, user_agent).await?;
                (Page::SignIn, outcome)
            }
        };
        Ok(Back { page, outcome })
    }

    /// Uses up the question at once, also if the answer turns out to be wrong. One with another
    /// state isn't from the provider, and must not use up the question of someone who is still
    /// there.
    async fn take(
        &self,
        by: Option<&SignedIn>,
        token: &Token,
        state: &str,
    ) -> sqlx::Result<Option<(Purpose, Asked)>> {
        let theirs = by.map(|by| [Purpose::Confirm(by.id), Purpose::Link(by.id)]);
        let mut purposes = vec![Purpose::SignIn];
        purposes.extend(theirs.into_iter().flatten());
        let texts: Vec<String> = purposes.iter().map(|purpose| purpose.text()).collect();
        let asked: Option<Asked> = sqlx::query_as(
            "DELETE FROM provider_questions
             WHERE token_hash = $1 AND state_hash = $2 AND expires_at > now()
                 AND (purpose = ANY($3) OR starts_with(purpose, $4))
             RETURNING purpose, provider_id, nonce_hash, verifier, places",
        )
        .bind(token.hash())
        .bind(Token::received(state).hash())
        .bind(texts)
        .bind(SET_UP)
        .fetch_optional(&self.pool)
        .await?;
        Ok(asked.and_then(|asked| {
            let mut purposes = purposes.into_iter();
            let purpose = purposes.find(|one| one.text() == asked.purpose);
            let purpose = purpose.or_else(|| Purpose::of_link(&asked.purpose))?;
            Some((purpose, asked))
        }))
    }

    /// Signs in whoever linked the account that came back. An unknown one never makes a person.
    async fn sign_in(
        &self,
        question: Asked,
        answer: &Returned,
        user_agent: &str,
    ) -> anyhow::Result<Result<Came, Trouble>> {
        let failed = Entry::new(Action::SignInFailed);
        let found = self.account(Asker::Stranger, question, answer).await?;
        let (provider, account) = match found {
            Ok(found) => found,
            Err(trouble) => {
                if let Trouble::Wrong = trouble {
                    let entry = failed.detail("Wrong answer from the sign-in provider");
                    entry.record_occasionally(&self.pool).await?;
                }
                return Ok(Err(trouble));
            }
        };
        let mut change = self.pool.begin().await?;
        let person: Option<(Uuid, String, bool)> = sqlx::query_as(
            "SELECT u.id, username, administrator FROM users u JOIN linked_accounts ON user_id = u.id
             WHERE provider_id = $1 AND subject = $2 FOR UPDATE OF u",
        )
        .bind(provider)
        .bind(&account.subject)
        .fetch_optional(&mut *change)
        .await?;
        // Their account may have been unlinked until we got hold of them.
        let name = match &person {
            Some((id, ..)) => still_linked(&mut change, provider, &account, *id).await?,
            None => None,
        };
        let (Some((id, username, administrator)), Some(name)) = (person, name) else {
            drop(change);
            let entry = failed.detail("Unknown account at the sign-in provider");
            entry.record_occasionally(&self.pool).await?;
            return Ok(Err(Trouble::Unknown));
        };
        if !administrator && backup::closed_for(&mut *change).await?.is_some() {
            return Ok(Err(Trouble::Closed));
        }
        let client = identity::Client::Through {
            user_agent,
            provider,
            name: &name,
            proved_at: account.proved.at(),
        };
        let token = start_sign_in(&mut change, id, &username, client).await?;
        change.commit().await?;
        Ok(Ok(Came::In(token)))
    }

    /// Sends someone to the provider to prove again who they are. Returns nothing if they have no
    /// account there, or no provider works.
    pub async fn start_confirming(
        &self,
        by: &SignedIn,
    ) -> anyhow::Result<Option<Result<Question, Trouble>>> {
        let linked = sqlx::query("SELECT 1 FROM linked_accounts WHERE user_id = $1")
            .bind(by.user_id)
            .fetch_optional(&self.pool)
            .await?;
        match linked {
            Some(_) => self.ask(Purpose::Confirm(by.id)).await,
            None => Ok(None),
        }
    }

    /// Counts from when they proved it there, which only the provider knows. Coming back alone
    /// proves nothing, because it may not have asked them anything. If it never says when, it
    /// still counts for someone who has nothing else, because they could never confirm otherwise.
    async fn confirm(
        &self,
        by: &SignedIn,
        question: Asked,
        answer: &Returned,
    ) -> anyhow::Result<Result<Came, Trouble>> {
        let found = self.account(Asker::SignedIn, question, answer).await?;
        let (provider, account) = match found {
            Ok(found) => found,
            Err(trouble) => return Ok(Err(trouble)),
        };
        let mut change = self.pool.begin().await?;
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        let name = still_linked(&mut change, provider, &account, by.user_id).await?;
        let Some(name) = name else {
            return Ok(Err(Trouble::Another));
        };
        let confirmed = sqlx::query(
            "UPDATE sign_ins SET confirmed_at = greatest(confirmed_at, least($2, now()))
             WHERE id = $1 AND ($2 > now() - $3 * interval '1 minute'
                 OR $4 AND NOT EXISTS (SELECT 1 FROM able_without_provider WHERE id = $5))",
        )
        .bind(by.id)
        .bind(account.proved.at())
        .bind(f64::from(RECENT_MINUTES))
        .bind(account.proved == Proved::Unsaid)
        .bind(by.user_id)
        .execute(&mut *change)
        .await?;
        if confirmed.rows_affected() == 0 {
            return Ok(Err(Trouble::NotAgain));
        }
        Entry::new(Action::Confirmed)
            .by(&by.username)
            .detail(&format!("Through {name}"))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Ok(Came::Confirmed))
    }

    /// Finds out which account someone came back with to link it, and keeps that until they agree.
    async fn find(
        &self,
        purpose: Purpose,
        token: &Token,
        question: Asked,
        answer: &Returned,
    ) -> anyhow::Result<Result<Came, Trouble>> {
        let found = self.account(Asker::SignedIn, question, answer).await?;
        let (provider, account) = match found {
            Ok(found) => found,
            Err(trouble) => return Ok(Err(trouble)),
        };
        sqlx::query("DELETE FROM found_accounts WHERE expires_at <= now() OR purpose = $1")
            .bind(purpose.text())
            .execute(&self.pool)
            .await?;
        // Unless someone removed the provider meanwhile.
        let kept = sqlx::query(
            "INSERT INTO found_accounts
                 (token_hash, provider_id, purpose, subject, name, expires_at)
             SELECT $1, id, $3, $4, $5, now() + $6 * interval '1 minute'
             FROM sign_in_provider WHERE id = $2 FOR SHARE",
        )
        .bind(token.hash())
        .bind(provider)
        .bind(purpose.text())
        .bind(account.subject)
        .bind(account.name)
        .bind(f64::from(AGREE_WITHIN_MINUTES))
        .execute(&self.pool)
        .await?;
        Ok(if kept.rows_affected() == 1 {
            Ok(Came::WithAccount)
        } else {
            Err(Trouble::Expired)
        })
    }

    /// Asks the provider who came back.
    async fn account(
        &self,
        asker: Asker,
        question: Asked,
        answer: &Returned,
    ) -> anyhow::Result<Result<(Uuid, Account), Trouble>> {
        let id = question.provider_id;
        let Json(places) = question.places;
        let Some((provider, secret)) = self.connection().await? else {
            return Ok(Err(Trouble::Expired));
        };
        // Someone may have replaced it just now. The new one's secret must not go to the old one.
        if provider.id != id {
            return Ok(Err(Trouble::Expired));
        }
        // Until the provider signed something, a stranger could have made all of it up.
        let sure = asker == Asker::SignedIn;
        // Otherwise it could be the answer of another provider.
        let from_it = match &answer.iss {
            Some(iss) => *iss == places.issuer,
            None => !places.names_itself,
        };
        if !from_it {
            let problem = "An answer came back that wasn't from the provider.";
            return self.wrong(id, problem, sure, Trouble::Wrong).await;
        }
        if let Some(error) = &answer.error {
            if error == "access_denied" {
                return Ok(Err(Trouble::Canceled));
            }
            return self.wrong(id, &refusal(error), sure, Trouble::Silent).await;
        }
        let Some(code) = &answer.code else {
            let problem = "The provider sent someone back without a code.";
            return self.wrong(id, problem, sure, Trouble::Wrong).await;
        };
        let verifier = self.vault.decrypt(&question.verifier, VERIFIER)?;
        let certificates = Certificates::saved(provider.certificates);
        let client = Client {
            id: &provider.client_id,
            secret: &secret,
        };
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", verifier.reveal()),
            ("redirect_uri", &self.returns_to),
        ];
        let asked = self
            .requests
            .id_token(asker, &places, &certificates, &client, &form);
        let (signed, keys) = match asked.await? {
            Ok(answer) => answer,
            Err(problem) => return self.wrong(id, &problem, sure, Trouble::Silent).await,
        };
        let expected = Expected {
            issuer: &places.issuer,
            client_id: &provider.client_id,
            nonce_hash: &question.nonce_hash,
        };
        match id_token::check(&signed, &keys, &expected) {
            Ok(account) => {
                self.note_time(asker, id, account.proved).await?;
                Ok(Ok((id, account)))
            }
            Err(problem) => self.wrong(id, problem.text(), true, Trouble::Wrong).await,
        }
    }

    /// Remembers whether the provider says when it asked someone, for administrators. It only has to
    /// if the server wants to know, which it doesn't from someone who signs in.
    async fn note_time(&self, asker: Asker, provider: Uuid, proved: Proved) -> sqlx::Result<()> {
        let says = match proved {
            Proved::At(_) => true,
            Proved::Unsaid if asker == Asker::SignedIn => false,
            Proved::Unsaid | Proved::Wrong => return Ok(()),
        };
        sqlx::query(
            "UPDATE sign_in_provider SET says_when = $2
             WHERE id = $1 AND says_when IS DISTINCT FROM $2",
        )
        .bind(provider)
        .bind(says)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn wrong<T>(
        &self,
        provider: Uuid,
        problem: &str,
        sure: bool,
        trouble: Trouble,
    ) -> anyhow::Result<Result<T, Trouble>> {
        self.remember(provider, problem, sure).await?;
        Ok(Err(trouble))
    }

    /// Returns nothing without a provider, or without its client secret.
    async fn connection(&self) -> anyhow::Result<Option<(Connection, Secret)>> {
        let saved: Option<Connection> = sqlx::query_as(
            "SELECT id, issuer, client_id, client_secret, certificates FROM sign_in_provider",
        )
        .fetch_optional(&self.pool)
        .await?;
        let Some(saved) = saved else {
            return Ok(None);
        };
        let Some(secret) = &saved.client_secret else {
            return Ok(None);
        };
        let secret = self.vault.decrypt(secret, &secret_of(saved.id))?;
        Ok(Some((saved, secret)))
    }

    /// Only in our words, because the provider's could be anyone's. If a stranger could have made
    /// it up, it doesn't push out a newer one that administrators may still need.
    async fn remember(&self, provider: Uuid, problem: &str, sure: bool) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE sign_in_provider SET last_problem = $2, last_problem_at = now() WHERE id = $1
                 AND ($3 OR last_problem_at IS NULL OR last_problem_at < now() - interval '1 hour')",
        )
        .bind(provider)
        .bind(problem)
        .bind(sure)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The account that this browser came back with, to ask whether it's the right one.
    pub async fn found(&self, by: &SignedIn, token: &Token) -> sqlx::Result<Option<FoundAccount>> {
        sqlx::query_as(
            "SELECT p.name AS provider, f.name FROM found_accounts f
                 JOIN sign_in_provider p ON p.id = provider_id
             WHERE token_hash = $1 AND purpose = $2 AND expires_at > now()",
        )
        .bind(token.hash())
        .bind(Purpose::Link(by.id).text())
        .fetch_optional(&self.pool)
        .await
    }

    /// Sends someone with a sign-in link to the provider. Asks it for a new sign-in, like linking.
    pub async fn start_setting_up(
        &self,
        link: &Token,
    ) -> anyhow::Result<Option<Result<Question, Trouble>>> {
        self.ask(Purpose::SetUp(link.digest())).await
    }

    /// The account that this browser came back with, and the hash of the link that it left with.
    pub async fn found_with_link(
        &self,
        token: &Token,
    ) -> sqlx::Result<Option<([u8; 32], FoundAccount)>> {
        let found: Option<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT purpose, p.name, f.name FROM found_accounts f
                 JOIN sign_in_provider p ON p.id = provider_id
             WHERE token_hash = $1 AND expires_at > now()",
        )
        .bind(token.hash())
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.and_then(
            |(purpose, provider, name)| match Purpose::of_link(&purpose)? {
                Purpose::SetUp(link) => Some((link, FoundAccount { provider, name })),
                _ => None,
            },
        ))
    }

    /// Links the account that this browser came back with.
    pub async fn link(&self, by: &SignedIn, token: &Token) -> sqlx::Result<Linked> {
        // They had confirmed when they left.
        let within = RECENT_MINUTES + ANSWER_WITHIN_MINUTES + AGREE_WITHIN_MINUTES;
        let Some(mut change) = self.identity.begin_own(by, within).await? else {
            return Ok(Linked::NotConfirmed);
        };
        let has_one = sqlx::query("SELECT 1 FROM linked_accounts WHERE user_id = $1")
            .bind(by.user_id)
            .fetch_optional(&mut *change)
            .await?;
        if has_one.is_some() {
            return Ok(Linked::HasOne);
        }
        let purpose = Purpose::Link(by.id);
        let provider = match link_found(&mut change, token, purpose, by.user_id).await? {
            Found::Linked(provider) => provider,
            Found::Expired => return Ok(Linked::Expired),
            Found::Taken => return Ok(Linked::Taken),
        };
        Entry::new(Action::AccountLinked)
            .by(&by.username)
            .detail(&format!("At {}", provider.name))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Linked::Done)
    }

    /// Also ends their other browsers that came through the provider, and returns which.
    pub async fn unlink(&self, by: &SignedIn) -> sqlx::Result<Change<Vec<Uuid>>> {
        let Some((mut change, managed)) = self.identity.begin_removing(by).await? else {
            return Ok(Change::NotConfirmed);
        };
        sqlx::query("SELECT 1 FROM sign_in_provider FOR SHARE")
            .execute(&mut *change)
            .await?;
        let unlinked = sqlx::query("DELETE FROM linked_accounts WHERE user_id = $1")
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        if unlinked.rows_affected() == 0 {
            return Ok(Change::Missing);
        }
        let ended = sqlx::query_scalar(
            "DELETE FROM sign_ins WHERE user_id = $1 AND id <> $2 AND provider_id IS NOT NULL
             RETURNING id",
        )
        .bind(by.user_id)
        .bind(by.id)
        .fetch_all(&mut *change)
        .await?;
        let removed = finish_removing(change, by, managed, Action::AccountUnlinked).await?;
        self.identity.check_sign_ins();
        Ok(removed.map(|()| ended))
    }
}

/// Links the account that a browser came back with, if that was for this purpose. The change holds
/// the person's row, and they have no other account any more.
pub async fn link_found(
    change: &mut PgConnection,
    token: &Token,
    purpose: Purpose,
    person: Uuid,
) -> sqlx::Result<Found> {
    let provider: Option<Provider> =
        sqlx::query_as("SELECT id, name FROM sign_in_provider FOR SHARE")
            .fetch_optional(&mut *change)
            .await?;
    let Some(provider) = provider else {
        return Ok(Found::Expired);
    };
    let found: Option<(String, Option<String>)> = sqlx::query_as(
        "DELETE FROM found_accounts
         WHERE token_hash = $1 AND provider_id = $2 AND purpose = $3 AND expires_at > now()
         RETURNING subject, name",
    )
    .bind(token.hash())
    .bind(provider.id)
    .bind(purpose.text())
    .fetch_optional(&mut *change)
    .await?;
    let Some((subject, name)) = found else {
        return Ok(Found::Expired);
    };
    let linked = sqlx::query(
        "INSERT INTO linked_accounts (provider_id, subject, user_id, name)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(provider.id)
    .bind(subject)
    .bind(person)
    .bind(name)
    .execute(change)
    .await?;
    Ok(if linked.rows_affected() == 1 {
        Found::Linked(provider)
    } else {
        Found::Taken
    })
}

/// Whether the account still belongs to this person, whose row the change holds. Keeps it that way
/// until the change ends, and returns the provider's name.
async fn still_linked(
    change: &mut PgConnection,
    provider: Uuid,
    account: &Account,
    person: Uuid,
) -> sqlx::Result<Option<String>> {
    let name = sqlx::query_scalar(
        "SELECT name FROM sign_in_provider WHERE id = $1 AND client_secret IS NOT NULL FOR SHARE",
    )
    .bind(provider)
    .fetch_optional(&mut *change)
    .await?;
    let linked = sqlx::query(
        "SELECT 1 FROM linked_accounts
         WHERE provider_id = $1 AND subject = $2 AND user_id = $3 FOR SHARE",
    )
    .bind(provider)
    .bind(&account.subject)
    .bind(person)
    .fetch_optional(change)
    .await?;
    Ok(name.filter(|_| linked.is_some()))
}

/// Why the provider sent someone back without a code. Whatever else it says is left out, because
/// anyone can write such an address.
fn refusal(error: &str) -> String {
    const KNOWN: [&str; 8] = [
        "invalid_request",
        "unauthorized_client",
        "unsupported_response_type",
        "invalid_scope",
        "server_error",
        "temporarily_unavailable",
        "login_required",
        "interaction_required",
    ];
    match KNOWN.into_iter().find(|known| *known == error) {
        Some(known) => format!("The provider refused with \"{known}\". Look at its log."),
        None => "The provider refused, and gave no reason that the server knows. Look at its log."
            .into(),
    }
}
