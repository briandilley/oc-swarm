//! Where administrators connect a service that people can sign in through, where people come
//! back from it, and where they link their accounts there.

use std::collections::HashSet;

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    response::Redirect,
    routing::{get, post},
};
use axum_extra::extract::cookie::CookieJar;
use serde::{Deserialize, Serialize};
use swarm_protocol::v1::end_terminals::Which;
use uuid::Uuid;

use super::{
    App, Cookies, Problem,
    account::{LINK_INVALID, finish_set_up, user_agent},
    passkeys::EXPIRED,
    request::{Administrator, Body, Sent},
};
use crate::{
    identity::{Chosen, Identity, Invited, SignedIn},
    name::Name,
    sign_in_provider::{
        Certificates, Connected, Removed, Settings, SignInProvider,
        accounts::{Back, Came, FoundAccount, Linked, Page, Question, Returned, Trouble},
        parse_address,
    },
    terminals::Terminals,
    token::Token,
    vault::Secret,
};

/// More than any provider makes.
const LONGEST: usize = 1000;

pub fn router() -> Router<App> {
    Router::new()
        .route(
            "/sign-in-provider",
            get(show).post(connect).patch(change).delete(remove),
        )
        .route("/sign-in/provider/start", post(start_signing_in))
        .route("/confirm/provider/start", post(start_confirming))
        .route("/setup/{link}/provider/start", post(start_setting_up))
        .route("/setup-account", get(found_with_link).post(set_up))
        .route("/linked-account/start", post(start_linking))
        .route("/linked-account", get(found).post(link).delete(unlink))
}

/// Where the provider sends people back to. This changes something although browsers only `GET`
/// it, so it needs a cookie and the `state` that belongs to it. Another site can't know that.
pub fn returning() -> Router<App> {
    Router::new().route("/sign-in/provider", get(returned))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    /// The address to enter at the provider.
    returns_to: String,
    provider: Option<Connected>,
}

async fn show(
    State(provider): State<SignInProvider>,
    Administrator(_): Administrator,
) -> Result<Json<Shown>, Problem> {
    Ok(Json(Shown {
        provider: provider.get().await?,
        returns_to: provider.returns_to,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entered {
    name: String,
    address: String,
    client_id: String,
    /// Empty or missing to keep the saved one.
    client_secret: Option<Secret>,
    /// Empty if browsers accept the provider's. Missing to keep the saved one.
    certificate: Option<String>,
}

impl Entered {
    fn check(self) -> Result<Settings, Problem> {
        let client_id = self.client_id.trim();
        if client_id.is_empty() {
            return Err(Problem::mistake(
                "Enter the client ID, which the provider shows for the swarm.",
            ));
        }
        let secret = self.client_secret.as_ref().map(|one| one.reveal().trim());
        let secret = secret.filter(|secret| !secret.is_empty());
        for (what, text) in [("client ID", Some(client_id)), ("client secret", secret)] {
            let text = text.unwrap_or_default();
            // What the standard allows.
            if text.len() > LONGEST || !text.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
                return Err(Problem::mistake(format!(
                    "That isn't a {what}. Copy it again."
                )));
            }
        }
        let certificates = match self.certificate.as_deref().map(str::trim) {
            None => None,
            Some("") => Some(Certificates::default()),
            Some(text) => Some(Certificates::parse(text).map_err(Problem::mistake)?),
        };
        Ok(Settings {
            name: Name::parse(&self.name).map_err(Problem::mistake)?,
            address: parse_address(&self.address).map_err(Problem::mistake)?,
            client_id: client_id.to_owned(),
            secret: secret.map(Secret::new),
            certificates,
        })
    }
}

async fn connect(
    State(provider): State<SignInProvider>,
    Administrator(by): Administrator,
    Body(entered): Body<Entered>,
) -> Result<StatusCode, Problem> {
    let new = entered.check()?;
    let saved = provider.connect(&by, &new).await?;
    saved.or_problem("sign-in provider", new.name.as_str())
}

async fn change(
    State(provider): State<SignInProvider>,
    Administrator(by): Administrator,
    Body(entered): Body<Entered>,
) -> Result<StatusCode, Problem> {
    let new = entered.check()?;
    let saved = provider.change(&by, &new).await?;
    saved.or_problem("sign-in provider", new.name.as_str())
}

#[derive(Deserialize)]
struct Removal {
    /// Who can't sign in any more afterward, as the page showed it.
    losing: HashSet<Uuid>,
}

async fn remove(
    State(provider): State<SignInProvider>,
    State(terminals): State<Terminals>,
    Administrator(by): Administrator,
    Body(removal): Body<Removal>,
) -> Result<StatusCode, Problem> {
    match provider.remove(&by, removal.losing).await? {
        Removed::Done(ended) => {
            for (person, sign_in) in ended {
                terminals.end_later(person, Which::SignIn(sign_in.to_string()));
            }
            Ok(StatusCode::NO_CONTENT)
        }
        Removed::Missing => Err(Problem::NOT_FOUND),
        Removed::Others => Err(Problem::conflict(
            "Meanwhile, this changed for someone. Look again at who couldn't sign in any more.",
        )),
    }
}

pub const TAKEN: Problem = Problem::new(
    StatusCode::CONFLICT,
    "Someone else here has linked that account. Sign in at the provider with your own, or ask an \
     administrator.",
);
const SILENT: Problem = Problem::new(
    StatusCode::BAD_GATEWAY,
    "The sign-in provider doesn't answer as it should. Try again later, or ask an administrator to \
     look at its page here.",
);

#[derive(Serialize)]
struct SignInAt {
    address: String,
}

async fn start_linking(
    State(provider): State<SignInProvider>,
    State(cookies): State<Cookies>,
    by: SignedIn,
) -> Result<(CookieJar, Json<SignInAt>), Problem> {
    send(cookies, provider.start_linking(&by).await?.or_problem()?)
}

async fn start_signing_in(
    State(provider): State<SignInProvider>,
    State(cookies): State<Cookies>,
) -> Result<(CookieJar, Json<SignInAt>), Problem> {
    let asked = provider.start_signing_in().await?;
    send(cookies, asked.ok_or(Problem::NOT_FOUND)?)
}

/// Only for people, because no provider is there before the first administrator.
async fn start_setting_up(
    State(identity): State<Identity>,
    State(provider): State<SignInProvider>,
    State(cookies): State<Cookies>,
    Path(link): Path<String>,
) -> Result<(CookieJar, Json<SignInAt>), Problem> {
    let link = Token::received(&link);
    let Some(Invited::Person { .. }) = identity.invited(&link).await? else {
        return Err(LINK_INVALID);
    };
    let asked = provider.start_setting_up(&link).await?;
    send(cookies, asked.ok_or(Problem::NOT_FOUND)?)
}

async fn start_confirming(
    State(provider): State<SignInProvider>,
    State(cookies): State<Cookies>,
    by: SignedIn,
) -> Result<(CookieJar, Json<SignInAt>), Problem> {
    let asked = provider.start_confirming(&by).await?;
    send(cookies, asked.ok_or(Problem::NOT_FOUND)?)
}

fn send(
    cookies: Cookies,
    asked: Result<Question, Trouble>,
) -> Result<(CookieJar, Json<SignInAt>), Problem> {
    let Question { token, address } = asked.map_err(|_| SILENT)?;
    let address = address.into();
    Ok((cookies.sent(&token), Json(SignInAt { address })))
}

/// Never shows an error here. The address has a code in it, and people copy the whole address
/// when they ask someone for help.
async fn returned(
    State(provider): State<SignInProvider>,
    State(cookies): State<Cookies>,
    by: Result<SignedIn, Problem>,
    sent: Result<Sent, Problem>,
    headers: HeaderMap,
    answer: Result<Query<Returned>, QueryRejection>,
) -> (CookieJar, Redirect) {
    let by = by.ok();
    let usual = Page::without_question(by.as_ref());
    let expired = Back {
        page: usual,
        outcome: Err(Trouble::Expired),
    };
    let returned = match (sent, answer) {
        (Ok(Sent(token)), Ok(Query(answer))) => {
            let user_agent = user_agent(&headers);
            let returned = provider.returned(by.as_ref(), &token, &answer, &user_agent);
            returned.await
        }
        _ => Ok(expired),
    };
    let (page, what) = match returned {
        Ok(Back { page, outcome }) => {
            let what = match outcome {
                Ok(Came::In(token)) => return (cookies.signed_in(&token), Redirect::to("/")),
                Ok(Came::Confirmed) => "account=confirmed",
                Ok(Came::WithAccount) => "account=found",
                Err(Trouble::Expired) => "problem=expired",
                Err(Trouble::Canceled) => "problem=canceled",
                Err(Trouble::Silent) => "problem=silent",
                Err(Trouble::Wrong) => "problem=wrong",
                Err(Trouble::Closed) => "problem=closed",
                Err(Trouble::Unknown) => "problem=unknown",
                Err(Trouble::Another) => "problem=another",
                Err(Trouble::NotAgain) => "problem=not-again",
            };
            (page, what)
        }
        Err(error) => {
            let error = format!("{error:#}");
            tracing::error!(error, "can't take someone back from the sign-in provider");
            (usual, "problem=unclear")
        }
    };
    // The page explains it.
    let page = match page {
        Page::SignIn => "/sign-in",
        Page::Ways => "/ways-to-sign-in",
        Page::SetUp => "/setup",
    };
    (CookieJar::new(), Redirect::to(&format!("{page}?{what}")))
}

async fn found(
    State(provider): State<SignInProvider>,
    by: SignedIn,
    Sent(token): Sent,
) -> Result<Json<FoundAccount>, Problem> {
    let found = provider.found(&by, &token).await?;
    Ok(Json(found.ok_or(EXPIRED)?))
}

async fn link(
    State(provider): State<SignInProvider>,
    by: SignedIn,
    Sent(token): Sent,
) -> Result<StatusCode, Problem> {
    match provider.link(&by, &token).await? {
        Linked::Done => Ok(StatusCode::NO_CONTENT),
        Linked::NotConfirmed | Linked::Expired => Err(EXPIRED),
        Linked::Taken => Err(TAKEN),
        Linked::HasOne => Err(Problem::conflict(
            "You have already linked an account. Unlink that one first.",
        )),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FoundWithLink {
    /// Who the link is for.
    username: String,
    /// Whether everything that they signed in with before ends.
    starts_over: bool,
    #[serde(flatten)]
    account: FoundAccount,
}

/// The browser doesn't have to know the link any more. The cookie shows that it had one.
async fn found_with_link(
    State(identity): State<Identity>,
    State(provider): State<SignInProvider>,
    Sent(token): Sent,
) -> Result<Json<FoundWithLink>, Problem> {
    let (link, account) = provider.found_with_link(&token).await?.ok_or(EXPIRED)?;
    let invited = identity.invited_with(link).await?;
    let Some(Invited::Person {
        username,
        starts_over,
    }) = invited
    else {
        return Err(LINK_INVALID);
    };
    Ok(Json(FoundWithLink {
        username,
        starts_over,
        account,
    }))
}

async fn set_up(
    State(identity): State<Identity>,
    State(provider): State<SignInProvider>,
    State(cookies): State<Cookies>,
    State(terminals): State<Terminals>,
    headers: HeaderMap,
    Sent(token): Sent,
) -> Result<(CookieJar, StatusCode), Problem> {
    let (link, _) = provider.found_with_link(&token).await?.ok_or(EXPIRED)?;
    let chosen = Chosen::Account(token);
    let user_agent = user_agent(&headers);
    let done = identity.start_over(link, chosen, &user_agent).await?;
    finish_set_up(&identity, &terminals, cookies, done).await
}

async fn unlink(
    State(provider): State<SignInProvider>,
    State(terminals): State<Terminals>,
    by: SignedIn,
) -> Result<StatusCode, Problem> {
    for sign_in in provider.unlink(&by).await?.or_problem()? {
        terminals.end_later(by.user_id, Which::SignIn(sign_in.to_string()));
    }
    Ok(StatusCode::NO_CONTENT)
}
