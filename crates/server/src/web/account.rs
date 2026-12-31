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
    passkeys::{self, EXPIRED, NO_PASSKEYS, asked},
    request::{Administrator, Asked, Body, Ids},
    sign_in_provider,
};
use crate::{
    audit::{self, Event},
    backup::{self, CLOSED},
    bots::Bots,
    database::Database,
    hosts::Hosts,
    identity::{
        Attempt, Chosen, Identity, Invited, Kind, SetUp, SignInSummary, SignedIn, parse_username,
    },
    name::Name,
    password::Password,
    phones::Phones,
    settings::VERSION,
    sharing::Sharing,
    sign_in_provider::SignInProvider,
    terminals::Terminals,
    token::Token,
};

pub const USERNAME_RULES: &str =
    "Start the username with a letter, and use only letters, numbers and hyphens, up to 32.";
pub const LINK_INVALID: Problem = Problem::new(
    StatusCode::NOT_FOUND,
    "This link is wrong, already used or too old. If you've used it, sign in. Otherwise, ask an \
     administrator for a new one. If the server isn't set up yet, restart it to print another.",
);

pub fn router() -> Router<App> {
    Router::new()
        .route("/status", get(status))
        .route("/open", post(open))
        .route("/setup/{link}", get(invited).post(set_up))
        .route("/setup/{link}/passkey/start", post(ask_with_link))
        .route("/setup/{link}/passkey", post(set_up_with_passkey))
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
    /// Where people can sign in instead of here, if an administrator connected one.
    sign_in_provider: Option<Offered>,
    /// Whether people can add phones. Left out if not, because most installations don't have that.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    phones: bool,
    /// Whether only administrators can sign in, because the server was restored.
    closed: bool,
    /// When that backup was made. Only administrators need to know.
    #[serde(with = "time::serde::rfc3339::option")]
    backup_made_at: Option<OffsetDateTime>,
    /// Which version of the swarm runs here. Only for people who are signed in, because others could
    /// look up what is wrong with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'static str>,
    user: Option<User>,
}

#[derive(Serialize)]
struct Offered {
    name: String,
    /// The only address of this server where that works.
    at: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct User {
    username: String,
    administrator: bool,
    may_add_models: bool,
    /// Whether they may have bots, or have one.
    bots: bool,
}

async fn status(
    State(identity): State<Identity>,
    State(address): State<Address>,
    State(database): State<Database>,
    State(provider): State<SignInProvider>,
    State(phones): State<Option<Phones>>,
    State(bots): State<Bots>,
    signed_in: Result<SignedIn, Problem>,
) -> Result<Json<Status>, Problem> {
    let closed_for = backup::closed_for(&database.pool).await?;
    let administrator = signed_in.as_ref().is_ok_and(|by| by.administrator);
    let version = signed_in.is_ok().then_some(VERSION);
    let user = match signed_in {
        Ok(signed_in) => Some(User {
            bots: bots.shows_bots_to(&signed_in).await?,
            username: signed_in.username,
            administrator: signed_in.administrator,
            may_add_models: signed_in.may_add_models,
        }),
        Err(_) => None,
    };
    Ok(Json(Status {
        phones: phones.is_some(),
        closed: closed_for.is_some(),
        backup_made_at: closed_for.filter(|_| administrator),
        version,
        set_up: identity.is_set_up().await?,
        fingerprint: address.fingerprint,
        passkeys_at: identity.passkeys.map(|passkeys| passkeys.address),
        sign_in_provider: provider.offered().await?.map(|name| Offered {
            name,
            at: provider.at(),
        }),
        user,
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
#[serde(rename_all = "camelCase")]
struct Invitation {
    /// Missing for the first administrator, who chooses one.
    username: Option<String>,
    /// Whether everything that they signed in with before ends.
    starts_over: bool,
}

async fn invited(
    State(identity): State<Identity>,
    Path(link): Path<String>,
) -> Result<Json<Invitation>, Problem> {
    let invited = identity.invited(&Token::received(&link)).await?;
    Ok(Json(match invited.ok_or(LINK_INVALID)? {
        Invited::FirstAdministrator => Invitation {
            username: None,
            starts_over: false,
        },
        Invited::Person {
            username,
            starts_over,
        } => Invitation {
            username: Some(username),
            starts_over,
        },
    }))
}

#[derive(Deserialize)]
struct NewPassword {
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
    Body(new): Body<NewPassword>,
) -> Result<(CookieJar, StatusCode), Problem> {
    let link = Token::received(&link);
    // Checked again later. This keeps strangers from making us hash passwords.
    let invited = identity.invited(&link).await?.ok_or(LINK_INVALID)?;
    if let Some(mistake) = new.password.problem() {
        return Err(Problem::mistake(mistake));
    }
    let chosen = Chosen::Password(new.password);
    let user_agent = user_agent(&headers);
    let done = match invited {
        Invited::Person { .. } => {
            identity
                .start_over(link.digest(), chosen, &user_agent)
                .await?
        }
        Invited::FirstAdministrator => {
            let username = parse_username(&new.username).ok_or(Problem::mistake(USERNAME_RULES))?;
            identity
                .set_up(&link, &username, chosen, &user_agent)
                .await?
        }
    };
    finish_set_up(&identity, &terminals, cookies, done).await
}

#[derive(Deserialize)]
struct Asking {
    /// Only the first administrator chooses one.
    #[serde(default)]
    username: String,
}

async fn ask_with_link(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    Path(link): Path<String>,
    Body(asking): Body<Asking>,
) -> Result<(CookieJar, Json<Value>), Problem> {
    let link = Token::received(&link);
    let username = match identity.invited(&link).await?.ok_or(LINK_INVALID)? {
        Invited::Person { username, .. } => username,
        Invited::FirstAdministrator => {
            parse_username(&asking.username).ok_or(Problem::mistake(USERNAME_RULES))?
        }
    };
    let question = identity.ask_with_link(&link, &username).await?;
    Ok(asked(cookies, question.or_problem()?))
}

async fn set_up_with_passkey(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    State(terminals): State<Terminals>,
    Path(link): Path<String>,
    headers: HeaderMap,
    Asked(token): Asked,
    Body(new): Body<passkeys::NewPasskey>,
) -> Result<(CookieJar, StatusCode), Problem> {
    let link = Token::received(&link);
    let invited = identity.invited(&link).await?.ok_or(LINK_INVALID)?;
    let name = Name::parse(&new.name).map_err(Problem::mistake)?;
    let checked = identity.check_with_link(&link, &token, &new.credential);
    let passkey = checked.await?.or_problem()?;
    let username = passkey.owner.username.clone();
    let chosen = Chosen::Passkey(Box::new(passkey), name);
    let user_agent = user_agent(&headers);
    let done = match invited {
        Invited::Person { .. } => {
            identity
                .start_over(link.digest(), chosen, &user_agent)
                .await?
        }
        Invited::FirstAdministrator => {
            identity
                .set_up(&link, &username, chosen, &user_agent)
                .await?
        }
    };
    finish_set_up(&identity, &terminals, cookies, done).await
}

pub async fn finish_set_up(
    identity: &Identity,
    terminals: &Terminals,
    cookies: Cookies,
    done: SetUp,
) -> Result<(CookieJar, StatusCode), Problem> {
    let token = match done {
        SetUp::Done(token) => token,
        SetUp::LinkInvalid => return Err(LINK_INVALID),
        SetUp::UsernameTaken => return Err(Problem::mistake("That username is taken.")),
        SetUp::PasskeyTaken => return Err(passkeys::TAKEN),
        SetUp::AccountExpired => return Err(EXPIRED),
        SetUp::AccountTaken => return Err(sign_in_provider::TAKEN),
        SetUp::LastAdministrator => {
            return Err(Problem::conflict(
                "One administrator always has to have a password or passkey, for when the sign-in \
                 provider doesn't work. Nobody else has one, so choose one of those. You can link \
                 your account afterward.",
            ));
        }
    };
    // Whoever could sign in as them before may have left something running.
    if let Some(person) = identity.signed_in(&token, Kind::Browser).await? {
        terminals.end_later(person.user_id, Which::All(true));
    }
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

pub fn user_agent(headers: &HeaderMap) -> String {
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
