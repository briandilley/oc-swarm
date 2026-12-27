mod connection;
mod lock;
mod open_files;
mod state;
mod usage;

use std::{
    collections::HashMap,
    io::{IsTerminal, stderr, stdin},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use connection::Failure;
use lock::{Lock, Record};
use state::{Joining, State};
use swarm_protocol::{address, v1};
use swarm_worker::{
    agents::Program,
    backend::Backend,
    docker::Docker,
    keeper::{Backends, Keeper, clear_out},
    network::Network,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::oneshot,
    task::JoinSet,
    time::sleep,
};
use url::Url;
use usage::Usage;

const FIRST_RETRY: Duration = Duration::from_secs(1);
const SLOWEST_RETRY: Duration = Duration::from_secs(30);
/// Waiting won't help much here, but the server or this worker may be updated.
const REJECTED_RETRY: Duration = Duration::from_secs(60);

/// OpenCode Swarm host worker. Runs on each host and connects it to the server.
#[derive(Parser)]
#[command(version)]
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
    },
    /// Stay connected to the swarm this host joined
    Run,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(stderr().is_terminal())
        .with_writer(stderr)
        .init();
    let settings = Settings::parse();
    let work = async {
        match settings.command {
            Command::Join { server, ca_file } => join(settings.state_dir, server, ca_file).await,
            Command::Run => {
                let state = State::load(&settings.state_dir)?;
                let _only = state::claim(&settings.state_dir)?;
                run(state, &settings.state_dir).await
            }
        }
    };
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tokio::select! {
        result = work => result,
        _ = terminate.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
    }
}

async fn join(folder: PathBuf, server: Url, ca_file: Option<PathBuf>) -> anyhow::Result<()> {
    let joining = Joining::start(&folder, server, ca_file.as_deref())?;
    // Read from input, because other programs can see a command's arguments.
    if stdin().is_terminal() {
        eprint!("Code from the server's web settings: ");
    }
    let code = read_line().await?;
    let code = code.trim();
    if code.is_empty() {
        bail!("enter the code from the host's page in web settings");
    }
    match connection::open(joining.state(), code, &Lock::new(None), Vec::new()).await {
        Ok((_, welcome)) => {
            joining.finish(welcome.host_id)?;
            println!("This host joined the swarm as {}.", welcome.host_name);
            Ok(())
        }
        Err(Failure::Rejected(reason)) => {
            joining.abandon()?;
            bail!(reason)
        }
        Err(Failure::Removed) => bail!("an administrator removed this host. Try again"),
        Err(Failure::Lost(error)) => Err(error).context("can't reach the server"),
    }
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

async fn run(mut state: State, folder: &Path) -> anyhow::Result<()> {
    let host = state.settings.host_id.clone();
    let host = &host.context("settings.json is incomplete. Join again with a new code")?;
    let lock = Lock::new(Record::new(folder.join("last-answer")));
    let usage = Usage::measure();
    // Before connecting, because it stops everything if the host is locked.
    let network = Network::new(open_files::raise_limit() / 4);
    #[cfg(debug_assertions)]
    let network = stand_in(network);
    let keeper = Arc::new(Keeper::start(
        backends(host),
        network,
        lock.watch(),
        Program { folders: folders() },
    ));
    let mut cleaning = JoinSet::new();
    for earlier in &state.settings.earlier_host_ids {
        cleaning.spawn(clear_out(backends(earlier), false));
    }
    let mut removed = false;
    let mut wait = FIRST_RETRY;
    loop {
        let failure = match connection::open(&state, "", &lock, offered(host)).await {
            Ok((connection, welcome)) => {
                tracing::info!(host = welcome.host_name, "online");
                wait = FIRST_RETRY;
                for earlier in welcome.removed_host_ids {
                    if let Some(index) = state
                        .settings
                        .earlier_host_ids
                        .iter()
                        .position(|id| *id == earlier)
                    {
                        state.settings.earlier_host_ids.remove(index);
                        let folder = folder.to_owned();
                        cleaning.spawn(async move {
                            clear_out(backends(&earlier), true).await;
                            if let Err(error) = state::forget_earlier(&folder, &earlier) {
                                tracing::warn!(error = format!("{error:#}"), "can't save settings");
                            }
                        });
                    }
                }
                connection.stay(&lock, &usage, &keeper).await
            }
            Err(failure) => failure,
        };
        match failure {
            Failure::Rejected(reason) => {
                tracing::error!("{reason}");
                wait = REJECTED_RETRY;
            }
            Failure::Removed => {
                tracing::error!(
                    "an administrator removed this host, so its sandboxes are deleted. To join \
                     again, create a code in web settings and run: swarm-worker join <server address>"
                );
                if !removed {
                    cleaning.spawn(clear_out(backends(host), true));
                }
                removed = true;
                wait = REJECTED_RETRY;
            }
            Failure::Lost(error) => {
                tracing::warn!(error = format!("{error:#}"), "offline, connecting again");
            }
        }
        // Spread out, so that hosts don't all return at once after an outage.
        sleep(wait.mul_f64(0.5 + random_fraction() / 2.0)).await;
        wait = (wait * 2).min(SLOWEST_RETRY);
    }
}

/// Takes a name and an address, such as `model.test=127.0.0.1:8000`.
#[cfg(debug_assertions)]
fn stand_in(mut network: Network) -> Network {
    let setting = std::env::var("SWARM_TEST_SERVICE").unwrap_or_default();
    let parts = setting.split_once('=');
    network.stand_in = parts.and_then(|(name, address)| Some((name.into(), address.parse().ok()?)));
    network
}

/// Where to find the programs that run in sandboxes.
fn folders() -> Vec<PathBuf> {
    let folder = std::env::current_exe().unwrap_or_default();
    let folder = folder.parent().unwrap_or(Path::new("."));
    match std::env::var_os("SWARM_HELPER_DIR") {
        Some(chosen) => vec![chosen.into()],
        // Next to the worker once installed, or where this project builds it.
        None => vec![folder.into(), folder.join("../sandbox")],
    }
}

fn backends(host: &str) -> Backends {
    HashMap::from([("docker", Arc::new(Docker::new(host, folders())) as _)])
}

/// Tells the server what administrators can choose here.
fn offered(host: &str) -> Vec<v1::Backend> {
    let describe = |(name, backend): (&'static str, Arc<dyn Backend>)| {
        let about = backend.about();
        v1::Backend {
            name: name.into(),
            label: about.label.into(),
            systems: about.systems.iter().copied().map(String::from).collect(),
        }
    };
    let mut all: Vec<_> = backends(host).into_iter().map(describe).collect();
    all.sort_by(|a, b| a.label.cmp(&b.label));
    all
}

fn random_fraction() -> f64 {
    let mut byte = [0];
    getrandom::fill(&mut byte).expect("the system can't supply random numbers");
    f64::from(byte[0]) / 255.0
}
