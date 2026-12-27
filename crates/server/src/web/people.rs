//! The pages where administrators manage people and groups.

use axum::{
    Form, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use url::Url;
use uuid::Uuid;

use super::{Administrator, App, Reply, USERNAME_RULES, failed, mistake_status, problem};
use crate::{
    hosts::Saved,
    identity::{SignedIn, parse_username},
    name::Name,
    pages,
    people::{Changed, People},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/people", get(list).post(add))
        .route("/people/{id}", get(show))
        .route("/people/{id}/link", post(create_link))
        .route("/people/{id}/link/cancel", post(cancel_link))
        .route("/people/{id}/administrator", post(set_administrator))
        .route("/people/{id}/remove", post(remove))
        .route("/groups", post(add_group))
        .route("/groups/{id}", get(show_group).post(rename_group))
        .route("/groups/{id}/members", post(set_member))
        .route("/groups/{id}/remove", post(remove_group))
}

async fn list(State(people): State<People>, Administrator(by): Administrator) -> Reply {
    list_page(&people, &by, None).await
}

async fn list_page(people: &People, by: &SignedIn, mistake: Option<&str>) -> Reply {
    let everyone = people.list().await.map_err(failed)?;
    let groups = people.groups().await.map_err(failed)?;
    let page = pages::people::list(by, &everyone, &groups, mistake);
    Ok((mistake_status(mistake), page).into_response())
}

async fn show(
    State(people): State<People>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    person_page(&people, &by, id, None).await
}

async fn person_page(people: &People, by: &SignedIn, id: Uuid, mistake: Option<&str>) -> Reply {
    let Some(person) = people.get(id).await.map_err(failed)? else {
        return Ok(problem(StatusCode::NOT_FOUND));
    };
    let mut groups = people.groups().await.map_err(failed)?;
    groups.retain(|group| group.members.contains(&person.username));
    let page = pages::people::show(by, &person, &groups, mistake);
    Ok((mistake_status(mistake), page).into_response())
}

fn to_person(id: Uuid) -> Response {
    Redirect::to(&format!("/people/{id}")).into_response()
}

fn to_group(id: Uuid) -> Response {
    Redirect::to(&format!("/groups/{id}")).into_response()
}

#[derive(Deserialize)]
struct PersonForm {
    username: String,
}

async fn add(
    State(people): State<People>,
    Administrator(by): Administrator,
    Form(form): Form<PersonForm>,
) -> Reply {
    let Some(username) = parse_username(&form.username) else {
        return list_page(&people, &by, Some(USERNAME_RULES)).await;
    };
    match people.add(&by, &username).await.map_err(failed)? {
        Some(id) => Ok(to_person(id)),
        None => {
            let mistake = format!("There is already someone called {username}.");
            list_page(&people, &by, Some(&mistake)).await
        }
    }
}

async fn create_link(
    State(people): State<People>,
    State(url): State<Url>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    let person = people.get(id).await.map_err(failed)?;
    let link = people.create_link(&by, id).await.map_err(failed)?;
    match (person, link) {
        (Some(person), Some(link)) => {
            Ok(pages::people::link(&by, &person, &link, &url).into_response())
        }
        _ => Ok(problem(StatusCode::NOT_FOUND)),
    }
}

async fn cancel_link(
    State(people): State<People>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    people.cancel_link(&by, id).await.map_err(failed)?;
    Ok(to_person(id))
}

#[derive(Deserialize)]
struct AdministratorForm {
    administrator: bool,
}

async fn set_administrator(
    State(people): State<People>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
    Form(form): Form<AdministratorForm>,
) -> Reply {
    let changed = people
        .set_administrator(&by, id, form.administrator)
        .await
        .map_err(failed)?;
    after(changed, to_person(id), &people, &by, id).await
}

async fn remove(
    State(people): State<People>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    let changed = people.remove(&by, id).await.map_err(failed)?;
    let next = Redirect::to("/people").into_response();
    after(changed, next, &people, &by, id).await
}

async fn after(
    changed: Changed,
    next: Response,
    people: &People,
    by: &SignedIn,
    id: Uuid,
) -> Reply {
    match changed {
        Changed::Done => Ok(next),
        Changed::Missing => Ok(problem(StatusCode::NOT_FOUND)),
        Changed::LastAdministrator => {
            let mistake = "This is the only administrator who can sign in. Make someone else an \
                           administrator first.";
            person_page(people, by, id, Some(mistake)).await
        }
    }
}

#[derive(Deserialize)]
struct GroupForm {
    name: String,
}

async fn add_group(
    State(people): State<People>,
    Administrator(by): Administrator,
    Form(form): Form<GroupForm>,
) -> Reply {
    let name = match Name::parse(&form.name) {
        Ok(name) => name,
        Err(mistake) => return list_page(&people, &by, Some(&mistake)).await,
    };
    match people.add_group(&by, &name).await.map_err(failed)? {
        Some(id) => Ok(to_group(id)),
        None => {
            let mistake = format!("There is already a group called {}.", name.as_str());
            list_page(&people, &by, Some(&mistake)).await
        }
    }
}

async fn show_group(
    State(people): State<People>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    group_page(&people, &by, id, None).await
}

async fn group_page(people: &People, by: &SignedIn, id: Uuid, mistake: Option<&str>) -> Reply {
    let Some(group) = people.group(id).await.map_err(failed)? else {
        return Ok(problem(StatusCode::NOT_FOUND));
    };
    let everyone = people.list().await.map_err(failed)?;
    let page = pages::people::group(by, &group, &everyone, mistake);
    Ok((mistake_status(mistake), page).into_response())
}

async fn rename_group(
    State(people): State<People>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
    Form(form): Form<GroupForm>,
) -> Reply {
    let name = match Name::parse(&form.name) {
        Ok(name) => name,
        Err(mistake) => return group_page(&people, &by, id, Some(&mistake)).await,
    };
    match people.rename_group(&by, id, &name).await.map_err(failed)? {
        Saved::Done => Ok(to_group(id)),
        Saved::Missing => Ok(problem(StatusCode::NOT_FOUND)),
        Saved::NameTaken => {
            let mistake = format!("There is already a group called {}.", name.as_str());
            group_page(&people, &by, id, Some(&mistake)).await
        }
    }
}

#[derive(Deserialize)]
struct MemberForm {
    username: String,
    member: bool,
}

async fn set_member(
    State(people): State<People>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
    Form(form): Form<MemberForm>,
) -> Reply {
    people
        .set_member(&by, id, &form.username, form.member)
        .await
        .map_err(failed)?;
    Ok(to_group(id))
}

async fn remove_group(
    State(people): State<People>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    people.remove_group(&by, id).await.map_err(failed)?;
    Ok(Redirect::to("/people").into_response())
}
