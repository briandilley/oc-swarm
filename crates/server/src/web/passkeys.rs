//! Where people see and change how they sign in themselves. Only for browsers, never for devices.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, patch, post, put},
};
use axum_extra::extract::cookie::CookieJar;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use swarm_protocol::v1::end_terminals::Which;
use uuid::Uuid;
use webauthn_rs::prelude::{PublicKeyCredential, RegisterPublicKeyCredential};

use super::{
    App, Cookies, Problem,
    account::or_problem,
    request::{Asked, Body, Ids},
};
use crate::{
    identity::{
        Identity, SignedIn,
        passkeys::Question,
        ways::{Change, MOST_PASSKEYS, Ways},
    },
    name::Name,
    password::Password,
    sign_in_provider::{SignInProvider, accounts::OwnAccount},
    terminals::Terminals,
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/ways-to-sign-in", get(ways))
        .route("/confirm", post(confirm))
        .route("/confirm/passkey/start", post(ask_to_confirm))
        .route("/confirm/passkey", post(confirm_with_passkey))
        .route("/password", put(choose_password).delete(remove_password))
        .route("/passkeys/start", post(start))
        .route("/passkeys", post(add))
        .route("/passkeys/{id}", patch(rename).delete(remove))
}

pub const NO_PASSKEYS: Problem = Problem::new(
    StatusCode::CONFLICT,
    "Browsers allow no passkeys at this server's address. They need a name, such as \
     swarm.example, and a certificate that browsers trust.",
);
pub const EXPIRED: Problem = Problem::new(
    StatusCode::CONFLICT,
    "That took too long, or was already used. Try again.",
);
pub const TAKEN: Problem = Problem::new(StatusCode::CONFLICT, "Someone uses that passkey already.");

/// What the browser's answer to a [`Question`] has to come with.
pub fn asked(cookies: Cookies, question: Question) -> (CookieJar, Json<Value>) {
    (cookies.asked(&question.token), Json(question.options))
}

impl<T> Change<T> {
    pub fn or_problem(self) -> Result<T, Problem> {
        Err(match self {
            Self::Done(done) => return Ok(done),
            Self::Missing => Problem::NOT_FOUND,
            Self::NotConfirmed => {
                Problem::new(StatusCode::FORBIDDEN, "Confirm first that it's you.")
            }
            Self::LastWay => Problem::conflict(
                "You couldn't sign in here any more without this. Add another passkey first.",
            ),
            Self::LastAdministrator => Problem::conflict(
                "One administrator always has to have a password or passkey, for when the sign-in \
                 provider doesn't work. Nobody else has one. Add another passkey first.",
            ),
            Self::TooMany => Problem::conflict(format!(
                "You can have at most {MOST_PASSKEYS} passkeys. Remove one that you don't use."
            )),
            Self::NoPasskeys => NO_PASSKEYS,
            Self::Wrong => Problem::mistake(
                "The server can't use that passkey. Try again, or use another device.",
            ),
            Self::Expired => EXPIRED,
            Self::Taken => TAKEN,
        })
    }
}

#[derive(Serialize)]
struct AllWays {
    #[serde(flatten)]
    own: Ways,
    /// Missing without a sign-in provider.
    account: Option<OwnAccount>,
}

async fn ways(
    State(identity): State<Identity>,
    State(provider): State<SignInProvider>,
    by: SignedIn,
) -> Result<Json<AllWays>, Problem> {
    Ok(Json(AllWays {
        own: identity.ways(&by).await?,
        account: provider.own_account(&by).await?,
    }))
}

#[derive(Deserialize)]
struct Given {
    password: Password,
}

async fn confirm(
    State(identity): State<Identity>,
    by: SignedIn,
    Body(proof): Body<Given>,
) -> Result<StatusCode, Problem> {
    let attempt = identity.confirm_with_password(&by, proof.password).await?;
    // Not the status for someone who has to sign in.
    or_problem(attempt, Problem::mistake("That isn't your password."))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn ask_to_confirm(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    by: SignedIn,
) -> Result<(CookieJar, Json<Value>), Problem> {
    let question = identity.ask_to_confirm(&by).await?.ok_or(NO_PASSKEYS)?;
    Ok(asked(cookies, question))
}

async fn confirm_with_passkey(
    State(identity): State<Identity>,
    by: SignedIn,
    Asked(token): Asked,
    Body(answer): Body<PublicKeyCredential>,
) -> Result<StatusCode, Problem> {
    let attempt = identity.confirm_with_passkey(&by, &token, &answer).await?;
    or_problem(
        attempt,
        Problem::mistake("That isn't one of your passkeys."),
    )?;
    Ok(StatusCode::NO_CONTENT)
}

async fn start(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    by: SignedIn,
) -> Result<(CookieJar, Json<Value>), Problem> {
    let question = identity.start_passkey(&by).await?.or_problem()?;
    Ok(asked(cookies, question))
}

#[derive(Deserialize)]
pub struct NewPasskey {
    pub name: String,
    /// What the browser answered.
    pub credential: RegisterPublicKeyCredential,
}

async fn add(
    State(identity): State<Identity>,
    by: SignedIn,
    Asked(token): Asked,
    Body(new): Body<NewPasskey>,
) -> Result<StatusCode, Problem> {
    let name = Name::parse(&new.name).map_err(Problem::mistake)?;
    let added = identity.add_passkey(&by, &token, &new.credential, &name);
    added.await?.or_problem()?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Renamed {
    name: String,
}

async fn rename(
    State(identity): State<Identity>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(renamed): Body<Renamed>,
) -> Result<StatusCode, Problem> {
    let name = Name::parse(&renamed.name).map_err(Problem::mistake)?;
    let renamed = identity.rename_passkey(&by, id, &name).await?;
    renamed.or_problem()?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(identity): State<Identity>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    identity.remove_passkey(&by, id).await?.or_problem()?;
    Ok(StatusCode::NO_CONTENT)
}

async fn choose_password(
    State(identity): State<Identity>,
    State(terminals): State<Terminals>,
    by: SignedIn,
    Body(new): Body<Given>,
) -> Result<StatusCode, Problem> {
    if let Some(mistake) = new.password.problem() {
        return Err(Problem::mistake(mistake));
    }
    let ended = identity.choose_password(&by, new.password).await?;
    for sign_in in ended.or_problem()? {
        terminals.end_later(by.user_id, Which::SignIn(sign_in.to_string()));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_password(
    State(identity): State<Identity>,
    by: SignedIn,
) -> Result<StatusCode, Problem> {
    identity.remove_password(&by).await?.or_problem()?;
    Ok(StatusCode::NO_CONTENT)
}
