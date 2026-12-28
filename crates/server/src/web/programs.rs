//! Which OpenCode the agents on each host run, for administrators.

use axum::{
    Json, Router,
    extract::{Path, State},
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
        .route("/programs/back", post(go_back))
        .route("/hosts/{id}/program/retry", post(try_again))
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Back {
    /// All that can go back, if missing.
    hosts: Option<Vec<Uuid>>,
    mark: String,
}

async fn go_back(
    Administrator(by): Administrator,
    State(programs): State<Programs>,
    State(hosts): State<Hosts>,
    Body(back): Body<Back>,
) -> Result<StatusCode, Problem> {
    let only = back.hosts.as_deref();
    for host in programs.go_back(&by, only, &back.mark).await?? {
        hosts.sync(host);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn try_again(
    Administrator(by): Administrator,
    State(programs): State<Programs>,
    State(hosts): State<Hosts>,
    Path(host): Path<Uuid>,
) -> Result<StatusCode, Problem> {
    programs.try_again(&by, host).await??;
    hosts.sync(host);
    Ok(StatusCode::NO_CONTENT)
}
