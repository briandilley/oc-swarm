//! Where administrators manage hosts and machines.

use std::ops::RangeInclusive;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    Address, App, Problem,
    request::{Administrator, Body, Ids},
};
use crate::{
    access::{Access, Grant, Holder, PersonOn},
    agents::Agents,
    direct::ServerIs,
    hosts::{Host, Hosts, Machine, NetworkChange, Root, SandboxSettings, System},
    limits::{AgentSizeChange, LimitsChange, NEGATIVE, OwnShare, Share, SharesChange, TakenView},
    name::Name,
    sandboxes::{MachineUsage, Networks, Roots, Sandboxes, Unowned},
    settings::VERSION,
    setups,
    sleep::SleepTimes,
};

/// In seconds. The database enforces the same range.
const OUTAGE_LIMITS: RangeInclusive<i32> = 10..=86_400;
/// Room for the longest script and more, so that whoever sends a longer one hears what is wrong.
const LONGEST_CHANGE: usize = 512 * 1024;

pub fn router() -> Router<App> {
    Router::new()
        .route("/hosts", get(list).post(add))
        .route("/hosts/{id}", get(show).patch(change).delete(remove))
        .route("/hosts/{id}/code", post(create_code))
        .route("/hosts/{id}/revoke", post(revoke))
        .route("/hosts/{id}/direct", put(allow_direct).delete(stop_direct))
        .route("/hosts/{id}/delete-unowned", post(delete_unowned))
        .route("/hosts/{id}/machines", post(add_machine))
        .route(
            "/hosts/{id}/machines/{machine}",
            get(show_machine)
                .patch(change_machine)
                .delete(remove_machine)
                .layer(DefaultBodyLimit::max(LONGEST_CHANGE)),
        )
        .route(
            "/hosts/{id}/machines/{machine}/setup",
            post(run_setup_again),
        )
        .route(
            "/hosts/{id}/machines/{machine}/setup/keep",
            post(keep_script),
        )
        .route(
            "/hosts/{id}/machines/{machine}/access/{holder}",
            put(give_access).delete(take_access),
        )
        .route(
            "/hosts/{id}/machines/{machine}/exceptions/{person}",
            put(set_exception).delete(remove_exception),
        )
}

#[derive(Serialize)]
struct HostView {
    #[serde(flatten)]
    host: Host,
    machines: Vec<MachineView>,
    taken: TakenView,
}

#[derive(Serialize)]
struct HostDetails {
    #[serde(flatten)]
    host: HostView,
    unowned: Unowned,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MachineView {
    #[serde(flatten)]
    machine: Machine,
    /// Missing while its host is offline.
    usage: Option<MachineUsage>,
    taken: TakenView,
    #[serde(flatten)]
    networks: Networks,
    #[serde(flatten)]
    roots: Roots,
}

async fn with_usage(
    machines: Vec<Machine>,
    sandboxes: &Sandboxes,
) -> Result<Vec<MachineView>, Problem> {
    let usage = sandboxes.usage(&machines).await?;
    let capacity = sandboxes.capacity(&machines).await?;
    let networks = sandboxes.networks(&machines).await?;
    let roots = sandboxes.roots(&machines).await?;
    let view = |machine: Machine| MachineView {
        networks: networks.get(&machine.id).copied().unwrap_or_default(),
        roots: roots.get(&machine.id).copied().unwrap_or_default(),
        usage: usage.get(&machine.id).copied(),
        taken: capacity.machine_view(&machine),
        machine,
    };
    Ok(machines.into_iter().map(view).collect())
}

#[derive(Serialize)]
struct Added {
    id: Uuid,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

fn name(text: &str) -> Result<Name, Problem> {
    Name::parse(text).map_err(Problem::mistake)
}

async fn list(
    State(hosts): State<Hosts>,
    State(sandboxes): State<Sandboxes>,
    Administrator(_): Administrator,
) -> Result<Json<Vec<HostView>>, Problem> {
    let all = hosts.list().await?;
    let mut machines = with_usage(hosts.machines().await?, &sandboxes).await?;
    let ids: Vec<_> = all.iter().map(|host| host.id).collect();
    let capacity = sandboxes.capacity_of(&ids).await?;
    let view = |host: Host| HostView {
        taken: capacity.host_view(host.id),
        machines: machines
            .extract_if(.., |view| view.machine.host_id == host.id)
            .collect(),
        host,
    };
    Ok(Json(all.into_iter().map(view).collect()))
}

async fn show(
    State(hosts): State<Hosts>,
    State(sandboxes): State<Sandboxes>,
    Administrator(_): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<Json<HostDetails>, Problem> {
    let host = hosts.get(id).await?.ok_or(Problem::NOT_FOUND)?;
    let mut machines = hosts.machines().await?;
    machines.retain(|machine| machine.host_id == id);
    let machines = with_usage(machines, &sandboxes).await?;
    let taken = sandboxes.capacity_of(&[id]).await?.host_view(id);
    let host = HostView {
        host,
        machines,
        taken,
    };
    let unowned = sandboxes.unowned(id).await?;
    Ok(Json(HostDetails { host, unowned }))
}

async fn add(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Body(named): Body<Named>,
) -> Result<Json<Added>, Problem> {
    let name = name(&named.name)?;
    match hosts.add(&by, &name).await? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("host", name.as_str())),
    }
}

/// Changes only what is present, also inside of `limits` and `agents`, but not of `sleep`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HostChange {
    name: Option<String>,
    draining: Option<bool>,
    outage_limit_seconds: Option<i32>,
    limits: Option<LimitsChange>,
    agents: Option<AgentSizeChange>,
    sleep: Option<SleepTimes>,
}

async fn change(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
    Body(change): Body<HostChange>,
) -> Result<StatusCode, Problem> {
    let limit = change.outage_limit_seconds;
    if limit.is_some_and(|seconds| !OUTAGE_LIMITS.contains(&seconds)) {
        return Err(Problem::mistake(
            "Choose an outage limit between 10 seconds and 86400, which is a day.",
        ));
    }
    if let Some(problem) = change.sleep.and_then(SleepTimes::problem) {
        return Err(Problem::mistake(problem));
    }
    if change.limits.is_some_and(|limits| !limits.is_valid()) {
        return Err(Problem::mistake(NEGATIVE));
    }
    if let Some(problem) = change.agents.as_ref().and_then(AgentSizeChange::problem) {
        return Err(Problem::mistake(problem));
    }
    if let Some(size) = change.agents {
        let saved = hosts.set_agent_size(&by, id, size).await?;
        saved.map_err(Problem::conflict)?;
    }
    if let Some(text) = change.name {
        let name = name(&text)?;
        let saved = hosts.rename(&by, id, &name).await?;
        saved.or_problem("host", name.as_str())?;
    }
    if let Some(draining) = change.draining {
        hosts.drain_host(&by, id, draining).await?;
    }
    if let Some(seconds) = limit {
        hosts.set_outage_limit(&by, id, seconds).await?;
    }
    if let Some(times) = change.sleep {
        hosts.set_sleep_times(&by, id, times).await?;
    }
    if let Some(limits) = change.limits {
        hosts.set_host_limits(&by, id, limits).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    hosts.remove(&by, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    hosts.revoke(&by, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What an administrator said when they let sandboxes run directly on a host.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Direct {
    server: ServerIs,
}

async fn allow_direct(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
    Body(said): Body<Direct>,
) -> Result<StatusCode, Problem> {
    let saved = hosts.allow_direct(&by, id, said.server).await?;
    saved.or_problem("host", "")
}

async fn stop_direct(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    hosts.stop_direct(&by, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the administrator saw before they decided.
#[derive(Deserialize)]
struct Seen {
    mark: String,
}

async fn delete_unowned(
    State(sandboxes): State<Sandboxes>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
    Body(seen): Body<Seen>,
) -> Result<StatusCode, Problem> {
    sandboxes.delete_unowned(&by, id, &seen.mark).await??;
    Ok(StatusCode::NO_CONTENT)
}

/// What to run on the host. The code can't be shown again.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JoinCode {
    code: String,
    /// Gets the program `oc-swarm` in this server's version. Missing if nobody published that one.
    #[serde(skip_serializing_if = "Option::is_none")]
    install: Option<String>,
    /// With that program, on Linux and on Macs.
    command: String,
    /// The same in a copy of this project, for people who change it.
    from_source: String,
    /// Where someone has built the worker themselves.
    by_hand: String,
}

async fn create_code(
    State(hosts): State<Hosts>,
    State(address): State<Address>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<Json<JoinCode>, Problem> {
    let code = hosts.create_code(&by, id).await?;
    let server = address.url.as_str().trim_end_matches('/');
    let fingerprint = address
        .fingerprint
        .map(|one| format!(" --fingerprint {one}"));
    let server = format!("{server}{}", fingerprint.unwrap_or_default());
    Ok(Json(JoinCode {
        code: code.ok_or(Problem::NOT_FOUND)?.reveal().to_owned(),
        install: install_command(VERSION),
        command: format!("oc-swarm host {server}"),
        from_source: format!("./deploy/host {server}"),
        by_hand: format!("swarm-worker join {server}"),
    }))
}

/// The host gets the version of its server, and not a newer one that the server may not understand.
fn install_command(version: &str) -> Option<String> {
    let (number, beta) = match version.split_once("-beta.") {
        Some((number, beta)) => (number, Some(beta)),
        None => (version, None),
    };
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|one| one.is_ascii_digit());
    let is_published =
        number.split('.').count() == 3 && number.split('.').chain(beta).all(is_number);
    is_published.then(|| format!("curl -fsSL https://ocswarm.com/install.sh | sh -s -- {version}"))
}

#[derive(Deserialize)]
struct NewMachine {
    name: String,
    system: System,
}

async fn add_machine(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
    Body(machine): Body<NewMachine>,
) -> Result<StatusCode, Problem> {
    let name = name(&machine.name)?;
    let saved = hosts.add_machine(&by, id, &name, machine.system).await?;
    saved.or_problem("machine", name.as_str())
}

#[derive(Serialize)]
struct MachineSettings {
    #[serde(flatten)]
    machine: MachineView,
    setup: setups::Shown,
    host: Host,
    access: Vec<Grant>,
    people: Vec<PersonView>,
}

/// Says nothing about sessions, which are private.
#[derive(Serialize)]
struct PersonView {
    #[serde(flatten)]
    person: PersonOn,
    #[serde(flatten)]
    share: OwnShare,
}

async fn show_machine(
    State(hosts): State<Hosts>,
    State(access): State<Access>,
    State(sandboxes): State<Sandboxes>,
    Administrator(_): Administrator,
    Ids((host, id)): Ids<(Uuid, Uuid)>,
) -> Result<Json<MachineSettings>, Problem> {
    let machine = hosts.machine(id).await?.ok_or(Problem::NOT_FOUND)?;
    if machine.host_id != host {
        return Err(Problem::NOT_FOUND);
    }
    let capacity = sandboxes.capacity(std::slice::from_ref(&machine)).await?;
    let people = access.people_on(id).await?;
    let view = |person: PersonOn| PersonView {
        share: capacity.own_share(&machine, person.id),
        person,
    };
    let people = people.into_iter().map(view).collect();
    let mut machines = with_usage(vec![machine], &sandboxes).await?;
    Ok(Json(MachineSettings {
        people,
        machine: machines.pop().ok_or(Problem::NOT_FOUND)?,
        setup: hosts.setup_of(id).await?.ok_or(Problem::NOT_FOUND)?,
        host: hosts.get(host).await?.ok_or(Problem::NOT_FOUND)?,
        access: access.grants(id).await?,
    }))
}

/// Changes only what is present, also inside of `limits` and `shares`. The name and system go
/// together.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MachineChange {
    description: Option<NewMachine>,
    sandboxes: Option<SandboxSettings>,
    network: Option<NetworkChange>,
    limits: Option<LimitsChange>,
    shares: Option<SharesChange>,
    draining: Option<bool>,
    root: Option<Root>,
    #[serde(rename = "mayWorkWithoutAsking")]
    without_asking: Option<bool>,
}

async fn change_machine(
    State(hosts): State<Hosts>,
    State(agents): State<Agents>,
    Administrator(by): Administrator,
    Ids((_, id)): Ids<(Uuid, Uuid)>,
    Body(change): Body<MachineChange>,
) -> Result<StatusCode, Problem> {
    // Everything first, so that a mistake doesn't leave half of it saved.
    let description = match change.description {
        Some(machine) => Some((name(&machine.name)?, machine.system)),
        None => None,
    };
    if let Some(problem) = change.sandboxes.as_ref().and_then(SandboxSettings::problem) {
        return Err(Problem::mistake(problem));
    }
    let network = change.network.map(NetworkChange::tidy).transpose();
    let network = network.map_err(Problem::mistake)?;
    if change.limits.is_some_and(|limits| !limits.is_valid()) {
        return Err(Problem::mistake(NEGATIVE));
    }
    if let Some(problem) = change.shares.as_ref().and_then(SharesChange::problem) {
        return Err(Problem::mistake(problem));
    }
    if let Some((name, system)) = description {
        let saved = hosts.change_machine(&by, id, &name, system).await?;
        saved.or_problem("machine", name.as_str())?;
    }
    if let Some(settings) = change.sandboxes {
        let saved = hosts.set_sandboxes(&by, id, &settings).await?;
        saved.or_problem("machine", "")?;
    }
    if let Some(chosen) = network {
        let saved = hosts.set_network(&by, id, &chosen, agents.live()).await?;
        saved.or_problem("machine", "")?;
    }
    if change.limits.is_some() || change.shares.is_some() {
        let saved = hosts.set_machine_limits(&by, id, change.limits, change.shares);
        saved.await?.or_problem("machine", "")?;
    }
    if let Some(root) = change.root {
        hosts.set_root(&by, id, root).await?;
    }
    if let Some(on) = change.without_asking {
        let done = hosts.let_work_without_asking(&by, id, on, agents.live());
        done.await?;
    }
    if let Some(draining) = change.draining {
        hosts.drain_machine(&by, id, draining).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn run_setup_again(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids((_, id)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    hosts.run_setup_again(&by, id).await??;
    Ok(StatusCode::NO_CONTENT)
}

async fn keep_script(
    State(hosts): State<Hosts>,
    Administrator(_): Administrator,
    Ids((_, id)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    hosts.keep_script(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_machine(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids((_, id)): Ids<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    hosts.remove_machine(&by, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn give_access(
    State(access): State<Access>,
    Administrator(by): Administrator,
    Ids((_, machine, holder)): Ids<(Uuid, Uuid, Holder)>,
) -> Result<StatusCode, Problem> {
    access.set_grant(&by, machine, holder, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn take_access(
    State(access): State<Access>,
    Administrator(by): Administrator,
    Ids((_, machine, holder)): Ids<(Uuid, Uuid, Holder)>,
) -> Result<StatusCode, Problem> {
    access.set_grant(&by, machine, holder, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_exception(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids((_, machine, person)): Ids<(Uuid, Uuid, Uuid)>,
    Body(share): Body<Share>,
) -> Result<StatusCode, Problem> {
    if let Some(problem) = share.problem() {
        return Err(Problem::mistake(problem));
    }
    let saved = hosts.set_exception(&by, machine, person, Some(share));
    saved.await?.or_problem("person", "")
}

async fn remove_exception(
    State(hosts): State<Hosts>,
    Administrator(by): Administrator,
    Ids((_, machine, person)): Ids<(Uuid, Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    let saved = hosts.set_exception(&by, machine, person, None);
    saved.await?.or_problem("person", "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_versions_that_everybody_can_get_have_a_command() {
        for version in ["0.1.0", "0.1.0-beta.12"] {
            let command = install_command(version).unwrap();
            assert!(
                command.ends_with(&format!(" | sh -s -- {version}")),
                "{command}"
            );
        }
        for version in [
            "development",
            "unknown",
            "0.1.0+3",
            "0.1.0-beta.2+3.changed",
            "0.1",
            "1.2.x",
            "1.2.3; rm",
        ] {
            assert_eq!(install_command(version), None, "{version}");
        }
    }
}
