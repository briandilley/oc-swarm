//! Who sent a request, and what is in it.

use axum::{
    Json,
    body::Bytes,
    extract::{FromRequest, FromRequestParts, OptionalFromRequest, Path, Request},
    http::{HeaderMap, StatusCode, header, request::Parts},
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use serde::de::DeserializeOwned;
use uuid::Uuid;

use super::{App, Problem, passkeys::EXPIRED};
use crate::{
    identity::{Kind, SignedIn, passkeys::ANSWER_WITHIN_MINUTES},
    plans::{OnComputer, one_each},
    sign_in_provider::accounts,
    token::Token,
};

#[derive(Clone, Copy)]
pub struct Cookies {
    pub secure: bool,
}

impl Cookies {
    /// The names of all of them with HTTPS.
    pub const SECURE: [&str; 3] = ["__Host-sign-in", "__Host-passkey", "__Host-provider"];

    /// The prefix makes browsers refuse a cookie set by another subdomain.
    fn name(self) -> &'static str {
        if self.secure {
            Self::SECURE[0]
        } else {
            "sign-in"
        }
    }

    fn cookie(self, value: String) -> Cookie<'static> {
        Cookie::build((self.name(), value))
            .path("/")
            .http_only(true)
            .secure(self.secure)
            .same_site(SameSite::Lax)
            .build()
    }

    pub fn signed_in(self, token: &Token) -> CookieJar {
        let mut cookie = self.cookie(token.reveal().to_owned());
        cookie.set_max_age(time::Duration::days(30));
        CookieJar::new().add(cookie)
    }

    /// For the browser that a passkey was asked of. No other site can make it send this.
    pub fn asked(self, token: &Token) -> CookieJar {
        let mut cookie = self.cookie(token.reveal().to_owned());
        cookie.set_name(self.asked_name());
        cookie.set_same_site(SameSite::Strict);
        let minutes = i64::from(ANSWER_WITHIN_MINUTES);
        cookie.set_max_age(time::Duration::minutes(minutes));
        CookieJar::new().add(cookie)
    }

    fn asked_name(self) -> &'static str {
        if self.secure {
            Self::SECURE[1]
        } else {
            "passkey"
        }
    }

    /// For the browser that was sent to the sign-in provider. It has to arrive when that sends
    /// the browser back, so it can't be as strict. It is worth nothing without the provider's
    /// answer.
    pub fn sent(self, token: &Token) -> CookieJar {
        let mut cookie = self.cookie(token.reveal().to_owned());
        cookie.set_name(self.sent_name());
        // Until the person has also said that it's the right account.
        let minutes = i64::from(2 * accounts::ANSWER_WITHIN_MINUTES);
        cookie.set_max_age(time::Duration::minutes(minutes));
        CookieJar::new().add(cookie)
    }

    fn sent_name(self) -> &'static str {
        if self.secure {
            Self::SECURE[2]
        } else {
            "provider"
        }
    }

    pub fn signed_out(self) -> CookieJar {
        let mut cookie = self.cookie(String::new());
        cookie.make_removal();
        CookieJar::new().add(cookie)
    }
}

/// Marks the requests that come from a device instead of a browser. Only those are
/// checked for a token in the `Authorization` header, and only the others for a cookie.
#[derive(Clone, Copy)]
pub struct FromDevice;

/// Marks what a device can only do since its owner agreed that it uses their accounts at GitHub. Browsers always can.
#[derive(Clone, Copy)]
pub struct NeedsGitHub;

/// The same for the names of all repositories that those accounts reach.
#[derive(Clone, Copy)]
pub struct NeedsRepositories;

/// Marks the requests of the OpenCode that serves a person's phones. The server knows whose it is
/// from the connection, so there is no token, and nothing in the request counts.
#[derive(Clone, Copy)]
pub struct PhonesOf(pub Uuid);

impl FromRequestParts<App> for SignedIn {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Problem> {
        if let Some(PhonesOf(person)) = parts.extensions.get() {
            let by = app.identity.with_a_phone(*person).await?;
            return by.ok_or(Problem::SIGN_IN);
        }
        let (kind, token) = if parts.extensions.get::<FromDevice>().is_some() {
            (Kind::Device, bearer(&parts.headers))
        } else {
            let jar = CookieJar::from_headers(&parts.headers);
            let cookie = jar.get(app.cookies.name());
            let token = cookie.map(|cookie| Token::received(cookie.value()));
            (Kind::Browser, token)
        };
        let token = token.ok_or(Problem::SIGN_IN)?;
        let by = app.identity.signed_in(&token, kind).await?;
        let by = by.ok_or(Problem::SIGN_IN)?;
        let needs_github = parts.extensions.get::<NeedsGitHub>().is_some();
        if needs_github && !app.devices.may_use_github(&by).await? {
            return Err(Problem::APPROVE_FOR_GITHUB);
        }
        let needs_names = parts.extensions.get::<NeedsRepositories>().is_some();
        if needs_names && !app.devices.may_list_repositories(&by).await? {
            return Err(Problem::APPROVE_FOR_REPOSITORIES);
        }
        Ok(by)
    }
}

/// Proves that this is the browser that a passkey was asked of.
pub struct Asked(pub Token);

impl FromRequestParts<App> for Asked {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Problem> {
        let jar = CookieJar::from_headers(&parts.headers);
        let cookie = jar.get(app.cookies.asked_name()).ok_or(EXPIRED)?;
        Ok(Self(Token::received(cookie.value())))
    }
}

/// Proves that this is the browser that was sent to the sign-in provider.
pub struct Sent(pub Token);

impl FromRequestParts<App> for Sent {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Problem> {
        let jar = CookieJar::from_headers(&parts.headers);
        let cookie = jar.get(app.cookies.sent_name()).ok_or(EXPIRED)?;
        Ok(Self(Token::received(cookie.value())))
    }
}

fn bearer(headers: &HeaderMap) -> Option<Token> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    value.strip_prefix("Bearer ").map(Token::received)
}

/// Every route that manages the swarm asks for this.
pub struct Administrator(pub SignedIn);

impl FromRequestParts<App> for Administrator {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Problem> {
        let signed_in = SignedIn::from_request_parts(parts, app).await?;
        if signed_in.administrator {
            Ok(Self(signed_in))
        } else {
            Err(Problem::NOT_ALLOWED)
        }
    }
}

/// Someone who may add model servers, which administrators always may.
pub struct ModelAdder(pub SignedIn);

impl FromRequestParts<App> for ModelAdder {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Problem> {
        let signed_in = SignedIn::from_request_parts(parts, app).await?;
        if signed_in.may_add_models {
            Ok(Self(signed_in))
        } else {
            Err(Problem::MAY_NOT_ADD_MODELS)
        }
    }
}

const UNCLEAR: Problem = Problem::new(
    StatusCode::UNPROCESSABLE_ENTITY,
    "The server didn't understand that request.",
);

/// A JSON body.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = Problem;

    async fn from_request(request: Request, state: &S) -> Result<Self, Problem> {
        match <Json<T> as FromRequest<S>>::from_request(request, state).await {
            Ok(Json(body)) => Ok(Self(body)),
            Err(_) => Err(UNCLEAR),
        }
    }
}

/// Nothing if the request has no body, also if it says that it has one, as some programs do. A wrong
/// one is still a mistake.
impl<T: DeserializeOwned, S: Send + Sync> OptionalFromRequest<S> for Body<T> {
    type Rejection = Problem;

    async fn from_request(request: Request, state: &S) -> Result<Option<Self>, Problem> {
        if !request.headers().contains_key(header::CONTENT_TYPE) {
            return Ok(None);
        }
        let (parts, body) = request.into_parts();
        let body = Request::from_parts(parts.clone(), body);
        // This way it is never longer than the route allows.
        let body = Bytes::from_request(body, state)
            .await
            .map_err(|_| UNCLEAR)?;
        if body.is_empty() {
            return Ok(None);
        }
        let request = Request::from_parts(parts, body.into());
        let body = <Self as FromRequest<S>>::from_request(request, state).await?;
        Ok(Some(body))
    }
}

/// Whose plans of AI services a request is about: the person's own, or those of one of their bots.
pub trait Whose: FromRequestParts<App, Rejection = Problem> + Send + 'static {
    /// Along with the person's sign-in, so that everything ends with it.
    fn signed_in(self) -> SignedIn;
}

impl Whose for SignedIn {
    fn signed_in(self) -> SignedIn {
        self
    }
}

/// The IDs in a path. Anything else can't exist.
pub struct Ids<T>(pub T);

/// Which computer is meant, for what someone can have on several. They only know their machines
/// there. Not needed if there is only one.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct At {
    pub machine_id: Option<Uuid>,
}

/// Which login of a plan ends. Someone who only cancels never means one that anybody used.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Leaving {
    pub machine_id: Option<Uuid>,
    #[serde(default)]
    pub if_unused: bool,
}

/// How to list plans. Pages and devices from before they could have a login on several computers
/// don't ask for this, and get one entry for each plan.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    #[serde(default)]
    by_computer: bool,
}

impl Listed {
    pub fn of<T: OnComputer>(&self, logins: Vec<T>) -> Vec<T> {
        if self.by_computer {
            logins
        } else {
            one_each(logins)
        }
    }
}

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for Ids<T> {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Problem> {
        match Path::from_request_parts(parts, state).await {
            Ok(Path(ids)) => Ok(Self(ids)),
            Err(_) => Err(Problem::NOT_FOUND),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    async fn read(kind: Option<&str>, body: &'static str) -> Result<Option<Value>, StatusCode> {
        let mut request = Request::builder();
        if let Some(kind) = kind {
            request = request.header(header::CONTENT_TYPE, kind);
        }
        let request = request.body(body.into()).unwrap();
        let found = <Body<Value> as OptionalFromRequest<()>>::from_request(request, &()).await;
        found
            .map(|body| body.map(|Body(body)| body))
            .map_err(|problem| axum::response::IntoResponse::into_response(problem).status())
    }

    #[tokio::test]
    async fn only_a_body_that_is_there_can_be_wrong() {
        let json = Some("application/json");
        assert_eq!(read(None, "").await, Ok(None));
        assert_eq!(read(json, "").await, Ok(None));
        let told = json!({ "byAgent": true });
        assert_eq!(read(json, r#"{"byAgent":true}"#).await, Ok(Some(told)));
        for (kind, body) in [(json, "{"), (Some("text/plain"), "{}")] {
            let wrong = Err(StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(read(kind, body).await, wrong, "{body}");
        }
    }
}
