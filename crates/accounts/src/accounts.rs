//! Makes and deletes accounts with the computer's own tools. They get their full path, an empty
//! environment and no shell.

use std::{
    fs,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{Command, Output, Stdio},
};

use nix::errno::Errno;

use crate::{
    folders,
    ranges::Ranges,
    records::{Records, Stage},
    request::Id,
    settings::Settings,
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

/// Makes a sandbox's account and folders. Nothing runs in it yet.
pub fn make(settings: &Settings, records: &Records, id: &Id) -> Result<(), String> {
    let _lock = records.lock(id)?;
    match records.get(id)?.map(|record| record.stage) {
        None => {}
        Some(Stage::Ready) => return Ok(()),
        Some(Stage::Making | Stage::Deleting) => {
            return Err("This sandbox isn't complete. Delete it first.".into());
        }
    }
    // All numbers have the same length.
    let home = |number: u32| settings.folder.join(number.to_string()).join("home");
    let length = home(70000).as_os_str().as_bytes().len();
    if length > LONGEST_HOME {
        return Err(format!(
            "The folder {} is too long: a sandbox's home folder there would have {length} bytes, \
             and only {LONGEST_HOME} work. Choose a shorter one in the settings for accounts.",
            settings.folder.display()
        ));
    }
    let parent = folders::open_parent(&settings.folder, true)?;
    let ranges = Ranges::read()?;
    let is_taken = |number: u32| {
        let (key, name) = (number.to_string(), name_of(number));
        Ok(folders::exists(&parent, &key)?
            || look_up("passwd", &key)?.is_some()
            || look_up("passwd", &name)?.is_some()
            || look_up("group", &key)?.is_some()
            || look_up("group", &name)?.is_some())
    };
    let most = settings.most_accounts;
    let mut record = records.add(id, &settings.folder, most, &ranges, is_taken)?;
    let number = record.number;
    add_account(number, &home(number))?;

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

/// Deletes a sandbox's files and account. Goes on with what an earlier request didn't finish.
pub fn delete(records: &Records, id: &Id) -> Result<(), String> {
    let _lock = records.lock(id)?;
    let Some(mut record) = records.get(id)? else {
        return Ok(());
    };
    let (number, name) = (record.number, name_of(record.number));
    let path = record.parent.join(number.to_string());
    let folder = path.display();
    let parent = folders::open_parent(&record.parent, record.stage == Stage::Making)?;
    if record.stage == Stage::Ready && !folders::exists(&parent, &number.to_string())? {
        return Err(format!(
            "{folder} is missing. If it's on a disk that isn't mounted, mount it. If its files are \
             gone for good, make an empty folder there. Then delete the sandbox again."
        ));
    }
    if is_running(number)? {
        return Err("Something still runs in this sandbox. Stop it first.".into());
    }
    let mounted = |place: &str| {
        format!("Something is mounted at {place}. Unmount it, then delete the sandbox again.")
    };
    if let Some(place) = folders::mounted_below(&path)? {
        return Err(mounted(&place));
    }

    record.stage = Stage::Deleting;
    records.write(id, &record)?;
    folders::remove(&parent, &number.to_string()).map_err(|error| match error {
        Errno::EXDEV | Errno::EBUSY => mounted(&folder.to_string()),
        error => format!("Can't delete {folder}: {error}."),
    })?;
    clear_spools(number)?;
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

fn run(program: &str, arguments: &[&str]) -> Result<(), String> {
    let done = output(program, arguments)?;
    if done.status.success() {
        Ok(())
    } else {
        Err(explain(program, &done))
    }
}

fn output(program: &str, arguments: &[&str]) -> Result<Output, String> {
    let mut command = Command::new(program);
    let command = command.args(arguments).env_clear().env("LC_ALL", "C");
    let done = command.current_dir("/").stdin(Stdio::null()).output();
    done.map_err(|error| format!("Can't run {program}: {error}."))
}

fn explain(program: &str, done: &Output) -> String {
    let said = String::from_utf8_lossy(&done.stderr);
    format!("{program} failed ({}): {}", done.status, said.trim())
}

/// Whether any program has this number, also as one that it could go back to.
fn is_running(number: u32) -> Result<bool, String> {
    let all =
        fs::read_dir("/proc").map_err(|error| format!("Can't look for programs: {error}."))?;
    let number = number.to_string();
    Ok(all.flatten().any(|process| {
        let is_process = process
            .file_name()
            .as_bytes()
            .iter()
            .all(u8::is_ascii_digit);
        // It may have ended by now.
        let status = is_process.then(|| fs::read(process.path().join("status")));
        let status = status.and_then(Result::ok).unwrap_or_default();
        let status = String::from_utf8_lossy(&status);
        let users = status.lines().find_map(|line| line.strip_prefix("Uid:"));
        users.is_some_and(|users| users.split_whitespace().any(|user| user == number))
    }))
}

/// Only takes files, and only those of this number.
fn clear_spools(number: u32) -> Result<(), String> {
    for spool in SPOOLS {
        folders::remove_files_of(Path::new(spool), number)
            .map_err(|error| format!("Can't delete the sandbox's files in {spool}: {error}."))?;
    }
    Ok(())
}
