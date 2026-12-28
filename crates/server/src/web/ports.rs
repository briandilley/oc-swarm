//! Ports of programs in a person's own sandboxes.

use axum::{Json, Router, extract::State, routing::get};
use uuid::Uuid;

use super::{App, Problem, request::Ids};
use crate::{
    identity::SignedIn,
    ports::{Listed, Ports},
};

pub fn router() -> Router<App> {
    Router::new().route("/sandboxes/{id}/ports", get(list))
}

async fn list(
    State(ports): State<Ports>,
    by: SignedIn,
    Ids(sandbox): Ids<Uuid>,
) -> Result<Json<Listed>, Problem> {
    Ok(Json(ports.list(&by, sandbox).await??))
}
