//! What people see of the machines they may use.

use axum::{Json, Router, extract::State, routing::get};
use serde::Serialize;
use uuid::Uuid;

use super::{App, Problem, request::Ids};
use crate::{
    access::Access,
    hosts::{Hosts, Machine, System},
    identity::SignedIn,
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/machines", get(list))
        .route("/machines/{id}", get(show))
}

/// A machine as its users see it. Leaves out which host it is on.
#[derive(Serialize)]
struct MachineView {
    id: Uuid,
    name: String,
    system: System,
    state: MachineState,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum MachineState {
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
            system: machine.system,
            state,
        }
    }
}

async fn list(
    State(access): State<Access>,
    State(hosts): State<Hosts>,
    by: SignedIn,
) -> Result<Json<Vec<MachineView>>, Problem> {
    let machines = access.machines(by.user_id).await?;
    let view = |machine| MachineView::new(machine, &hosts);
    Ok(Json(machines.into_iter().map(view).collect()))
}

async fn show(
    State(access): State<Access>,
    State(hosts): State<Hosts>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<MachineView>, Problem> {
    let machine = access.machine(by.user_id, id).await?;
    let machine = machine.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(MachineView::new(machine, &hosts)))
}
