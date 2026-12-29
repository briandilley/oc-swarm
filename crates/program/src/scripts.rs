//! The scripts of `deploy/` that belong to this version. They know how a server and a host work, and this program only
//! writes them out and starts them.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

use anyhow::Context;
use sha2::{Digest, Sha256};

use crate::{Computer, answer, release::Release, system};

struct Carried {
    name: &'static str,
    contents: &'static str,
}

macro_rules! carried {
    ($($name:literal)*) => {
        &[$(Carried { name: $name, contents: include_str!(concat!("../../../", $name)) }),*]
    };
}

/// With the same names as in the source, because the scripts find each other by those.
const FILES: &[Carried] = carried! {
    "deploy/backup"
    "deploy/common.sh"
    "deploy/compose.yaml"
    "deploy/host"
    "deploy/host-linux.sh"
    "deploy/host-macos.sh"
    "deploy/own-certificate.yaml"
    "deploy/phones-port.yaml"
    "deploy/phones.yaml"
    "deploy/preview-name.yaml"
    "deploy/previews.yaml"
    "deploy/ready-made.sh"
    "deploy/remove"
    "deploy/restore"
    "deploy/sign-in-link"
    "deploy/start"
    "deploy/upgrade"
    "crates/worker/launchd/swarm-worker.plist"
    "crates/worker/systemd/swarm-worker.service"
};

impl Carried {
    /// Our scripts have no ending, and what they only read has one.
    fn is_program(&self) -> bool {
        !self.name.rsplit('/').next().unwrap().contains('.')
    }
}

/// The scripts of one version, in a folder of their own.
pub struct Scripts {
    folder: PathBuf,
}

impl Scripts {
    /// Those of this program. All of them are there, or none.
    pub fn own(computer: &Computer, release: &Release) -> anyhow::Result<Self> {
        let versions = computer.folder.join("versions");
        let folder = versions.join(name(release));
        if !is_complete(&folder, release) {
            write(&versions, &folder, release).with_context(|| {
                format!(
                    "The scripts of this version can't be written to {}. Is the disk full?",
                    versions.display()
                )
            })?;
        }
        Ok(Self { folder })
    }

    /// Those that fit the server that is here. After an update that went back, that is an older version than this program's.
    pub fn of_server(computer: &Computer, release: &Release) -> anyhow::Result<Self> {
        if let Some((version, commit)) = computer.version_of_server()
            && (version.as_str(), commit.as_str()) != (release.version(), release.commit())
        {
            let wanted = format!("version {version}\ncommit {commit}\n");
            for found in fs::read_dir(computer.folder.join("versions"))
                .into_iter()
                .flatten()
            {
                let folder = found?.path();
                let is_named = folder
                    .file_name()
                    .is_some_and(|name| !name.to_string_lossy().starts_with('.'));
                let about = fs::read_to_string(folder.join("deploy/release.txt"));
                if is_named && about.is_ok_and(|about| about.starts_with(&wanted)) {
                    return Ok(Self { folder });
                }
            }
        }
        Self::own(computer, release)
    }

    /// Once the server has this version, nobody needs the scripts of others any more, except for one that still runs, such as
    /// a backup. A failure does no harm.
    pub fn remove_others(&self, computer: &Computer) {
        let versions = computer.folder.join("versions");
        let runs = answer(Command::new("ps").args(["-axww", "-o", "args="]));
        let Some(runs) = runs else { return };
        for found in fs::read_dir(versions).into_iter().flatten().flatten() {
            let is_used = runs.contains(&*found.path().to_string_lossy());
            if found.path() != self.folder
                && !is_used
                && !found.file_name().to_string_lossy().starts_with('.')
            {
                let _ = fs::remove_dir_all(found.path());
            }
        }
    }

    pub fn command(&self, computer: &Computer, script: &str) -> Command {
        let mut command = Command::new(self.folder.join("deploy").join(script));
        command.env("SWARM_FOLDER", &computer.folder);
        // For `deploy/host`, if the server turns out to have another version.
        command.env("SWARM_PROGRAM", system::this_program());
        command
    }
}

/// A build of one's own can have the same version and other scripts, so the name also has a checksum.
fn name(release: &Release) -> String {
    let mut sum = Sha256::new();
    for (name, contents, _) in files(release) {
        sum.update(format!("{name} {}\n", contents.len()));
        sum.update(contents);
    }
    let sum: String = sum.finalize()[..6]
        .iter()
        .map(|one| format!("{one:02x}"))
        .collect();
    let version = release.version().replace(
        |one: char| !one.is_ascii_alphanumeric() && !".-+".contains(one),
        "_",
    );
    format!("{version}-{sum}")
}

/// Their names, what is in them, and whether they are programs.
fn files(release: &Release) -> impl Iterator<Item = (&str, &str, bool)> {
    let carried = FILES
        .iter()
        .map(|file| (file.name, file.contents, file.is_program()));
    carried.chain([("deploy/release.txt", release.text.as_str(), false)])
}

fn is_complete(folder: &Path, release: &Release) -> bool {
    files(release).all(|(name, contents, is_program)| {
        let path = folder.join(name);
        fs::read(&path).is_ok_and(|found| found == contents.as_bytes())
            && (!is_program || system::is_executable(&path))
    })
}

/// Under another name first, because the power may go in between.
fn write(versions: &Path, folder: &Path, release: &Release) -> anyhow::Result<()> {
    system::make_private(versions)?;
    remove_leftovers(versions);
    let new = versions.join(format!(".new-{}", std::process::id()));
    let _ = fs::remove_dir_all(&new);
    let mut folders = vec![new.clone()];
    for (name, contents, is_program) in files(release) {
        let path = new.join(name);
        for above in path
            .ancestors()
            .skip(1)
            .take_while(|above| *above != versions)
        {
            if !folders.iter().any(|one| one == above) {
                folders.push(above.to_owned());
            }
        }
        fs::create_dir_all(path.parent().unwrap())?;
        system::write_new(&path, contents.as_bytes(), is_program)?;
    }
    for one in &folders {
        system::write_out(one)?;
    }
    // Someone changed it, or a disk lost a part of it.
    let old = versions.join(format!(".old-{}", std::process::id()));
    let _ = fs::remove_dir_all(&old);
    if folder.exists() {
        fs::rename(folder, &old)?;
    }
    match fs::rename(&new, folder) {
        // Another command wrote the same at this moment.
        Err(_) if is_complete(folder, release) => {
            let _ = fs::remove_dir_all(&new);
        }
        other => other?,
    }
    system::write_out(versions)?;
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// What a power cut left. A command that runs now may still need newer ones.
fn remove_leftovers(versions: &Path) {
    for found in fs::read_dir(versions).into_iter().flatten().flatten() {
        let is_old = || {
            let changed = found.metadata()?.modified()?;
            let age = SystemTime::now()
                .duration_since(changed)
                .unwrap_or_default();
            std::io::Result::Ok(age > Duration::from_secs(24 * 3600))
        };
        if found.file_name().to_string_lossy().starts_with('.') && is_old().unwrap_or(false) {
            let _ = fs::remove_dir_all(found.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever a script starts or reads has to come along.
    #[test]
    fn everything_that_the_scripts_need_is_here() {
        // Only for building, or for a copy of the source.
        let left_out = ["Dockerfile", "tools.Dockerfile", "download"];
        let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy");
        for file in fs::read_dir(deploy).unwrap() {
            let file = file.unwrap();
            let name = file.file_name().into_string().unwrap();
            if !file.file_type().unwrap().is_file()
                || name.starts_with('.')
                || left_out.contains(&name.as_str())
            {
                continue;
            }
            let name = format!("deploy/{name}");
            let carried = FILES.iter().find(|one| one.name == name);
            let carried = carried.unwrap_or_else(|| panic!("{name} is missing in FILES"));
            assert_eq!(
                carried.is_program(),
                system::is_executable(&file.path()),
                "{name}"
            );
        }
    }

    #[test]
    fn all_of_it_is_written_at_once_and_repaired() {
        let folder = tempfile::tempdir().unwrap();
        let versions = folder.path().join("versions");
        let release = Release {
            text: "version 1.2.3\ncommit 0123\n".into(),
        };
        let to = versions.join(name(&release));
        write(&versions, &to, &release).unwrap();
        assert!(is_complete(&to, &release));
        assert!(system::is_executable(&to.join("deploy/start")));
        assert!(!system::is_executable(&to.join("deploy/common.sh")));

        for damage in [
            &|| fs::write(to.join("deploy/start"), "other").unwrap(),
            &|| fs::remove_file(to.join("deploy/release.txt")).unwrap(),
        ] as [&dyn Fn(); 2]
        {
            damage();
            assert!(!is_complete(&to, &release));
            write(&versions, &to, &release).unwrap();
            assert!(is_complete(&to, &release));
        }
        // Another version gets another folder, and so do other downloads of the same one.
        let other = Release {
            text: release.text.clone() + "download server amd64 sha256:0 1\n",
        };
        assert_ne!(name(&other), name(&release));
    }
}
