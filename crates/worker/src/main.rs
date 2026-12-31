mod connection;
mod guard;
mod lock;
mod log;
mod open_files;
mod pinned;
mod reach;
mod state;
mod usage;

use std::{
    collections::HashMap,
    io::{IsTerminal, stderr, stdin},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    thread,
    time::Duration,
};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand, builder::FalseyValueParser};
use connection::Failure;
use guard::Guard;
use lock::{Lock, Record};
use state::{Joining, State};
use swarm_protocol::{ACCOUNTS, address, fingerprint, v1};
use swarm_worker::{
    accounts::{self, Accounts},
    agents::Program,
    awake,
    backend::{About, Backend, Programs, Readiness},
    claude::{Claude, Source},
    docker::Docker,
    keeper::{Backends, Keeper, clear_out},
    network::Network,
    outside::Outside,
    programs::AgentPrograms,
    qemu::{self, Qemu, image},
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{oneshot, watch},
    task::JoinSet,
    time::{sleep, timeout},
};
use url::Url;
use usage::Usage;

const FIRST_RETRY: Duration = Duration::from_secs(1);
const SLOWEST_RETRY: Duration = Duration::from_secs(30);
/// Waiting won't help much here, but the server or this worker may be updated.
const REJECTED_RETRY: Duration = Duration::from_secs(60);

/// How often to check what administrators can choose here.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// OpenCode Swarm host worker. Runs on each host and connects it to the server.
#[derive(Parser)]
#[command(version = env!("SWARM_VERSION"))]
struct Settings {
    /// Folder for this host's private key and settings
    #[arg(long, env = "SWARM_STATE_DIR", default_value = "/var/lib/swarm-worker")]
    state_dir: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Join a swarm, using a code from the server's web settings
    Join {
        /// The server's address, such as https://swarm.example
        #[arg(value_parser = address::parse)]
        server: Url,

        /// Certificate file to trust, if the server's isn't from a public authority
        #[arg(long)]
        ca_file: Option<PathBuf>,

        /// Fingerprint of a server that made its certificate itself. The command on the
        /// host's page in web settings has it
        #[arg(long, value_parser = fingerprint::parse, conflicts_with = "ca_file")]
        fingerprint: Option<String>,
    },
    /// Says which version the server has, to whoever has a code. That stays unused. For `deploy/host`
    #[command(hide = true)]
    ServerVersion {
        #[arg(value_parser = address::parse)]
        server: Url,
        #[arg(long)]
        ca_file: Option<PathBuf>,
        #[arg(long, value_parser = fingerprint::parse, conflicts_with = "ca_file")]
        fingerprint: Option<String>,
    },
    /// Stay connected to the swarm this host joined
    Run {
        /// Never take a program for agents from the server, only the one that came with this
        /// worker. OpenCode then only gets newer here when somebody updates the worker
        #[arg(long, env = "SWARM_ONLY_OWN_AGENT", value_parser = FalseyValueParser::new())]
        only_own_agent: bool,
    },
    /// Find the same server at another address, such as after it moved to another computer
    Move {
        /// The server's new address
        #[arg(value_parser = address::parse)]
        server: Url,
    },
    /// Download Alpine Linux and make an image of it for virtual machines
    PrepareImage {
        /// What to call the image on a machine's settings page
        #[arg(long, default_value = image::NAME)]
        name: String,

        /// Use the files in this tar archive instead of Alpine's, such as from `docker
        /// export`. Needs a name of its own
        #[arg(long, requires = "name")]
        files: Option<PathBuf>,

        /// The most that each sandbox can store
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=1024))]
        disk_gb: u32,
    },
    /// Looks after one virtual machine. The worker runs this by itself
    #[command(hide = true)]
    RunVm { setup: String },
    #[command(hide = true)]
    EnterVm {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Stops containers that have the normal network once their worker is gone for too long.
    /// The worker runs this by itself
    #[command(hide = true)]
    StopWithoutWorker { host: String },
    /// Says how well this computer can confine QEMU
    #[command(hide = true)]
    CheckVm { qemu: PathBuf },
    /// Only tries to connect to the server, and sends nothing. For `deploy/host`, before it changes
    /// the worker of a Mac
    #[command(hide = true)]
    TryServer {
        #[arg(value_parser = address::parse)]
        server: Url,
        /// How long somebody has to allow it at the screen
        #[arg(long)]
        seconds: u64,
    },
}

fn main() -> anyhow::Result<()> {
    let settings = Settings::parse();
    match settings.command {
        Command::RunVm { setup } => qemu::keep(&setup),
        Command::EnterVm { command } => qemu::enter(command.into_iter()),
        Command::CheckVm { qemu } => qemu::check(&qemu),
        Command::TryServer { server, seconds } => {
            let reached = reach::run(&server, Duration::from_secs(seconds))?;
            std::process::exit(i32::from(!reached))
        }
        _ => work(settings),
    }
}

#[tokio::main]
async fn work(settings: Settings) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(stderr().is_terminal())
        .with_writer(stderr)
        .init();
    let folder = virtual_machines(&settings.state_dir);
    let runs = matches!(settings.command, Command::Run { .. });
    let (end, ending) = oneshot::channel();
    let mut work = Box::pin(async {
        match settings.command {
            Command::Join {
                server,
                ca_file,
                fingerprint,
            } => join(settings.state_dir, server, ca_file, fingerprint).await,
            Command::ServerVersion {
                server,
                ca_file,
                fingerprint,
            } => server_version(server, ca_file, fingerprint).await,
            Command::Run { only_own_agent } => {
                let state = State::load(&settings.state_dir)?;
                let _only = state::claim(&settings.state_dir)?;
                if cfg!(target_os = "macos") {
                    log::keep_short(settings.state_dir.join("worker.log"));
                }
                run(state, &settings.state_dir, only_own_agent, ending).await
            }
            Command::Move { server } => move_to(&settings.state_dir, server).await,
            Command::PrepareImage {
                name,
                files,
                disk_gb,
            } => {
                let folder = virtual_machines(&settings.state_dir);
                let (worker, programs) = (own_file()?, Programs(folders()));
                let files = files.as_deref();
                image::prepare(&folder, &worker, &programs, &name, files, disk_gb).await?;
                println!("Ready. Choose {name} as the image on a machine's settings page.");
                Ok(())
            }
            Command::StopWithoutWorker { host } => {
                let record = Record::new(settings.state_dir.join("last-answer"));
                guard::run(record, Docker::new(&host, folders())).await;
                Ok(())
            }
            Command::RunVm { .. }
            | Command::EnterVm { .. }
            | Command::CheckVm { .. }
            | Command::TryServer { .. } => unreachable!("handled before"),
        }
    });
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut asked_to_end = async || {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    };
    tokio::select! {
        result = &mut work => return result,
        () = asked_to_end() => {}
    }
    let save = async {
        if runs {
            let _ = end.send(());
            let _ = work.await;
        } else {
            drop(work);
        }
        // Its virtual machines turn themselves off now. They would go on without this process,
        // but whoever ends it may then turn off the computer.
        qemu::wait_until_saved(&folder).await;
    };
    tokio::select! {
        () = save => {}
        () = asked_to_end() => {}
    }
    Ok(())
}

async fn join(
    folder: PathBuf,
    server: Url,
    ca_file: Option<PathBuf>,
    fingerprint: Option<String>,
) -> anyhow::Result<()> {
    let (server, fingerprint) = match connection::moved(&server).await {
        Some((server, known)) => (server, Some(known)),
        None => (server, fingerprint),
    };
    let joining = Joining::start(&folder, server, ca_file.as_deref(), fingerprint)?;
    let code = read_code().await?;
    let (_, nothing) = watch::channel(Vec::new());
    match connection::open(joining.state(), &code, &Lock::new(None), &nothing).await {
        Ok((_, welcome)) => {
            joining.finish(welcome.host_id)?;
            println!("This host joined the swarm as {}.", welcome.host_name);
            Ok(())
        }
        Err(Failure::Rejected { reason, .. }) => {
            joining.abandon()?;
            bail!(reason)
        }
        Err(Failure::Removed) => bail!("an administrator removed this host. Try again"),
        Err(Failure::Lost(error)) => Err(not_reached(error)),
    }
}

/// From input, because other programs can see a command's arguments.
async fn read_code() -> anyhow::Result<String> {
    if stdin().is_terminal() {
        eprint!("Code from the server's web settings: ");
    }
    let code = read_line().await?;
    let code = code.trim();
    if code.is_empty() {
        bail!("enter the code from the host's page in web settings");
    }
    Ok(code.into())
}

fn not_reached(error: anyhow::Error) -> anyhow::Error {
    let said = format!("{error:#}");
    error.context(if said.contains("invalid peer certificate") {
        "can't trust the server's certificate. Run the whole command from the host's page \
         in web settings, which says how to recognize the server"
    // Only macOS has this number for it. It says the same if it keeps a program out of the local network.
    } else if said.contains("(os error 65)") {
        "macOS finds no way to the server. Check the address first. If you didn't type this in Terminal, \
         but in another app such as iTerm, macOS may keep that out of your network. Open System \
         Settings, \"Privacy & Security\", \"Local Network\", and turn on that app. Then run the same \
         command again. The code wasn't used, so it still works until its hour is over"
    } else {
        "can't reach the server"
    })
}

/// Prints nothing for a server from before it could say that.
async fn server_version(
    server: Url,
    ca_file: Option<PathBuf>,
    fingerprint: Option<String>,
) -> anyhow::Result<()> {
    let (server, fingerprint) = match connection::moved(&server).await {
        Some((server, known)) => (server, Some(known)),
        None => (server, fingerprint),
    };
    let settings = state::Settings::new(server, ca_file.as_deref(), fingerprint)?;
    let code = read_code().await?;
    match connection::server_version(settings, &code).await {
        Ok(version) => {
            // Shown to people and used in commands, and a server could say anything.
            let fits = |one: char| one.is_ascii_alphanumeric() || ".-+".contains(one);
            if version.len() >= 60 || !version.chars().all(fits) {
                bail!("the server says a version that can't be one");
            }
            println!("{version}");
            Ok(())
        }
        Err(Failure::Rejected { reason, .. }) => bail!(reason),
        Err(Failure::Removed) => bail!("an administrator removed this host. Try again"),
        Err(Failure::Lost(error)) => Err(not_reached(error)),
    }
}

/// Only saves the address if a server with the known certificate answers there.
async fn move_to(folder: &Path, server: Url) -> anyhow::Result<()> {
    let mut settings = State::load(folder)?.settings;
    settings.server = server;
    connection::greet(&settings).await.context(
        "this host's server doesn't answer there, so nothing was changed. If the server has \
         another certificate now, join again with a new code from the host's page",
    )?;
    state::move_server(folder, &settings.server, settings.fingerprint)?;
    println!(
        "This host now connects to {}. If its worker runs, it notices by itself.",
        settings.server
    );
    Ok(())
}

/// Waits on a thread of its own, so that Ctrl-C still works.
async fn read_line() -> anyhow::Result<String> {
    let (sender, line) = oneshot::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let _ = sender.send(stdin().read_line(&mut line).map(|_| line));
    });
    Ok(line.await??)
}

/// For whoever updates this host. Nothing here needs it, so the worker goes on without.
fn note_server_version(folder: &Path, version: &str) {
    if let Err(error) = state::note_server_version(folder, version) {
        tracing::warn!("can't note the server's version: {error:#}");
    }
}

/// Goes on until `ending`, and then has agent daemons save their logins.
async fn run(
    mut state: State,
    folder: &Path,
    only_own_agent: bool,
    ending: oneshot::Receiver<()>,
) -> anyhow::Result<()> {
    let host = state.settings.host_id.clone();
    let host = &host.context("settings.json is incomplete. Join again with a new code")?;
    let lock = Lock::new(Record::new(folder.join("last-answer")));
    let usage = Usage::measure();
    // Before connecting, because it stops everything if the host is locked.
    let most_connections = open_files::raise_limit() / 4;
    let network = Network::new(most_connections);
    #[cfg(debug_assertions)]
    let network = stand_ins(network);
    let source = Source::default();
    #[cfg(debug_assertions)]
    let source = source.or_stand_in(std::env::var("SWARM_TEST_CLAUDE").ok());
    let claude = Claude::new(folder.join("claude-code"), source);
    if only_own_agent {
        tracing::info!("this host takes no programs for agents from the server");
    }
    let sent = AgentPrograms::new(folder, &folders(), only_own_agent)?;
    let outside = Arc::new(Outside::new(most_connections));
    let backends_of = |host: &str| backends(host, folder, &outside);
    let backends = backends_of(host)?;
    let keeper = Arc::new(Keeper::start(
        backends.clone(),
        network,
        lock.watch(),
        Program {
            folders: folders(),
            claude,
            sent,
        },
    ));
    let mut cleaning = JoinSet::new();
    for earlier in &state.settings.earlier_host_ids {
        cleaning.spawn(clear_out(backends_of(earlier)?, false));
    }
    let (sender, offers) = watch::channel(offered(&backends).await);
    let mut offering = JoinSet::new();
    offering.spawn(keep_offering(backends.clone(), sender));
    if let Some(program) = awake::program() {
        let reports = keeper.reports();
        offering.spawn(async move { awake::stay(reports, &program).await });
    }
    let stay = async {
        let mut removed = false;
        let mut wait = FIRST_RETRY;
        loop {
            let failure = match connection::open(&state, "", &lock, &offers).await {
                Ok((connection, welcome)) => {
                    tracing::info!(host = welcome.host_name, "online");
                    note_server_version(folder, &welcome.server_version);
                    wait = FIRST_RETRY;
                    for earlier in welcome.removed_host_ids {
                        if let Some(index) = state
                            .settings
                            .earlier_host_ids
                            .iter()
                            .position(|id| *id == earlier)
                        {
                            state.settings.earlier_host_ids.remove(index);
                            let (old, folder) = (backends_of(&earlier)?, folder.to_owned());
                            cleaning.spawn(async move {
                                clear_out(old, true).await;
                                if let Err(error) = state::forget_earlier(&folder, &earlier) {
                                    tracing::warn!(
                                        error = format!("{error:#}"),
                                        "can't save settings"
                                    );
                                }
                            });
                        }
                    }
                    connection
                        .stay(&lock, &usage, &keeper, offers.clone())
                        .await
                }
                Err(failure) => failure,
            };
            match failure {
                Failure::Rejected {
                    reason,
                    server_version,
                } => {
                    if let Some(version) = server_version {
                        note_server_version(folder, &version);
                    }
                    tracing::error!("{reason}");
                    wait = REJECTED_RETRY;
                }
                Failure::Removed => {
                    tracing::error!(
                        "an administrator removed this host, so its sandboxes are deleted. To join \
                         again, create a code in web settings and run: swarm-worker join <server address>"
                    );
                    if !removed {
                        cleaning.spawn(clear_out(backends.clone(), true));
                    }
                    removed = true;
                    wait = REJECTED_RETRY;
                }
                Failure::Lost(error) => {
                    if let Some((server, known)) = connection::moved(&state.settings.server).await {
                        tracing::info!(%server, "the server uses HTTPS now");
                        state::move_server(folder, &server, Some(known.clone()))?;
                        state.settings.server = server;
                        state.settings.fingerprint = Some(known);
                        continue;
                    }
                    tracing::warn!(error = format!("{error:#}"), "offline, connecting again");
                    // Someone may have entered another address meanwhile.
                    if let Ok(saved) = State::load(folder)
                        && saved.settings.host_id == state.settings.host_id
                    {
                        state.settings.server = saved.settings.server;
                    }
                }
            }
            // Spread out, so that hosts don't all return at once after an outage.
            sleep(wait.mul_f64(0.5 + random_fraction() / 2.0)).await;
            wait = (wait * 2).min(SLOWEST_RETRY);
        }
    };
    tokio::select! {
        ended = stay => ended,
        _ = ending => {
            keeper.end_agents().await;
            Ok(())
        }
    }
}

/// Takes names and addresses, such as `model.test=127.0.0.1:8000,git.test=127.0.0.1:8001`.
#[cfg(debug_assertions)]
fn stand_ins(mut network: Network) -> Network {
    let setting = std::env::var("SWARM_TEST_SERVICE").unwrap_or_default();
    let parts = setting.split(',').filter_map(|one| one.split_once('='));
    let known = parts.filter_map(|(name, address)| Some((name.into(), address.parse().ok()?)));
    network.stand_ins = known.collect();
    network
}

/// This program itself. A link may lead to it, and to another version later. Linux says where
/// the link led at the start, but macOS only names the link.
fn own_file() -> std::io::Result<PathBuf> {
    let named = std::env::current_exe()?;
    Ok(named.canonicalize().unwrap_or(named))
}

/// Set on a Mac that `deploy/host` made a host. This program is alone in a fixed place there, because macOS remembers by that
/// who may use the local network. The rest of its version is in a folder in here. See ADR 0078.
const INSTALLED_IN: &str = "SWARM_INSTALLED_IN";

/// The folder with the rest of this program's version. A link names the one in use. After something ended an update between two
/// steps, that can be another one, and then it's the one with the same program.
fn version_folder(place: &Path, program: &Path) -> Option<PathBuf> {
    let program = std::fs::read(program).ok()?;
    let named = place.join("swarm-worker").canonicalize().ok();
    let all = std::fs::read_dir(place).ok()?.flatten();
    let all = all.map(|one| one.path().join("swarm-worker"));
    let same = |file: &PathBuf| std::fs::read(file).is_ok_and(|found| found == program);
    let found = named.into_iter().chain(all).find(same)?;
    found.parent().map(Into::into)
}

/// The same for as long as this runs, also when an update has already put another program into its place.
fn own_folder() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let program = own_file().unwrap_or_default();
        std::env::var_os(INSTALLED_IN)
            .and_then(|place| version_folder(Path::new(&place), &program))
            .or_else(|| program.parent().map(Into::into))
            .unwrap_or_else(|| ".".into())
    })
}

/// Where to find the programs that run in sandboxes.
fn folders() -> Vec<PathBuf> {
    let folder = own_folder();
    match std::env::var_os("SWARM_HELPER_DIR") {
        Some(chosen) => vec![chosen.into()],
        // Next to the worker once installed, or where this project builds it.
        None => vec![folder.into(), folder.join("../sandbox")],
    }
}

/// Where everything about virtual machines is.
fn virtual_machines(folder: &Path) -> PathBuf {
    folder.join("qemu")
}

fn backends(host: &str, folder: &Path, outside: &Arc<Outside>) -> anyhow::Result<Backends> {
    let guard = Guard::new(folder.into(), host);
    let docker = Docker::new(host, folders()).guarded_by(move || guard.keep());
    let docker: Arc<dyn Backend> = Arc::new(docker);
    // Also where it can't work, because it says why.
    let worker = own_file()?;
    let qemu = Arc::new(Qemu::new(
        virtual_machines(folder),
        host,
        worker,
        folders(),
        outside.clone(),
    ));
    let socket = PathBuf::from(accounts::SOCKET);
    #[cfg(debug_assertions)]
    let socket = std::env::var_os("SWARM_TEST_ACCOUNTS").map_or(socket, PathBuf::from);
    let accounts = Arc::new(Accounts::new(
        folder.join(ACCOUNTS),
        host,
        &socket,
        folders(),
    ));
    Ok(HashMap::from([
        ("docker", docker),
        ("qemu", qemu),
        (ACCOUNTS, accounts),
    ]))
}

/// What administrators can choose here.
async fn offered(backends: &Backends) -> Vec<v1::Backend> {
    let mut all = Vec::new();
    for (name, backend) in backends {
        let about = backend.about();
        let state = timeout(LOOK_EVERY, backend.readiness()).await;
        let state = state.unwrap_or_else(|_| Readiness {
            problem: Some(format!("{} doesn't answer on this host.", about.label)),
            ..Default::default()
        });
        all.push(tell(name, about, state));
    }
    // The one that keeps the least apart comes last.
    all.sort_by_key(|one| (one.name == ACCOUNTS, one.label.clone()));
    all
}

fn tell(name: &str, about: About, state: Readiness) -> v1::Backend {
    let normal = state.normal_network;
    let mut networks = about.networks.to_vec();
    if normal.problem.is_some() {
        networks.retain(|one| *one != v1::NetworkKind::Normal);
    }
    // Older servers only read this, and let nothing run where there is a problem.
    let agents_can = about.containers || state.agents_problem.as_deref() == Some("");
    v1::Backend {
        name: name.into(),
        label: about.label.into(),
        systems: about.systems.iter().copied().map(String::from).collect(),
        problem: state.problem.unwrap_or_default(),
        warning: state.warning.unwrap_or_default(),
        images: state.images,
        containers: about.containers,
        agents: about.agents.is_some() && agents_can,
        agents_problem: state.agents_problem,
        least_memory_mb: about.least_memory_mb,
        networks: networks.into_iter().map(Into::into).collect(),
        normal_network_problem: normal.problem.unwrap_or_default(),
        normal_network_warning: normal.warning.unwrap_or_default(),
        proxy_only_images: state.proxy_only_images,
        device_problem: state.device_problem.unwrap_or_default(),
        root_problem: state.root_problem.unwrap_or_default(),
        root_warning: state.root_warning.unwrap_or_default(),
        most: state.most,
    }
}

/// Notices when someone fixes a problem here, or adds an image.
async fn keep_offering(backends: Backends, offers: watch::Sender<Vec<v1::Backend>>) {
    loop {
        sleep(LOOK_EVERY).await;
        let new = offered(&backends).await;
        offers.send_if_modified(|old| {
            let changed = *old != new;
            *old = new;
            changed
        });
    }
}

fn random_fraction() -> f64 {
    let mut byte = [0];
    getrandom::fill(&mut byte).expect("the system can't supply random numbers");
    f64::from(byte[0]) / 255.0
}

#[cfg(test)]
mod tests {
    use swarm_worker::backend::System;

    use super::*;

    /// An older server offers both if there is no problem, and agents only if `agents` says so.
    #[test]
    fn an_older_server_never_offers_more_than_works() {
        let on_a_mac = |problem: Option<&str>, agents: Option<&str>| {
            let about = About {
                label: "Directly on the host",
                systems: &["macos"],
                containers: false,
                agents: Some(System::MacOs),
                least_memory_mb: 64,
                networks: &[],
            };
            let state = Readiness {
                problem: problem.map(Into::into),
                agents_problem: agents.map(Into::into),
                ..Default::default()
            };
            let told = tell(ACCOUNTS, about, state);
            assert_eq!(told.agents_problem.as_deref(), agents);
            (told.problem.is_empty(), told.agents)
        };
        assert_eq!(on_a_mac(None, Some("")), (true, true));
        assert_eq!(on_a_mac(None, Some("Not yet.")), (true, false));
        // Then it offers neither, because it takes the problem for one of both.
        assert_eq!(on_a_mac(Some("Not yet."), Some("")), (false, true));
        assert_eq!(on_a_mac(Some("No answer."), None), (false, false));
    }

    #[test]
    fn says_what_to_do_if_macos_keeps_it_out_of_the_network() {
        let say = |number| {
            let error = std::io::Error::from_raw_os_error(number);
            not_reached(anyhow::Error::from(error).context("can't connect")).to_string()
        };
        let kept_out = say(65);
        assert!(kept_out.contains("Local Network"), "{kept_out}");
        assert!(kept_out.contains("still works"), "{kept_out}");
        assert_eq!(say(61), "can't reach the server");
    }

    /// As after an update, when a link leads to the version that runs.
    #[test]
    fn programs_are_beside_the_worker_and_not_beside_a_link_to_it() {
        let place = tempfile::tempdir().unwrap();
        let link = place.path().join("swarm-worker");
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &link).unwrap();
        let of_link = std::process::Command::new(&link)
            .args([
                "--exact",
                "tests::says_its_folder",
                "--nocapture",
                "--ignored",
            ])
            .output()
            .unwrap();
        let real = folders()[0].display().to_string();
        let said = String::from_utf8_lossy(&of_link.stdout).into_owned();
        assert!(said.contains(&format!("folder: {real}\n")), "{said}");
    }

    #[test]
    fn a_program_in_a_fixed_place_finds_the_rest_of_its_version() {
        let all = tempfile::tempdir().unwrap();
        let (place, program) = (all.path().join("versions"), all.path().join("program"));
        for (version, contents) in [("1", "older"), ("2", "newer")] {
            std::fs::create_dir_all(place.join(version)).unwrap();
            std::fs::write(place.join(version).join("swarm-worker"), contents).unwrap();
        }
        let link_to = |version: &str| {
            let link = place.join("swarm-worker");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(format!("{version}/swarm-worker"), link).unwrap();
        };
        let found = |contents: &str| {
            std::fs::write(&program, contents).unwrap();
            let folder = version_folder(&place, &program)?;
            Some(folder.file_name()?.to_str()?.to_owned())
        };
        link_to("1");
        assert_eq!(found("older").as_deref(), Some("1"));
        // The power went before the link changed.
        assert_eq!(found("newer").as_deref(), Some("2"));
        assert_eq!(found("another"), None);
        // Two builds of the same worker, where only something beside it is new.
        std::fs::write(place.join("1/swarm-worker"), "newer").unwrap();
        for version in ["1", "2"] {
            link_to(version);
            assert_eq!(found("newer").as_deref(), Some(version));
        }
    }

    #[test]
    #[ignore = "only for the test that runs it through a link"]
    fn says_its_folder() {
        println!("\nfolder: {}", folders()[0].display());
    }
}
