//! What the server asks browsers to sign with a passkey, and whether an answer is right. The
//! library `webauthn-rs` does the checking: who asked, for which address, whether the person
//! unlocked the passkey, the signature and the counter.

use std::{sync::Arc, time::Duration};

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, types::Json};
use url::Url;
use uuid::Uuid;
use webauthn_rs::prelude::{
    DiscoverableAuthentication, Passkey, PasskeyRegistration, PublicKeyCredential,
    RegisterPublicKeyCredential, Webauthn, WebauthnBuilder, WebauthnError,
};

use crate::{name::Name, token::Token};

pub const ANSWER_WITHIN_MINUTES: u32 = 5;
/// Anyone who reaches the server can ask, so this keeps them from filling the database.
const MOST_WAITING: i64 = 1000;

/// Everything about passkeys at the one address where they work.
#[derive(Clone)]
pub struct Passkeys {
    pool: PgPool,
    webauthn: Arc<Webauthn>,
    /// What they belong to.
    pub name: String,
    /// Where people have to open the server to use one.
    pub address: String,
}

/// What an answer is for. It counts for nothing else.
#[derive(Clone, Copy)]
pub enum Purpose<'a> {
    SignIn,
    /// Who is still there, in this sign-in.
    Confirm(Uuid),
    /// In this sign-in.
    Add(Uuid),
    /// With this link.
    SetUp(&'a Token),
}

impl Purpose<'_> {
    fn text(self) -> String {
        match self {
            Self::SignIn => "sign-in".into(),
            Self::Confirm(sign_in) => format!("confirm {sign_in}"),
            Self::Add(sign_in) => format!("add {sign_in}"),
            Self::SetUp(link) => format!("set-up {}", BASE64_URL_SAFE_NO_PAD.encode(link.hash())),
        }
    }
}

/// What to show the browser, and the token that proves later that it's the same one.
pub struct Question {
    pub token: Token,
    pub options: Value,
}

pub enum Answer<T> {
    Right(T),
    Wrong,
    /// Already used, too old, or from another browser.
    Expired,
}

/// Why an answer with a known passkey isn't right.
pub enum Refusal {
    Wrong,
    /// Someone else may have the same passkey.
    Copied,
}

/// Whose passkey it will be.
#[derive(Serialize, Deserialize)]
pub struct Owner {
    pub id: Uuid,
    pub username: String,
}

#[derive(Serialize, Deserialize)]
struct Adding {
    owner: Owner,
    state: PasskeyRegistration,
}

/// One that was checked, but isn't saved yet.
pub struct NewPasskey {
    pub owner: Owner,
    credential: Passkey,
}

impl Passkeys {
    /// Returns nothing if browsers wouldn't allow any there. They need a name, because a passkey
    /// belongs to one, and a certificate that they trust. A page can't tell whether they trust
    /// the one that the server makes itself, and that is replaced from time to time. So it never
    /// counts.
    pub fn at(pool: PgPool, url: &Url, own_certificate: bool) -> anyhow::Result<Option<Self>> {
        let Some(name) = url.domain() else {
            return Ok(None);
        };
        let allowed = match url.scheme() {
            "https" => !own_certificate,
            _ => name == "localhost",
        };
        if !allowed {
            return Ok(None);
        }
        let webauthn = WebauthnBuilder::new(name, url)?
            .rp_name("OpenCode Swarm")
            .timeout(Duration::from_secs(u64::from(ANSWER_WITHIN_MINUTES) * 60))
            .build()?;
        Ok(Some(Self {
            pool,
            webauthn: Arc::new(webauthn),
            name: name.to_owned(),
            address: url.origin().ascii_serialization(),
        }))
    }

    /// Asks a browser to make a passkey, on a device that has none of the `known` ones.
    pub async fn ask_for_new(
        &self,
        purpose: Purpose<'_>,
        owner: Owner,
        known: Vec<Vec<u8>>,
    ) -> anyhow::Result<Question> {
        let (options, state) = self.webauthn.start_passkey_registration(
            owner.id,
            &owner.username,
            &owner.username,
            Some(known),
        )?;
        let mut options = serde_json::to_value(options)?["publicKey"].take();
        // The device keeps it together with the username, so that nobody has to type that.
        let selection = &mut options["authenticatorSelection"];
        selection["residentKey"] = json!("required");
        selection["requireResidentKey"] = json!(true);
        let token = self.keep(purpose, &Adding { owner, state }).await?;
        Ok(Question { token, options })
    }

    pub async fn check_new(
        &self,
        purpose: Purpose<'_>,
        token: &Token,
        answer: &RegisterPublicKeyCredential,
    ) -> anyhow::Result<Answer<NewPasskey>> {
        let Some(Adding { owner, state }) = self.take(purpose, token).await? else {
            return Ok(Answer::Expired);
        };
        Ok(
            match self.webauthn.finish_passkey_registration(answer, &state) {
                Ok(credential) => Answer::Right(NewPasskey { owner, credential }),
                Err(error) => {
                    tracing::info!(%error, "refused a new passkey");
                    Answer::Wrong
                }
            },
        )
    }

    /// Returns false if someone already has it.
    pub async fn save(
        &self,
        change: &mut PgConnection,
        new: &NewPasskey,
        name: &Name,
    ) -> sqlx::Result<bool> {
        let saved = sqlx::query(
            "INSERT INTO passkeys (user_id, name, server_name, credential_id, credential)
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
        )
        .bind(new.owner.id)
        .bind(name.as_str())
        .bind(&self.name)
        .bind(new.credential.cred_id())
        .bind(Json(&new.credential))
        .execute(change)
        .await?;
        Ok(saved.rows_affected() == 1)
    }

    /// Asks a browser who is there. Without a list of what they have, this is the same for
    /// everyone, so it tells nobody who has a passkey.
    pub async fn ask(&self, purpose: Purpose<'_>, theirs: &[Vec<u8>]) -> anyhow::Result<Question> {
        let (options, state) = self.webauthn.start_discoverable_authentication()?;
        let mut options = serde_json::to_value(options)?["publicKey"].take();
        let theirs = theirs.iter().map(|id| {
            let id = BASE64_URL_SAFE_NO_PAD.encode(id);
            json!({ "type": "public-key", "id": id })
        });
        options["allowCredentials"] = theirs.collect();
        let token = self.keep(purpose, &state).await?;
        Ok(Question { token, options })
    }

    pub async fn take_question(
        &self,
        purpose: Purpose<'_>,
        token: &Token,
    ) -> sqlx::Result<Option<DiscoverableAuthentication>> {
        self.take(purpose, token).await
    }

    /// Checks an answer with a passkey whose owner's row this change holds, and saves how often
    /// it was used. A lower number than last time means that there is a copy of it.
    pub async fn check(
        &self,
        change: &mut PgConnection,
        id: Uuid,
        question: DiscoverableAuthentication,
        answer: &PublicKeyCredential,
    ) -> sqlx::Result<Result<(), Refusal>> {
        let found: Option<(Uuid, Json<Passkey>)> =
            sqlx::query_as("SELECT user_id, credential FROM passkeys WHERE id = $1")
                .bind(id)
                .fetch_optional(&mut *change)
                .await?;
        let Some((owner, Json(mut passkey))) = found else {
            return Ok(Err(Refusal::Wrong));
        };
        // Devices may leave this out if they were asked for certain passkeys.
        let named = answer.get_user_unique_id();
        if named.is_some_and(|named| named != owner.as_bytes()) {
            return Ok(Err(Refusal::Wrong));
        }
        let checked = self
            .webauthn
            .finish_discoverable_authentication_v2(answer, question, &passkey);
        let result = match checked {
            Ok(result) => result,
            Err(WebauthnError::CredentialPossibleCompromise) => {
                return Ok(Err(Refusal::Copied));
            }
            Err(error) => {
                tracing::info!(%error, "refused a passkey");
                return Ok(Err(Refusal::Wrong));
            }
        };
        passkey.update_credential(&result);
        sqlx::query("UPDATE passkeys SET credential = $2, last_used_at = now() WHERE id = $1")
            .bind(id)
            .bind(Json(&passkey))
            .execute(change)
            .await?;
        Ok(Ok(()))
    }

    async fn keep(&self, purpose: Purpose<'_>, state: &impl Serialize) -> anyhow::Result<Token> {
        let token = Token::new();
        // Making room instead of refusing means a flood can't keep people out for long.
        sqlx::query(
            "DELETE FROM passkey_questions WHERE expires_at <= now() OR token_hash IN
                 (SELECT token_hash FROM passkey_questions WHERE purpose = 'sign-in'
                  ORDER BY created_at DESC OFFSET $1)",
        )
        .bind(MOST_WAITING - 1)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "INSERT INTO passkey_questions (token_hash, purpose, state, expires_at)
             VALUES ($1, $2, $3, now() + $4 * interval '1 minute')",
        )
        .bind(token.hash())
        .bind(purpose.text())
        .bind(Json(state))
        .bind(f64::from(ANSWER_WITHIN_MINUTES))
        .execute(&self.pool)
        .await?;
        Ok(token)
    }

    /// Uses up the question at once, also if the answer turns out to be wrong.
    async fn take<T: DeserializeOwned + Send + Unpin + 'static>(
        &self,
        purpose: Purpose<'_>,
        token: &Token,
    ) -> sqlx::Result<Option<T>> {
        let state: Option<Json<T>> = sqlx::query_scalar(
            "DELETE FROM passkey_questions
             WHERE token_hash = $1 AND purpose = $2 AND expires_at > now() RETURNING state",
        )
        .bind(token.hash())
        .bind(purpose.text())
        .fetch_optional(&self.pool)
        .await?;
        Ok(state.map(|Json(state)| state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn work_only_with_a_name_and_a_trusted_certificate() {
        let pool = PgPool::connect_lazy("postgres://nobody@localhost/none").unwrap();
        for (url, own_certificate, works) in [
            ("https://swarm.example", false, true),
            ("https://home-server.local:8080", false, true),
            ("http://localhost:8080", false, true),
            // Browsers never see that certificate there.
            ("http://localhost:8080", true, true),
            ("https://swarm.example", true, false),
            ("https://localhost:8080", true, false),
            ("https://192.168.1.10:8080", true, false),
            ("https://192.168.1.10:8080", false, false),
            ("https://[fd00::1]:8080", false, false),
            ("http://127.0.0.1:8080", false, false),
        ] {
            let url = Url::parse(url).unwrap();
            let found = Passkeys::at(pool.clone(), &url, own_certificate).unwrap();
            assert_eq!(found.is_some(), works, "{url} {own_certificate}");
        }
    }
}
