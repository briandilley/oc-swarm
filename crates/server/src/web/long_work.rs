//! After how many hours people hear that an agent works without them, and which ones do.

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{Extensions, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};

use super::{App, Problem, request::Body, sessions::may_use_bots};
use crate::{
    bots::Bots,
    devices::Devices,
    identity::SignedIn,
    long_work::{GoesOn, HOURS, LongWork},
};

pub fn router() -> Router<App> {
    Router::new().route("/long-work-hours", get(show).post(change))
}

/// Nothing if they never want to hear of it.
#[derive(Serialize, Deserialize)]
struct After {
    hours: Option<i32>,
}

async fn show(State(long_work): State<LongWork>, by: SignedIn) -> Result<Json<After>, Problem> {
    let hours = long_work.hours(&by).await?;
    Ok(Json(After { hours }))
}

async fn change(
    State(long_work): State<LongWork>,
    by: SignedIn,
    Body(after): Body<After>,
) -> Result<StatusCode, Problem> {
    if after.hours.is_some_and(|hours| !HOURS.contains(&hours)) {
        return Err(Problem::mistake("Choose between 1 and 24 hours, or never."));
    }
    long_work.choose(&by, after.hours).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether whoever asks knows sessions of bots. Older plugins would open one as if nobody else read there.
#[derive(Deserialize)]
pub struct Knows {
    #[serde(default)]
    bots: bool,
}

/// Small, because devices ask often. A device that may not use the sessions of bots hears nothing of them.
pub async fn going_on(
    State(long_work): State<LongWork>,
    State(devices): State<Devices>,
    State(bots): State<Bots>,
    by: SignedIn,
    Query(knows): Query<Knows>,
    from: Extensions,
) -> Result<Json<Vec<GoesOn>>, Problem> {
    let with_bots = knows.bots && may_use_bots(&from, &devices, &by).await?;
    let all = long_work.going_on(&by, with_bots.then_some(&bots)).await?;
    Ok(Json(all))
}
