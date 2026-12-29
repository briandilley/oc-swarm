//! Makes and deletes accounts with the computer's own tools. They get their full path, an empty
//! environment and no shell.

use std::{
    fs::File,
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStrExt, net::UnixStream},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use nix::errno::Errno;

use crate::{
    folders::{self, Used},
    leftovers, programs,
    ranges::Ranges,
    records::{NOBODYS_NUMBER, Records, Stage},
    request::{Id, Size, Upload},
    settings::Settings,
    tools::{explain, output, run},
    unit,
};

const GETENT: &str = "/usr/bin/getent";
const GROUPADD: &str = "/usr/sbin/groupadd";
const GROUPDEL: &str = "/usr/sbin/groupdel";
const NOLOGIN: &str = "/usr/sbin/nologin";
const USERADD: &str = "/usr/sbin/useradd";
const USERDEL: &str = "/usr/sbin/userdel";
const USERMOD: &str = "/usr/sbin/usermod";
/// In bytes. The helper's socket for logins is in there, and Linux has room for 107 bytes, but macOS
/// only for 103.
const LONGEST_HOME: usize = 103 - "/.swarm-logins/socket".len();
/// For all sandboxes together.
const LONGEST_MEASURE: Duration = Duration::from_secs(300);
/// What the worker brings along for a sandbox, in this order, and the rights of each.
pub const FILES: [(&str, u32); 3] = [("helper", 0o750), ("rg", 0o750), ("gitconfig", 0o640)];
/// Where `cron`, `at` and mail keep files of accounts. Depends on the computer.
const SPOOLS: [&str; 6] = [
    "/var/spool/cron",
    "/var/spool/cron/crontabs",
    "/var/spool/cron/atjobs",
    "/var/spool/at",
    "/var/spool/mail",
    "/var/mail",
];

fn name_of(number: u32) -> String {
    format!("swarm-{number}")
}

/// Whether `make` and `start` could work on this computer now. Makes nothing but the folder for all
/// sandboxes, if that's missing.
pub fn check(settings: &Settings) -> Result<(), String> {
    for tool in [
        GETENT, GROUPADD, GROUPDEL, NOLOGIN, USERADD, USERDEL, USERMOD,
    ] {
        if !Path::new(tool).exists() {
            return Err(format!("This computer has no {tool}. Install it first."));
        }
    }
    let parent = open_folder(settings)?;
    check_nobody(&parent, &Ranges::read()?)?;
    unit::check_room(settings.most_accounts)?;
    unit::check_limits()
}

/// Opens the folder for all sandboxes, and makes it if it's missing.
fn open_folder(settings: &Settings) -> Result<OwnedFd, String> {
    // All numbers have the same length.
    let length = home_of(settings, 70000).as_os_str().as_bytes().len();
    if length > LONGEST_HOME {
        return Err(format!(
            "The folder {} is too long: a sandbox's home folder there would have {length} bytes, \
             and only {LONGEST_HOME} work. Choose a shorter one in the settings for accounts.",
            settings.folder.display()
        ));
    }
    folders::open_parent(&settings.folder, true)
}

fn home_of(settings: &Settings, number: u32) -> PathBuf {
    settings.folder.join(number.to_string()).join("home")
}

/// The signal that ends a sandbox reaches this number too.
fn check_nobody(parent: &OwnedFd, ranges: &Ranges) -> Result<(), String> {
    if ranges.cover(NOBODYS_NUMBER) || is_taken(parent, NOBODYS_NUMBER)? {
        return Err(format!(
            "Somebody else has the number {NOBODYS_NUMBER}, by the lists of accounts or by \
             /etc/subuid and /etc/subgid. Nobody may have it, because stopping a sandbox would end \
             their programs."
        ));
    }
    Ok(())
}

/// Whether something on this computer has a number or its name already.
fn is_taken(parent: &OwnedFd, number: u32) -> Result<bool, String> {
    let (key, name) = (number.to_string(), name_of(number));
    Ok(folders::exists(parent, &key)?
        || look_up("passwd", &key)?.is_some()
        || look_up("passwd", &name)?.is_some()
        || look_up("group", &key)?.is_some()
        || look_up("group", &name)?.is_some())
}

/// Makes a sandbox's account and folders. Nothing runs in it yet. Where accounts stay, it says whose
/// sandbox it is, and may get an account that an earlier one of theirs had.
pub fn make(
    settings: &Settings,
    records: &Records,
    id: &Id,
    person: Option<&Id>,
) -> Result<(), String> {
    let _lock = records.lock(id)?;
    match records.get(id)? {
        None => {}
        Some(record) if record.person.as_ref() != person => {
            return Err("This sandbox belongs to somebody else.".into());
        }
        Some(record) if record.stage == Stage::Ready => return Ok(()),
        Some(_) => return Err("This sandbox isn't complete. Delete it first.".into()),
    }
    let parent = open_folder(settings)?;
    let ranges = Ranges::read()?;
    check_nobody(&parent, &ranges)?;
    let is_taken = |number| is_taken(&parent, number);
    let most = settings.most_accounts;
    let reused = person.map(|person| records.reuse(id, person)).transpose()?;
    let mut record = if let Some(record) = reused.flatten() {
        record
    } else {
        let record = records.add(id, person, &settings.folder, most, &ranges, is_taken)?;
        add_account(record.number, &home_of(settings, record.number))?;
        record
    };
    let number = record.number;

    let folders = || {
        // Closed for the account too, until everything is in place.
        let own = folders::make_folder(&parent, &number.to_string(), 0, 0, 0o700)?;
        folders::make_folder(&own, "home", number, number, 0o700)?;
        folders::make_folder(&own, "workspace", number, number, 0o700)?;
        folders::make_folder(&own, "programs", 0, number, 0o750)?;
        folders::open_for(&own, number)
    };
    folders().map_err(|error| format!("Can't make the sandbox's folders: {error}."))?;
    record.stage = Stage::Ready;
    records.write(id, &record)
}

/// Starts a sandbox with the worker's connection. Returns the folder of its group in Linux, or nothing
/// if it has ended already.
pub fn start(
    worker: &UnixStream,
    settings: &Settings,
    records: &Records,
    id: &Id,
    size: &Size,
    lengths: [u64; FILES.len()],
) -> Result<Option<File>, String> {
    let _lock = records.lock(id)?;
    let record = records.get(id)?;
    let Some(record) = record.filter(|record| record.stage == Stage::Ready) else {
        return Err("This sandbox doesn't exist, or it isn't complete.".into());
    };
    let number = record.number;
    if Ranges::read()?.share(number) {
        return Err(
            "Somebody else's containers may use this sandbox's number by now, by /etc/subuid or \
             /etc/subgid. Change their range, or delete the sandbox."
                .into(),
        );
    }
    let most = settings.most_accounts.max(records.all()?.len());
    unit::check_room(most)?;
    unit::wait_until_gone(number)?;
    programs::stop(id, number)?;

    let parent = folders::open_parent(&record.parent, false)?;
    let mut upload = Upload::new(worker);
    folders::fill(&parent, number, &mut upload, FILES.into_iter().zip(lengths))?;
    // They would hold for the helper too.
    let unlimited = worker.set_read_timeout(None);
    unlimited.map_err(|error| format!("Can't pass on the connection: {error}."))?;
    let started = unit::start(worker, number, &record.parent, size);
    if started.is_err() {
        // It could still begin in a moment, and nobody would watch it.
        let _ = unit::stop(number);
    }
    started
}

/// How much each sandbox takes on disk. Leaves out those that it can't look into. Takes no lock, so that
/// every other request goes on meanwhile, even `delete`.
pub fn measure(records: &Records) -> Result<Vec<(Id, Used)>, String> {
    let all = records.all()?;
    let (mut left, late) = (all.len() as u32, Instant::now() + LONGEST_MEASURE);
    let mut measured = Vec::new();
    for (id, record) in all {
        // So that one with very many files doesn't take the time of the others.
        let now = Instant::now();
        let share = late.saturating_duration_since(now) / left;
        left -= 1;
        let used = folders::open_parent(&record.parent, false).and_then(|parent| {
            let used = folders::measure(&parent, &record.number.to_string(), now + share);
            used.map_err(|error| format!("Can't measure the sandbox {id}: {error}."))
        });
        match used {
            Ok(Some(used)) => measured.push((id, used)),
            // It isn't complete, or it was deleted meanwhile.
            Ok(None) => {}
            Err(problem) => eprintln!("{problem}"),
        }
    }
    Ok(measured)
}

/// Ends everything that runs in a sandbox, and keeps its files.
pub fn stop(records: &Records, id: &Id) -> Result<(), String> {
    let _lock = records.lock(id)?;
    match records.get(id)? {
        Some(record) => end_everything(id, record.number),
        None => Ok(()),
    }
}

/// The same, for the process that waited for the end of this start of the sandbox.
pub fn stop_after(records: &Records, id: &Id, group: &File) -> Result<(), String> {
    let _lock = records.lock(id)?;
    match records.get(id)? {
        Some(record) if !unit::is_another(record.number, group) => {
            end_everything(id, record.number)
        }
        _ => Ok(()),
    }
}

/// systemd first, so that it doesn't start anything any more. The signal then reaches whatever isn't in
/// the unit, also if systemd has a problem.
fn end_everything(id: &Id, number: u32) -> Result<(), String> {
    let unit = unit::stop(number);
    programs::stop(id, number)?;
    unit
}

/// Deletes a sandbox's files and account. Goes on with what an earlier request didn't finish.
pub fn delete(records: &Records, id: &Id) -> Result<(), String> {
    let _lock = records.lock(id)?;
    let Some(mut record) = records.get(id)? else {
        return Ok(());
    };
    // Something stopped us right before the end.
    if record.stage.is_emptied() {
        return records.keep(id, &record);
    }
    let (number, name) = (record.number, name_of(record.number));
    let path = record.folder();
    let folder = path.display();
    let parent = folders::open_parent(&record.parent, record.stage == Stage::Making)?;
    if record.stage == Stage::Ready && !folders::exists(&parent, &number.to_string())? {
        return Err(format!(
            "{folder} is missing. If it's on a disk that isn't mounted, mount it. If its files are \
             gone for good, make an empty folder there. Then delete the sandbox again."
        ));
    }
    let mounted = |place: &str| {
        format!("Something is mounted at {place}. Unmount it, then delete the sandbox again.")
    };
    if let Some(place) = folders::mounted_below(&path)? {
        return Err(mounted(&place));
    }

    record.stage = Stage::Deleting;
    records.write(id, &record)?;
    end_everything(id, number)?;
    folders::remove(&parent, &number.to_string()).map_err(|error| match error {
        Errno::EXDEV | Errno::EBUSY => mounted(&folder.to_string()),
        error => format!("Can't delete {folder}: {error}."),
    })?;
    clear_spools(number)?;
    // If it was never made, there is nothing to keep.
    if record.person.is_some() && number_of("passwd", &name)? == Some(number) {
        let unknown = folders::find_unknown(&parent, &number.to_string(), &leftovers::KNOWN);
        let unknown = unknown.map_err(|error| format!("Can't look into {folder}: {error}."))?;
        record.stage = if let Some(left) = unknown {
            eprintln!("{left:?} stays in {folder}, so nobody gets the account {name} any more.");
            Stage::Spent
        } else {
            Stage::Empty
        };
        return records.keep(id, &record);
    }
    remove_account(number, &name)?;
    records.remove(id)
}

fn add_account(number: u32, home: &Path) -> Result<(), String> {
    let (key, name) = (number.to_string(), name_of(number));
    run(GROUPADD, &["--gid", &key, &name])?;
    let home = home.to_str().ok_or("The home folder's name isn't text.")?;
    let arguments = [
        // Without mail, and without the extra numbers that others get for containers.
        "--system",
        "--uid",
        &key,
        "--gid",
        &key,
        "--home-dir",
        home,
        "--no-create-home",
        "--shell",
        NOLOGIN,
        "--no-log-init",
        "--comment",
        "Sandbox of OpenCode Swarm",
        &name,
    ];
    run(USERADD, &arguments)?;
    // Since 1970, so `cron` and `at` don't work either. For system accounts, `useradd` ignores this.
    run(USERMOD, &["--expiredate", "1", &name])?;
    if number_of("passwd", &name)? == Some(number) {
        Ok(())
    } else {
        Err(format!(
            "The account {name} didn't get the number {number}."
        ))
    }
}

/// Never removes one that has our name, but another number.
fn remove_account(number: u32, name: &str) -> Result<(), String> {
    for (list, program) in [("passwd", USERDEL), ("group", GROUPDEL)] {
        match number_of(list, name)? {
            None => {}
            Some(found) if found == number => run(program, &[name])?,
            Some(found) => {
                return Err(format!(
                    "{name} has the number {found} now, so somebody else has made it again. It \
                     stays. Rename or remove it, then delete the sandbox again."
                ));
            }
        }
    }
    Ok(())
}

/// The number of an account or a group.
fn number_of(list: &str, name: &str) -> Result<Option<u32>, String> {
    let Some(line) = look_up(list, name)? else {
        return Ok(None);
    };
    let number = line
        .split(':')
        .nth(2)
        .and_then(|number| number.parse().ok());
    number
        .map(Some)
        .ok_or_else(|| format!("Can't read the number of {name}."))
}

/// Finds a name or a number, also in lists that this computer gets from others.
fn look_up(list: &str, key: &str) -> Result<Option<String>, String> {
    let done = output(GETENT, &[list, key])?;
    match done.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&done.stdout).trim().into())),
        Some(2) => Ok(None),
        _ => Err(explain(GETENT, &done)),
    }
}

/// Only takes files, and only those of this number.
fn clear_spools(number: u32) -> Result<(), String> {
    for spool in SPOOLS {
        folders::remove_files_of(Path::new(spool), number)
            .map_err(|error| format!("Can't delete the sandbox's files in {spool}: {error}."))?;
    }
    Ok(())
}
