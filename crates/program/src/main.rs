//! `oc-swarm` installs, updates and looks after a server and a host on this computer. How that works is in the scripts of
//! `deploy/`, which it carries. ADR 0069 says why.

mod adopt;
mod github;
mod host;
mod release;
mod scripts;
mod settings;
mod status;
mod system;
mod update;

use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use anyhow::bail;
use clap::{Parser, Subcommand};

use crate::{github::GitHub, release::Release, scripts::Scripts, settings::Settings};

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
    Server {
        /// The key is lost. Deletes what was saved with it, such as AI keys, and makes a new one. It asks first
        #[arg(long)]
        replace_encryption_key: bool,
    },
    /// Bring this program and the server to a newer version, after a backup
    #[command(
        after_help = "oc-swarm update                 the newest version of what this computer follows\n\
        oc-swarm update stable          follow stable versions from now on\n\
        oc-swarm update beta            follow betas, which come first\n\
        oc-swarm update 0.1.0-beta.7    exactly this version"
    )]
    Update {
        #[arg(value_name = "stable | beta | VERSION")]
        to: Option<String>,
        /// The program from before starts the new one with this, so it always has to work.
        #[arg(long, hide = true)]
        rest: bool,
    },
    /// Make this computer a host, with the command from the host's page. For more: oc-swarm host --help
    #[command(disable_help_flag = true)]
    Host {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        arguments: Vec<OsString>,
    },
    /// The scripts start this if a computer should join a server of another version.
    #[command(hide = true, disable_help_flag = true)]
    HostOf {
        version: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        arguments: Vec<OsString>,
    },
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
    /// Take over a server that was started from a copy of the source, with all its data
    Adopt {
        /// Where that copy is, if there are several
        folder: Option<PathBuf>,
    },
    /// Remove the server from this computer. It asks before it deletes any data
    Remove,
}

/// The container of the server, as Docker sees it.
pub enum Server {
    Runs(String),
    Stopped,
    Missing,
    /// Docker doesn't answer.
    Unknown,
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

    fn server(&self) -> Server {
        let project = format!("label=com.docker.compose.project={}", self.project());
        let found = answer(
            Command::new("docker")
                .args(["ps", "--all", "--filter", &project])
                .args([
                    "--filter",
                    "label=com.docker.compose.service=server",
                    "--filter",
                    "label=com.docker.compose.oneoff=False",
                    "--format",
                    "{{.ID}} {{.State}}",
                ]),
        );
        let Some(found) = found else {
            return Server::Unknown;
        };
        let mut found = found.split_whitespace();
        match (found.next(), found.next()) {
            (Some(id), Some("running")) => Server::Runs(id.into()),
            (Some(_), _) => Server::Stopped,
            _ => Server::Missing,
        }
    }

    /// Whether a restore or an update ended in the middle. The scripts write that down, and each of them goes on from there.
    fn is_unfinished(&self) -> bool {
        let secrets = self.folder.join("secrets");
        ["restoring", "going-back"]
            .iter()
            .any(|note| secrets.join(note).exists())
    }

    /// Which server had the data last. The scripts write it down before each start, because its image can be deleted.
    fn version_of_data(&self) -> Option<String> {
        let kept = fs::read_to_string(self.folder.join("server-version")).ok()?;
        let version = kept.trim();
        (!version.is_empty()).then(|| version.to_owned())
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

/// Whether Docker is there, but not for this user.
fn is_refused_by_docker() -> bool {
    let asked = Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .output();
    asked.is_ok_and(|said| {
        !said.status.success()
            && String::from_utf8_lossy(&said.stderr).contains("permission denied")
    })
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
                "You may not use Docker here. Give yourself that right, sign out, and sign in again. Whoever has it can become \
                 root on this computer:
  sudo usermod -aG docker \"$USER\"
Or have root look after the server, now and \
                 later:
  {} …",
                system::with_sudo()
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

/// Each person has their own folder, and root too. Without this, someone's server would seem to be gone with `sudo`, or
/// without it.
fn server_of_others(computer: &Computer) -> Option<String> {
    if computer.has_server() {
        return None;
    }
    let project = format!("label=com.docker.compose.project={}", computer.project());
    let found = answer(Command::new("docker").args([
        "ps",
        "--all",
        "--filter",
        &project,
        "--filter",
        "label=com.docker.compose.service=server",
        "--format",
        "{{.Label \"com.docker.compose.project.working_dir\"}}",
    ]))?;
    let folder = found.lines().next().filter(|folder| !folder.is_empty())?;
    let folder = Path::new(folder);
    if folder == computer.folder {
        return None;
    }
    if let Some(copy) = folder.parent().filter(|_| folder.ends_with("deploy")) {
        return Some(format!(
            "This computer has a server from the copy of the source in {0}. To have this program look after it, with all its \
             data:\n  oc-swarm adopt '{0}'",
            copy.display()
        ));
    }
    let who = match system::owner(folder) {
        Some(name) if name == "root" => "root. Run the same command with sudo".into(),
        Some(name) if system::is_root() => {
            format!("{name}. Run the same command as {name}, without sudo")
        }
        Some(name) => format!("{name}. Only they can look after it"),
        // Nobody else may look into root's folder.
        None if folder.starts_with("/root") || folder.starts_with("/var/root") => {
            "root. Run the same command with sudo".into()
        }
        None => "another user. Only they can look after it".into(),
    };
    let sudo = if who.contains("with sudo") {
        format!(":\n  {} …", system::with_sudo())
    } else {
        ".".into()
    };
    Some(format!(
        "This computer has a server, with its keys in {}. It belongs to {who}{sudo}",
        folder.display()
    ))
}

fn not_of_others(computer: &Computer) -> anyhow::Result<()> {
    match server_of_others(computer) {
        Some(said) => bail!("{said}\nNothing was changed."),
        None => Ok(()),
    }
}

/// Two servers with the same name for their image would update each other.
const SECOND_SERVER: &str = "  oc-swarm settings SWARM_PROJECT=second
  oc-swarm settings SWARM_IMAGE=second-server:local
  oc-swarm settings SWARM_PORT=9080
  oc-swarm settings SWARM_PREVIEW_PORT=29080";

/// The same for what makes a new server, which somebody may want beside that one.
fn not_beside_others(computer: &Computer) -> anyhow::Result<()> {
    not_of_others(computer).map_err(|error| {
        anyhow::anyhow!(
            "{error}\nFor a second server beside that one, first choose other names and ports, such as these:\n{SECOND_SERVER}"
        )
    })
}

fn needs_server(computer: &Computer) -> anyhow::Result<()> {
    if !computer.has_server() {
        // Only Docker knows whether root or someone else has one.
        check_docker()?;
        not_of_others(computer)?;
        bail!("You have no server here yet. To start one: oc-swarm server");
    }
    Ok(())
}

fn start_server(
    computer: &mut Computer,
    release: &Release,
    arguments: &[OsString],
) -> anyhow::Result<()> {
    check_docker()?;
    not_beside_others(computer)?;
    if computer.has_server()
        && let Some((version, _)) = computer.version_of_server()
        && version != release.version()
    {
        println!(
            "The server stays at version {version}. To bring it to {}: oc-swarm update",
            release.version()
        );
    }
    // Such as after `oc-swarm remove`, if the data was kept. A newer server would change it without a backup or a way back.
    if computer.has_server()
        && computer.version_of_server().is_none()
        && let Some(version) = computer.version_of_data()
        && version != release.version()
    {
        return start_version(computer, &version, arguments);
    }
    become_script(computer, release, "start", arguments)
}

fn start_version(
    computer: &mut Computer,
    version: &str,
    arguments: &[OsString],
) -> anyhow::Result<()> {
    let why =
        format!("The data of this server is from version {version}, and that isn't here any more.");
    if !github::is_version(version) {
        bail!(
            "{why} Somebody built it, so it can't be downloaded. Nothing was changed. Build it again from the same source, \
             under the same name for its image, and run this again."
        );
    }
    println!("{why} So this gets it again.");
    computer.make_folder()?;
    let _only_one = update::only_one(computer)?;
    let github = GitHub::of(computer)?;
    let wanted = github.version(version)?;
    let started = if wanted
        .download(system::PROGRAM, system::PROCESSOR)?
        .is_some()
    {
        let arguments: Vec<_> = std::iter::once("server".into())
            .chain(arguments.iter().cloned())
            .collect();
        update::have_version(computer, &github, &wanted, &arguments)?
    } else {
        // From before there was a program, such as after `oc-swarm adopt`. The scripts here started it then too. With the
        // lines of its tag, they also get its images.
        let scripts = Scripts::own(computer, &Release::of(&wanted))?;
        let mut start = scripts.command(computer, "start");
        system::run_and_wait(start.args(arguments))?.success()
    };
    if !started {
        bail!("\nThe server doesn't start, as it says above. To try again: oc-swarm server");
    }
    println!("\nTo bring the server to a newer version: oc-swarm update");
    Ok(())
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
    let is_apart = matches!(
        arguments.command,
        Some(Task::Adopt { .. } | Task::Status | Task::Host { .. } | Task::HostOf { .. }) | None
    );
    if !is_apart && adopt::unfinished(computer).is_some() {
        bail!(
            "Taking over a server from a copy of the source isn't finished. To go on with that: oc-swarm adopt"
        );
    }
    let flag = |is_set: bool, name: &str| is_set.then(|| OsString::from(name));
    match arguments.command {
        None => Ok(()),
        Some(Task::Server {
            replace_encryption_key,
        }) => {
            let option = flag(replace_encryption_key, "--replace-encryption-key");
            start_server(computer, &release, option.as_slice())
        }
        Some(Task::Update { to, rest }) => update::update(computer, &release, to.as_deref(), rest),
        Some(Task::Host { arguments }) => host::run(computer, &release, &arguments),
        Some(Task::HostOf { version, arguments }) => {
            host::of_version(computer, &version, arguments)
        }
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
            check_docker()?;
            not_beside_others(computer)?;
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
        Some(Task::Adopt { folder }) => adopt::adopt(computer, &release, folder),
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
