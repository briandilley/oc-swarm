//! Where people manage model servers and share their models.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{delete, get, patch, post, put},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Administrator, Body, Ids, ModelAdder},
};
use crate::{
    access::Holder,
    hosts::Saved,
    identity::SignedIn,
    model_server::{Listing, Protocol, is_model_name, parse_address, parse_host_address},
    models::{
        AddedModel, AddedServer, Audience, HostAddress, ModelGrant, ModelHost, ModelServer,
        ModelSettings, Models, NewKey, ServerSettings, UsableModel,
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
        .route("/model-hosts", get(model_hosts))
        .route(
            "/hosts/{id}/model-addresses",
            get(addresses).post(add_address),
        )
        .route(
            "/hosts/{id}/model-addresses/{address}",
            delete(remove_address),
        )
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
            "/model-servers/{id}/models/{model}/for-bots",
            put(give_bots).delete(take_from_bots),
        )
        .route(
            "/model-servers/{id}/models/{model}/access/{holder}",
            put(give_access).delete(take_access),
        )
        .route(
            "/model-servers/{id}/models/{model}/limits/{person}",
            put(set_limits).delete(remove_limits),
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
    /// Which one reaches it. Missing if the swarm's server does.
    host_id: Option<Uuid>,
    /// Empty if it needs none. Missing to keep the saved one.
    key: Option<Secret>,
    most_requests: i32,
}

impl EnteredServer {
    fn check(self) -> Result<ServerSettings, Problem> {
        let name = Name::parse(&self.name).map_err(Problem::mistake)?;
        let address = match self.host_id {
            Some(_) => parse_host_address(&self.address),
            None => parse_address(&self.address),
        };
        let address = address.map_err(Problem::mistake)?;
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
            host: self.host_id,
            key,
            most_requests: at_once(self.most_requests)?,
        })
    }
}

fn at_once(requests: i32) -> Result<i32, Problem> {
    in_range(requests, "at once")
}

fn in_range(requests: i32, when: &str) -> Result<i32, Problem> {
    if (1..=MOST_REQUESTS).contains(&requests) {
        Ok(requests)
    } else {
        Err(Problem::mistake(format!(
            "Choose between 1 and {MOST_REQUESTS} requests {when}."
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
        AddedServer::Done(id) => Ok(Json(Added { id })),
        AddedServer::NameTaken => Err(Problem::name_taken("model server", new.name.as_str())),
        AddedServer::Refused(why) => Err(Problem::mistake(why)),
    }
}

async fn model_hosts(
    State(models): State<Models>,
    ModelAdder(_): ModelAdder,
) -> Result<Json<Vec<ModelHost>>, Problem> {
    Ok(Json(models.hosts_with_addresses().await?))
}

async fn addresses(
    State(models): State<Models>,
    Administrator(_): Administrator,
    Ids(host): Ids<Uuid>,
) -> Result<Json<Vec<HostAddress>>, Problem> {
    Ok(Json(models.addresses_of(host).await?))
}

#[derive(Deserialize)]
struct EnteredAddress {
    address: String,
}

async fn add_address(
    State(models): State<Models>,
    Administrator(by): Administrator,
    Ids(host): Ids<Uuid>,
    Body(entered): Body<EnteredAddress>,
) -> Result<StatusCode, Problem> {
    let address = parse_host_address(&entered.address).map_err(Problem::mistake)?;
    without_name(models.add_address(&by, host, &address).await?)
}

async fn remove_address(
    State(models): State<Models>,
    Administrator(by): Administrator,
    Ids((host, id)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    without_name(models.remove_address(&by, host, id).await?)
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

/// For a shared model. Its name is unique for everyone, so another person may have it, and whoever
/// asks may not know that model.
const NOT_FREE: &str = "This name isn't free. Choose another one.";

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
        AddedModel::NameTaken => Err(Problem::mistake(NOT_FREE)),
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
    match saved {
        Saved::NameTaken => Err(Problem::mistake(NOT_FREE)),
        saved => without_name(saved),
    }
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

async fn give_bots(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids((server, id)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    without_name(models.set_for_bots(&by, server, id, true).await?)
}

async fn take_from_bots(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids((server, id)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    without_name(models.set_for_bots(&by, server, id, false).await?)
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnteredLimits {
    at_once: Option<i32>,
    per_minute: Option<i32>,
}

async fn set_limits(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids((server, id, holder)): Ids<(Uuid, Uuid, Holder)>,
    Body(entered): Body<EnteredLimits>,
) -> Result<StatusCode, Problem> {
    let limits = [
        entered.at_once.map(at_once).transpose()?,
        entered
            .per_minute
            .map(|most| in_range(most, "per minute"))
            .transpose()?,
    ];
    if limits == [None, None] {
        return Err(Problem::mistake("Enter at least one of the two numbers."));
    }
    without_name(change_limits(&models, &by, (server, id, holder), limits).await?)
}

async fn remove_limits(
    State(models): State<Models>,
    ModelAdder(by): ModelAdder,
    Ids(at): Ids<(Uuid, Uuid, Holder)>,
) -> Result<StatusCode, Problem> {
    without_name(change_limits(&models, &by, at, [None, None]).await?)
}

/// Only people have them. For a group, it wouldn't be clear whether its members share one.
async fn change_limits(
    models: &Models,
    by: &SignedIn,
    (server, id, holder): (Uuid, Uuid, Holder),
    limits: [Option<i32>; 2],
) -> sqlx::Result<Saved> {
    match holder {
        Holder::Person(person) => models.set_limits(by, server, id, person, limits).await,
        Holder::Group(_) => Ok(Saved::Missing),
    }
}
