//! The pages where administrators manage hosts and machines.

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

use super::{Administrator, App, Reply, failed, problem};
use crate::{
    hosts::{Hosts, Saved, System},
    identity::SignedIn,
    name::Name,
    pages,
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/hosts", get(list).post(add))
        .route("/hosts/{id}", get(show).post(rename))
        .route("/hosts/{id}/remove", post(remove))
        .route("/hosts/{id}/code", post(create_code))
        .route("/hosts/{id}/machines", post(add_machine))
        .route("/hosts/{id}/machines/{machine}", post(change_machine))
        .route(
            "/hosts/{id}/machines/{machine}/remove",
            post(remove_machine),
        )
}

async fn list(State(hosts): State<Hosts>, Administrator(by): Administrator) -> Reply {
    list_page(&hosts, &by, "", None).await
}

async fn list_page(hosts: &Hosts, by: &SignedIn, name: &str, mistake: Option<&str>) -> Reply {
    let all = hosts.list().await.map_err(failed)?;
    let machines = hosts.machines().await.map_err(failed)?;
    let page = pages::hosts::list(by, &all, &machines, name, mistake);
    Ok((status(mistake), page).into_response())
}

async fn show(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    host_page(&hosts, &by, id, None).await
}

async fn host_page(hosts: &Hosts, by: &SignedIn, id: Uuid, mistake: Option<&str>) -> Reply {
    let Some(host) = hosts.get(id).await.map_err(failed)? else {
        return Ok(problem(StatusCode::NOT_FOUND));
    };
    let mut machines = hosts.machines().await.map_err(failed)?;
    machines.retain(|machine| machine.host_id == id);
    let page = pages::hosts::show(by, &host, &machines, mistake);
    Ok((status(mistake), page).into_response())
}

fn status(mistake: Option<&str>) -> StatusCode {
    match mistake {
        Some(_) => StatusCode::UNPROCESSABLE_ENTITY,
        None => StatusCode::OK,
    }
}

fn to_host(id: Uuid) -> Response {
    Redirect::to(&format!("/hosts/{id}")).into_response()
}

#[derive(Deserialize)]
struct HostForm {
    name: String,
}

async fn add(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Form(form): Form<HostForm>,
) -> Reply {
    let name = match Name::parse(&form.name) {
        Ok(name) => name,
        Err(mistake) => return list_page(&hosts, &by, &form.name, Some(&mistake)).await,
    };
    match hosts.add(&by, &name).await.map_err(failed)? {
        Some(id) => Ok(to_host(id)),
        None => {
            let mistake = format!("There is already a host called {}.", name.as_str());
            list_page(&hosts, &by, name.as_str(), Some(&mistake)).await
        }
    }
}

async fn rename(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
    Form(form): Form<HostForm>,
) -> Reply {
    let name = match Name::parse(&form.name) {
        Ok(name) => name,
        Err(mistake) => return host_page(&hosts, &by, id, Some(&mistake)).await,
    };
    let saved = hosts.rename(&by, id, &name).await.map_err(failed)?;
    after(saved, &hosts, &by, id, "host", &name).await
}

/// Shows the host again, with an explanation if the change wasn't saved.
async fn after(
    saved: Saved,
    hosts: &Hosts,
    by: &SignedIn,
    host: Uuid,
    kind: &str,
    name: &Name,
) -> Reply {
    match saved {
        Saved::Done => Ok(to_host(host)),
        Saved::Missing => Ok(problem(StatusCode::NOT_FOUND)),
        Saved::NameTaken => {
            let mistake = format!("There is already a {kind} called {}.", name.as_str());
            host_page(hosts, by, host, Some(&mistake)).await
        }
    }
}

async fn remove(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    hosts.remove(&by, id).await.map_err(failed)?;
    Ok(Redirect::to("/hosts").into_response())
}

async fn create_code(
    State(hosts): State<Hosts>,
    State(url): State<Url>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    let Some(host) = hosts.get(id).await.map_err(failed)? else {
        return Ok(problem(StatusCode::NOT_FOUND));
    };
    let Some(code) = hosts.create_code(&by, id).await.map_err(failed)? else {
        return Ok(problem(StatusCode::NOT_FOUND));
    };
    Ok(pages::hosts::code(&by, &host, &code, &url).into_response())
}

#[derive(Deserialize)]
struct MachineForm {
    name: String,
    system: System,
}

async fn add_machine(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
    Form(form): Form<MachineForm>,
) -> Reply {
    let name = match Name::parse(&form.name) {
        Ok(name) => name,
        Err(mistake) => return host_page(&hosts, &by, id, Some(&mistake)).await,
    };
    let saved = hosts
        .add_machine(&by, id, &name, form.system)
        .await
        .map_err(failed)?;
    after(saved, &hosts, &by, id, "machine", &name).await
}

async fn change_machine(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path((id, machine)): Path<(Uuid, Uuid)>,
    Form(form): Form<MachineForm>,
) -> Reply {
    let name = match Name::parse(&form.name) {
        Ok(name) => name,
        Err(mistake) => return host_page(&hosts, &by, id, Some(&mistake)).await,
    };
    let saved = hosts
        .change_machine(&by, machine, &name, form.system)
        .await
        .map_err(failed)?;
    after(saved, &hosts, &by, id, "machine", &name).await
}

async fn remove_machine(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path((id, machine)): Path<(Uuid, Uuid)>,
) -> Reply {
    hosts.remove_machine(&by, machine).await.map_err(failed)?;
    Ok(to_host(id))
}
