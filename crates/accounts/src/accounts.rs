//! Makes and deletes accounts with the computer's own tools. They get their full path, an empty
//! environment and no shell. Which tools those are is in a file for each system.

#[cfg(target_os = "linux")]
#[path = "accounts/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "accounts/macos.rs"]
mod system;

#[cfg(target_os = "macos")]
pub use system::{UNMOUNT, become_unmounting};

use std::{
    fs::File,
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStrExt, net::UnixStream},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use nix::libc::mode_t;

use crate::{
    folders::{self, Used},
    leftovers, programs,
    ranges::Ranges,
    records::{NOBODYS_NUMBER, Records, Stage},
    request::{Id, Size, Upload, Whose},
    settings::Settings,
    unit,
};

/// In bytes. The helper's socket for logins is in there, and Linux has room for 107 bytes, but macOS
/// only for 103.
const LONGEST_HOME: usize = 103 - "/.swarm-logins/socket".len();
/// For all sandboxes together.
const LONGEST_MEASURE: Duration = Duration::from_secs(300);
/// What the worker brings along for a sandbox, in this order, and the rights of each.
pub const FILES: [(&str, mode_t); 3] = [("helper", 0o750), ("rg", 0o750), ("gitconfig", 0o640)];

pub fn name_of(number: u32) -> String {
    format!("swarm-{number}")
}

/// Whether `make` and `start` could work on this computer now, whatever they are for.
pub fn check(settings: &Settings) -> Result<(), String> {
    check_computer(settings)?;
    unit::check_limits()
}

/// The same without what can differ for sandboxes and agents, see [`unit::check_kind`]. Makes nothing but
/// the folder for all sandboxes, if that's missing.
pub fn check_computer(settings: &Settings) -> Result<(), String> {
    for tool in system::TOOLS {
        if !Path::new(tool).exists() {
            return Err(format!("This computer has no {tool}. Install it first."));
        }
    }
    let parent = open_folder(settings)?;
    check_nobody(&parent, &Ranges::read()?)?;
    unit::check_room(settings.most_accounts)
}

/// How many accounts there are where they stay, and how many of them are used up.
pub fn count(records: &Records) -> Result<(usize, usize), String> {
    forget_removed(records)?;
    records.count()
}

fn forget_removed(records: &Records) -> Result<(), String> {
    records.forget_removed(|number| system::is_known(number, &name_of(number)))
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
    Ok(
        folders::exists(parent, &number.to_string())?
            || system::is_known(number, &name_of(number))?,
    )
}

/// Makes a sandbox's account and folders. Nothing runs in it yet. Where accounts stay, it says whose
/// sandbox it is, and may get an account that an earlier one of theirs had.
pub fn make(
    settings: &Settings,
    records: &Records,
    id: &Id,
    whose: Option<&Whose>,
) -> Result<(), String> {
    if let Some(whose) = whose {
        unit::check_kind(whose.kind)?;
    }
    let _lock = records.lock(id)?;
    match records.get(id)? {
        None => {}
        Some(record) if record.whose.as_ref() != whose => {
            return Err("This sandbox belongs to somebody else, or is of another kind.".into());
        }
        Some(record) if record.stage == Stage::Ready => return Ok(()),
        Some(_) => return Err("This sandbox isn't complete. Delete it first.".into()),
    }
    let parent = open_folder(settings)?;
    let ranges = Ranges::read()?;
    check_nobody(&parent, &ranges)?;
    let is_taken = |number| is_taken(&parent, number);
    let most = settings.most_accounts;
    if whose.is_some() {
        forget_removed(records)?;
    }
    let reused = whose.map(|whose| records.reuse(id, whose)).transpose()?;
    let reused = reused.flatten();
    let is_new = reused.is_none();
    let mut record = match reused {
        Some(record) => record,
        None => records.add(id, whose, &settings.folder, most, &ranges, is_taken)?,
    };
    let (number, name, home) = (
        record.number,
        name_of(record.number),
        record.folder().join("home"),
    );
    // One that is used again is there, unless an administrator has removed it.
    if is_new || !system::exists(number, &name, &home)? {
        system::add(number, &name, &home)?;
    }
    let parent = folders::open_parent(&record.parent, false)?;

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

/// Starts a sandbox with the worker's connection. Returns what stands for this start, see `unit`, or
/// nothing if it has ended already.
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
    if let Some(whose) = &record.whose {
        unit::check_kind(whose.kind)?;
    }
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
    unit::wait_until_gone(&record)?;
    programs::stop(id, number)?;

    let parent = folders::open_parent(&record.parent, false)?;
    let mut upload = Upload::new(worker);
    folders::fill(&parent, number, &mut upload, FILES.into_iter().zip(lengths))?;
    // They would hold for the helper too.
    let unlimited = worker.set_read_timeout(None);
    unlimited.map_err(|error| format!("Can't pass on the connection: {error}."))?;
    let started = unit::start(worker, &record, size);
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
        let measure = |folder: &Path| {
            let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else {
                return Ok(None);
            };
            let used = folders::measure(&folders::open_parent(parent, false)?, name, now + share);
            let place = folder.display();
            used.map_err(|error| format!("Can't measure the sandbox {id} in {place}: {error}."))
        };
        let used = measure(&record.folder()).and_then(|used| {
            let other = system::other_folder(record.number)?;
            let other = other.map_or(Ok(None), |other| measure(&other))?;
            Ok(used.map(|used| match other {
                Some(other) => used.and(&other),
                None => used,
            }))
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
        Some(record) if !unit::is_another(&record, group) => end_everything(id, record.number),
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
    if let Some(place) = system::mounted_below(&path, &name)? {
        return Err(mounted(&place));
    }

    record.stage = Stage::Deleting;
    records.write(id, &record)?;
    end_everything(id, number)?;
    system::empty(&record)?;
    // If it was never made, there is nothing to keep.
    if record.whose.is_some() && system::exists(number, &name, &path.join("home"))? {
        let unknown = folders::find_unknown(&parent, &number.to_string(), &leftovers::KNOWN);
        let unknown = unknown.map_err(|error| format!("Can't look into {folder}: {error}."))?;
        let unknown = match unknown {
            Some(left) => Some(path.join(left).display().to_string()),
            None => system::find_unknown(number)?,
        };
        record.stage = if let Some(left) = unknown {
            eprintln!("{left:?} stays, so nobody gets the account {name} any more.");
            Stage::Spent
        } else {
            Stage::Empty
        };
        return records.keep(id, &record);
    }
    system::remove(number, &name)?;
    records.remove(id)
}

fn mounted(place: &str) -> String {
    format!("Something is mounted at {place}. Unmount it, then delete the sandbox again.")
}
