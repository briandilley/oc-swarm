//! Where administrators manage people and groups.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    Address, App, Problem,
    account::USERNAME_RULES,
    request::{Administrator, Body, Ids},
};
use crate::{
    access::Access,
    hosts::Machine,
    identity::parse_username,
    limits::OwnShare,
    name::Name,
    people::{Changed, Group, People, Person},
    sandboxes::Sandboxes,
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/people", get(list).post(add))
        .route("/people/{id}", get(show).patch(change).delete(remove))
        .route("/people/{id}/shares", get(shares))
        .route("/people/{id}/link", post(create_link).delete(cancel_link))
        .route("/groups", get(groups).post(add_group))
        .route(
            "/groups/{id}",
            get(show_group).patch(rename_group).delete(remove_group),
        )
        .route(
            "/groups/{id}/members/{person}",
            put(add_member).delete(remove_member),
        )
}

#[derive(Serialize)]
struct Added {
    id: Uuid,
}

async fn list(
    State(people): State<People>,
    Administrator(_): Administrator,
) -> Result<Json<Vec<Person>>, Problem> {
    Ok(Json(people.list().await?))
}

async fn show(
    State(people): State<People>,
    Administrator(_): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Person>, Problem> {
    Ok(Json(people.get(id).await?.ok_or(Problem::NOT_FOUND)?))
}

/// What a person may have on one of their machines, and has.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareOn {
    id: Uuid,
    host_id: Uuid,
    name: String,
    #[serde(flatten)]
    share: OwnShare,
}

async fn shares(
    State(access): State<Access>,
    State(sandboxes): State<Sandboxes>,
    Administrator(_): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Vec<ShareOn>>, Problem> {
    let machines = access.machines(id).await?;
    let capacity = sandboxes.capacity(&machines).await?;
    let on = |machine: Machine| ShareOn {
        share: capacity.own_share(&machine, id),
        id: machine.id,
        host_id: machine.host_id,
        name: machine.name,
    };
    Ok(Json(machines.into_iter().map(on).collect()))
}

#[derive(Deserialize)]
struct NewPerson {
    username: String,
}

async fn add(
    State(people): State<People>,
    Administrator(by): Administrator,
    Body(person): Body<NewPerson>,
) -> Result<Json<Added>, Problem> {
    let username = parse_username(&person.username).ok_or(Problem::mistake(USERNAME_RULES))?;
    match people.add(&by, &username).await? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::mistake(format!(
            "There is already someone called {username}."
        ))),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersonChange {
    administrator: Option<bool>,
    may_add_models: Option<bool>,
    may_have_bots: Option<bool>,
}

async fn change(
    State(people): State<People>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
    Body(change): Body<PersonChange>,
) -> Result<StatusCode, Problem> {
    if let Some(administrator) = change.administrator {
        or_problem(people.set_administrator(&by, id, administrator).await?)?;
    }
    if let Some(may) = change.may_add_models {
        or_problem(people.set_may_add_models(&by, id, may).await?)?;
    }
    if let Some(may) = change.may_have_bots {
        or_problem(people.set_may_have_bots(&by, id, may).await?)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(people): State<People>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    or_problem(people.remove(&by, id).await?)
}

fn or_problem(changed: Changed) -> Result<StatusCode, Problem> {
    match changed {
        Changed::Done => Ok(StatusCode::NO_CONTENT),
        Changed::Missing => Err(Problem::NOT_FOUND),
        Changed::LastAdministrator => Err(Problem::mistake(
            "This is the only administrator who can sign in with a password or passkey. Make \
             someone else who can an administrator first.",
        )),
    }
}

/// Where the person chooses how to sign in. It can't be shown again.
#[derive(Serialize)]
struct Link {
    link: String,
}

async fn create_link(
    State(people): State<People>,
    State(address): State<Address>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Link>, Problem> {
    let link = people.create_link(&by, id).await?;
    let link = link.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(Link {
        link: format!("{}setup/{}", address.url, link.reveal()),
    }))
}

async fn cancel_link(
    State(people): State<People>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    people.cancel_link(&by, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

async fn groups(
    State(people): State<People>,
    Administrator(_): Administrator,
) -> Result<Json<Vec<Group>>, Problem> {
    Ok(Json(people.groups().await?))
}

async fn show_group(
    State(people): State<People>,
    Administrator(_): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Group>, Problem> {
    Ok(Json(people.group(id).await?.ok_or(Problem::NOT_FOUND)?))
}

async fn add_group(
    State(people): State<People>,
    Administrator(by): Administrator,
    Body(named): Body<Named>,
) -> Result<Json<Added>, Problem> {
    let name = Name::parse(&named.name).map_err(Problem::mistake)?;
    match people.add_group(&by, &name).await? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("group", name.as_str())),
    }
}

async fn rename_group(
    State(people): State<People>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
    Body(named): Body<Named>,
) -> Result<StatusCode, Problem> {
    let name = Name::parse(&named.name).map_err(Problem::mistake)?;
    let saved = people.rename_group(&by, id, &name).await?;
    saved.or_problem("group", name.as_str())
}

async fn remove_group(
    State(people): State<People>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    people.remove_group(&by, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_member(
    State(people): State<People>,
    Administrator(by): Administrator,
    Ids((group, person)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    people.set_member(&by, group, person, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_member(
    State(people): State<People>,
    Administrator(by): Administrator,
    Ids((group, person)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    people.set_member(&by, group, person, false).await?;
    Ok(StatusCode::NO_CONTENT)
}
