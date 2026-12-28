//! Which OpenCode the agents on each host run, for administrators.

use axum::{Json, Router, extract::State, routing::get};

use super::{App, Problem, request::Administrator};
use crate::{
    hosts::Hosts,
    programs::{Overview, Programs},
};

pub fn router() -> Router<App> {
    Router::new().route("/programs", get(show))
}

async fn show(
    Administrator(_): Administrator,
    State(programs): State<Programs>,
    State(hosts): State<Hosts>,
) -> Result<Json<Overview>, Problem> {
    Ok(Json(programs.overview(|host| hosts.is_online(host)).await?))
}
