//! Signing in, and what people can see of their own account.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{delete, get, post},
};
use axum_extra::extract::cookie::CookieJar;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use swarm_protocol::v1::end_terminals::Which;
use time::OffsetDateTime;
use uuid::Uuid;
use webauthn_rs::prelude::PublicKeyCredential;

use super::{
    Address, App, Cookies, Problem,
    passkeys::{EXPIRED, NO_PASSKEYS, asked},
    request::{Administrator, Asked, Body, Ids},
};
use crate::{
    audit::{self, Event},
    backup::{self, CLOSED},
    database::Database,
    hosts::Hosts,
    identity::{Attempt, Identity, Invited, SetUp, SignInSummary, SignedIn, parse_username},
    password::Password,
    sharing::Sharing,
    terminals::Terminals,
    token::Token,
};

pub const USERNAME_RULES: &str =
    "Start the username with a letter, and use only letters, numbers and hyphens, up to 32.";
const LINK_INVALID: Problem = Problem::new(
    StatusCode::NOT_FOUND,
    "This link is wrong, already used or too old. If you've used it, sign in. Otherwise, ask an \
     administrator for a new one. If the server isn't set up yet, restart it to print another.",
);

pub fn router() -> Router<App> {
    Router::new()
        .route("/status", get(status))
        .route("/open", post(open))
        .route("/setup/{link}", get(invited).post(set_up))
        .route("/sign-in", post(sign_in))
        .route("/sign-in/passkey/start", post(ask_to_sign_in))
        .route("/sign-in/passkey", post(sign_in_with_passkey))
        .route("/sign-out", post(sign_out))
        .route("/sign-ins", get(sign_ins))
        .route("/sign-ins/{id}", delete(end_sign_in))
        .route("/audit", get(audit_log))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    /// Whether an administrator exists yet.
    set_up: bool,
    /// What to recognize this server by, if browsers don't know its certificate.
    fingerprint: Option<String>,
    /// The only address where passkeys work, if there is one.
    passkeys_at: Option<String>,
    /// Whether only administrators can sign in, because the server was restored.
    closed: bool,
    /// When that backup was made. Only administrators need to know.
    #[serde(with = "time::serde::rfc3339::option")]
    backup_made_at: Option<OffsetDateTime>,
    user: Option<User>,
}

#[derive(Serialize)]
struct User {
    username: String,
    administrator: bool,
}

async fn status(
    State(identity): State<Identity>,
    State(address): State<Address>,
    State(database): State<Database>,
    signed_in: Result<SignedIn, Problem>,
) -> Result<Json<Status>, Problem> {
    let closed_for = backup::closed_for(&database.pool).await?;
    let administrator = signed_in.as_ref().is_ok_and(|by| by.administrator);
    Ok(Json(Status {
        closed: closed_for.is_some(),
        backup_made_at: closed_for.filter(|_| administrator),
        set_up: identity.is_set_up().await?,
        fingerprint: address.fingerprint,
        passkeys_at: identity.passkeys.map(|passkeys| passkeys.address),
        user: signed_in.ok().map(|signed_in| User {
            username: signed_in.username,
            administrator: signed_in.administrator,
        }),
    }))
}

async fn open(
    State(database): State<Database>,
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
) -> Result<StatusCode, Problem> {
    backup::open(&database.pool, &hosts, &by).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct Invitation {
    /// Missing for the first administrator, who chooses one.
    username: Option<String>,
}

async fn invited(
    State(identity): State<Identity>,
    Path(link): Path<String>,
) -> Result<Json<Invitation>, Problem> {
    let invited = identity.invited(&Token::received(&link)).await?;
    let username = match invited.ok_or(LINK_INVALID)? {
        Invited::FirstAdministrator => None,
        Invited::Person(username) => Some(username),
    };
    Ok(Json(Invitation { username }))
}

#[derive(Deserialize)]
struct Chosen {
    /// Only the first administrator chooses one.
    #[serde(default)]
    username: String,
    password: Password,
}

async fn set_up(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    State(terminals): State<Terminals>,
    Path(link): Path<String>,
    headers: HeaderMap,
    Body(chosen): Body<Chosen>,
) -> Result<(CookieJar, StatusCode), Problem> {
    let link = Token::received(&link);
    // Checked again later. This keeps strangers from making us hash passwords.
    let invited = identity.invited(&link).await?.ok_or(LINK_INVALID)?;
    if let Some(mistake) = chosen.password.problem() {
        return Err(Problem::mistake(mistake));
    }
    let user_agent = user_agent(&headers);
    let token = match invited {
        Invited::Person(_) => {
            let token = identity
                .choose_password(&link, chosen.password, &user_agent)
                .await?
                .ok_or(LINK_INVALID)?;
            // Whoever knew the old one may have left something running.
            if let Some(person) = identity.signed_in(&token, false).await? {
                terminals.end_later(person.user_id, Which::All(true));
            }
            token
        }
        Invited::FirstAdministrator => {
            let username =
                parse_username(&chosen.username).ok_or(Problem::mistake(USERNAME_RULES))?;
            match identity
                .set_up(&link, &username, chosen.password, &user_agent)
                .await?
            {
                SetUp::Done(token) => token,
                SetUp::LinkInvalid => return Err(LINK_INVALID),
                SetUp::UsernameTaken => {
                    return Err(Problem::mistake("That username is taken."));
                }
            }
        }
    };
    Ok((cookies.signed_in(&token), StatusCode::NO_CONTENT))
}

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: Password,
}

async fn sign_in(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    headers: HeaderMap,
    Body(credentials): Body<Credentials>,
) -> Result<(CookieJar, StatusCode), Problem> {
    let attempt = match parse_username(&credentials.username) {
        Some(username) => {
            identity
                .sign_in(&username, credentials.password, &user_agent(&headers))
                .await?
        }
        None => {
            identity.record_failure("", false).await?;
            Attempt::Wrong
        }
    };
    let wrong = Problem::new(
        StatusCode::UNAUTHORIZED,
        "That username and password don't match.",
    );
    let token = or_problem(attempt, wrong)?;
    Ok((cookies.signed_in(&token), StatusCode::NO_CONTENT))
}

pub fn or_problem<T>(attempt: Attempt<T>, wrong: Problem) -> Result<T, Problem> {
    match attempt {
        Attempt::Done(done) => Ok(done),
        Attempt::Wrong => Err(wrong),
        Attempt::Closed => Err(Problem::new(StatusCode::FORBIDDEN, CLOSED)),
        Attempt::TooManyAttempts => Err(Problem::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many attempts. Wait a minute, then try again.",
        )),
        Attempt::Expired => Err(EXPIRED),
    }
}

/// The same for everyone, whether or not they have a passkey.
async fn ask_to_sign_in(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
) -> Result<(CookieJar, Json<Value>), Problem> {
    let question = identity.ask_to_sign_in().await?.ok_or(NO_PASSKEYS)?;
    Ok(asked(cookies, question))
}

async fn sign_in_with_passkey(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    headers: HeaderMap,
    Asked(token): Asked,
    Body(answer): Body<PublicKeyCredential>,
) -> Result<(CookieJar, StatusCode), Problem> {
    let user_agent = user_agent(&headers);
    let attempt = identity
        .sign_in_with_passkey(&token, &answer, &user_agent)
        .await?;
    let wrong = Problem::new(
        StatusCode::UNAUTHORIZED,
        "This server doesn't accept that passkey. Use another way to sign in, or ask an \
         administrator for a new link.",
    );
    let token = or_problem(attempt, wrong)?;
    Ok((cookies.signed_in(&token), StatusCode::NO_CONTENT))
}

fn user_agent(headers: &HeaderMap) -> String {
    let text = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    text.chars().take(300).collect()
}

async fn sign_out(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    State(terminals): State<Terminals>,
    by: SignedIn,
) -> Result<impl IntoResponse, Problem> {
    identity.end_sign_in(&by, by.id).await?;
    terminals.end_later(by.user_id, Which::SignIn(by.id.to_string()));
    Ok((cookies.signed_out(), StatusCode::NO_CONTENT))
}

#[derive(Serialize)]
struct SignInView {
    /// The browser asking.
    current: bool,
    #[serde(flatten)]
    summary: SignInSummary,
}

async fn sign_ins(
    State(identity): State<Identity>,
    by: SignedIn,
) -> Result<Json<Vec<SignInView>>, Problem> {
    let all = identity.sign_ins(&by).await?;
    let view = |summary: SignInSummary| SignInView {
        current: summary.id == by.id,
        summary,
    };
    Ok(Json(all.into_iter().map(view).collect()))
}

async fn end_sign_in(
    State(identity): State<Identity>,
    State(terminals): State<Terminals>,
    State(sharing): State<Sharing>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    identity.end_sign_in(&by, id).await?;
    terminals.end_later(by.user_id, Which::SignIn(id.to_string()));
    sharing.forget(by.user_id, id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Older {
    before: Option<i64>,
}

#[derive(Serialize)]
struct AuditPage {
    events: Vec<EventView>,
    more: bool,
}

#[derive(Serialize)]
struct EventView {
    label: String,
    #[serde(flatten)]
    event: Event,
}

async fn audit_log(
    State(database): State<Database>,
    Administrator(_): Administrator,
    Query(older): Query<Older>,
) -> Result<Json<AuditPage>, Problem> {
    let mut events = audit::list(&database.pool, older.before).await?;
    let more = events.len() > audit::PAGE_SIZE;
    events.truncate(audit::PAGE_SIZE);
    let view = |event: Event| EventView {
        label: event.label().to_owned(),
        event,
    };
    Ok(Json(AuditPage {
        events: events.into_iter().map(view).collect(),
        more,
    }))
}
