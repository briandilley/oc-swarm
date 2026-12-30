//! The host on this computer. It gets the version of its server and never a newer one, because the server may not understand
//! that. So another version of this program does the work if this one doesn't fit.

use std::{env, ffi::OsString, fs, path::Path, process::Command};

use anyhow::bail;

use crate::{
    Computer, answer,
    github::{GitHub, is_version},
    is_refused_by_docker,
    release::Release,
    scripts::Scripts,
    settings::Settings,
    system::{self, HOST_FOLDER, WORKER},
    update,
};

/// A script made it, so there is a worker that this can update.
pub fn is_here() -> bool {
    Path::new(WORKER).exists()
}

/// The version of its worker.
pub fn version() -> Option<String> {
    let said = answer(Command::new(WORKER).arg("--version"))?;
    Some(said.trim().rsplit(' ').next()?.to_owned())
}

/// What its server said last about itself. Missing if the worker is from before it kept that.
pub fn version_of_server() -> Option<String> {
    let file = Path::new(HOST_FOLDER).join("server-version");
    // On a Mac, the folder belongs to whoever runs this.
    let said = fs::read_to_string(&file).ok().or_else(|| {
        answer(
            system::as_root("cat")
                .arg(file)
                .stderr(std::process::Stdio::null()),
        )
    })?;
    // It goes into addresses and to people, and the server could say anything.
    let fits = |one: char| one.is_ascii_alphanumeric() || ".-+".contains(one);
    let said = said.trim();
    (!said.is_empty() && said.len() < 60 && said.chars().all(fits)).then(|| said.to_owned())
}

/// Before anything changes, because without that right, only half of it would.
pub fn ask_for_root() -> anyhow::Result<()> {
    // The program that started this one has said so already.
    if env::var_os(update::HAS_LOCK).is_none() {
        println!(
            "This computer is a host. Updating that needs root's rights, so this may ask for your password."
        );
    }
    if !system::as_root("true")
        .status()
        .is_ok_and(|status| status.success())
    {
        bail!("Without root's rights, the host can't be updated. Nothing was changed.");
    }
    Ok(())
}

/// Before anything asks for a password or changes.
fn needs_downloads(release: &Release) -> anyhow::Result<()> {
    if !release.is_published() {
        bail!(
            "Somebody built this program themselves, so it doesn't know any download for a host. Nothing was changed. This \
             installs a published one:\n  {}\nTo build a host yourself, run ./deploy/host in a copy of the source.",
            update::INSTALL
        );
    }
    Ok(())
}

/// A host needs root's rights anyway, so whoever may not use Docker gets all of it done as root. The settings for other
/// places to download from go with it, because root has a folder of its own.
pub fn with_docker(
    computer: &Computer,
    command: &str,
    arguments: &[OsString],
) -> anyhow::Result<()> {
    if !system::ROOT_HAS_DOCKER || system::is_root() || !is_refused_by_docker() {
        return Ok(());
    }
    println!("You may not use Docker here, so this runs as root, and may ask for your password.");
    let mut settings = Vec::new();
    for name in [
        "SWARM_IMAGES_FROM",
        "SWARM_FILES_FROM",
        "SWARM_RELEASES_FROM",
    ] {
        if let Some(value) = Settings::of(computer).get(name)? {
            settings.push((name, value));
        }
    }
    let all: Vec<_> = std::iter::once(OsString::from(command))
        .chain(arguments.iter().cloned())
        .collect();
    Err(anyhow::Error::from(system::become_root(&settings, &all))
        .context("sudo can't be started. Nothing was changed"))
}

/// Goes on as the script. It gets every argument as it is, and says itself which ones it doesn't know, because one of them
/// may be the code, and that is never shown again.
pub fn run(
    computer: &mut Computer,
    release: &Release,
    arguments: &[OsString],
) -> anyhow::Result<()> {
    let is = |name: &str| arguments.iter().any(|one| one == name);
    let only_reads = is("--help") || is("-h");
    if !only_reads && !is("--remove") {
        needs_downloads(release)?;
        with_docker(computer, "host", arguments)?;
    }
    computer.make_folder()?;
    // Until a script goes on, which has its own.
    let _only_one = if only_reads {
        None
    } else {
        update::only_one(computer)?
    };
    // To join again, it has to ask the new server. The script does that, and says what is wrong with the arguments.
    if is_here() && !only_reads && !is("--remove") && !is("--join-again") && are_known(arguments) {
        ask_for_root()?;
        return update(computer, release, &GitHub::of(computer)?, arguments);
    }
    if !only_reads && !is("--remove") {
        prepare_tools(computer, release);
    }
    let scripts = Scripts::own(computer, release)?;
    let error = system::become_command(scripts.command(computer, "host").args(arguments));
    Err(anyhow::Error::from(error).context("The scripts of this version can't be started"))
}

/// Whether the script would take them. It says what is wrong before it changes anything.
fn are_known(arguments: &[OsString]) -> bool {
    let mut has_server = false;
    let mut needs_server = false;
    let mut rest = arguments.iter().map(|one| one.to_string_lossy());
    while let Some(one) = rest.next() {
        match &*one {
            "--no-tools" | "--macos-sandboxes" => {}
            "--fingerprint" | "--ca-file" => {
                needs_server = true;
                if rest.next().is_none() {
                    return false;
                }
            }
            _ if one.starts_with("--fingerprint=") || one.starts_with("--ca-file=") => {
                needs_server = true;
            }
            _ if one.starts_with("https://") || one.starts_with("http://") => has_server = true,
            _ => return false,
        }
    }
    has_server || !needs_server
}

/// The script has asked the server for its version, and that isn't this program's. The code comes in from there.
pub fn of_version(
    computer: &mut Computer,
    version: &str,
    arguments: Vec<OsString>,
) -> anyhow::Result<()> {
    if !is_version(version) {
        bail!(
            "Somebody built this server from source, as version {version}, so nothing fits it that this could download. \
             Nothing was changed. In a copy of the same source, run the same command with ./deploy/host instead of oc-swarm host."
        );
    }
    computer.make_folder()?;
    let _only_one = update::only_one(computer)?;
    let github = GitHub::of(computer)?;
    let wanted = github.version(version)?;
    if let Some(here) = self::version().filter(|here| is_version(here))
        && !github.has_all(&github.version(&here)?.commit, &wanted.commit)?
    {
        bail!(
            "This host has version {here}, and that server has {version}, which doesn't have all of that. Nothing was changed. \
             Update the server first, and then run this again."
        );
    }
    let arguments: Vec<_> = std::iter::once("host".into()).chain(arguments).collect();
    if !update::have_version(computer, &github, &wanted, &arguments)? {
        bail!("\nThis computer didn't join, as it says above.");
    }
    Ok(())
}

fn has_tools() -> bool {
    answer(Command::new("docker").args(["image", "inspect", "swarm-tools"])).is_some()
}

/// Where the worker stays, no script gets the image either, and new sandboxes couldn't start.
fn say_if_tools_are_missing() {
    if !has_tools() {
        println!(
            "The image swarm-tools is missing here, and sandboxes may need it. If you gave it another name, such as \
             swarm-tools:before, this gives it back: docker tag swarm-tools:before swarm-tools"
        );
    }
}

/// Brings the worker to the version of its server. The arguments are those of `oc-swarm host`.
pub fn update(
    computer: &Computer,
    release: &Release,
    github: &GitHub,
    arguments: &[OsString],
) -> anyhow::Result<()> {
    let here = version().unwrap_or_else(|| "unknown".into());
    let ours = release.version();
    match version_of_server() {
        Some(wanted) if wanted == ours => {}
        None => println!(
            "\nThe worker here, version {here}, is too old to say which version its server has. So this brings it to version \
             {ours}, like this program. If the server doesn't understand that one, the worker from before goes on."
        ),
        Some(wanted) if !is_version(&wanted) => {
            println!(
                "Somebody built the server from source, as version {wanted}, so nothing fits it that this could download. The \
                 host stays at version {here}. In a copy of the same source, ./deploy/host updates it."
            );
            say_if_tools_are_missing();
            return Ok(());
        }
        // The script of that version also gets the image swarm-tools if that is missing.
        Some(wanted) if wanted == here && has_tools() && arguments.is_empty() => {
            // The worker may not have heard yet that the server is newer.
            println!("The host already has the version that its server said last: {here}");
            return Ok(());
        }
        Some(wanted) => return update_with(computer, github, &here, &wanted, arguments),
    }
    prepare_tools(computer, release);
    let scripts = Scripts::own(computer, release)?;
    let mut script = scripts.command(computer, "host");
    // Whoever calls this has asked for them.
    script.args(arguments).env("SWARM_HAS_ROOT", "yes");
    if !system::run_and_wait(&mut script)?.success() {
        bail!("\nThe host wasn't updated, as it says above. To try again: oc-swarm update");
    }
    Ok(())
}

/// With the program of that version, which has the right scripts and checksums.
fn update_with(
    computer: &Computer,
    github: &GitHub,
    here: &str,
    wanted: &str,
    arguments: &[OsString],
) -> anyhow::Result<()> {
    let version = github.version(wanted)?;
    if is_version(here) && !github.has_all(&github.version(here)?.commit, &version.commit)? {
        println!(
            "The host has version {here}, and its server has {wanted}, which doesn't have all of that. So the host stays as it \
             is. Update the server, and then run this again."
        );
        say_if_tools_are_missing();
        return Ok(());
    }
    println!(
        "The server has version {wanted}, so this gets the program of that version for the host."
    );
    let arguments: Vec<_> = std::iter::once("host".into())
        .chain(arguments.iter().cloned())
        .collect();
    if !update::have_version(computer, github, &version, &arguments)? {
        bail!("\nThe host wasn't updated, as it says above. To try again: oc-swarm update");
    }
    Ok(())
}

/// The script replaces the image swarm-tools only if it is exactly the one of an earlier version, whose tag says which that
/// is. This program only has the lines of its own version. Without an answer, the image stays, and the script says so.
fn prepare_tools(computer: &Computer, release: &Release) {
    let format = "{{index .Config.Labels \"org.opencontainers.image.version\"}}";
    let label =
        answer(Command::new("docker").args(["image", "inspect", "-f", format, "swarm-tools"]));
    let Some(label) = label.filter(|label| is_version(label.trim())) else {
        return;
    };
    let label = label.trim();
    let tags = computer.folder.join("tags");
    if label == release.version() || tags.join(label).exists() {
        return;
    }
    let keep = || -> anyhow::Result<()> {
        let version = GitHub::of(computer)?.version(label)?;
        system::make_private(&tags)?;
        let new = tags.join(format!(".new-{}", std::process::id()));
        let _ = fs::remove_file(&new);
        system::write_new(&new, version.message.as_bytes(), false)?;
        fs::rename(new, tags.join(label))?;
        Ok(())
    };
    if let Err(error) = keep() {
        println!("Where the image swarm-tools is from can't be looked up: {error:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever isn't known here goes to the script, which then says that this computer is a host already.
    #[test]
    fn a_host_can_get_sandboxes_directly_on_a_mac_later() {
        let known = |words: &[&str]| {
            let words: Vec<_> = words.iter().map(OsString::from).collect();
            are_known(&words)
        };
        assert!(known(&[]) && known(&["--macos-sandboxes"]));
        assert!(known(&["https://192.168.1.20:8080", "--macos-sandboxes"]));
        assert!(!known(&["--macos-sandboxes", "right"]));
        assert!(!known(&["--macos-sandboxes=yes"]));
    }
}
