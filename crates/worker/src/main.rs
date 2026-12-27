mod connection;
mod lock;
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
use swarm_protocol::address;
use swarm_worker::{
    docker::Docker,
    keeper::{Backends, Keeper},
    network::Network,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::oneshot,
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
    match connection::open(joining.state(), code, &Lock::new(None)).await {
        Ok((_, welcome)) => {
            joining.finish(welcome.host_id)?;
            println!("This host joined the swarm as {}.", welcome.host_name);
            Ok(())
        }
        Err(Failure::Rejected(reason)) => {
            joining.abandon()?;
            bail!(reason)
        }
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

async fn run(state: State, folder: &Path) -> anyhow::Result<()> {
    let host = state.settings.host_id.as_deref();
    let host = host.context("settings.json is incomplete. Join again with a new code")?;
    let lock = Lock::new(Record::new(folder.join("last-answer")));
    let usage = Usage::measure();
    // Before connecting, because it stops everything if the host is locked.
    let keeper = Keeper::start(backends(host), Network::new(), lock.watch());
    let keeper = Arc::new(keeper);
    let mut wait = FIRST_RETRY;
    loop {
        let failure = match connection::open(&state, "", &lock).await {
            Ok((connection, welcome)) => {
                tracing::info!(host = welcome.host_name, "online");
                wait = FIRST_RETRY;
                connection.stay(&lock, &usage, &keeper).await
            }
            Err(failure) => failure,
        };
        match failure {
            Failure::Rejected(reason) => {
                tracing::error!("{reason}");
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

fn backends(host: &str) -> Backends {
    let folder = std::env::current_exe().unwrap_or_default();
    let folder = folder.parent().unwrap_or(Path::new("."));
    let helpers = match std::env::var_os("SWARM_HELPER_DIR") {
        Some(chosen) => vec![chosen.into()],
        // Next to the worker once installed, or where this project builds it.
        None => vec![folder.into(), folder.join("../sandbox")],
    };
    HashMap::from([("docker", Arc::new(Docker::new(host, helpers)) as _)])
}

fn random_fraction() -> f64 {
    let mut byte = [0];
    getrandom::fill(&mut byte).expect("the system can't supply random numbers");
    f64::from(byte[0]) / 255.0
}
