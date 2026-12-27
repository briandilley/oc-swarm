//! The pages where administrators manage hosts and machines.

use std::ops::RangeInclusive;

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

use super::{Administrator, App, Reply, failed, mistake_status, problem};
use crate::{
    access::{Access, Grant, Holder},
    hosts::{Hosts, Saved, System},
    identity::SignedIn,
    name::Name,
    pages,
    people::People,
};

/// In seconds. The database enforces the same range.
pub const OUTAGE_LIMITS: RangeInclusive<i32> = 10..=86_400;

pub(super) fn router() -> Router<App> {
    Router::new()
        .route("/hosts", get(list).post(add))
        .route("/hosts/{id}", get(show).post(rename))
        .route("/hosts/{id}/remove", post(remove))
        .route("/hosts/{id}/code", post(create_code))
        .route("/hosts/{id}/revoke", post(revoke))
        .route("/hosts/{id}/drain", post(drain_host))
        .route("/hosts/{id}/outage-limit", post(set_outage_limit))
        .route("/hosts/{id}/machines/{machine}/drain", post(drain_machine))
        .route("/hosts/{id}/machines", post(add_machine))
        .route(
            "/hosts/{id}/machines/{machine}",
            get(show_machine).post(change_machine),
        )
        .route("/hosts/{id}/machines/{machine}/access", post(set_grant))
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
    Ok((mistake_status(mistake), page).into_response())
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
    Ok((mistake_status(mistake), page).into_response())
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

async fn revoke(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
) -> Reply {
    hosts.revoke(&by, id).await.map_err(failed)?;
    Ok(to_host(id))
}

#[derive(Deserialize)]
struct DrainForm {
    draining: bool,
}

async fn drain_host(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
    Form(form): Form<DrainForm>,
) -> Reply {
    hosts
        .drain_host(&by, id, form.draining)
        .await
        .map_err(failed)?;
    Ok(to_host(id))
}

async fn drain_machine(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path((id, machine)): Path<(Uuid, Uuid)>,
    Form(form): Form<DrainForm>,
) -> Reply {
    hosts
        .drain_machine(&by, machine, form.draining)
        .await
        .map_err(failed)?;
    Ok(to_machine(id, machine))
}

#[derive(Deserialize)]
struct OutageLimitForm {
    seconds: String,
}

async fn set_outage_limit(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path(id): Path<Uuid>,
    Form(form): Form<OutageLimitForm>,
) -> Reply {
    let seconds = form.seconds.trim().parse().ok();
    let Some(seconds) = seconds.filter(|seconds| OUTAGE_LIMITS.contains(seconds)) else {
        let mistake = "Choose an outage limit between 10 seconds and 86400, which is a day.";
        return host_page(&hosts, &by, id, Some(mistake)).await;
    };
    hosts
        .set_outage_limit(&by, id, seconds)
        .await
        .map_err(failed)?;
    Ok(to_host(id))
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

async fn show_machine(
    State(app): State<App>,
    Administrator(by): Administrator,
    Path((host, machine)): Path<(Uuid, Uuid)>,
) -> Reply {
    machine_page(&app, &by, host, machine, None).await
}

async fn machine_page(
    app: &App,
    by: &SignedIn,
    host: Uuid,
    machine: Uuid,
    mistake: Option<&str>,
) -> Reply {
    let host = app.hosts.get(host).await.map_err(failed)?;
    let machine = app.hosts.machine(machine).await.map_err(failed)?;
    let (Some(host), Some(machine)) = (host, machine) else {
        return Ok(problem(StatusCode::NOT_FOUND));
    };
    let grants = app.access.grants(machine.id).await.map_err(failed)?;
    let others = without_access(&app.people, &grants).await.map_err(failed)?;
    let page = pages::hosts::machine(by, &host, &machine, &grants, &others, mistake);
    Ok((mistake_status(mistake), page).into_response())
}

/// The people and groups who could still be given access.
async fn without_access(people: &People, grants: &[Grant]) -> sqlx::Result<Vec<Grant>> {
    let everyone = people.list().await?.into_iter().map(|person| Grant {
        holder: Holder::Person(person.id),
        name: person.username,
    });
    let groups = people.groups().await?.into_iter().map(|group| Grant {
        holder: Holder::Group(group.id),
        name: group.name,
    });
    let has = |holder| grants.iter().any(|grant| grant.holder == holder);
    Ok(everyone
        .chain(groups)
        .filter(|one| !has(one.holder))
        .collect())
}

async fn change_machine(
    State(app): State<App>,
    Administrator(by): Administrator,
    Path((host, machine)): Path<(Uuid, Uuid)>,
    Form(form): Form<MachineForm>,
) -> Reply {
    let name = match Name::parse(&form.name) {
        Ok(name) => name,
        Err(mistake) => return machine_page(&app, &by, host, machine, Some(&mistake)).await,
    };
    let changed = app.hosts.change_machine(&by, machine, &name, form.system);
    match changed.await.map_err(failed)? {
        Saved::Done => Ok(to_machine(host, machine)),
        Saved::Missing => Ok(problem(StatusCode::NOT_FOUND)),
        Saved::NameTaken => {
            let mistake = format!("There is already a machine called {}.", name.as_str());
            machine_page(&app, &by, host, machine, Some(&mistake)).await
        }
    }
}

fn to_machine(host: Uuid, machine: Uuid) -> Response {
    Redirect::to(&format!("/hosts/{host}/machines/{machine}")).into_response()
}

#[derive(Deserialize)]
struct GrantForm {
    holder: Holder,
    granted: bool,
}

async fn set_grant(
    State(access): State<Access>,
    Administrator(by): Administrator,
    Path((host, machine)): Path<(Uuid, Uuid)>,
    Form(form): Form<GrantForm>,
) -> Reply {
    access
        .set_grant(&by, machine, form.holder, form.granted)
        .await
        .map_err(failed)?;
    Ok(to_machine(host, machine))
}

async fn remove_machine(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Path((id, machine)): Path<(Uuid, Uuid)>,
) -> Reply {
    hosts.remove_machine(&by, machine).await.map_err(failed)?;
    Ok(to_host(id))
}
