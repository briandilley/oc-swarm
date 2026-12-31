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
    request::{At, Body, Ids, Leaving, Whose},
};
use crate::{name::Name, plans::Plans};

#[derive(Serialize)]
pub struct Added {
    pub id: Uuid,
}

/// What a path has. For the plans of a bot, there is more in it.
#[derive(Deserialize)]
pub struct OfPlan {
    pub id: Uuid,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

#[derive(Deserialize)]
struct Together {
    /// The plan whose name stays.
    into: Uuid,
}

/// The routes for the plans of one service below this path, which has their ID.
pub fn router<W: Whose>(path: &str, provider: &'static str) -> Router<App> {
    let sign_out =
        async move |plans: State<Plans>, by: W, id: Ids<OfPlan>, leaving: Query<Leaving>| {
            sign_out(provider, plans, by, id, leaving).await
        };
    let is_same = async move |plans: State<Plans>, by: W, id: Ids<OfPlan>, at: Query<At>| {
        is_same(provider, plans, by, id, at).await
    };
    let make_own =
        async move |plans: State<Plans>,
                    by: W,
                    id: Ids<OfPlan>,
                    at: Query<At>,
                    new: Body<Named>| { make_own(provider, plans, by, id, at, new).await };
    Router::new()
        .route(path, delete(sign_out))
        .route(&format!("{path}/same"), post(is_same))
        .route(&format!("{path}/own"), post(make_own))
}

/// The same for what only the web page does.
pub fn page_router<W: Whose>(path: &str, provider: &'static str) -> Router<App> {
    let put_together =
        async move |plans: State<Plans>, by: W, id: Ids<OfPlan>, other: Body<Together>| {
            put_together(provider, plans, by, id, other).await
        };
    router::<W>(path, provider).route(&format!("{path}/together"), post(put_together))
}

/// The login itself is gone once its host is connected.
async fn sign_out<W: Whose>(
    provider: &'static str,
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id }): Ids<OfPlan>,
    Query(Leaving {
        machine_id,
        if_unused,
    }): Query<Leaving>,
) -> Result<StatusCode, Problem> {
    let by = by.signed_in();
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
async fn is_same<W: Whose>(
    provider: &'static str,
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id }): Ids<OfPlan>,
    Query(At { machine_id }): Query<At>,
) -> Result<StatusCode, Problem> {
    let by = by.signed_in();
    let login = plans.login_of(&by, provider, id, machine_id).await??;
    if plans.confirm_same(&by, provider, login).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

/// For a login that is for another account than the others of its plan.
async fn make_own<W: Whose>(
    provider: &'static str,
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id }): Ids<OfPlan>,
    Query(At { machine_id }): Query<At>,
    Body(new): Body<Named>,
) -> Result<Json<Added>, Problem> {
    let by = by.signed_in();
    let name = Name::parse(&new.name).map_err(Problem::mistake)?;
    let login = plans.login_of(&by, provider, id, machine_id).await??;
    match plans.make_own(&by, provider, login, &name).await?? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("connection", name.as_str())),
    }
}

/// For two plans that turn out to be the same account.
async fn put_together<W: Whose>(
    provider: &'static str,
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id }): Ids<OfPlan>,
    Body(Together { into }): Body<Together>,
) -> Result<StatusCode, Problem> {
    let by = by.signed_in();
    plans.put_together(&by, provider, id, into).await??;
    Ok(StatusCode::NO_CONTENT)
}
