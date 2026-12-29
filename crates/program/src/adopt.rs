//! Takes over a server that somebody started from a copy of the source. Docker keeps its data under the same name, so only the
//! keys and settings move. One of both looks after the server at each moment, also if the power goes in between: first the
//! scripts of the copy, and from the moment when those only say so, this program.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, bail};

use crate::{
    Computer, Server, answer, check_docker,
    github::GitHub,
    host,
    release::Release,
    scripts::Scripts,
    settings::{self, Settings},
    system,
};

/// Every script of every version reads this file before it does anything.
const FIRST: &str = "deploy/common.sh";
const MARK: &str = "# oc-swarm looks after this now.";
const KEYS: [&str; 3] = ["encryption-key", "database-password", "certificate-key"];

/// The scripts make these again, or need them only for a moment.
const MADE_AGAIN: [&str; 4] = ["tls-certificate", "tls-key", "settings", "restored"];

const NOT_IN_CHARGE: &str = "The program oc-swarm looks after this server now, and this copy of the source doesn't any more. \
    Nothing was changed. For what it can do: oc-swarm --help";

/// The copy that is being taken over. Until that is done, nothing else may work with the server.
fn note(computer: &Computer) -> PathBuf {
    computer.folder.join("adopting")
}

/// The settings that the program had before. Without them, a value from an earlier try would look like somebody's own choice.
fn own_settings(computer: &Computer) -> PathBuf {
    computer.folder.join("settings-before-adopting")
}

pub fn unfinished(computer: &Computer) -> Option<PathBuf> {
    let copy = fs::read_to_string(note(computer)).ok()?;
    Some(PathBuf::from(copy.trim_end_matches('\n')))
}

pub fn adopt(
    computer: &mut Computer,
    release: &Release,
    folder: Option<PathBuf>,
) -> anyhow::Result<()> {
    check_docker()?;
    computer.make_folder()?;
    // Another one could delete the keys that this one is about to copy.
    let _only_one = system::lock(&computer.folder.join("update.lock"))?.context(
        "oc-swarm adopt or oc-swarm update runs already, in another terminal. Nothing was changed.",
    )?;
    let unfinished = unfinished(computer);
    let has_server = unfinished.is_none() && computer.has_server();
    if has_server && folder.is_none() {
        if matches!(computer.server(), Server::Missing) {
            let secrets = computer.folder.join("secrets");
            bail!(
                "This program has the keys of a server already, in {0}, but Docker has no server for them. Nothing was \
                 changed. To start it: oc-swarm server\nIf that was only a try, and this should take over another server, \
                 move them away first, and run this again:\n  mv '{0}' '{0}-before'",
                secrets.display()
            );
        }
        return done_already(computer);
    }
    let copy = match (folder, &unfinished) {
        (Some(folder), _) => folder,
        (None, Some(copy)) => copy.clone(),
        (None, None) => find_copy()?,
    };
    let copy = copy
        .canonicalize()
        .with_context(|| format!("{} can't be found", copy.display()))?;
    // Someone is in the folder with the scripts.
    let copy = match copy.parent() {
        Some(above) if copy.ends_with("deploy") && above.join(FIRST).exists() => above.to_owned(),
        _ => copy,
    };
    if !copy.join(FIRST).exists() || !copy.join("deploy/compose.yaml").exists() {
        bail!(
            "{} isn't a copy of the swarm's source. Nothing was changed.",
            copy.display()
        );
    }
    if let Some(other) = unfinished.as_ref().filter(|other| **other != copy) {
        bail!(
            "Taking over the server from {} isn't finished. Nothing was changed. To go on with that: oc-swarm adopt",
            other.display()
        );
    }
    let is_stopped = is_stopped(&copy)?;
    if has_server {
        if is_stopped {
            return done_already(computer);
        }
        bail!(
            "This program looks after another server already, with its keys in {}. Nothing was changed.",
            computer.folder.display()
        );
    }
    if is_stopped && unfinished.is_none() {
        bail!("{NOT_IN_CHARGE}");
    }
    if !is_stopped {
        let old = Computer {
            folder: copy.join("deploy"),
        };
        if !old.folder.join("secrets").is_dir() {
            return without_server(&copy);
        }
        check(&copy, &old, release)?;
        if unfinished.is_none() {
            has_no_keys(computer)?;
        }
        prepare(computer, release, &copy, &old)?;
        stop_scripts(&copy)?;
    }
    let scripts = Scripts::own(computer, release)?;
    println!(
        "The keys and settings are here. Starting the server with them, which takes a moment."
    );
    // Docker would keep the containers from before, because only the place of the keys is new. They could never start again,
    // such as after a restart of this computer.
    let mut start = scripts.command(computer, "start");
    start.args(["--force-recreate", "server", "database"]);
    if !system::run_and_wait(&mut start)?.success() {
        bail!(
            "\nThis program looks after the server now, but it doesn't start, as it says above. Its data is unchanged. To go on: \
             oc-swarm adopt"
        );
    }
    finish(computer, &copy)?;
    say_what_is_different(computer, release, &copy);
    Ok(())
}

/// Without the encryption key, this program has no server. Whatever else is there could still be the only one of its kind.
fn has_no_keys(computer: &Computer) -> anyhow::Result<()> {
    let secrets = computer.folder.join("secrets");
    let is_empty = match fs::read_dir(&secrets) {
        Ok(mut found) => found.next().is_none(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error.into()),
    };
    if !is_empty {
        bail!(
            "There are keys of another server in {0}. Nothing was changed. Move them away first, and run this again:\n  \
             mv '{0}' '{0}-before'",
            secrets.display()
        );
    }
    Ok(())
}

/// Such as after a power cut right at the end.
fn done_already(computer: &Computer) -> anyhow::Result<()> {
    println!(
        "This program looks after the server already, with its keys in {}. There is nothing left to do.",
        computer.folder.display()
    );
    Ok(())
}

/// Docker knows where a server was started.
fn find_copy() -> anyhow::Result<PathBuf> {
    let found = answer(Command::new("docker").args([
        "ps",
        "--all",
        "--filter",
        "label=com.docker.compose.service=server",
        "--format",
        "{{.Label \"com.docker.compose.project.working_dir\"}}",
    ]));
    let found = found.unwrap_or_default();
    let copies = found
        .lines()
        .filter_map(|folder| Path::new(folder).parent());
    let mut copies: Vec<_> = copies.filter(|copy| copy.join(FIRST).exists()).collect();
    copies.sort();
    copies.dedup();
    match copies[..] {
        [copy] => Ok(copy.to_owned()),
        [] => bail!(
            "Docker has no server here from a copy of the source. If there is such a copy, say where: oc-swarm adopt <folder>"
        ),
        _ => {
            let all: Vec<_> = copies
                .iter()
                .map(|copy| format!("  oc-swarm adopt '{}'", copy.display()))
                .collect();
            bail!(
                "There are several servers here from copies of the source. Say which one:\n{}",
                all.join("\n")
            );
        }
    }
}

/// Everything that could go wrong later, while the copy still looks after its server.
fn check(copy: &Path, old: &Computer, release: &Release) -> anyhow::Result<()> {
    let secrets = old.folder.join("secrets");
    let mut folders = vec![copy.to_owned(), old.folder.clone(), secrets.clone()];
    for found in fs::read_dir(&secrets).into_iter().flatten().flatten() {
        if found.path().is_dir() {
            folders.push(found.path());
        }
    }
    for folder in &folders {
        if !system::is_mine(folder)? {
            bail!(
                "{} belongs to another user. Nothing was changed. All of the copy has to belong to whoever looks after the \
                 server from now on, who also needs the right to use Docker. If that is you, run this, and then the same \
                 command again:\n  sudo chown -R \"$(id -un)\" '{}'",
                folder.display(),
                copy.display()
            );
        }
    }
    if old.is_unfinished() {
        bail!(
            "A restore or an upgrade isn't finished there. Nothing was changed. Run this first:\n  '{}/deploy/start'",
            copy.display()
        );
    }
    // It would lose its keys in the middle, and then couldn't go back.
    let scripts = ["start", "backup", "restore", "upgrade", "remove"];
    if let Some(running) = system::script_in(&old.folder.canonicalize()?, &scripts) {
        bail!(
            "Something there still works on the server. Nothing was changed. Wait until this has ended, and then run the same \
             command again:\n  {running}"
        );
    }
    let docker =
        |arguments: &[&str]| answer(Command::new("docker").args(arguments)).unwrap_or_default();
    let database = docker(&[
        "ps",
        "--filter",
        &format!("label=com.docker.compose.project={}", old.project()),
        "--filter",
        "label=com.docker.compose.service=database",
        "--format",
        "{{.ID}}",
    ]);
    if let Some(database) = database.lines().next() {
        let others = "SELECT datname FROM pg_database WHERE datname IN ('swarm_new', 'swarm_old')";
        let others = docker(&[
            "exec", database, "psql", "-qAtX", "-U", "swarm", "-d", "postgres", "-c", others,
        ]);
        if !others.trim().is_empty() {
            let drop: String = others
                .lines()
                .map(|name| format!("\n  docker exec {database} dropdb -U swarm {name}"))
                .collect();
            bail!(
                "A restore or an upgrade is under way there, or ended in the middle. Nothing was changed. If nothing of that runs \
                 any more, start the server, and see that it works. Then delete what is left of it, and run the same command \
                 again:\n  '{}/deploy/start'{drop}",
                copy.display()
            );
        }
    }
    // Whoever started it may have given some settings only for that moment, and then nobody would know them any more.
    let started_as = docker(&[
        "ps",
        "--all",
        "--filter",
        &format!(
            "label=com.docker.compose.project.working_dir={}",
            old.folder.display()
        ),
        "--filter",
        "label=com.docker.compose.service=server",
        "--format",
        "{{.Label \"com.docker.compose.project\"}} {{.ID}} {{.Image}}",
    ]);
    let missing = |setting: String| {
        anyhow::anyhow!(
            "This server was started with {setting}, and deploy/.env there doesn't say so. Nothing was changed. If that is \
             right, run this, and then the same command again:\n  echo '{setting}' >> '{}/.env'",
            old.folder.display()
        )
    };
    // What only this terminal has would count now, and be forgotten later.
    let saved = Settings::of(old).read()?;
    for (name, _) in settings::KNOWN {
        let outside = env::var(name).ok().filter(|value| !value.is_empty());
        if let Some(value) =
            outside.filter(|value| settings::saved(&saved, name).as_ref() != Some(value))
        {
            bail!(
                "{name} is set in this terminal, to {value}, and deploy/.env there doesn't say so. Nothing was changed. If the \
                 server needs that, put it into '{}/.env'. Otherwise run this, and then the same command again:\n  unset {name}",
                old.folder.display()
            );
        }
    }
    let mut started_as = started_as.lines().next().unwrap_or_default().split(' ');
    if let (Some(project), Some(id)) = (started_as.next(), started_as.next()) {
        // Docker shows another kind of name if the server has a newer image than the one that runs.
        let image = started_as.next().filter(|image| image.contains(':'));
        let known = settings::saved(&saved, "SWARM_IMAGE");
        let known = known.unwrap_or_else(|| "oc-swarm-server:local".into());
        if let Some(image) = image.filter(|image| *image != known) {
            return Err(missing(format!("SWARM_IMAGE={image}")));
        }
        if project != old.project() {
            return Err(missing(format!("SWARM_PROJECT={project}")));
        }
        let port = docker(&["port", id, "8080/tcp"]);
        let port = port.lines().next().and_then(|line| line.rsplit(':').next());
        let known = settings::saved(&saved, "SWARM_PORT").unwrap_or_else(|| "8080".into());
        if let Some(port) = port.filter(|port| *port != known) {
            return Err(missing(format!("SWARM_PORT={port}")));
        }
    }
    if let Some((version, commit)) = old.version_of_server()
        && !GitHub::of(old)?.has_all(&commit, release.commit())?
    {
        bail!(
            "The server has version {version}, which isn't all in {}, the version of this program. Nothing was changed. With \
             changes of your own, stay with the copy of the source. Otherwise get a newer program first: oc-swarm update",
            release.version()
        );
    }
    Ok(())
}

/// Copies the keys and settings. The copy still works meanwhile, so whatever is here from an earlier try may be old.
fn prepare(
    computer: &Computer,
    release: &Release,
    copy: &Path,
    old: &Computer,
) -> anyhow::Result<()> {
    let secrets = computer.folder.join("secrets");
    let write = || -> anyhow::Result<()> {
        let path = copy.to_str().filter(|path| !path.contains('\n'));
        let path = path.context("The path of that copy has letters that this can't keep")?;
        system::write_all_at_once(&note(computer), format!("{path}\n").as_bytes())?;
        let own = own_settings(computer);
        if !own.exists() {
            system::write_all_at_once(&own, Settings::of(computer).read()?.as_bytes())?;
        }
        let own = fs::read_to_string(own)?;
        remove_folder(&secrets)?;
        let new = computer.folder.join("secrets.new");
        remove_folder(&new)?;
        system::make_private(&new)?;
        for name in KEYS {
            let from = old.folder.join("secrets").join(name);
            // The first versions had no certificate, and the script makes the key for that.
            if name == "certificate-key" && !from.exists() {
                continue;
            }
            let key =
                fs::read(&from).with_context(|| format!("{} can't be read", from.display()))?;
            if key.is_empty() {
                bail!("{} is empty", from.display());
            }
            system::write_new(&new.join(name), &key, false)?;
            // The containers' own users read it, and the folder keeps others out.
            system::let_all_read(&new.join(name))?;
        }
        // Such as those of an earlier server, which nobody else may have and its backups need.
        let from = old.folder.join("secrets");
        for file in others_in(&from)? {
            let above = new.join(&file);
            let above = above.parent().context("A key has no folder")?;
            fs::create_dir_all(above)?;
            let key = fs::read(from.join(&file))
                .with_context(|| format!("{} can't be read", from.join(&file).display()))?;
            system::write_new(&new.join(&file), &key, false)?;
            system::write_out(above)?;
        }
        system::write_out(&new)?;
        Settings::of(computer).write(&settings(&own, copy, old)?)?;
        fs::rename(&new, &secrets)?;
        Ok(system::write_out(&computer.folder)?)
    };
    write()
        .context("The keys and settings can't be copied, so nothing was changed for the server")?;
    let scripts = Scripts::own(computer, release)?;
    if !system::run_and_wait(scripts.command(computer, "start").arg("--check"))?.success() {
        remove_folder(&secrets)?;
        let own = own_settings(computer);
        Settings::of(computer).write(&fs::read_to_string(&own)?)?;
        fs::remove_file(own)?;
        fs::remove_file(note(computer))?;
        bail!(
            "\nWith these settings, the server couldn't start, as it says above. Nothing was changed for it, and the copy of the \
             source still looks after it."
        );
    }
    Ok(())
}

/// Everything else in the folder with the keys, also in folders there.
fn others_in(secrets: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        for found in fs::read_dir(secrets.join(&folder))? {
            let name = found?.file_name();
            let is_known = |name: &str| {
                KEYS.contains(&name) || MADE_AGAIN.contains(&name) || name.starts_with("restore.")
            };
            if folder.as_os_str().is_empty() && is_known(&name.to_string_lossy()) {
                continue;
            }
            let path = folder.join(name);
            let whole = secrets.join(&path);
            let about = fs::metadata(&whole)
                .with_context(|| format!("{} can't be read", whole.display()))?;
            if about.is_dir() {
                folders.push(path);
            } else if about.is_file() {
                files.push(path);
            } else {
                bail!("{} isn't a file", whole.display());
            }
        }
    }
    Ok(files)
}

/// Those of the copy, and of the program's own what the copy doesn't have. Paths there begin in its own folder.
fn settings(own: &str, copy: &Path, old: &Computer) -> anyhow::Result<String> {
    let mut text = Settings::of(old).read()?;
    for (name, _) in settings::KNOWN {
        let value = settings::saved(&text, name);
        let new = match &value {
            None => settings::saved(own, name),
            Some(value) if settings::PATHS.contains(&name) && Path::new(value).is_relative() => {
                // People type the one for backups where they are, which is usually above.
                let from = if name == "SWARM_BACKUP_FOLDER" {
                    copy
                } else {
                    &old.folder
                };
                let path = from.join(value);
                let path = path.canonicalize().unwrap_or(path);
                Some(
                    path.into_os_string()
                        .into_string()
                        .ok()
                        .context("A path has letters that a setting can't have")?,
                )
            }
            Some(_) => None,
        };
        if let Some(new) = new {
            text = settings::with(&text, name, &new);
        }
    }
    Ok(text)
}

/// From here on, no script there does anything, whatever its version is. Git shows it as a change, and can take it back.
fn stop_scripts(copy: &Path) -> anyhow::Result<()> {
    let path = copy.join(FIRST);
    let script = fs::read_to_string(&path)?;
    let lines = format!(
        "{MARK} To use this copy for other work on the source: git checkout {FIRST}\n\
         echo \"{NOT_IN_CHARGE}\" >&2\nexit 1\n\n"
    );
    system::replace_file(&path, (lines + &script).as_bytes()).with_context(|| {
        format!(
            "{} can't be changed. The copy still looks after the server",
            path.display()
        )
    })
}

fn is_stopped(copy: &Path) -> anyhow::Result<bool> {
    Ok(fs::read_to_string(copy.join(FIRST))?.starts_with(MARK))
}

/// Nothing uses the keys in the copy any more. Without them, not even an older script could start a second server on the same
/// data. A file has their place, because a script would make new ones.
fn finish(computer: &Computer, copy: &Path) -> anyhow::Result<()> {
    let there = copy.join("deploy/secrets");
    if there.is_dir() {
        let mut files: Vec<_> = KEYS.iter().map(PathBuf::from).collect();
        files.extend(others_in(&there)?);
        for name in &files {
            let ours = fs::read(computer.folder.join("secrets").join(name));
            let is_same = match fs::read(there.join(name)) {
                Ok(key) => ours.is_ok_and(|ours| ours == key),
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            };
            if !is_same {
                bail!(
                    "The server runs, but this program has no copy of {}, or a different one. Nothing was deleted there. Look at \
                     both, move that file away if you still need it, and then run oc-swarm adopt again.",
                    there.join(name).display()
                );
            }
        }
        if there.is_symlink() {
            // Whoever chose another place for them may have more there.
            let elsewhere = there.canonicalize()?;
            fs::remove_file(&there)?;
            println!(
                "\nThe copy's keys are still in {}, because deploy/secrets there was only a link. Nothing uses them any more, \
                 and you can delete them.",
                elsewhere.display()
            );
        } else {
            remove_folder(&there)?;
        }
    }
    if !there.exists() {
        let text = format!(
            "{NOT_IN_CHARGE}\nFor another server from this copy, delete this file and choose another SWARM_PROJECT.\n"
        );
        system::write_new(&there, text.as_bytes(), false)?;
        system::let_all_read(&there)?;
        system::write_out(&copy.join("deploy"))?;
    }
    match fs::remove_file(own_settings(computer)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    fs::remove_file(note(computer))?;
    Ok(system::write_out(&computer.folder)?)
}

fn say_what_is_different(computer: &Computer, release: &Release, copy: &Path) {
    println!("\nThis program looks after the server now, with all its data, keys and settings.");
    if let Some((version, _)) = computer
        .version_of_server()
        .filter(|(version, _)| version != release.version())
    {
        println!(
            "It still has version {version}. To bring it to {}: oc-swarm update",
            release.version()
        );
    }
    println!(
        "The copy of the source in {} stays, but its scripts only say that from now on. If something there runs by itself, such \
         as ./deploy/backup, have it run oc-swarm backup instead.",
        copy.display()
    );
    let settings = Settings::of(computer);
    for name in settings::PATHS {
        if let Ok(Some(value)) = settings.get(name)
            && Path::new(&value).starts_with(copy)
        {
            println!("Careful before you delete that copy: {name} is still in there, as {value}");
        }
    }
    if host::is_here() {
        println!(
            "This computer is also a host. That needs nothing more, because oc-swarm update updates it too."
        );
    }
}

fn without_server(copy: &Path) -> anyhow::Result<()> {
    if copy.join("deploy/secrets").exists() {
        bail!("{NOT_IN_CHARGE}");
    }
    if !host::is_here() {
        bail!(
            "Nobody has started a server from {}. Nothing was changed.",
            copy.display()
        );
    }
    if !system::is_mine(&copy.join("deploy"))? {
        bail!(
            "{} belongs to another user. Nothing was changed. Run this as that user.",
            copy.display()
        );
    }
    stop_scripts(copy)?;
    println!(
        "This program looks after the host now. Its worker, its sandboxes and what it knows are as before. To update it: \
         oc-swarm update\nThe copy of the source in {} stays, but its scripts only say that from now on.",
        copy.display()
    );
    Ok(())
}

fn remove_folder(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
