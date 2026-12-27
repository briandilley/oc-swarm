//! What people see of the machines they may use.

use axum::{Json, Router, extract::State, routing::get};
use serde::Serialize;
use uuid::Uuid;

use super::{App, Problem, request::Ids};
use crate::{
    access::Access,
    hosts::{Hosts, Machine, NetworkSettings, System},
    identity::SignedIn,
    sandboxes::{Opening, Sandboxes},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/machines", get(list))
        .route("/machines/{id}", get(show))
}

/// A machine as its users see it. Leaves out which host it is on.
#[derive(Serialize)]
pub struct MachineView {
    id: Uuid,
    name: String,
    system: System,
    state: MachineState,
    /// Why nothing new can run there, if so.
    unavailable: Option<String>,
    /// How many more sandboxes fit, or nothing without limits.
    room: Option<u64>,
    #[serde(flatten)]
    network: NetworkSettings,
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
    fn new(machine: Machine, opening: Opening, hosts: &Hosts) -> Self {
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
            unavailable: opening.unavailable,
            room: opening.room,
            network: machine.network,
        }
    }
}

pub async fn list(
    State(access): State<Access>,
    State(hosts): State<Hosts>,
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
) -> Result<Json<Vec<MachineView>>, Problem> {
    let machines = access.machines(by.user_id).await?;
    let openings = sandboxes.openings(&machines).await?;
    let view = |(machine, opening)| MachineView::new(machine, opening, &hosts);
    let all = machines.into_iter().zip(openings).map(view);
    Ok(Json(all.collect()))
}

async fn show(
    State(access): State<Access>,
    State(hosts): State<Hosts>,
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<MachineView>, Problem> {
    let machine = access.machine(by.user_id, id).await?;
    let machine = machine.ok_or(Problem::NOT_FOUND)?;
    let mut openings = sandboxes.openings(std::slice::from_ref(&machine)).await?;
    let opening = openings.pop().ok_or(Problem::NOT_FOUND)?;
    Ok(Json(MachineView::new(machine, opening, &hosts)))
}
