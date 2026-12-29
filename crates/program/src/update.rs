//! Brings everything on this computer to a newer version: this program, then the server, and then the host. Nothing starts
//! that by itself.

use std::{
    env,
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use sha2::{Digest, Sha256};

use crate::{
    Computer, Server, check_docker,
    github::{GitHub, NO_CURL, Version, curl, is_version},
    host, not_of_others,
    release::Release,
    scripts::Scripts,
    settings::Settings,
    system,
};

pub const INSTALL: &str = "curl -fsSL https://ocswarm.com/install.sh | sh";
/// Nothing in there is larger. Without a limit, a small file could fill the disk.
const LARGEST: u64 = 200 << 20;

/// A worker tries again after at most 30 seconds.
const LONGEST_WAIT: Duration = Duration::from_secs(45);

/// What people can ask for.
enum Wanted {
    Newest {
        beta: bool,
    },
    Exactly(String),
    /// Only a host is here, and this is what its server has.
    OfServer(String),
}

/// `rest` is for a program that the one from before has just started. Every later version has to understand that.
pub fn update(
    computer: &mut Computer,
    release: &Release,
    wanted: Option<&str>,
    rest: bool,
) -> anyhow::Result<()> {
    if !release.is_published() {
        bail!(
            "Somebody built this program themselves, so it can't know what is newer. Nothing was changed. This installs a \
             published one, which goes on with your server:\n  {INSTALL}"
        );
    }
    not_of_others(computer)?;
    // A server's own user has to do it, and that one may use Docker.
    if host::is_here() && !computer.has_server() {
        let arguments: Vec<OsString> = wanted
            .map(Into::into)
            .into_iter()
            .chain(rest.then(|| "--rest".into()))
            .collect();
        host::with_docker(computer, "update", &arguments)?;
    }
    computer.make_folder()?;
    let _only_one = only_one(computer)?;
    let github = GitHub::of(computer)?;
    if !rest && host::is_here() {
        host::ask_for_root()?;
    }
    if !rest
        && let Some(wanted) = wanted_by(computer, release, wanted)?
        && let Some(program) = update_program(computer, release, &github, &wanted)?
    {
        // The new one brings the server and the host to its own version, with its own scripts.
        let mut command = std::process::Command::new(&program);
        let error = system::become_command(command.args(["update", "--rest"]));
        return Err(anyhow::Error::from(error).context(format!(
                "The new program {} doesn't start. The server and the host run as before. Install it again:\n  {INSTALL}",
                program.display()
            )));
    }
    let had = host::is_here().then(host::version_of_server).flatten();
    if update_server(computer, release, &github)?
        && !has_heard(release.version(), had.as_deref(), LONGEST_WAIT, || {
            host::is_here().then(host::version_of_server).flatten()
        })
    {
        println!(
            "\nThe worker on this computer hasn't heard of the new version yet. If it belongs to the server that was just \
             updated, wait until its page says that it's online, and run this again: oc-swarm update"
        );
    }
    if host::is_here() {
        host::update(computer, release, &github, &[])?;
    }
    Ok(())
}

/// Tells the program of another version that the one that started it waits, and has the lock.
const HAS_LOCK: &str = "SWARM_HAS_LOCK";

/// Two at once would download into the same folder, and change the same things.
pub fn only_one(computer: &Computer) -> anyhow::Result<Option<fs::File>> {
    if env::var_os(HAS_LOCK).is_some() {
        return Ok(None);
    }
    let lock = system::lock(&computer.folder.join("update.lock"))?;
    let lock = lock.context("Something like this runs already, in another terminal. Nothing was changed. Wait for its end.")?;
    Ok(Some(lock))
}

/// Has the program of another version do something, and waits for that. Returns whether it worked. It asks and says
/// everything itself.
pub fn have_version(
    computer: &Computer,
    github: &GitHub,
    version: &Version,
    arguments: &[OsString],
) -> anyhow::Result<bool> {
    let program = get_program(computer, github, version)?;
    let mut command = std::process::Command::new(&program);
    let status = system::run_and_wait(command.args(arguments).env(HAS_LOCK, "yes"));
    let _ = fs::remove_file(&program);
    Ok(status?.success())
}

/// The host here may belong to the server that was just updated. Its worker hears the new version once it is back.
fn has_heard(
    ours: &str,
    had: Option<&str>,
    longest: Duration,
    ask: impl Fn() -> Option<String>,
) -> bool {
    let end = Instant::now() + longest;
    loop {
        let now = ask();
        if now.is_none() || now.as_deref() != had || now.as_deref() == Some(ours) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_secs(1).min(longest / 10));
    }
}

/// Remembers the choice between stable versions and betas. Without one, a beta follows betas.
fn wanted_by(
    computer: &Computer,
    release: &Release,
    wanted: Option<&str>,
) -> anyhow::Result<Option<Wanted>> {
    let file = computer.folder.join("follows");
    let beta = match wanted {
        Some("stable") => false,
        Some("beta") => true,
        Some(version) => {
            return Ok(Some(Wanted::Exactly(
                version.trim_start_matches('v').into(),
            )));
        }
        // Then this program follows the server of the host, or stays if nobody knows that one's version.
        None if host::is_here() && !computer.has_server() => {
            let version = host::version_of_server().filter(|version| is_version(version));
            return Ok(version.map(Wanted::OfServer));
        }
        None => match fs::read_to_string(&file).unwrap_or_default().trim() {
            "stable" => false,
            "beta" => true,
            _ => release.version().contains("-beta."),
        },
    };
    if wanted.is_some() {
        fs::write(&file, if beta { "beta\n" } else { "stable\n" })
            .context("Your choice can't be saved. Is the disk full?")?;
    }
    Ok(Some(Wanted::Newest { beta }))
}

/// Returns where the new program is, or nothing if this one goes on.
fn update_program(
    computer: &Computer,
    release: &Release,
    github: &GitHub,
    wanted: &Wanted,
) -> anyhow::Result<Option<PathBuf>> {
    let here = release.version();
    let mut stable = None;
    let (name, kind) = match wanted {
        Wanted::Exactly(name) | Wanted::OfServer(name) => (name.clone(), None),
        Wanted::Newest { beta } => {
            let kind = if *beta { "beta" } else { "stable version" };
            let newest = github.newest(*beta)?;
            let name = if *beta {
                stable = newest.stable;
                newest.beta
            } else {
                newest.stable
            };
            let Some(name) = name else {
                println!("There is no {kind} yet, so this program keeps {here}.");
                return Ok(None);
            };
            (name, Some(kind))
        }
    };
    if name == here {
        match kind {
            Some(kind) => println!("This program is the newest {kind} already: {here}"),
            None => println!("This program has version {here} already."),
        }
        // Otherwise, whoever began with a beta would never hear that stable versions are out.
        // Nothing depends on this, so it doesn't matter why it can't be found out.
        let has_all = |stable: &str| {
            let version = github.version(stable)?;
            github.has_all(release.commit(), &version.commit)
        };
        if let Some(stable) = stable.filter(|stable| has_all(stable).unwrap_or(false)) {
            println!(
                "The stable version {stable} is out, and has everything that this beta has. To follow stable versions from \
                 now on: oc-swarm update stable"
            );
        }
        return Ok(None);
    }
    let version = github.version(&name)?;
    // An older server can't use a newer database, and a beta can have more than a stable version that came out later.
    if !github.has_all(release.commit(), &version.commit)? {
        if matches!(wanted, Wanted::OfServer(_)) {
            println!(
                "This program keeps {here}, because its server has {name}, which doesn't have all of that."
            );
            return Ok(None);
        }
        let Some(kind) = kind else {
            bail!(
                "Version {here} has something that {name} doesn't have, so this doesn't go back to it. Nothing was changed."
            );
        };
        println!(
            "This program keeps {here}, because the newest {kind}, {name}, doesn't have all of that."
        );
        return Ok(None);
    }
    if version.download("server", system::PROCESSOR)?.is_none() {
        bail!("Version {name} has nothing for this kind of computer. Nothing was changed.");
    }
    // Not a link to it, which macOS would name here.
    let program = env::current_exe().and_then(|program| program.canonicalize());
    let program = program.context("This program doesn't find itself")?;
    // It would undo this, or keep a second one.
    if program
        .components()
        .any(|part| part.as_os_str() == "Cellar")
    {
        println!(
            "Version {name} is out. Homebrew looks after this program, so get it with this, and then run oc-swarm update \
             again:\n  brew upgrade oc-swarm\n"
        );
        return Ok(None);
    }
    let new = get_program(computer, github, &version)?;
    let replaced = system::replace_program(&new, &program);
    let _ = fs::remove_file(&new);
    replaced?;
    println!("This program has version {name} now. Before, it was {here}.");
    Ok(Some(program))
}

/// Downloads the program into a folder that only this user can change, and checks it before anything runs.
pub fn get_program(
    computer: &Computer,
    github: &GitHub,
    version: &Version,
) -> anyhow::Result<PathBuf> {
    let Some(download) = version.download(system::PROGRAM, system::PROCESSOR)? else {
        bail!(
            "Version {} has no program oc-swarm for this kind of computer. Nothing was changed.",
            version.name
        );
    };
    let folder = computer.folder.join("download");
    let _ = fs::remove_dir_all(&folder);
    system::make_private(&folder)?;
    let archive = folder.join("archive");
    let name = format!("oc-swarm-{}-{}.tar.gz", system::NAME, system::PROCESSOR);
    println!(
        "Downloading the program oc-swarm, version {}. That is {} MB.",
        version.name,
        download.size.div_ceil(1_000_000)
    );
    let address = github.file(&version.name, &name);
    let status = curl(&address)
        .args([
            "-f",
            "--retry",
            "3",
            "--max-filesize",
            &download.size.to_string(),
        ])
        .arg("-o")
        .arg(&archive)
        .arg(&address)
        .status()
        .context(NO_CURL)?;
    if !status.success() {
        bail!("The program can't be downloaded. Nothing was changed. Run this again.");
    }
    let contents = fs::read(&archive)?;
    let sum: String = Sha256::digest(&contents)
        .iter()
        .map(|one| format!("{one:02x}"))
        .collect();
    if sum != download.sum {
        let _ = fs::remove_file(&archive);
        bail!(
            "Stop: the program isn't what was built for version {}, so it wasn't used. It was damaged on its way, or someone \
             changed it. Nothing was changed. Try again. If this comes back, tell the maintainers.",
            version.name
        );
    }
    let program =
        unpack(&contents).context("The new program can't be unpacked. Nothing was changed.")?;
    let new = folder.join("oc-swarm");
    system::write_new(&new, &program, true).with_context(|| {
        format!(
            "The new program can't be written to {}. Is the disk full?",
            folder.display()
        )
    })?;
    let _ = fs::remove_file(&archive);
    let says = crate::answer(std::process::Command::new(&new).arg("--version")).unwrap_or_default();
    if says.lines().next() != Some(&format!("oc-swarm {}", version.name)) {
        bail!(
            "The new program doesn't start on this computer. Nothing was changed. Tell the maintainers."
        );
    }
    Ok(new)
}

/// Takes only the one file that we know.
fn unpack(archive: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(archive).take(LARGEST));
    for file in archive.entries()? {
        let mut file = file?;
        let is_it = file
            .path()?
            .components()
            .eq(Path::new("oc-swarm").components())
            || file
                .path()?
                .components()
                .eq(Path::new("./oc-swarm").components());
        if is_it && file.header().entry_type().is_file() {
            let mut program = Vec::new();
            file.read_to_end(&mut program)?;
            return Ok(program);
        }
    }
    bail!("It has no program");
}

/// The script makes a backup first, and goes back by itself. Returns whether anything changed.
fn update_server(computer: &Computer, release: &Release, github: &GitHub) -> anyhow::Result<bool> {
    if !computer.has_server() {
        return Ok(false);
    }
    check_docker()?;
    let here = release.version();
    let there = computer.version_of_server();
    let is_same = |(version, commit): &(String, String)| {
        (version.as_str(), commit.as_str()) == (here, release.commit())
    };
    if there.as_ref().is_some_and(is_same) {
        let scripts = Scripts::own(computer, release)?;
        // The power may have gone right before the end of an update.
        if computer.is_unfinished() || !matches!(computer.server(), Server::Runs(_)) {
            let status = system::run_and_wait(&mut scripts.command(computer, "start"))?;
            if !status.success() {
                bail!(
                    "The server has version {here} already, but it doesn't start, as it says above."
                );
            }
        }
        println!("The server has version {here} already.");
        scripts.remove_others(computer);
        return Ok(false);
    }
    if let Some((version, commit)) = &there
        && !github.has_all(commit, release.commit())?
    {
        bail!(
            "The server has version {version}, which isn't all in {here}. So it stays as it is, and so does the host."
        );
    }
    println!("\nBringing the server to version {here}, after a backup.");
    let scripts = Scripts::own(computer, release)?;
    let status =
        system::run_and_wait(scripts.command(computer, "upgrade").arg("--without-update"))?;
    if !status.success() {
        let version = there.map_or_else(|| "from before".into(), |(version, _)| version);
        bail!(
            "\nThe server stays at version {version}, as it says above, and so does the host. This program has version {here} \
             already, and goes on with the server as it is. To try again: oc-swarm update"
        );
    }
    scripts.remove_others(computer);
    let folder = Settings::of(computer).get("SWARM_BACKUP_FOLDER")?;
    if folder.is_none() {
        println!(
            "\nThe backup is in {}, on the same disk as the server. Another disk is better, such as with:\n  \
             oc-swarm settings SWARM_BACKUP_FOLDER=/path/to/folder",
            computer.folder.join("backups").display()
        );
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn it_waits_for_a_worker_that_answers_late_and_not_forever() {
        let longest = Duration::from_millis(500);
        let version = |text: &str| Some(text.to_owned());
        let asked = Cell::new(0);
        let late = || {
            asked.set(asked.get() + 1);
            version(if asked.get() > 3 { "1.1.0" } else { "1.0.0" })
        };
        assert!(has_heard("1.1.0", Some("1.0.0"), longest, late));
        assert_eq!(asked.get(), 4);

        let began = Instant::now();
        let never = || version("1.0.0");
        assert!(!has_heard("1.1.0", Some("1.0.0"), longest, never));
        assert!(began.elapsed() >= longest);

        // There is nothing to wait for with a worker that doesn't keep it, or that has the version already.
        let long = Duration::from_secs(3600);
        assert!(has_heard("1.1.0", None, long, || None));
        assert!(has_heard("1.1.0", Some("1.1.0"), long, || version("1.1.0")));
    }
}
