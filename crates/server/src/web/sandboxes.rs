//! Where people manage their own sandboxes. Nobody else's exist here.

use std::convert::Infallible;

use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::stream::unfold;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
};
use crate::{
    access::Access,
    commands::{Event, Started},
    identity::SignedIn,
    name::Name,
    sandboxes::{Created, Sandbox, Sandboxes},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/sandboxes", get(list_all))
        .route("/machines/{id}/sandboxes", get(list).post(create))
        .route("/sandboxes/{id}", get(show).patch(change).delete(remove))
        .route("/sandboxes/{id}/commands", post(run))
}

async fn list(
    State(access): State<Access>,
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(machine): Ids<Uuid>,
) -> Result<Json<Vec<Sandbox>>, Problem> {
    if access.machine(by.user_id, machine).await?.is_none() {
        return Err(Problem::NOT_FOUND);
    }
    Ok(Json(sandboxes.list(&by, Some(machine)).await?))
}

async fn list_all(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
) -> Result<Json<Vec<Sandbox>>, Problem> {
    Ok(Json(sandboxes.list(&by, None).await?))
}

async fn show(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Sandbox>, Problem> {
    let sandbox = sandboxes.get(&by, id).await?;
    Ok(Json(sandbox.ok_or(Problem::NOT_FOUND)?))
}

#[derive(Deserialize)]
struct NewSandbox {
    name: String,
}

#[derive(Serialize)]
struct Added {
    id: Uuid,
}

async fn create(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(machine): Ids<Uuid>,
    Body(sandbox): Body<NewSandbox>,
) -> Result<Json<Added>, Problem> {
    let name = Name::parse(&sandbox.name).map_err(Problem::mistake)?;
    or_problem(sandboxes.create(&by, machine, &name).await?)
}

#[derive(Deserialize)]
struct Change {
    running: bool,
}

async fn change(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(change): Body<Change>,
) -> Result<Json<Added>, Problem> {
    or_problem(sandboxes.set_running(&by, id, change.running).await?)
}

fn or_problem(created: Created) -> Result<Json<Added>, Problem> {
    match created {
        Created::Done(id) => Ok(Json(Added { id })),
        Created::Missing => Err(Problem::NOT_FOUND),
        Created::Unavailable(reason) => Err(Problem::conflict(reason)),
    }
}

async fn remove(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    if sandboxes.delete(&by, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

#[derive(Deserialize)]
struct NewCommand {
    command: String,
}

/// Answers with one line of JSON for each event, as they happen. The command stops
/// if the browser leaves before the last one.
async fn run(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(new): Body<NewCommand>,
) -> Result<Response, Problem> {
    if new.command.trim().is_empty() || new.command.contains('\0') {
        return Err(Problem::mistake("Enter a command."));
    }
    let command = match sandboxes.run(&by, id, &new.command).await? {
        Started::Done(command) => command,
        Started::Missing => return Err(Problem::NOT_FOUND),
        Started::Unavailable(reason) => return Err(Problem::conflict(reason)),
    };
    let lines = unfold(Some(command), async |command| {
        let mut command = command?;
        let event = command.next().await;
        // Output may not be text, or may be cut inside a character.
        let (line, last) = match event {
            Event::Stdout(bytes) => (json!({ "stdout": STANDARD.encode(bytes) }), false),
            Event::Stderr(bytes) => (json!({ "stderr": STANDARD.encode(bytes) }), false),
            Event::Exit(code) => (json!({ "exit": code }), true),
            Event::Problem(problem) => (json!({ "problem": problem }), true),
        };
        let line = Ok::<_, Infallible>(format!("{line}\n"));
        Some((line, (!last).then_some(command)))
    });
    let headers = [
        (header::CONTENT_TYPE, "application/x-ndjson"),
        // Asks proxies such as nginx to pass each line on at once.
        (header::HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    Ok((headers, axum::body::Body::from_stream(lines)).into_response())
}
