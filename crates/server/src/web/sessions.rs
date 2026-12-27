//! Where people talk to agents. Nobody else's sessions exist here.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
    sandboxes::as_they_happen,
};
use crate::{
    identity::{Identity, SignedIn},
    sessions::{NewSession, Session, Sessions, Waiting},
};

const LONGEST_MODEL: usize = 200;
const LONGEST_PROMPT: usize = 100_000;
/// Leaves room for characters that take more than one byte.
const LONGEST_BODY: usize = 8 * LONGEST_PROMPT;

pub fn router() -> Router<App> {
    Router::new()
        .route("/sessions", get(list).post(create))
        .route("/sessions/{id}", get(show))
        .route("/sessions/{id}/prompts", post(prompt))
        .route("/sessions/{id}/entries", get(follow))
        .layer(DefaultBodyLimit::max(LONGEST_BODY))
}

async fn list(
    State(sessions): State<Sessions>,
    by: SignedIn,
) -> Result<Json<Vec<Session>>, Problem> {
    Ok(Json(sessions.list(&by).await?))
}

#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    session: Session,
    /// Prompts that haven't reached the agent yet.
    waiting: Vec<Waiting>,
}

async fn show(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Shown>, Problem> {
    let (session, waiting) = sessions.get(&by, id).await?.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(Shown { session, waiting }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct New {
    machine_id: Uuid,
    ai_connection_id: Uuid,
    model: String,
    text: String,
}

#[derive(Serialize)]
struct Added {
    id: Uuid,
}

async fn create(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Body(new): Body<New>,
) -> Result<Json<Added>, Problem> {
    let model = new.model.trim();
    if model.is_empty() {
        return Err(Problem::mistake("Choose a model."));
    }
    if model.len() > LONGEST_MODEL || !model.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Problem::mistake("That isn't the name of a model."));
    }
    let new = NewSession {
        machine: new.machine_id,
        ai_connection: new.ai_connection_id,
        model: model.into(),
        text: checked(new.text)?,
    };
    let id = sessions.create(&by, &new).await??;
    Ok(Json(Added { id }))
}

#[derive(Deserialize)]
struct Prompt {
    text: String,
}

async fn prompt(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(prompt): Body<Prompt>,
) -> Result<StatusCode, Problem> {
    sessions.prompt(&by, id, &checked(prompt.text)?).await??;
    Ok(StatusCode::NO_CONTENT)
}

fn checked(text: String) -> Result<String, Problem> {
    if text.trim().is_empty() || text.contains('\0') {
        return Err(Problem::mistake("Enter a prompt."));
    }
    if text.chars().count() > LONGEST_PROMPT {
        return Err(Problem::mistake("That prompt is too long."));
    }
    Ok(text)
}

#[derive(Deserialize)]
struct Position {
    /// The number of the last entry that the page has.
    #[serde(default)]
    after: i64,
}

/// Answers with one line of JSON for each entry, and keeps going as more happens.
async fn follow(
    State(sessions): State<Sessions>,
    State(identity): State<Identity>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(position): Query<Position>,
) -> Result<Response, Problem> {
    let lines = sessions.follow(&by, id, position.after).await?;
    let lines = lines.ok_or(Problem::NOT_FOUND)?;
    let ended = async move { identity.ended(by.id).await };
    Ok(as_they_happen(lines.take_until(Box::pin(ended))))
}
