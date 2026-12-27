//! What people's agents used: all of it for themselves, and totals for administrators.

use axum::{
    Json, Router,
    extract::{Query, State},
    http::header,
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Administrator, Ids},
};
use crate::{
    database::Database,
    identity::SignedIn,
    own_usage::{self, OwnUsage},
    people::People,
    totals::{self, MOST_DAYS, PersonTotal, Totals},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/usage", get(own))
        .route("/usage/export", get(export))
        .route("/usage/shown", get(shown))
        .route("/people/usage", get(everyone))
        .route("/people/{id}/usage", get(person))
}

#[derive(Deserialize)]
struct Period {
    days: i32,
}

impl Period {
    fn days(&self) -> Result<i32, Problem> {
        if (1..=MOST_DAYS).contains(&self.days) {
            Ok(self.days)
        } else {
            Err(Problem::mistake("Choose between 1 and 90 days."))
        }
    }
}

async fn own(
    State(database): State<Database>,
    by: SignedIn,
    Query(period): Query<Period>,
) -> Result<Json<OwnUsage>, Problem> {
    let usage = own_usage::read(&database.pool, by.user_id, period.days()?).await?;
    Ok(Json(usage))
}

async fn export(
    State(database): State<Database>,
    by: SignedIn,
    Query(period): Query<Period>,
) -> Result<impl IntoResponse, Problem> {
    let text = own_usage::export(&database.pool, by.user_id, period.days()?).await?;
    let headers = [
        (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
        (
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"usage.csv\"",
        ),
    ];
    Ok((headers, text))
}

/// What administrators see about the person who asks.
async fn shown(
    State(database): State<Database>,
    by: SignedIn,
    Query(period): Query<Period>,
) -> Result<Json<Totals>, Problem> {
    let totals = totals::of(&database.pool, by.user_id, period.days()?).await?;
    Ok(Json(totals))
}

async fn everyone(
    State(database): State<Database>,
    Administrator(_): Administrator,
    Query(period): Query<Period>,
) -> Result<Json<Vec<PersonTotal>>, Problem> {
    let totals = totals::of_everyone(&database.pool, period.days()?).await?;
    Ok(Json(totals))
}

async fn person(
    State(database): State<Database>,
    State(people): State<People>,
    Administrator(_): Administrator,
    Ids(id): Ids<Uuid>,
    Query(period): Query<Period>,
) -> Result<Json<Totals>, Problem> {
    people.get(id).await?.ok_or(Problem::NOT_FOUND)?;
    let totals = totals::of(&database.pool, id, period.days()?).await?;
    Ok(Json(totals))
}
