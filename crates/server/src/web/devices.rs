//! What devices such as OpenCode with our plugin can do, and where people approve them.

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem, ai, machines,
    request::{Body, FromDevice},
    sessions,
};
use crate::{
    ai::AiConnections,
    devices::{CODE_WORKS_FOR_SECONDS, Code, DeviceName, Devices, Entered, Progress},
    identity::{Identity, SignedIn},
    token::Token,
};

/// How often a device should ask whether it was approved.
const ASK_EVERY_SECONDS: u32 = 3;

/// Everything a device can use. A device keeps its token in a file, where other
/// programs of the same person can read it, so leave out anything that manages the
/// swarm, AI keys, sign-ins, passwords or other devices. These requests never use
/// cookies. When a device can do more, the page where people approve it has to say so,
/// and those from before must be approved again.
pub fn device_router() -> Router<App> {
    let sessions = Router::new()
        .route("/sessions", get(sessions::list).post(sessions::create))
        .route("/sessions/{id}", get(sessions::show))
        .route("/sessions/{id}/prompts", post(sessions::prompt))
        .route("/sessions/{id}/entries", get(sessions::follow))
        .route("/questions", get(sessions::asking))
        .route(
            "/sessions/{id}/questions/{question}",
            post(sessions::answer),
        )
        .route(
            "/sessions/{id}/ai-connection",
            post(sessions::choose_connection),
        )
        .route("/sessions/{id}/stop", post(sessions::stop))
        // Only repeats what the person asked for when they started the session.
        .route("/sessions/{id}/clone", post(sessions::clone_again))
        .route("/sessions/{id}/changes", post(sessions::changes))
        .layer(DefaultBodyLimit::max(sessions::LONGEST_BODY));
    Router::new()
        .route("/start", post(start))
        .route("/token", post(token))
        .route("/sign-out", post(sign_out))
        .route("/machines", get(machines::list))
        .route("/ai-connections", get(ai_connections))
        .route("/ai-connections/{id}/models", get(ai::models))
        .merge(sessions)
        .layer(Extension(FromDevice))
}

/// For the page where people approve devices.
pub fn router() -> Router<App> {
    Router::new()
        .route("/device-requests/find", post(find))
        .route("/device-requests/answer", post(answer))
}

#[derive(Deserialize)]
struct New {
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    /// For the person to enter at `/device`.
    code: String,
    /// Only for the device itself.
    secret: String,
    expires_in_seconds: u32,
    ask_every_seconds: u32,
}

async fn start(
    State(devices): State<Devices>,
    Body(new): Body<New>,
) -> Result<Json<Started>, Problem> {
    let (code, secret) = devices.start(&DeviceName::parse(&new.name)).await?;
    Ok(Json(Started {
        code: code.shown(),
        secret: secret.reveal().to_owned(),
        expires_in_seconds: CODE_WORKS_FOR_SECONDS,
        ask_every_seconds: ASK_EVERY_SECONDS,
    }))
}

#[derive(Deserialize)]
struct Asking {
    secret: String,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase", tag = "state")]
enum Told {
    Waiting,
    Approved { token: String, username: String },
    Refused,
    Gone,
}

async fn token(
    State(devices): State<Devices>,
    Body(asking): Body<Asking>,
) -> Result<Json<Told>, Problem> {
    let progress = devices.progress(&Token::received(&asking.secret)).await?;
    Ok(Json(match progress {
        Progress::Waiting => Told::Waiting,
        Progress::Approved { token, username } => Told::Approved {
            token: token.reveal().to_owned(),
            username,
        },
        Progress::Refused => Told::Refused,
        Progress::Gone => Told::Gone,
    }))
}

async fn sign_out(State(identity): State<Identity>, by: SignedIn) -> Result<StatusCode, Problem> {
    identity.end_sign_in(&by, by.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// An AI connection to choose from. Leaves out where it leads and what it uses.
#[derive(Serialize)]
struct Choice {
    id: Uuid,
    name: String,
}

async fn ai_connections(
    State(connections): State<AiConnections>,
    by: SignedIn,
) -> Result<Json<Vec<Choice>>, Problem> {
    let all = connections.list(&by).await?.into_iter();
    let choices = all.map(|one| Choice {
        id: one.id,
        name: one.name,
    });
    Ok(Json(choices.collect()))
}

#[derive(Deserialize)]
struct Typed {
    code: String,
}

#[derive(Serialize)]
struct Found {
    /// What the device calls itself, which may not be true.
    name: String,
}

async fn find(
    State(devices): State<Devices>,
    by: SignedIn,
    Body(typed): Body<Typed>,
) -> Result<Json<Found>, Problem> {
    let name = devices.find(&by, &Code::typed(&typed.code)).await?;
    Ok(Json(Found {
        name: name.or_problem()?,
    }))
}

#[derive(Deserialize)]
struct Answer {
    code: String,
    approve: bool,
}

async fn answer(
    State(devices): State<Devices>,
    by: SignedIn,
    Body(answer): Body<Answer>,
) -> Result<StatusCode, Problem> {
    let code = Code::typed(&answer.code);
    let answered = devices.answer(&by, &code, answer.approve).await?;
    answered.or_problem()?;
    Ok(StatusCode::NO_CONTENT)
}

impl<T> Entered<T> {
    fn or_problem(self) -> Result<T, Problem> {
        match self {
            Self::Found(found) => Ok(found),
            Self::Wrong => Err(Problem::new(
                StatusCode::NOT_FOUND,
                "That code is wrong, already used or too old. Check it, or start again on the \
                 device to get a new one.",
            )),
            Self::TooManyWrong => Err(Problem::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many wrong codes. Wait ten minutes, then try again.",
            )),
        }
    }
}
