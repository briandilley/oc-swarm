//! Which OpenCode the agents on each host run, for administrators.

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
    request::{Administrator, Body},
};
use crate::{
    hosts::Hosts,
    programs::{Overview, Programs},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/programs", get(show))
        .route("/programs/use", post(choose))
}

async fn show(
    Administrator(_): Administrator,
    State(programs): State<Programs>,
    State(hosts): State<Hosts>,
) -> Result<Json<Overview>, Problem> {
    let overview = programs.overview(|host| hosts.is_online(host)).await?;
    Ok(Json(overview))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    program: String,
    /// All that take one, if missing.
    hosts: Option<Vec<Uuid>>,
    mark: String,
}

async fn choose(
    Administrator(by): Administrator,
    State(programs): State<Programs>,
    State(hosts): State<Hosts>,
    Body(choice): Body<Choice>,
) -> Result<StatusCode, Problem> {
    let Choice { program, mark, .. } = &choice;
    let only = choice.hosts.as_deref();
    for host in programs.use_on(&by, program, only, mark).await?? {
        hosts.sync(host);
    }
    Ok(StatusCode::NO_CONTENT)
}
