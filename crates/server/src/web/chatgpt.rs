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
    plans::{self, Added, OfPlan},
    request::{At, Body, Ids, Listed, Whose},
};
use crate::{
    chatgpt::{Finished, Plan, Unconfirmed},
    name::Name,
    plans::{CHATGPT, Plans},
};

/// Also for those of a bot, below its own path.
pub fn router<W: Whose>() -> Router<App> {
    plans::page_router::<W>("/chatgpt-plans/{id}", CHATGPT)
        .route("/chatgpt-plans", get(list::<W>).post(add::<W>))
        .route("/chatgpt-plans/{id}/start", post(start::<W>))
        .route("/chatgpt-plans/{id}/link", post(link::<W>))
        .route("/chatgpt-plans/{id}/finish", post(finish::<W>))
        .route("/chatgpt-sign-outs", get(unconfirmed::<W>))
        .route("/chatgpt-sign-outs/{id}", delete(settle::<W>))
}

pub async fn list<W: Whose>(
    State(plans): State<Plans>,
    by: W,
    Query(listed): Query<Listed>,
) -> Result<Json<Vec<Plan>>, Problem> {
    let by = by.signed_in();
    Ok(Json(listed.of(plans.chatgpt(&by).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct New {
    machine_id: Uuid,
    name: String,
}

pub async fn add<W: Whose>(
    State(plans): State<Plans>,
    by: W,
    Body(new): Body<New>,
) -> Result<Json<Added>, Problem> {
    let by = by.signed_in();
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

pub async fn start<W: Whose>(
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id }): Ids<OfPlan>,
    Body(start): Body<Start>,
) -> Result<StatusCode, Problem> {
    let by = by.signed_in();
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

pub async fn link<W: Whose>(
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id }): Ids<OfPlan>,
    Query(At { machine_id }): Query<At>,
    Body(Port { port }): Body<Port>,
) -> Result<Json<Address>, Problem> {
    let by = by.signed_in();
    // Browsers and people's own programs can't use those below.
    if port.is_some_and(|port| port < 1024) {
        return Err(Problem::mistake("Choose a port from 1024 on."));
    }
    let login = plans.login_of(&by, CHATGPT, id, machine_id).await??;
    let address = plans.chatgpt_link(&by, login, port).await??;
    Ok(Json(Address { address }))
}

pub async fn finish<W: Whose>(
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id }): Ids<OfPlan>,
    Query(At { machine_id }): Query<At>,
    Body(Address { address }): Body<Address>,
) -> Result<Json<Finished>, Problem> {
    let by = by.signed_in();
    let login = plans.login_of(&by, CHATGPT, id, machine_id).await??;
    // Goes on if the browser leaves, because this works only once.
    let finishing = async move { plans.finish_chatgpt(&by, login, &address).await };
    let finished = tokio::spawn(finishing).await;
    Ok(Json(finished.map_err(anyhow::Error::from)???))
}

/// Those that OpenAI didn't confirm.
async fn unconfirmed<W: Whose>(
    State(plans): State<Plans>,
    by: W,
) -> Result<Json<Vec<Unconfirmed>>, Problem> {
    let by = by.signed_in();
    Ok(Json(plans.unconfirmed(&by).await?))
}

async fn settle<W: Whose>(
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id }): Ids<OfPlan>,
) -> Result<StatusCode, Problem> {
    let by = by.signed_in();
    if plans.settle(&by, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}
