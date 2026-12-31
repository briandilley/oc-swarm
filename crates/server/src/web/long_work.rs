//! After how many hours people hear that an agent works without them, and which ones do.

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};

use super::{App, Problem, request::Body};
use crate::{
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

/// Small, because devices ask often.
pub async fn going_on(
    State(long_work): State<LongWork>,
    by: SignedIn,
) -> Result<Json<Vec<GoesOn>>, Problem> {
    Ok(Json(long_work.going_on(&by).await?))
}
