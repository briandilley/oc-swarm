//! Where people manage model servers and share their models.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, patch, post, put},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids, ModelAdder},
};
use crate::{
    hosts::Saved,
    identity::SignedIn,
    model_server::{Listing, Protocol, is_model_name, parse_address},
    models::{
        AddedModel, Audience, ModelGrant, ModelServer, ModelSettings, Models, NewKey,
        ServerSettings, UsableModel,
    },
    name::Name,
    providers::key_problem,
    vault::Secret,
};

/// More than any model has, so that nothing can overflow.
const MOST_TOKENS: i32 = 100_000_000;
const MOST_REQUESTS: i32 = 1000;

pub fn router() -> Router<App> {
    Router::new()
        .route("/shared-models", get(usable))
        .route("/model-audiences", get(audiences))
        .route("/model-servers", get(list).post(add))
        .route(
            "/model-servers/{id}",
            get(show).patch(change).delete(remove),
        )
        .route("/model-servers/{id}/found", get(found))
        .route("/model-servers/{id}/models", post(publish))
        .route(
            "/model-servers/{id}/models/{model}",
            patch(change_model).delete(remove_model),
        )
        .route(
            "/model-servers/{id}/models/{model}/published",
            put(show_model).delete(hide_model),
        )
        .route(
            "/model-servers/{id}/models/{model}/access/{holder}",
            put(give_access).delete(take_access),
        )
}

pub async fn usable(
    State(models): State<Models>,
    by: SignedIn,
) -> Result<Json<Vec<UsableModel>>, Problem> {
    Ok(Json(models.usable(by.user_id).await?))
}

async fn audiences(
    State(models): State<Models>,
    ModelAdder(_): ModelAdder,
) -> Result<Json<Vec<ModelGrant>>, Problem> {
    Ok(Json(models.audiences().await?))
}

async fn list(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
) -> Result<Json<Vec<ModelServer>>, Problem> {
    Ok(Json(models.servers(&by, None).await?))
}

async fn show(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids(id): Ids<Uuid>,
) -> Result<Json<ModelServer>, Problem> {
    let server = models.servers(&by, Some(id)).await?.pop();
    Ok(Json(server.ok_or(Problem::NOT_FOUND)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnteredServer {
    name: String,
    address: String,
    /// Empty if it needs none. Missing to keep the saved one.
    key: Option<Secret>,
    most_requests: i32,
}

impl EnteredServer {
    fn check(self) -> Result<ServerSettings, Problem> {
        let name = Name::parse(&self.name).map_err(Problem::mistake)?;
        let address = parse_address(&self.address).map_err(Problem::mistake)?;
        let key = match self.key {
            None => NewKey::Keep,
            Some(key) if key.reveal().trim().is_empty() => NewKey::None,
            Some(key) => {
                let key = Secret::new(key.reveal().trim());
                if let Some(mistake) = key_problem(key.reveal()) {
                    return Err(Problem::mistake(mistake));
                }
                NewKey::Set(key)
            }
        };
        Ok(ServerSettings {
            name,
            address,
            key,
            most_requests: at_once(self.most_requests)?,
        })
    }
}

fn at_once(requests: i32) -> Result<i32, Problem> {
    if (1..=MOST_REQUESTS).contains(&requests) {
        Ok(requests)
    } else {
        Err(Problem::mistake(format!(
            "Choose between 1 and {MOST_REQUESTS} requests at once."
        )))
    }
}

#[derive(Serialize)]
struct Added {
    id: Uuid,
}

async fn add(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Body(entered): Body<EnteredServer>,
) -> Result<Json<Added>, Problem> {
    let new = entered.check()?;
    match models.add_server(&by, &new).await? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("model server", new.name.as_str())),
    }
}

async fn change(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids(id): Ids<Uuid>,
    Body(entered): Body<EnteredServer>,
) -> Result<StatusCode, Problem> {
    let new = entered.check()?;
    let saved = models.change_server(&by, id, &new).await?;
    saved.or_problem("model server", new.name.as_str())
}

async fn remove(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    without_name(models.remove_server(&by, id).await?)
}

/// For changes in which no name can be taken.
fn without_name(saved: Saved) -> Result<StatusCode, Problem> {
    saved.or_problem("model", "")
}

async fn found(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Listing>, Problem> {
    let found = models.found(&by, id).await?.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(found.map_err(Problem::conflict)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnteredModel {
    /// Only counts when it is published for the first time.
    #[serde(default)]
    model: String,
    name: String,
    protocol: Protocol,
    context: i32,
    longest_answer: i32,
    tools: bool,
    pictures: bool,
    most_requests: Option<i32>,
    /// Otherwise only for whoever publishes it. Also only counts then.
    #[serde(default)]
    everyone: bool,
}

impl EnteredModel {
    fn check(self) -> Result<ModelSettings, Problem> {
        if !(1..=MOST_TOKENS).contains(&self.context) {
            return Err(Problem::mistake(
                "Enter how many tokens of context the model has.",
            ));
        }
        if !(1..=self.context).contains(&self.longest_answer) {
            return Err(Problem::mistake(
                "The longest answer has to fit into the context.",
            ));
        }
        Ok(ModelSettings {
            name: Name::parse(&self.name).map_err(Problem::mistake)?,
            model: self.model,
            protocol: self.protocol,
            context: self.context,
            longest_answer: self.longest_answer,
            tools: self.tools,
            pictures: self.pictures,
            most_requests: self.most_requests.map(at_once).transpose()?,
        })
    }
}

async fn publish(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids(server): Ids<Uuid>,
    Body(entered): Body<EnteredModel>,
) -> Result<Json<Added>, Problem> {
    if !is_model_name(&entered.model) {
        return Err(Problem::mistake("Enter what the server calls the model."));
    }
    let everyone = entered.everyone;
    let new = entered.check()?;
    match models.publish(&by, server, &new, everyone).await? {
        AddedModel::Done(id) => Ok(Json(Added { id })),
        AddedModel::Missing => Err(Problem::NOT_FOUND),
        AddedModel::NameTaken => Err(Problem::name_taken("shared model", new.name.as_str())),
        AddedModel::Known => Err(Problem::mistake(format!(
            "{} is already in the list of this server's shared models.",
            new.model
        ))),
    }
}

async fn change_model(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids((server, id)): Ids<(Uuid, Uuid)>,
    Body(entered): Body<EnteredModel>,
) -> Result<StatusCode, Problem> {
    let new = entered.check()?;
    let saved = models.change_model(&by, server, id, &new).await?;
    saved.or_problem("shared model", new.name.as_str())
}

async fn remove_model(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids((server, id)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    without_name(models.remove_model(&by, server, id).await?)
}

async fn show_model(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids((server, id)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    without_name(models.set_published(&by, server, id, true).await?)
}

async fn hide_model(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids((server, id)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    without_name(models.set_published(&by, server, id, false).await?)
}

async fn give_access(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids((server, id, audience)): Ids<(Uuid, Uuid, Audience)>,
) -> Result<StatusCode, Problem> {
    without_name(models.set_grant(&by, server, id, audience, true).await?)
}

async fn take_access(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids((server, id, audience)): Ids<(Uuid, Uuid, Audience)>,
) -> Result<StatusCode, Problem> {
    without_name(models.set_grant(&by, server, id, audience, false).await?)
}
