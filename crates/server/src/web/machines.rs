//! What people see of the machines they may use, as pages and as JSON.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use serde::Serialize;
use uuid::Uuid;

use super::{ApiReply, ApiUser, App, Reply, api_failed, api_problem, failed, problem};
use crate::{
    access::Access,
    hosts::{Hosts, Machine},
    identity::SignedIn,
    pages,
};

pub(super) fn router() -> Router<App> {
    Router::new()
        .route("/", get(list))
        .route("/machines/{id}", get(show))
        .route("/api/machines", get(api_list))
        .route("/api/machines/{id}", get(api_show))
}

/// A machine as its users see it. Leaves out which host it is on.
#[derive(Serialize)]
pub struct MachineView {
    pub id: Uuid,
    pub name: String,
    pub system: &'static str,
    pub state: MachineState,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MachineState {
    Online,
    /// Work there can finish, but nothing new can start.
    Draining,
    Offline,
}

impl MachineView {
    fn new(machine: Machine, hosts: &Hosts) -> Self {
        let state = if !hosts.is_online(machine.host_id) {
            MachineState::Offline
        } else if !machine.takes_new_work() {
            MachineState::Draining
        } else {
            MachineState::Online
        };
        Self {
            id: machine.id,
            name: machine.name,
            system: machine.system.key(),
            state,
        }
    }
}

async fn all(access: &Access, hosts: &Hosts, by: &SignedIn) -> sqlx::Result<Vec<MachineView>> {
    let machines = access.machines(by.user_id).await?;
    let view = |machine| MachineView::new(machine, hosts);
    Ok(machines.into_iter().map(view).collect())
}

async fn one(
    access: &Access,
    hosts: &Hosts,
    by: &SignedIn,
    id: Uuid,
) -> sqlx::Result<Option<MachineView>> {
    let machine = access.machine(by.user_id, id).await?;
    Ok(machine.map(|machine| MachineView::new(machine, hosts)))
}

async fn list(State(access): State<Access>, State(hosts): State<Hosts>, by: SignedIn) -> Reply {
    let machines = all(&access, &hosts, &by).await.map_err(failed)?;
    Ok(pages::machines::list(&by, &machines).into_response())
}

async fn show(
    State(access): State<Access>,
    State(hosts): State<Hosts>,
    by: SignedIn,
    Path(id): Path<Uuid>,
) -> Reply {
    match one(&access, &hosts, &by, id).await.map_err(failed)? {
        Some(machine) => Ok(pages::machines::show(&by, &machine).into_response()),
        None => Ok(problem(StatusCode::NOT_FOUND)),
    }
}

async fn api_list(
    State(access): State<Access>,
    State(hosts): State<Hosts>,
    ApiUser(by): ApiUser,
) -> ApiReply {
    let machines = all(&access, &hosts, &by).await.map_err(api_failed)?;
    Ok(Json(machines).into_response())
}

async fn api_show(
    State(access): State<Access>,
    State(hosts): State<Hosts>,
    ApiUser(by): ApiUser,
    Path(id): Path<Uuid>,
) -> ApiReply {
    match one(&access, &hosts, &by, id).await.map_err(api_failed)? {
        Some(machine) => Ok(Json(machine).into_response()),
        None => Err(api_problem(StatusCode::NOT_FOUND)),
    }
}
