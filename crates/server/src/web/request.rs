//! Who sent a request, and what is in it.

use axum::{
    Json,
    extract::{FromRequest, FromRequestParts, OptionalFromRequest, Path, Request},
    http::{HeaderMap, header, request::Parts},
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use serde::de::DeserializeOwned;

use super::{App, Problem, passkeys::EXPIRED};
use crate::{
    identity::{SignedIn, passkeys::ANSWER_WITHIN_MINUTES},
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

impl FromRequestParts<App> for SignedIn {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Problem> {
        let device = parts.extensions.get::<FromDevice>().is_some();
        let token = if device {
            bearer(&parts.headers)
        } else {
            let jar = CookieJar::from_headers(&parts.headers);
            let cookie = jar.get(app.cookies.name());
            cookie.map(|cookie| Token::received(cookie.value()))
        };
        app.identity
            .signed_in(&token.ok_or(Problem::SIGN_IN)?, device)
            .await?
            .ok_or(Problem::SIGN_IN)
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

/// A JSON body.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = Problem;

    async fn from_request(request: Request, state: &S) -> Result<Self, Problem> {
        match <Json<T> as FromRequest<S>>::from_request(request, state).await {
            Ok(Json(body)) => Ok(Self(body)),
            Err(_) => Err(Problem::mistake(
                "The server didn't understand that request.",
            )),
        }
    }
}

/// Nothing if the request has no body. A wrong one is still a mistake.
impl<T: DeserializeOwned, S: Send + Sync> OptionalFromRequest<S> for Body<T> {
    type Rejection = Problem;

    async fn from_request(request: Request, state: &S) -> Result<Option<Self>, Problem> {
        if !request.headers().contains_key(header::CONTENT_TYPE) {
            return Ok(None);
        }
        let body = <Self as FromRequest<S>>::from_request(request, state).await?;
        Ok(Some(body))
    }
}

/// The IDs in a path. Anything else can't exist.
pub struct Ids<T>(pub T);

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for Ids<T> {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Problem> {
        match Path::from_request_parts(parts, state).await {
            Ok(Path(ids)) => Ok(Self(ids)),
            Err(_) => Err(Problem::NOT_FOUND),
        }
    }
}
