//! Linux has a program for each of these, and `getent` finds whoever is in any of its lists.

use std::path::{Path, PathBuf};

use nix::errno::Errno;

use crate::{
    folders,
    records::Record,
    tools::{explain, output, run},
};

const GETENT: &str = "/usr/bin/getent";
const GROUPADD: &str = "/usr/sbin/groupadd";
const GROUPDEL: &str = "/usr/sbin/groupdel";
const NOLOGIN: &str = "/usr/sbin/nologin";
const USERADD: &str = "/usr/sbin/useradd";
const USERDEL: &str = "/usr/sbin/userdel";
const USERMOD: &str = "/usr/sbin/usermod";
pub const TOOLS: [&str; 7] = [
    GETENT, GROUPADD, GROUPDEL, NOLOGIN, USERADD, USERDEL, USERMOD,
];
/// Where `cron`, `at` and mail keep files of accounts. Depends on the computer.
const SPOOLS: [&str; 6] = [
    "/var/spool/cron",
    "/var/spool/cron/crontabs",
    "/var/spool/cron/atjobs",
    "/var/spool/at",
    "/var/spool/mail",
    "/var/mail",
];

/// Whether an account or a group has this number or name.
pub fn is_known(number: u32, name: &str) -> Result<bool, String> {
    let key = number.to_string();
    for list in ["passwd", "group"] {
        for one in [&key, name] {
            if look_up(list, one)?.is_some() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub fn add(number: u32, name: &str, home: &Path) -> Result<(), String> {
    let key = number.to_string();
    run(GROUPADD, &["--gid", &key, name])?;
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
        name,
    ];
    run(USERADD, &arguments)?;
    // Since 1970, so `cron` and `at` don't work either. For system accounts, `useradd` ignores this.
    run(USERMOD, &["--expiredate", "1", name])?;
    if number_of("passwd", name)? == Some(number) {
        Ok(())
    } else {
        Err(format!(
            "The account {name} didn't get the number {number}."
        ))
    }
}

/// Never removes one that has our name, but another number.
pub fn remove(number: u32, name: &str) -> Result<(), String> {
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

/// Whether the account is there.
pub fn exists(number: u32, name: &str, _home: &Path) -> Result<bool, String> {
    Ok(number_of("passwd", name)? == Some(number))
}

/// Where something is mounted in the sandbox's folder.
pub fn mounted_below(folder: &Path, _name: &str) -> Result<Option<String>, String> {
    folders::mounted_below(folder)
}

/// Deletes the sandbox's files. Everything in it has ended.
pub fn empty(record: &Record) -> Result<(), String> {
    let path = record.folder();
    let folder = path.display();
    let parent = folders::open_parent(&record.parent, false)?;
    let removed = folders::remove(&parent, &record.number.to_string());
    removed.map_err(|error| match error {
        Errno::EXDEV | Errno::EBUSY => super::mounted(&folder.to_string()),
        error => format!("Can't delete {folder}: {error}."),
    })?;
    clear_spools(record.number)
}

/// The first thing outside of the sandbox's folder that may not stay.
pub fn find_unknown(_number: u32) -> Result<Option<String>, String> {
    Ok(None)
}

/// Where else a sandbox takes room on the disk.
pub fn other_folder(_number: u32) -> Result<Option<PathBuf>, String> {
    Ok(None)
}
