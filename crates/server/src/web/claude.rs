//! Where people see and end their own Claude logins. Signing in starts here too, but has no
//! page yet.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{delete, get},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
};
use crate::{
    claude::Plan,
    identity::SignedIn,
    plans::{CLAUDE, Plans},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/claude-plans", get(list).post(start))
        .route("/claude-plans/{id}", delete(sign_out))
}

async fn list(State(plans): State<Plans>, by: SignedIn) -> Result<Json<Vec<Plan>>, Problem> {
    Ok(Json(plans.claude(&by).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    machine_id: Uuid,
}

#[derive(Serialize)]
struct Started {
    id: Uuid,
}

async fn start(
    State(plans): State<Plans>,
    by: SignedIn,
    Body(new): Body<Start>,
) -> Result<Json<Started>, Problem> {
    let id = plans.start_claude(&by, new.machine_id).await??;
    Ok(Json(Started { id }))
}

/// The login itself is gone once its host is connected.
async fn sign_out(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    // Goes on if the browser leaves.
    let ending = tokio::spawn(async move { plans.sign_out(&by, CLAUDE, id).await });
    if ending.await.map_err(anyhow::Error::from)?? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}
