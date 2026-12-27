//! What people's agents used, as far as administrators see it.

use axum::{
    Json, Router,
    extract::{Query, State},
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
    people::People,
    totals::{self, MOST_DAYS, PersonTotal, Totals},
};

pub fn router() -> Router<App> {
    Router::new()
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
