//! Who sent a request, and what is in it.

use axum::{
    Json,
    extract::{FromRequest, FromRequestParts, Path, Request},
    http::request::Parts,
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use serde::de::DeserializeOwned;

use super::{App, Problem};
use crate::{identity::SignedIn, token::Token};

#[derive(Clone, Copy)]
pub struct Cookies {
    pub secure: bool,
}

impl Cookies {
    /// The prefix makes browsers refuse a cookie set by another subdomain.
    fn name(self) -> &'static str {
        if self.secure {
            "__Host-sign-in"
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

    pub fn signed_out(self) -> CookieJar {
        let mut cookie = self.cookie(String::new());
        cookie.make_removal();
        CookieJar::new().add(cookie)
    }
}

impl FromRequestParts<App> for SignedIn {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Problem> {
        let jar = CookieJar::from_headers(&parts.headers);
        let cookie = jar.get(app.cookies.name()).ok_or(Problem::SIGN_IN)?;
        let token = Token::received(cookie.value());
        app.identity
            .signed_in(&token)
            .await?
            .ok_or(Problem::SIGN_IN)
    }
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

/// A JSON body.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = Problem;

    async fn from_request(request: Request, state: &S) -> Result<Self, Problem> {
        match Json::from_request(request, state).await {
            Ok(Json(body)) => Ok(Self(body)),
            Err(_) => Err(Problem::mistake(
                "The server didn't understand that request.",
            )),
        }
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
