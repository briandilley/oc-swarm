//! Where people manage their own AI connections. Nobody else's exist here.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, patch, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
};
use crate::{
    agent_models::Offered,
    ai::{AiConnection, AiConnections},
    identity::SignedIn,
    models::Models,
    name::Name,
    plans::Plans,
    providers::{Checked, Model, Provider, Service, key_problem},
    sessions::Sessions,
    vault::Secret,
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/ai-connections", get(list).post(add))
        .route("/ai-connections/{id}", patch(rename).delete(disconnect))
        .route("/ai-connections/{id}/check", post(check))
        .route("/ai-connections/{id}/models", get(models))
        .route("/agent-models", get(shared))
}

async fn list(
    State(connections): State<AiConnections>,
    by: SignedIn,
) -> Result<Json<Vec<AiConnection>>, Problem> {
    Ok(Json(connections.list(&by).await?))
}

#[derive(Deserialize)]
struct NewConnection {
    name: String,
    provider: Provider,
    /// Only for compatible services.
    #[serde(default)]
    address: String,
    key: Secret,
}

#[derive(Serialize)]
struct Added {
    id: Uuid,
}

/// Every new key has to pass this, wherever it comes from.
pub fn check_new(name: &str, key: &Secret) -> Result<(Name, Secret), Problem> {
    let name = Name::parse(name).map_err(Problem::mistake)?;
    let key = Secret::new(key.reveal().trim());
    match key_problem(key.reveal()) {
        Some(mistake) => Err(Problem::mistake(mistake)),
        None => Ok((name, key)),
    }
}

async fn add(
    State(connections): State<AiConnections>,
    by: SignedIn,
    Body(new): Body<NewConnection>,
) -> Result<Json<Added>, Problem> {
    let service = Service::parse(new.provider, &new.address).map_err(Problem::mistake)?;
    let (name, key) = check_new(&new.name, &new.key)?;
    match connections.add(&by, &name, &service, &key).await? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("connection", name.as_str())),
    }
}

#[derive(Deserialize)]
struct Renamed {
    name: String,
}

async fn rename(
    State(connections): State<AiConnections>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(renamed): Body<Renamed>,
) -> Result<StatusCode, Problem> {
    let name = Name::parse(&renamed.name).map_err(Problem::mistake)?;
    let saved = connections.rename(&by, id, &name).await?;
    saved.or_problem("connection", name.as_str())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Disconnected {
    /// The machines where an agent may still have the key for now.
    maybe_on: Vec<String>,
}

/// Answers once the key is gone everywhere, or after a while.
async fn disconnect(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Disconnected>, Problem> {
    // Goes on if the browser leaves.
    let ending = tokio::spawn(async move { sessions.disconnect(&by, id).await });
    let maybe_on = ending.await.map_err(anyhow::Error::from)??;
    let maybe_on = maybe_on.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(Disconnected { maybe_on }))
}

async fn check(
    State(connections): State<AiConnections>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Checked>, Problem> {
    let checked = connections.check(&by, id).await?;
    Ok(Json(checked.ok_or(Problem::NOT_FOUND)?))
}

/// Nothing if the person has no shared model that agents can use.
async fn shared(
    State(models): State<Models>,
    by: SignedIn,
) -> Result<Json<Option<Offered>>, Problem> {
    Ok(Json(models.offered(&by).await?))
}

pub async fn models(
    State(connections): State<AiConnections>,
    State(plans): State<Plans>,
    State(shared): State<Models>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Vec<Model>>, Problem> {
    if let Some(models) = plans.models(&by, id).await? {
        return Ok(Json(models));
    }
    if let Some(models) = shared.choices(&by, id).await? {
        return Ok(Json(models));
    }
    let models = connections.models(&by, id).await?;
    let models = models.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(models.map_err(Problem::conflict)?))
}
