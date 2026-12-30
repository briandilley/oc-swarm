//! What people see of the machines they may use.

use std::collections::HashMap;

use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde::Serialize;
use uuid::Uuid;

use super::{App, Problem, request::Ids};
use crate::{
    access::Access,
    hosts::{Hosts, Machine, NetworkSettings, System},
    identity::SignedIn,
    limits::OwnShare,
    line::Full,
    sandboxes::{Opening, Personal, Sandboxes},
    without_asking::{Because, Place, Wants},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/machines", get(list))
        .route("/machines/{id}", get(show))
        .route("/machines/{id}/set-up", post(set_up))
}

/// A machine as its users see it. Leaves out which host it is on, and only says which of the
/// person's own machines share one.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineView {
    id: Uuid,
    name: String,
    /// The same for all of the person's machines on one host, because they sign in to AI plans
    /// once for all of those. It is the ID of one of them, so it says nothing about the host.
    computer: Uuid,
    system: System,
    /// Whether new sandboxes run directly on the host, without a container or virtual machine.
    direct: bool,
    state: MachineState,
    /// The person's own personal sandboxes there. Empty until they set the machine up.
    personal: Vec<Personal>,
    /// Why they can't have a new sandbox there, if so.
    unavailable: Option<String>,
    /// Why a new sandbox couldn't run yet, if so. A session would wait for a place.
    full: Option<Full>,
    /// Why no agent can work there, if so. Sandboxes may still be possible.
    no_agents: Option<String>,
    /// How many more sandboxes fit, or nothing if none can.
    room: Option<u64>,
    /// What the person may have there, and has.
    share: Option<OwnShare>,
    #[serde(flatten)]
    network: NetworkSettings,
    /// Whether agents can work without asking there.
    may_work_without_asking: bool,
    /// What that means there, in short.
    without_asking_means: String,
    /// Whether the person's new sessions there work like that, unless they choose something else.
    starts_without_asking: bool,
    /// Why they don't, although the person wants that for new sessions.
    asks_because: Option<&'static str>,
    /// Tells devices that `/set-up` exists. Older servers don't have that page.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    set_up_page: bool,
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
    /// As if it was their only machine on its host.
    fn new(
        by: &SignedIn,
        machine: Machine,
        personal: Vec<Personal>,
        opening: Opening,
        hosts: &Hosts,
        agents: &HashMap<Uuid, String>,
        wants: &Wants,
    ) -> Self {
        let place = Place::on(&machine);
        let asks_because = wants.why_not(place);
        let has = agents.get(&machine.host_id).map(String::as_str);
        let state = if !hosts.is_online(machine.host_id) {
            MachineState::Offline
        } else if !machine.takes_new_work() {
            MachineState::Draining
        } else {
            MachineState::Online
        };
        Self {
            no_agents: machine.place_for_agent(by, has).err(),
            id: machine.id,
            name: machine.name,
            computer: machine.id,
            system: machine.system,
            direct: machine.sandboxes.is_direct(),
            state,
            personal,
            unavailable: opening.unavailable,
            full: opening.full,
            room: opening.room,
            share: opening.share,
            network: machine.network,
            may_work_without_asking: machine.may_work_without_asking,
            without_asking_means: place.in_short(),
            starts_without_asking: wants.without_asking && asks_because.is_none(),
            asks_because: asks_because
                .filter(|_| wants.without_asking)
                .map(Because::explain),
            set_up_page: false,
        }
    }

    /// For devices, which only ever start agents.
    pub fn for_agents(mut self) -> Self {
        let all = self.personal.iter_mut().map(|one| &mut one.unavailable);
        for unavailable in all.chain([&mut self.unavailable]) {
            *unavailable = unavailable.take().or_else(|| self.no_agents.clone());
        }
        self.set_up_page = true;
        self
    }
}

/// Which computer each host is, for someone with these machines.
fn computers(machines: &[Machine]) -> HashMap<Uuid, Uuid> {
    let mut computers = HashMap::new();
    for machine in machines {
        computers.entry(machine.host_id).or_insert(machine.id);
    }
    computers
}

pub async fn list(
    State(access): State<Access>,
    State(hosts): State<Hosts>,
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
) -> Result<Json<Vec<MachineView>>, Problem> {
    let machines = access.machines(by.user_id).await?;
    let computers = computers(&machines);
    let openings = sandboxes.openings(&by, &machines).await?;
    let mut personal = sandboxes.personal(&by, &machines).await?;
    let agents = hosts.agents_of(&by).await?;
    let wants = access.wants(by.user_id).await?;
    let view = |(machine, opening): (Machine, Opening)| {
        let personal = personal.remove(&machine.id).unwrap_or_default();
        let computer = computers[&machine.host_id];
        MachineView {
            computer,
            ..MachineView::new(&by, machine, personal, opening, &hosts, &agents, &wants)
        }
    };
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
    let one = std::slice::from_ref(&machine);
    let opening = sandboxes.openings(&by, one).await?.pop();
    let opening = opening.ok_or(Problem::NOT_FOUND)?;
    let personal = sandboxes.personal(&by, one).await?.remove(&machine.id);
    let personal = personal.unwrap_or_default();
    let agents = hosts.agents_of(&by).await?;
    let wants = access.wants(by.user_id).await?;
    // They may have lost it a moment ago.
    let computers = computers(&access.machines(by.user_id).await?);
    let computer = computers.get(&machine.host_id).copied();
    let computer = computer.unwrap_or(machine.id);
    let view = MachineView::new(&by, machine, personal, opening, &hosts, &agents, &wants);
    Ok(Json(MachineView { computer, ..view }))
}

#[derive(Serialize)]
struct SetUp {
    /// Of the personal sandbox, whether or not it was there before.
    id: Uuid,
}

async fn set_up(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(machine): Ids<Uuid>,
) -> Result<Json<SetUp>, Problem> {
    let id = sandboxes.set_up(&by, machine).await??;
    Ok(Json(SetUp { id }))
}
