//! What the administrator decides. Only root can change it, so the worker can't.

use std::{
    fs::File,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use nix::libc::O_NOFOLLOW;

const MOST_BYTES: u64 = 4096;

#[derive(Debug, PartialEq)]
pub struct Settings {
    /// The number of the user that the worker runs as.
    pub worker: u32,
    /// Where the sandboxes' folders are.
    pub folder: PathBuf,
    /// How many sandboxes there can be at once.
    pub most_accounts: usize,
    pub all: Limits,
}

/// What all sandboxes may use together. systemd has to have the same, see `limits`.
#[derive(Debug, PartialEq)]
pub struct Limits {
    /// In MB.
    pub memory: u64,
    pub processes: u64,
    /// In percent of one processor.
    pub processors: u64,
}

impl Settings {
    pub fn read(path: &Path, owner: u32) -> Result<Self, String> {
        let name = path.display();
        let problem = |error| format!("Can't read {name}: {error}.");
        let mut options = File::options();
        let file = options.read(true).custom_flags(O_NOFOLLOW).open(path);
        let file = file.map_err(problem)?;
        let about = file.metadata().map_err(problem)?;
        if !about.is_file() || about.uid() != owner || about.mode() & 0o022 != 0 {
            return Err(format!(
                "{name} has to be a file that only root can change."
            ));
        }
        let mut text = String::new();
        let read = file.take(MOST_BYTES + 1).read_to_string(&mut text);
        read.map_err(problem)?;
        if text.len() as u64 > MOST_BYTES {
            return Err(format!("{name} is too long."));
        }
        Self::parse(&text).map_err(|problem| format!("{name}: {problem}"))
    }

    /// Lines such as `worker = 1000`. Each has to be there once, and nothing else.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (mut worker, mut folder, mut most_accounts) = (None, None, None);
        let (mut memory, mut processes, mut processors) = (None, None, None);
        let lines = text.lines().map(str::trim);
        for line in lines.filter(|line| !line.is_empty() && !line.starts_with('#')) {
            let (key, value) = line.split_once('=').unwrap_or((line, ""));
            let value = value.trim();
            let place = match key.trim() {
                "worker" => &mut worker,
                "folder" => &mut folder,
                "most-accounts" => &mut most_accounts,
                "all-memory" => &mut memory,
                "all-processes" => &mut processes,
                "all-processors" => &mut processors,
                other => return Err(format!("{other:?} isn't a setting.")),
            };
            if place.replace(value).is_some() {
                return Err(format!("{:?} is there twice.", key.trim()));
            }
        }
        let missing = |key| format!("{key:?} is missing.");
        let number = |key, value: Option<&str>| {
            let value = value.ok_or_else(|| missing(key))?;
            let wrong = |_| format!("{key:?} has to be a number.");
            value.parse::<u32>().map_err(wrong)
        };
        let limit = |key, value| match number(key, value)? {
            0 => Err(format!("{key:?} has to be more than 0.")),
            limit => Ok(limit.into()),
        };
        let folder = folder.ok_or_else(|| missing("folder"))?;
        if !is_plain(folder) {
            return Err(
                "\"folder\" has to be a full path of letters, digits, \"-\", \"_\" and \".\"."
                    .into(),
            );
        }
        Ok(Self {
            worker: number("worker", worker)?,
            folder: folder.into(),
            most_accounts: number("most-accounts", most_accounts)? as usize,
            all: Limits {
                memory: limit("all-memory", memory)?,
                processes: limit("all-processes", processes)?,
                processors: limit("all-processors", processors)?,
            },
        })
    }
}

/// So that it means the same everywhere, also in the lists of Linux and in `/etc/passwd`.
pub fn is_plain(folder: &str) -> bool {
    let is_name = |name: &str| {
        let fits = |letter: char| letter.is_ascii_alphanumeric() || "-_.".contains(letter);
        !name.is_empty() && !name.starts_with('.') && name.chars().all(fits)
    };
    folder
        .strip_prefix('/')
        .is_some_and(|names| names.split('/').all(is_name))
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, Permissions},
        os::unix::fs::{PermissionsExt, symlink},
    };

    use nix::unistd::geteuid;

    use super::*;

    const GOOD: &str = "# Who asks\nworker = 1000\n\nfolder=/var/lib/swarm-sandboxes\n most-accounts = 20 \n\
         all-memory = 4096\nall-processes = 4000\nall-processors = 200\n";

    #[test]
    fn every_setting_is_there_once() {
        let expected = Settings {
            worker: 1000,
            folder: "/var/lib/swarm-sandboxes".into(),
            most_accounts: 20,
            all: Limits {
                memory: 4096,
                processes: 4000,
                processors: 200,
            },
        };
        assert_eq!(Settings::parse(GOOD), Ok(expected));
        for (from, to) in [
            ("worker = 1000", ""),
            ("worker = 1000", "worker"),
            ("worker = 1000", "worker = alex"),
            ("worker = 1000", "worker = -1"),
            ("worker = 1000", "worker = 1000\nworker = 0"),
            ("worker = 1000", "worker = 1000\nshell = /bin/sh"),
            ("/var/lib/swarm-sandboxes", ""),
            ("/var/lib/swarm-sandboxes", "/"),
            ("/var/lib/swarm-sandboxes", "var/lib"),
            ("/var/lib/swarm-sandboxes", "/var/lib/"),
            ("/var/lib/swarm-sandboxes", "/var/lib/../../etc"),
            ("/var/lib/swarm-sandboxes", "/var/my files"),
            ("/var/lib/swarm-sandboxes", "/var/a:b"),
            ("most-accounts = 20", ""),
            ("all-memory = 4096", ""),
            ("all-memory = 4096", "all-memory = 4G"),
            ("all-processes = 4000", "all-processes = 0"),
            ("all-processors = 200", "all-processors = max"),
        ] {
            let text = GOOD.replace(from, to);
            assert_ne!(text, GOOD);
            assert!(Settings::parse(&text).is_err(), "{text}");
        }
    }

    #[test]
    fn only_its_owner_can_change_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings");
        fs::write(&path, GOOD).unwrap();
        let us = geteuid().as_raw();
        for (mode, is_fine) in [(0o644, true), (0o600, true), (0o664, false), (0o646, false)] {
            fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
            assert_eq!(Settings::read(&path, us).is_ok(), is_fine, "{mode:o}");
        }
        fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        assert!(Settings::read(&path, us + 1).is_err());

        let link = folder.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(Settings::read(&link, us).is_err());
        assert!(Settings::read(folder.path(), us).is_err());
        fs::write(&path, GOOD.to_owned() + &"#".repeat(5000)).unwrap();
        assert!(Settings::read(&path, us).is_err());
    }
}
