//! What agents are told about where they work, for administrators.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Administrator, Body, Ids},
};
use crate::{
    agent_text::{Preview, Shown},
    agents::Agents,
    hosts::{Hosts, Machine},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/agent-text", get(show).put(set))
        .route("/agent-text/preview", post(preview))
        .route(
            "/hosts/{id}/machines/{machine}/agent-text",
            get(show_of).put(set_of),
        )
}

#[derive(Deserialize)]
struct Text {
    /// Nothing goes back to the standard one, or to that of the swarm for a machine.
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tried {
    text: String,
    machine_id: Option<Uuid>,
}

async fn show(
    Administrator(_): Administrator,
    State(agents): State<Agents>,
) -> Result<Json<Shown>, Problem> {
    Ok(Json(agents.texts().show().await?))
}

async fn set(
    Administrator(by): Administrator,
    State(agents): State<Agents>,
    Body(Text { text }): Body<Text>,
) -> Result<StatusCode, Problem> {
    let saved = agents.texts().set(&by, text.as_deref()).await?;
    saved.or_problem("text", "")
}

/// Changes nothing.
async fn preview(
    Administrator(_): Administrator,
    State(agents): State<Agents>,
    State(hosts): State<Hosts>,
    Body(tried): Body<Tried>,
) -> Result<Json<Preview>, Problem> {
    let machine = match tried.machine_id {
        Some(id) => Some(hosts.machine(id).await?.ok_or(Problem::NOT_FOUND)?),
        None => None,
    };
    Ok(Json(agents.texts().preview(&tried.text, machine.as_ref())))
}

async fn machine_on(hosts: &Hosts, host: Uuid, id: Uuid) -> Result<Machine, Problem> {
    let machine = hosts.machine(id).await?;
    let machine = machine.filter(|machine| machine.host_id == host);
    machine.ok_or(Problem::NOT_FOUND)
}

async fn show_of(
    Administrator(_): Administrator,
    State(agents): State<Agents>,
    State(hosts): State<Hosts>,
    Ids((host, id)): Ids<(Uuid, Uuid)>,
) -> Result<Json<Shown>, Problem> {
    machine_on(&hosts, host, id).await?;
    let shown = agents.texts().show_of(id).await?;
    Ok(Json(shown.ok_or(Problem::NOT_FOUND)?))
}

async fn set_of(
    Administrator(by): Administrator,
    State(agents): State<Agents>,
    State(hosts): State<Hosts>,
    Ids((host, id)): Ids<(Uuid, Uuid)>,
    Body(Text { text }): Body<Text>,
) -> Result<StatusCode, Problem> {
    let machine = machine_on(&hosts, host, id).await?;
    let saved = agents.texts().set_of(&by, &machine, text.as_deref());
    saved.await?.or_problem("machine", "")
}
