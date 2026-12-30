//! What people do with the logins of their own plans, whatever service these are for. See also
//! [`super::claude`] and [`super::chatgpt`].

use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::{delete, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{At, Body, Ids, Leaving},
};
use crate::{identity::SignedIn, name::Name, plans::Plans};

#[derive(Serialize)]
pub struct Added {
    pub id: Uuid,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

/// The routes for the plans of one service below this path, which has their ID.
pub fn router(path: &str, provider: &'static str) -> Router<App> {
    let sign_out =
        async move |plans: State<Plans>, by: SignedIn, id: Ids<Uuid>, leaving: Query<Leaving>| {
            sign_out(provider, plans, by, id, leaving).await
        };
    let is_same = async move |plans: State<Plans>, by: SignedIn, id: Ids<Uuid>, at: Query<At>| {
        is_same(provider, plans, by, id, at).await
    };
    let make_own =
        async move |plans: State<Plans>,
                    by: SignedIn,
                    id: Ids<Uuid>,
                    at: Query<At>,
                    new: Body<Named>| { make_own(provider, plans, by, id, at, new).await };
    Router::new()
        .route(path, delete(sign_out))
        .route(&format!("{path}/same"), post(is_same))
        .route(&format!("{path}/own"), post(make_own))
}

/// The login itself is gone once its host is connected.
async fn sign_out(
    provider: &'static str,
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(Leaving {
        machine_id,
        if_unused,
    }): Query<Leaving>,
) -> Result<StatusCode, Problem> {
    let login = plans.login_of(&by, provider, id, machine_id).await??;
    // Goes on if the browser leaves.
    let ending = tokio::spawn(async move { plans.sign_out(&by, provider, login, if_unused).await });
    if ending.await.map_err(anyhow::Error::from)?? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

/// For a login that nobody could compare.
async fn is_same(
    provider: &'static str,
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
) -> Result<StatusCode, Problem> {
    let login = plans.login_of(&by, provider, id, machine_id).await??;
    if plans.confirm_same(&by, provider, login).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

/// For a login that is for another account than the others of its plan.
async fn make_own(
    provider: &'static str,
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
    Body(new): Body<Named>,
) -> Result<Json<Added>, Problem> {
    let name = Name::parse(&new.name).map_err(Problem::mistake)?;
    let login = plans.login_of(&by, provider, id, machine_id).await??;
    match plans.make_own(&by, provider, login, &name).await?? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("connection", name.as_str())),
    }
}
