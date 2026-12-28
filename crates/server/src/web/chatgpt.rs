//! Where people sign in to their own ChatGPT accounts, and see and end those logins.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
};
use crate::{
    chatgpt::{Finished, Plan},
    identity::SignedIn,
    name::Name,
    plans::{CHATGPT, Plans},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/chatgpt-plans", get(list).post(add))
        .route("/chatgpt-plans/{id}", delete(sign_out))
        .route("/chatgpt-plans/{id}/start", post(start))
        .route("/chatgpt-plans/{id}/link", post(link))
        .route("/chatgpt-plans/{id}/finish", post(finish))
}

async fn list(State(plans): State<Plans>, by: SignedIn) -> Result<Json<Vec<Plan>>, Problem> {
    Ok(Json(plans.chatgpt(&by).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct New {
    machine_id: Uuid,
    name: String,
}

#[derive(Serialize)]
struct Added {
    id: Uuid,
}

async fn add(
    State(plans): State<Plans>,
    by: SignedIn,
    Body(new): Body<New>,
) -> Result<Json<Added>, Problem> {
    let name = Name::parse(&new.name).map_err(Problem::mistake)?;
    match plans.add_chatgpt(&by, new.machine_id, &name).await?? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("connection", name.as_str())),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    machine_id: Uuid,
}

async fn start(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(start): Body<Start>,
) -> Result<StatusCode, Problem> {
    plans.start_chatgpt(&by, id, start.machine_id).await??;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Port {
    /// Where the person's own computer listens. Missing if nothing does.
    port: Option<u16>,
}

#[derive(Serialize, Deserialize)]
struct Address {
    address: String,
}

async fn link(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(Port { port }): Body<Port>,
) -> Result<Json<Address>, Problem> {
    // Browsers and people's own programs can't use those below.
    if port.is_some_and(|port| port < 1024) {
        return Err(Problem::mistake("Choose a port from 1024 on."));
    }
    let address = plans.chatgpt_link(&by, id, port).await??;
    Ok(Json(Address { address }))
}

async fn finish(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(Address { address }): Body<Address>,
) -> Result<Json<Finished>, Problem> {
    // Goes on if the browser leaves, because this works only once.
    let finishing = async move { plans.finish_chatgpt(&by, id, &address).await };
    let finished = tokio::spawn(finishing).await;
    Ok(Json(finished.map_err(anyhow::Error::from)???))
}

/// The login itself is gone once its host is connected.
async fn sign_out(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    // Goes on if the browser leaves.
    let ending = tokio::spawn(async move { plans.sign_out(&by, CHATGPT, id).await });
    if ending.await.map_err(anyhow::Error::from)?? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}
