//! `oc-swarm` installs, updates and looks after a server and a host on this computer. How that works is in the scripts of
//! `deploy/`, which it carries. ADR 0069 says why.

mod release;
mod scripts;
mod settings;
mod status;
mod system;

use std::{
    env,
    ffi::OsString,
    path::PathBuf,
    process::{Command, ExitCode},
};

use anyhow::bail;
use clap::{Parser, Subcommand};

use crate::{release::Release, scripts::Scripts, settings::Settings};

/// OpenCode Swarm on this computer
#[derive(Parser)]
#[command(
    name = "oc-swarm",
    disable_version_flag = true,
    arg_required_else_help = true
)]
#[command(after_help = "The guides: https://github.com/briandilley/oc-swarm/tree/main/docs/guide")]
struct Arguments {
    /// Say which version this program is
    #[arg(short = 'V', long)]
    version: bool,
    #[command(subcommand)]
    command: Option<Task>,
}

#[derive(Subcommand)]
enum Task {
    /// Start the server, or start it again with changed settings
    Server,
    /// Say what runs on this computer, and which version
    Status,
    /// Show all settings of the server, or change one
    #[command(after_help = "oc-swarm settings                   shows all\n\
        oc-swarm settings SWARM_PORT        shows one\n\
        oc-swarm settings SWARM_PORT=9000   changes it\n\
        oc-swarm settings SWARM_PORT=       makes it as usual again")]
    Settings {
        #[arg(value_name = "NAME[=VALUE]")]
        setting: Option<String>,
    },
    /// Make a backup of the server while it runs
    Backup {
        /// Where to keep it, best on another disk
        folder: Option<PathBuf>,
        /// Show the key that restoring needs, which is in no backup
        #[arg(long, conflicts_with = "folder")]
        show_key: bool,
    },
    /// Bring a server back from a backup, also on a new computer
    Restore {
        backup: PathBuf,
        /// This computer has a server with people. A backup of it is made first
        #[arg(long)]
        replace: bool,
        /// The key is lost. Deletes saved AI keys, and every host has to join again. Only for a backup that nobody
        /// else could change
        #[arg(long)]
        without_key: bool,
    },
    /// Make a sign-in link for someone who can't sign in any more
    SignInLink { username: String },
    /// Remove the server from this computer. It asks before it deletes any data
    Remove,
}

/// What this program knows about where it runs.
pub struct Computer {
    folder: PathBuf,
}

impl Computer {
    /// The folder is only made once something goes in there.
    fn this() -> anyhow::Result<Self> {
        let folder = system::data_folder()?;
        // The scripts compare it with where they are.
        let folder = folder.canonicalize().unwrap_or(folder);
        Ok(Self { folder })
    }

    fn make_folder(&mut self) -> anyhow::Result<()> {
        system::make_private(&self.folder)?;
        self.folder = self.folder.canonicalize()?;
        Ok(())
    }

    /// Its keys are the first thing that a server gets.
    fn has_server(&self) -> bool {
        self.folder.join("secrets/encryption-key").exists()
    }

    /// What Docker calls the server.
    fn project(&self) -> String {
        let chosen = Settings::of(self).get("SWARM_PROJECT").ok().flatten();
        chosen.unwrap_or_else(|| "oc-swarm".into())
    }

    /// The version and the commit of the server's image. A failed update puts the older one back, so nothing else has to
    /// remember that.
    fn version_of_server(&self) -> Option<(String, String)> {
        let image = Settings::of(self).get("SWARM_IMAGE").ok().flatten();
        let image = image.unwrap_or_else(|| "oc-swarm-server:local".into());
        let label = |name| {
            let format =
                format!("{{{{index .Config.Labels \"org.opencontainers.image.{name}\"}}}}");
            let found = answer(Command::new("docker").args(["inspect", "-f", &format, &image]))?;
            Some(found.trim().to_owned()).filter(|found| !found.is_empty())
        };
        Some((label("version")?, label("revision")?))
    }
}

/// What a program says, or nothing if it fails.
fn answer(command: &mut Command) -> Option<String> {
    let output = command.output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    output.status.success().then_some(text)
}

/// The scripts take for granted that Docker works.
fn check_docker() -> anyhow::Result<()> {
    let Ok(output) = Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .output()
    else {
        bail!(
            "Docker is missing. Install it as https://docs.docker.com/engine/install/ says, and run this again."
        );
    };
    if !output.status.success() {
        if String::from_utf8_lossy(&output.stderr).contains("permission denied") {
            bail!(
                "You may not use Docker here. Either run this with sudo, now and later, or give yourself that right, sign \
                 out, and sign in again. Whoever has it can become root on this computer:\n  \
                 sudo usermod -aG docker \"$USER\""
            );
        }
        bail!(
            "Docker doesn't answer. Start it, and run this again. On Linux:\n  sudo systemctl enable --now docker"
        );
    }
    if answer(Command::new("docker").args(["compose", "version"])).is_none() {
        bail!(
            "Docker's part Compose is missing. Install the package docker-compose-plugin if you have Docker's own packages, \
             or docker-compose-v2 from Ubuntu. Then run this again."
        );
    }
    Ok(())
}

/// Goes on as one of the scripts that fit the server here.
fn become_script(
    computer: &mut Computer,
    release: &Release,
    script: &str,
    arguments: &[OsString],
) -> anyhow::Result<()> {
    check_docker()?;
    computer.make_folder()?;
    let scripts = Scripts::of_server(computer, release)?;
    let error = system::become_command(scripts.command(computer, script).args(arguments));
    Err(anyhow::Error::from(error).context("The scripts of this version can't be started"))
}

fn needs_server(computer: &Computer) -> anyhow::Result<()> {
    if !computer.has_server() {
        bail!("You have no server here yet. To start one: oc-swarm server");
    }
    Ok(())
}

fn start_server(computer: &mut Computer, release: &Release) -> anyhow::Result<()> {
    check_docker()?;
    if computer.has_server()
        && let Some((version, _)) = computer.version_of_server()
        && version != release.version()
    {
        println!(
            "The server stays at version {version}. To bring it to {}: oc-swarm update",
            release.version()
        );
    }
    become_script(computer, release, "start", &[])
}

fn run(arguments: Arguments) -> anyhow::Result<()> {
    let release = Release::own();
    if arguments.version {
        println!("oc-swarm {}", release.version());
        if !release.is_published() {
            println!(
                "Somebody built this program themselves. It can look after a server, but downloads nothing."
            );
        }
        return Ok(());
    }
    let mut computer = Computer::this()?;
    let computer = &mut computer;
    let flag = |is_set: bool, name: &str| is_set.then(|| OsString::from(name));
    match arguments.command {
        None => Ok(()),
        Some(Task::Server) => start_server(computer, &release),
        Some(Task::Status) => status::show(computer, &release),
        Some(Task::Settings { setting }) => {
            let Some(setting) = setting else {
                return Settings::of(computer).show_all();
            };
            let Some((name, value)) = setting.split_once('=') else {
                return Settings::of(computer).show(&setting);
            };
            computer.make_folder()?;
            Settings::of(computer).set(name, value)
        }
        Some(Task::Backup { folder, show_key }) => {
            needs_server(computer)?;
            let folder = folder.map(PathBuf::into_os_string);
            let arguments: Vec<_> = flag(show_key, "--show-key")
                .into_iter()
                .chain(folder)
                .collect();
            become_script(computer, &release, "backup", &arguments)
        }
        Some(Task::Restore {
            backup,
            replace,
            without_key,
        }) => {
            // A name that begins with - would be an option.
            let backup = env::current_dir()?.join(backup).into_os_string();
            let options = [
                flag(replace, "--replace"),
                flag(without_key, "--without-key"),
                Some(backup),
            ];
            let arguments: Vec<_> = options.into_iter().flatten().collect();
            become_script(computer, &release, "restore", &arguments)
        }
        Some(Task::SignInLink { username }) => {
            needs_server(computer)?;
            become_script(computer, &release, "sign-in-link", &[username.into()])
        }
        Some(Task::Remove) => {
            needs_server(computer)?;
            become_script(computer, &release, "remove", &[])
        }
    }
}

fn main() -> ExitCode {
    match run(Arguments::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // With the reasons behind it, such as what the system says.
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
