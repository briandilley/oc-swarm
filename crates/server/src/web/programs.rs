//! Which OpenCode the agents on each host run, for administrators.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Administrator, Body},
};
use crate::{
    hosts::Hosts,
    programs::{Overview, Programs},
    versions::{Newer, Versions},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/programs", get(show))
        .route("/programs/use", post(choose))
        .route("/programs/back", post(go_back))
        .route("/programs/look", post(look))
        .route("/programs/looking", put(set_looking))
        .route("/hosts/{id}/program/retry", post(try_again))
}

#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    overview: Overview,
    newer: Newer,
}

async fn show(
    Administrator(_): Administrator,
    State(programs): State<Programs>,
    State(versions): State<Versions>,
    State(hosts): State<Hosts>,
) -> Result<Json<Shown>, Problem> {
    let overview = programs.overview(|host| hosts.is_online(host)).await?;
    let newer = versions.newer().await?;
    Ok(Json(Shown { overview, newer }))
}

/// Asks for new versions now. The page then shows what came out, also if there was no answer.
async fn look(
    Administrator(_): Administrator,
    State(versions): State<Versions>,
) -> Result<StatusCode, Problem> {
    versions.look().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Looking {
    looks: bool,
}

async fn set_looking(
    Administrator(by): Administrator,
    State(versions): State<Versions>,
    Body(looking): Body<Looking>,
) -> Result<StatusCode, Problem> {
    versions.set_looking(&by, looking.looks).await?;
    Ok(StatusCode::NO_CONTENT)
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
