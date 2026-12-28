//! Sends people to the sign-in provider, finds out which account they came back with, and links
//! that to them.

use sqlx::types::Json;
use url::Url;
use uuid::Uuid;

use super::{
    Certificates, SignInProvider,
    id_token::{self, Account, Expected},
    requests::{Client, Places},
    secret_of,
};
use crate::{
    audit::{Action, Entry},
    backup,
    identity::{
        SignedIn,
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

/// What an answer is for. It counts for nothing else.
#[derive(Clone, Copy)]
pub enum Purpose {
    /// Linking an account, in this sign-in.
    Link(Uuid),
}

impl Purpose {
    fn text(self) -> String {
        match self {
            Self::Link(sign_in) => format!("link {sign_in}"),
        }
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
pub struct Found {
    provider: String,
    name: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Connection {
    id: Uuid,
    issuer: String,
    client_id: String,
    client_secret: Option<Vec<u8>>,
    certificates: Vec<Vec<u8>>,
}

type Kept = (Uuid, Vec<u8>, Vec<u8>, Json<Places>);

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

    /// Returns nothing if there is no provider that works.
    async fn ask(&self, purpose: Purpose) -> anyhow::Result<Option<Result<Question, Trouble>>> {
        let Some((provider, _)) = self.connection().await? else {
            return Ok(None);
        };
        let certificates = Certificates::saved(provider.certificates);
        let address = Url::parse(&provider.issuer)?;
        let places = self.requests.describe(&address, &certificates).await?;
        let places = places.and_then(|places| {
            // Not even a slash more, because it signs exactly this.
            let same = places.issuer == provider.issuer;
            same.then_some(places)
                .ok_or_else(|| id_token::Wrong::Issuer.text().into())
        });
        let places = match places {
            Ok(places) => places,
            Err(problem) => {
                self.remember(provider.id, &problem).await?;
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
            .append_pair("code_challenge_method", "S256")
            .append_pair("prompt", "login")
            .append_pair("max_age", "0");
        // One at a time for each purpose, so nobody can fill the database.
        sqlx::query("DELETE FROM provider_questions WHERE expires_at <= now() OR purpose = $1")
            .bind(purpose.text())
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

    /// Finds out which account someone came back with to link it, and keeps that until they agree.
    pub async fn returned(
        &self,
        by: &SignedIn,
        token: &Token,
        answer: &Returned,
    ) -> anyhow::Result<Result<(), Trouble>> {
        // Comes before anything uses the code.
        if backup::closed_for(&self.pool).await?.is_some() {
            return Ok(Err(Trouble::Closed));
        }
        let purpose = Purpose::Link(by.id);
        let (provider, account) = match self.account(purpose, token, answer).await? {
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
            Ok(())
        } else {
            Err(Trouble::Expired)
        })
    }

    /// Uses up the question, and asks the provider who this is.
    async fn account(
        &self,
        purpose: Purpose,
        token: &Token,
        answer: &Returned,
    ) -> anyhow::Result<Result<(Uuid, Account), Trouble>> {
        // At once, also if the answer turns out to be wrong. One with another state isn't from the
        // provider, and must not use up the question of someone who is still there.
        let kept: Option<Kept> = sqlx::query_as(
            "DELETE FROM provider_questions
             WHERE token_hash = $1 AND state_hash = $2 AND purpose = $3 AND expires_at > now()
             RETURNING provider_id, nonce_hash, verifier, places",
        )
        .bind(token.hash())
        .bind(Token::received(&answer.state).hash())
        .bind(purpose.text())
        .fetch_optional(&self.pool)
        .await?;
        let Some((id, nonce_hash, verifier, Json(places))) = kept else {
            return Ok(Err(Trouble::Expired));
        };
        let Some((provider, secret)) = self.connection().await? else {
            return Ok(Err(Trouble::Expired));
        };
        // Someone may have replaced it just now. The new one's secret must not go to the old one.
        if provider.id != id {
            return Ok(Err(Trouble::Expired));
        }
        // Otherwise it could be the answer of another provider.
        let from_it = match &answer.iss {
            Some(iss) => *iss == places.issuer,
            None => !places.names_itself,
        };
        if !from_it {
            let problem = "An answer came back that wasn't from the provider.";
            return self.wrong(id, problem, Trouble::Wrong).await;
        }
        if let Some(error) = &answer.error {
            if error == "access_denied" {
                return Ok(Err(Trouble::Canceled));
            }
            return self.wrong(id, &refusal(error), Trouble::Silent).await;
        }
        let Some(code) = &answer.code else {
            let problem = "The provider sent someone back without a code.";
            return self.wrong(id, problem, Trouble::Wrong).await;
        };
        let verifier = self.vault.decrypt(&verifier, VERIFIER)?;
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
            .id_token(&places, &certificates, &client, &form);
        let (signed, keys) = match asked.await? {
            Ok(answer) => answer,
            Err(problem) => return self.wrong(id, &problem, Trouble::Silent).await,
        };
        let expected = Expected {
            issuer: &places.issuer,
            client_id: &provider.client_id,
            nonce_hash: &nonce_hash,
        };
        match id_token::check(&signed, &keys, &expected) {
            Ok(account) => Ok(Ok((id, account))),
            Err(problem) => self.wrong(id, problem.text(), Trouble::Wrong).await,
        }
    }

    async fn wrong<T>(
        &self,
        provider: Uuid,
        problem: &str,
        trouble: Trouble,
    ) -> anyhow::Result<Result<T, Trouble>> {
        self.remember(provider, problem).await?;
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

    /// Only in our words, because the provider's could be anyone's.
    async fn remember(&self, provider: Uuid, problem: &str) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE sign_in_provider SET last_problem = $2, last_problem_at = now() WHERE id = $1",
        )
        .bind(provider)
        .bind(problem)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The account that this browser came back with, to ask whether it's the right one.
    pub async fn found(&self, by: &SignedIn, token: &Token) -> sqlx::Result<Option<Found>> {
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

    /// Links the account that this browser came back with.
    pub async fn link(&self, by: &SignedIn, token: &Token) -> sqlx::Result<Linked> {
        // They had confirmed when they left.
        let within = RECENT_MINUTES + ANSWER_WITHIN_MINUTES + AGREE_WITHIN_MINUTES;
        let Some(mut change) = self.identity.begin_own(by, within).await? else {
            return Ok(Linked::NotConfirmed);
        };
        let provider: Option<(Uuid, String)> =
            sqlx::query_as("SELECT id, name FROM sign_in_provider FOR SHARE")
                .fetch_optional(&mut *change)
                .await?;
        let Some((id, name)) = provider else {
            return Ok(Linked::Expired);
        };
        let has_one = sqlx::query("SELECT 1 FROM linked_accounts WHERE user_id = $1")
            .bind(by.user_id)
            .fetch_optional(&mut *change)
            .await?;
        if has_one.is_some() {
            return Ok(Linked::HasOne);
        }
        let found: Option<(String, Option<String>)> = sqlx::query_as(
            "DELETE FROM found_accounts
             WHERE token_hash = $1 AND provider_id = $2 AND purpose = $3 AND expires_at > now()
             RETURNING subject, name",
        )
        .bind(token.hash())
        .bind(id)
        .bind(Purpose::Link(by.id).text())
        .fetch_optional(&mut *change)
        .await?;
        let Some((subject, account)) = found else {
            return Ok(Linked::Expired);
        };
        let linked = sqlx::query(
            "INSERT INTO linked_accounts (provider_id, subject, user_id, name)
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(subject)
        .bind(by.user_id)
        .bind(account)
        .execute(&mut *change)
        .await?;
        if linked.rows_affected() == 0 {
            return Ok(Linked::Taken);
        }
        Entry::new(Action::AccountLinked)
            .by(&by.username)
            .detail(&format!("At {name}"))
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
