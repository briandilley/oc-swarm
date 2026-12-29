//! macOS has `dscl` for its accounts. It lets root make them, but nobody in the background delete them. So
//! they are emptied and stay, see `docs/adr/0067-accounts-on-a-mac-stay-with-one-person.md`.
//!
//! **`rm` deletes the files,** because only macOS knows all that can keep a file from being deleted, and `rm`
//! goes on after what it can't. Whether enough is gone doesn't come from its answer: `find_unknown` looks.

use std::{
    fs::{self, symlink_metadata},
    io::ErrorKind,
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use nix::unistd::{Gid, Group, Uid, User};

use crate::{
    folders,
    leftovers::KNOWN_TEMPORARY,
    records::Record,
    tools::{command, explain, output, run, run_within},
};

const CRONTAB: &str = "/usr/bin/crontab";
const DSCL: &str = "/usr/bin/dscl";
const FIND: &str = "/usr/bin/find";
const MOUNT: &str = "/sbin/mount";
const NO_SHELL: &str = "/usr/bin/false";
const RM: &str = "/bin/rm";
const UMOUNT: &str = "/sbin/umount";
pub const TOOLS: [&str; 7] = [CRONTAB, DSCL, FIND, MOUNT, NO_SHELL, RM, UMOUNT];
/// Where macOS makes a folder for each account, two below this one.
const TEMPORARY: &str = "/private/var/folders";
/// What is in such a folder. macOS wants these to stay.
const PARTS: [&str; 4] = ["0", "C", "T", "X"];
/// Where everybody can put files. Simulators leave some in the first one.
const SHARED: [&str; 3] = ["/private/tmp", "/private/var/tmp", "/Users/Shared"];
/// Where launchd notes which of an account's services are off.
const SERVICES: &str = "/private/var/db/com.apple.xpc.launchd";
/// Shorter than the longest request, so that nothing goes on deleting after it. Together with
/// everything else.
const LONGEST_EMPTY: Duration = Duration::from_secs(480);

/// Whether an account or a group has this number or name.
pub fn is_known(number: u32, name: &str) -> Result<bool, String> {
    let known = || {
        Ok(User::from_uid(Uid::from_raw(number))?.is_some()
            || User::from_name(name)?.is_some()
            || Group::from_gid(Gid::from_raw(number))?.is_some()
            || Group::from_name(name)?.is_some())
    };
    let known = known().map_err(|error: nix::Error| format!("Can't look for {name}: {error}."))?;
    // Half an account has no number yet, so macOS wouldn't find it.
    Ok(known || is_listed("Users", name)? || is_listed("Groups", name)?)
}

/// Whether this Mac itself has an account or a group with this name, also one that isn't complete.
fn is_listed(kind: &str, name: &str) -> Result<bool, String> {
    let done = output(DSCL, &[".", "-list", &format!("/{kind}")])?;
    let all = String::from_utf8_lossy(&done.stdout);
    if !done.status.success() || all.trim().is_empty() {
        return Err(explain(DSCL, &done));
    }
    Ok(all.lines().any(|one| one.trim() == name))
}

/// Does the same if some of it is there already.
pub fn add(number: u32, name: &str, home: &Path) -> Result<(), String> {
    let key = number.to_string();
    let home = home.to_str().ok_or("The home folder's name isn't text.")?;
    let (group, user) = (format!("/Groups/{name}"), format!("/Users/{name}"));
    let create = |arguments: &[&str]| run(DSCL, &[&[".", "-create"], arguments].concat());
    create(&[&group])?;
    create(&[&group, "PrimaryGroupID", &key])?;
    create(&[&user])?;
    // The number comes last, so that nobody can be this account before it's closed.
    for (what, value) in [
        ("Password", "*"),
        ("UserShell", NO_SHELL),
        ("IsHidden", "1"),
        ("RealName", "Sandbox of OpenCode Swarm"),
        ("NFSHomeDirectory", home),
        ("PrimaryGroupID", &key),
        ("UniqueID", &key),
    ] {
        create(&[&user, what, value])?;
    }
    match find(name)? {
        Some(made) if is_complete(&made, number, home) => Ok(()),
        _ => Err(format!("The account {name} isn't as it was made.")),
    }
}

fn find(name: &str) -> Result<Option<User>, String> {
    User::from_name(name).map_err(|error| format!("Can't look for {name}: {error}."))
}

fn is_complete(user: &User, number: u32, home: &str) -> bool {
    (user.uid.as_raw(), user.gid.as_raw()) == (number, number)
        && user.shell == Path::new(NO_SHELL)
        && user.dir == Path::new(home)
}

/// Whether the account is there. If something stopped us while we made it, this finishes it, because
/// nobody can delete it.
pub fn exists(number: u32, name: &str, home: &Path) -> Result<bool, String> {
    if !is_listed("Users", name)? {
        return Ok(false);
    }
    match find(name)? {
        Some(known) if known.uid.as_raw() != number => Err(format!(
            "{name} has the number {} now, so somebody else has made it again. Rename or remove it, \
             then delete the sandbox again.",
            known.uid
        )),
        Some(known)
            if home
                .to_str()
                .is_some_and(|home| is_complete(&known, number, home)) =>
        {
            Ok(true)
        }
        _ => add(number, name, home).map(|()| true),
    }
}

/// An administrator has removed the account, or it was never made. A group may be left. Without an account
/// it's of no use to anybody, and nobody gets its number again.
pub fn remove(_number: u32, name: &str) -> Result<(), String> {
    if is_listed("Groups", name)? {
        let _ = run(DSCL, &[".", "-delete", &format!("/Groups/{name}")]);
    }
    Ok(())
}

/// Where something is mounted in the sandbox's folder. What the account mounted itself doesn't count,
/// because `empty` takes care of that.
pub fn mounted_below(folder: &Path, name: &str) -> Result<Option<String>, String> {
    Ok(find_mounted(&mounted()?, folder, name))
}

fn mounted() -> Result<String, String> {
    let done = output(MOUNT, &[])?;
    if done.status.success() && !done.stdout.is_empty() {
        Ok(String::from_utf8_lossy(&done.stdout).into_owned())
    } else {
        Err(explain(MOUNT, &done))
    }
}

fn find_mounted(all: &str, folder: &Path, name: &str) -> Option<String> {
    let others = all.lines().filter(|line| !is_mounted_by(line, name));
    let places = others.filter_map(place_of);
    let place = places
        .into_iter()
        .find(|place| Path::new(place).starts_with(folder));
    place.map(Into::into)
}

/// macOS writes a line such as `/dev/disk8s1 on /Volumes/Some name (hfs, local, mounted by riley)`.
fn is_mounted_by(line: &str, name: &str) -> bool {
    line.ends_with(&format!(", mounted by {name})"))
}

fn place_of(line: &str) -> Option<&str> {
    let (_, place) = line.split_once(" on ")?;
    place.rsplit_once(" (").map(|(place, _)| place)
}

/// Deletes what macOS lets anybody delete, here and wherever else the account can have left something.
/// Everything in it has ended.
pub fn empty(record: &Record) -> Result<(), String> {
    let late = Instant::now() + LONGEST_EMPTY;
    let (number, name) = (record.number, super::name_of(record.number));
    // First what could start something again.
    let _ = output(CRONTAB, &["-u", &name, "-r"]);
    let left = output(CRONTAB, &["-u", &name, "-l"])?;
    if !left.stdout.is_empty() {
        return Err(format!("Can't delete what cron does for {name}."));
    }
    let services = Path::new(SERVICES).join(format!("disabled.{number}.plist"));
    match fs::remove_file(&services) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            return Err(format!("Can't delete {}: {error}.", services.display()));
        }
        _ => {}
    }
    unmount_all_of(number, &name)?;

    empty_folder(&record.folder(), None, late)?;
    if let Some(folder) = other_folder(number)? {
        for part in PARTS {
            empty_folder(&folder.join(part), None, late)?;
        }
    }
    for folder in SHARED {
        empty_folder(Path::new(folder), Some(number), late)?;
    }
    Ok(())
}

/// A disk image stays mounted after the programs that did it. The account takes it down itself: whoever
/// had the sandbox chose these names, and root must not follow them.
fn unmount_all_of(number: u32, name: &str) -> Result<(), String> {
    for line in mounted()?.lines().filter(|line| is_mounted_by(line, name)) {
        let place = place_of(line).unwrap_or_default();
        let mut unmount = command(UMOUNT, &["-f", place]);
        let unmount = unmount.uid(number).gid(number).stdin(Stdio::null());
        let _ = unmount.output();
    }
    match mounted()?.lines().find(|line| is_mounted_by(line, name)) {
        None => Ok(()),
        Some(line) => Err(format!(
            "Something that {name} mounted can't be unmounted: {line}. Unmount it, then delete the \
             sandbox again."
        )),
    }
}

/// Deletes everything in a folder, or only what is right in it and has this number. Never follows a link,
/// and never goes to another disk (`-x`).
fn empty_folder(folder: &Path, of: Option<u32>, late: Instant) -> Result<(), String> {
    match symlink_metadata(folder) {
        Ok(about) if about.is_dir() => {}
        Err(error) if error.kind() != ErrorKind::NotFound => {
            return Err(format!("Can't look into {}: {error}.", folder.display()));
        }
        _ => return Ok(()),
    }
    let path = folder.to_str().ok_or("A folder's name isn't text.")?;
    let mut arguments = vec![path, "-xdev", "-mindepth", "1", "-maxdepth", "1"];
    let number = of.map(|number| number.to_string());
    if let Some(number) = &number {
        arguments.extend(["-user", number]);
    }
    arguments.extend(["-exec", RM, "-rfx", "--", "{}", "+"]);
    let left = late.saturating_duration_since(Instant::now());
    match run_within(FIND, &arguments, left)? {
        // It also fails because of what macOS wants to keep.
        Some(_) => Ok(()),
        None => Err(format!(
            "Deleting everything in {path} takes too long. Delete the sandbox again."
        )),
    }
}

/// The first thing outside of the sandbox's folder that may not stay.
pub fn find_unknown(number: u32) -> Result<Option<String>, String> {
    if let Some(folder) = other_folder(number)?
        && let (Some(within), Some(name)) = (folder.parent(), folder.file_name())
    {
        let name = name.to_str().ok_or("A folder's name isn't text.")?;
        let unknown = folders::open_parent(within, false)
            .and_then(|within| {
                let unknown = folders::find_unknown(&within, name, &KNOWN_TEMPORARY);
                unknown.map_err(|error| format!("{error}."))
            })
            .map_err(|error| format!("Can't look into {}: {error}", folder.display()))?;
        if let Some(left) = unknown {
            return Ok(Some(folder.join(left).display().to_string()));
        }
    }
    for folder in SHARED {
        if let Some(left) = first_of(Path::new(folder), number)? {
            return Ok(Some(left.display().to_string()));
        }
    }
    Ok(None)
}

/// The folder that macOS made for the account's temporary files. Builds put gigabytes there.
pub fn other_folder(number: u32) -> Result<Option<PathBuf>, String> {
    let top = Path::new(TEMPORARY);
    let all =
        fs::read_dir(top).map_err(|error| format!("Can't look into {TEMPORARY}: {error}."))?;
    for one in all.flatten() {
        if let Some(found) = first_of(&one.path(), number)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// The first thing right in a folder that belongs to this number.
fn first_of(folder: &Path, number: u32) -> Result<Option<PathBuf>, String> {
    let all = fs::read_dir(folder);
    let all = all.map_err(|error| format!("Can't look into {}: {error}.", folder.display()))?;
    let is_its = |path: &PathBuf| symlink_metadata(path).is_ok_and(|about| about.uid() == number);
    Ok(all.flatten().map(|one| one.path()).find(is_its))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use nix::unistd::getuid;

    use super::*;

    #[test]
    fn reads_what_is_mounted() {
        let folder = Path::new("/private/var/swarm-sandboxes/70001");
        let name = "swarm-70001";
        let root = "/dev/disk3s1s1 on / (apfs, sealed, local, read-only, journaled)\n";
        let by_itself = "/dev/disk8s1 on /private/var/swarm-sandboxes/70001/home/a on (b) (hfs, local, \
                         nodev, nosuid, noowners, mounted by swarm-70001)\n";
        let find = |lines: &[&str]| find_mounted(&lines.concat(), folder, name);
        assert_eq!(find(&[root, by_itself]), None);
        assert_eq!(
            place_of(by_itself.trim()),
            Some("/private/var/swarm-sandboxes/70001/home/a on (b)")
        );
        // By somebody else, also with a similar name, or by root.
        for by in [", mounted by swarm-7000", ", mounted by riley", ""] {
            let line = by_itself.replace(", mounted by swarm-70001", by);
            let place = "/private/var/swarm-sandboxes/70001/home/a on (b)";
            assert_eq!(find(&[root, &line]).as_deref(), Some(place), "{by}");
        }
        let elsewhere = "/dev/disk9s1 on /private/var/swarm-sandboxes/70001x (hfs, local)\n";
        assert_eq!(find(&[root, elsewhere]), None);
        // What this Mac says itself.
        let all = mounted().unwrap();
        assert!(all.lines().any(|line| place_of(line) == Some("/")), "{all}");
    }

    #[test]
    fn empties_a_folder_and_nothing_else() {
        let all = tempfile::tempdir().unwrap();
        let at = |path: &str| all.path().join(path);
        fs::create_dir_all(at("own/deep/er")).unwrap();
        fs::create_dir(at("others")).unwrap();
        for file in ["own/-rf", "own/deep/er/a b\nc", "others/note"] {
            fs::write(at(file), "").unwrap();
        }
        symlink(at("others"), at("own/link")).unwrap();
        // For root, `rm` also deletes what somebody has locked.
        if getuid().is_root() {
            run(
                "/usr/bin/chflags",
                &["uchg", at("own/-rf").to_str().unwrap()],
            )
            .unwrap();
        }
        let soon = Instant::now() + Duration::from_secs(60);

        let us = symlink_metadata(all.path()).unwrap().uid();
        empty_folder(&at("own"), Some(us + 1), soon).unwrap();
        assert_eq!(fs::read_dir(at("own")).unwrap().count(), 3);
        // Not a link to a folder either.
        empty_folder(&at("own/link"), None, soon).unwrap();
        empty_folder(&at("own/nothing"), None, soon).unwrap();
        assert!(at("others/note").exists());

        assert!(first_of(&at("own"), us).unwrap().is_some());
        empty_folder(&at("own"), Some(us), soon).unwrap();
        assert_eq!(first_of(&at("own"), us), Ok(None));
        assert_eq!(fs::read_dir(at("own")).unwrap().count(), 0);
        assert!(at("others/note").exists());

        let late = Instant::now();
        fs::write(at("own/file"), "").unwrap();
        assert!(empty_folder(&at("own"), None, late).is_err());
    }

    #[test]
    fn finds_the_accounts_of_a_mac() {
        assert_eq!(is_known(0, "swarm-0"), Ok(true));
        assert_eq!(is_known(99998, "root"), Ok(true));
        assert_eq!(is_known(99998, "wheel"), Ok(true));
        assert_eq!(is_known(99998, "swarm-99998"), Ok(false));
        assert_eq!(is_listed("Users", "root"), Ok(true));
        assert_eq!(is_listed("Users", "roo"), Ok(false));
        let us = getuid().as_raw();
        let folder = other_folder(us).unwrap().unwrap();
        assert!(folder.join("T").is_dir(), "{folder:?}");
        assert_eq!(other_folder(99998), Ok(None));
    }
}
