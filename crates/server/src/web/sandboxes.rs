//! Where people manage their own sandboxes. Nobody else's exist here.

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
};
use crate::{
    access::Access,
    identity::SignedIn,
    name::Name,
    sandboxes::{Created, Sandbox, Sandboxes},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/machines/{id}/sandboxes", get(list).post(create))
        .route("/sandboxes/{id}", get(show).patch(change).delete(remove))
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
    Ok(Json(sandboxes.list(&by, machine).await?))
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
        Created::Unavailable(reason) => Err(Problem::new(StatusCode::CONFLICT, reason)),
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
