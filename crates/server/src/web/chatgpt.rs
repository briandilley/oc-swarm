//! Where people sign in to their own ChatGPT accounts, and see and end those logins.

use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    plans::{self, Added},
    request::{At, Body, Ids, Listed},
};
use crate::{
    chatgpt::{Finished, Plan, Unconfirmed},
    identity::SignedIn,
    name::Name,
    plans::{CHATGPT, Plans},
};

pub fn router() -> Router<App> {
    plans::page_router("/chatgpt-plans/{id}", CHATGPT)
        .route("/chatgpt-plans", get(list).post(add))
        .route("/chatgpt-plans/{id}/start", post(start))
        .route("/chatgpt-plans/{id}/link", post(link))
        .route("/chatgpt-plans/{id}/finish", post(finish))
        .route("/chatgpt-sign-outs", get(unconfirmed))
        .route("/chatgpt-sign-outs/{id}", delete(settle))
}

pub async fn list(
    State(plans): State<Plans>,
    by: SignedIn,
    Query(listed): Query<Listed>,
) -> Result<Json<Vec<Plan>>, Problem> {
    Ok(Json(listed.of(plans.chatgpt(&by).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct New {
    machine_id: Uuid,
    name: String,
}

pub async fn add(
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
pub struct Start {
    machine_id: Uuid,
}

pub async fn start(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(start): Body<Start>,
) -> Result<StatusCode, Problem> {
    plans.start_chatgpt(&by, id, start.machine_id).await??;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Port {
    /// Where the person's own computer listens. Missing if nothing does.
    port: Option<u16>,
}

#[derive(Serialize, Deserialize)]
pub struct Address {
    address: String,
}

pub async fn link(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
    Body(Port { port }): Body<Port>,
) -> Result<Json<Address>, Problem> {
    // Browsers and people's own programs can't use those below.
    if port.is_some_and(|port| port < 1024) {
        return Err(Problem::mistake("Choose a port from 1024 on."));
    }
    let login = plans.login_of(&by, CHATGPT, id, machine_id).await??;
    let address = plans.chatgpt_link(&by, login, port).await??;
    Ok(Json(Address { address }))
}

pub async fn finish(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
    Body(Address { address }): Body<Address>,
) -> Result<Json<Finished>, Problem> {
    let login = plans.login_of(&by, CHATGPT, id, machine_id).await??;
    // Goes on if the browser leaves, because this works only once.
    let finishing = async move { plans.finish_chatgpt(&by, login, &address).await };
    let finished = tokio::spawn(finishing).await;
    Ok(Json(finished.map_err(anyhow::Error::from)???))
}

/// Those that OpenAI didn't confirm.
async fn unconfirmed(
    State(plans): State<Plans>,
    by: SignedIn,
) -> Result<Json<Vec<Unconfirmed>>, Problem> {
    Ok(Json(plans.unconfirmed(&by).await?))
}

async fn settle(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    if plans.settle(&by, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}
