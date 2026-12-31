//! Everything that differs between systems: folders, rights, and how programs start. Windows isn't there yet, and gets its
//! own version of these functions.

use std::{
    env, fs, io,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, bail};

/// Where the keys, the settings and the scripts of each version are.
pub fn data_folder() -> anyhow::Result<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let home = home.filter(|home| home.is_absolute());
    let home = home.context("Nobody knows where your files are, because HOME isn't set.")?;
    if cfg!(target_os = "macos") {
        return Ok(home.join("Library/Application Support/oc-swarm"));
    }
    let chosen = env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let chosen = chosen.filter(|folder| folder.is_absolute());
    Ok(chosen
        .unwrap_or_else(|| home.join(".local/share"))
        .join("oc-swarm"))
}

/// Makes the folder if it isn't there. It has to be this user's own, and nobody else may look into it.
pub fn make_private(folder: &Path) -> anyhow::Result<()> {
    let me = rustix::process::getuid().as_raw();
    // With sudo, some systems keep the folder of whoever typed it. Root would leave files there that they can't change.
    let above = folder.ancestors().skip(1).find(|above| above.exists());
    if me == 0 {
        for one in above.into_iter().chain([folder]) {
            if fs::metadata(one).is_ok_and(|found| found.uid() != 0) {
                bail!(
                    "{} belongs to someone else than root. Run this without sudo, or with sudo -H for a server of root's own. \
                     Nothing was changed.",
                    one.display()
                );
            }
        }
    }
    let above = folder.parent().context("There is no folder above")?;
    fs::create_dir_all(above).with_context(|| format!("{} can't be made", above.display()))?;
    match fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            return Err(error).with_context(|| format!("{} can't be made", folder.display()));
        }
        _ => {}
    }
    // Someone may have put it on another disk with a link. Then both have to be theirs.
    for found in [fs::symlink_metadata(folder)?, fs::metadata(folder)?] {
        if found.uid() != me {
            bail!(
                "{} belongs to another user. Nothing was changed. Run this as that user.",
                folder.display()
            );
        }
    }
    let found = fs::metadata(folder)?;
    if !found.is_dir() {
        bail!("{} isn't a folder. Nothing was changed.", folder.display());
    }
    if found.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Writes a new file for this user only, or one that can also be started.
pub fn write_new(path: &Path, contents: &[u8], executable: bool) -> io::Result<()> {
    use std::io::Write;

    let mode = if executable { 0o700 } else { 0o600 };
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    file.write_all(contents)?;
    // The mode above is only what is allowed at most.
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.sync_all()
}

/// Another file that only this user can read, in place of the one from before if there is one.
pub fn write_all_at_once(path: &Path, contents: &[u8]) -> io::Result<()> {
    let folder = path.parent().unwrap_or(path);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let new = folder.join(format!(".{name}.new"));
    let _ = fs::remove_file(&new);
    write_new(&new, contents, false)?;
    fs::rename(&new, path)?;
    write_out(folder)
}

/// The same with the rights that the file had.
pub fn replace_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let rights = fs::metadata(path)?.permissions();
    let new = path.with_extension("new");
    let _ = fs::remove_file(&new);
    write_new(&new, contents, false)?;
    fs::set_permissions(&new, rights)?;
    fs::rename(&new, path)?;
    write_out(path.parent().unwrap_or(path))
}

pub fn let_all_read(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o644))
}

/// Whether it belongs to this user, and also the link to it if it is one.
pub fn is_mine(path: &Path) -> io::Result<bool> {
    let me = rustix::process::getuid().as_raw();
    Ok(fs::symlink_metadata(path)?.uid() == me && fs::metadata(path)?.uid() == me)
}

/// So that new names in this folder are still there after the power went.
pub fn write_out(folder: &Path) -> io::Result<()> {
    fs::File::open(folder)?.sync_all()
}

pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|found| found.permissions().mode() & 0o100 != 0)
}

/// Lets this command go on in place of this program, so that Ctrl+C and its end are its own. Only returns if it can't start.
pub fn become_command(command: &mut Command) -> io::Error {
    command.exec()
}

/// Where `deploy/host` puts the worker, and where that keeps what it knows, which only its user can read.
pub const WORKER: &str = "/usr/local/lib/swarm-worker/swarm-worker";
pub const HOST_FOLDER: &str = "/var/lib/swarm-worker";

/// What shows people the worker's log.
pub const WORKER_LOG: &str = if cfg!(target_os = "macos") {
    "tail /var/lib/swarm-worker/worker.log"
} else {
    "sudo journalctl -u swarm-worker"
};

/// Whether the service of the worker runs now.
pub fn worker_runs() -> bool {
    if cfg!(target_os = "macos") {
        // Apple doesn't promise this text to programs. Without that line, it counts as not running.
        let said = crate::answer(Command::new("launchctl").args(["print", "system/swarm-worker"]));
        return said.is_some_and(|said| said.lines().any(|line| line == "\tstate = running"));
    }
    crate::answer(Command::new("systemctl").args(["is-active", "swarm-worker"])).is_some()
}

/// What runs one of these scripts in that folder now, whoever started it. They all work in the folder where they are.
pub fn script_in(folder: &Path, scripts: &[&str]) -> Option<String> {
    let all = crate::answer(Command::new("ps").args(["-axww", "-o", "pid=,args="]))?;
    all.lines().find_map(|line| {
        let (process, words) = line.trim().split_once(' ')?;
        let (shell, rest) = words.trim().split_once(' ')?;
        let script = Path::new(rest.split(' ').next()?);
        let name = script.file_name()?.to_str()?;
        // Someone else's program doesn't say where it works. Better wait for one too many, but not for one that has ended since.
        let is_there = shell.ends_with("sh")
            && scripts.contains(&name)
            && match works_in(process) {
                Some(place) => place == folder,
                None => still_runs(process, words),
            };
        is_there.then(|| words.trim().to_owned())
    })
}

/// One that has ended may still be in the list, under another name.
fn still_runs(process: &str, words: &str) -> bool {
    let now = crate::answer(Command::new("ps").args(["-ww", "-p", process, "-o", "args="]));
    now.is_some_and(|now| now.trim() == words.trim())
}

fn works_in(process: &str) -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        return fs::read_link(format!("/proc/{process}/cwd")).ok();
    }
    let said = crate::answer(Command::new("lsof").args(["-a", "-p", process, "-d", "cwd", "-Fn"]))?;
    let place = said.lines().find_map(|line| line.strip_prefix('n'))?;
    Some(place.into())
}

/// On a Mac, Docker belongs to one user, and the worker runs as that one. Root couldn't use it.
pub const ROOT_HAS_DOCKER: bool = cfg!(target_os = "linux");

/// Whoever is root already needs no sudo, and may not have it.
pub fn as_root(program: &str) -> Command {
    if is_root() {
        return Command::new(program);
    }
    let mut command = Command::new("sudo");
    command.arg(program);
    command
}

pub fn is_root() -> bool {
    rustix::process::getuid().is_root()
}

/// Who the folder belongs to. Nothing if this user can't see that.
pub fn owner(folder: &Path) -> Option<String> {
    let number = fs::metadata(folder).ok()?.uid().to_string();
    let output = Command::new("id").args(["-un", &number]).output().ok()?;
    let name = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    Some(if name.is_empty() { number } else { name })
}

pub fn this_program() -> PathBuf {
    let program = env::current_exe().and_then(|program| program.canonicalize());
    program.unwrap_or_else(|_| "oc-swarm".into())
}

/// For people to type. sudo only looks in few folders, and `~/.local/bin` is never one of them.
pub fn with_sudo() -> String {
    let program = this_program();
    let program = program.display();
    if program.to_string().contains(char::is_whitespace) {
        format!("sudo '{program}'")
    } else {
        format!("sudo {program}")
    }
}

/// Starts this program again as root, in root's own home, and with these settings. Only returns if that can't start.
pub fn become_root(settings: &[(&str, String)], arguments: &[std::ffi::OsString]) -> io::Error {
    let mut command = Command::new("sudo");
    command.args(["-H", "env"]);
    command.args(
        settings
            .iter()
            .map(|(name, value)| format!("{name}={value}")),
    );
    become_command(command.arg(this_program()).args(arguments))
}

/// How the files of a version call this system and its processor.
pub const NAME: &str = if cfg!(target_os = "macos") {
    "macos"
} else {
    "linux"
};
pub const PROCESSOR: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "amd64"
};
/// What a version's tag calls this program.
pub const PROGRAM: &str = if cfg!(target_os = "macos") {
    "macprogram"
} else {
    "program"
};

/// Nothing if another program has it. It ends with this program, however that ends.
pub fn lock(path: &Path) -> anyhow::Result<Option<fs::File>> {
    let mut options = fs::OpenOptions::new();
    let file = options
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path);
    let file = file.with_context(|| format!("{} can't be opened", path.display()))?;
    match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Runs a script to its end. It hears Ctrl+C too and may have to put something back, so this waits for that.
pub fn run_and_wait(command: &mut Command) -> anyhow::Result<std::process::ExitStatus> {
    use tokio::signal::unix::{SignalKind, signal};

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    let _entered = runtime.enter();
    // From here on, these don't end this program. The script starts with the usual meaning of both.
    let _heard = [
        signal(SignalKind::interrupt())?,
        signal(SignalKind::terminate())?,
    ];
    Ok(command.status()?)
}

/// Puts the new program in the place of the one that runs. Whoever starts it at any moment gets one of both, and all of it.
pub fn replace_program(new: &Path, program: &Path) -> anyhow::Result<()> {
    let folder = program.parent().context("This program is in no folder")?;
    let beside = folder.join(format!(".oc-swarm-{}", std::process::id()));
    let failed = || {
        format!(
            "{} can't be replaced. Nothing was changed.",
            program.display()
        )
    };
    let put = || {
        write_new(&beside, &fs::read(new)?, true)?;
        fs::set_permissions(&beside, fs::Permissions::from_mode(0o755))?;
        if is_root() {
            // It stays with whoever has it, also if root updates it for them.
            let had = fs::symlink_metadata(program)?;
            std::os::unix::fs::lchown(&beside, Some(had.uid()), Some(had.gid()))?;
        }
        fs::rename(&beside, program)?;
        write_out(folder)
    };
    match put() {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
        other => {
            let _ = fs::remove_file(&beside);
            return other.with_context(failed);
        }
    }
    println!(
        "Only root may change {}, so this may ask for your password to replace the program there.",
        folder.display()
    );
    let as_root = |program: &str, arguments: &[&std::ffi::OsStr]| {
        let status = as_root(program).args(arguments).status();
        status
            .context("There is no sudo here, so run this as root")
            .and_then(|status| {
                if status.success() {
                    Ok(())
                } else {
                    bail!("It says above why")
                }
            })
    };
    let put = as_root(
        "install",
        &[
            "-m".as_ref(),
            "755".as_ref(),
            new.as_os_str(),
            beside.as_os_str(),
        ],
    )
    .and_then(|()| {
        as_root(
            "mv",
            &["-f".as_ref(), beside.as_os_str(), program.as_os_str()],
        )
    });
    put.with_context(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_counts_where_it_works_and_only_until_it_ends() {
        let folder = tempfile::tempdir().unwrap();
        let here = folder.path().canonicalize().unwrap();
        fs::write(here.join("backup"), "echo; sleep 100; :").unwrap();
        let mut script = Command::new("/bin/sh")
            .arg("./backup")
            .current_dir(&here)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Read::read_exact(script.stdout.as_mut().unwrap(), &mut [0]).unwrap();
        let process = script.id().to_string();
        let words = "/bin/sh ./backup";
        assert_eq!(script_in(&here, &["backup"]).as_deref(), Some(words));
        assert_eq!(script_in(&here, &["upgrade"]), None);
        assert_eq!(script_in(Path::new("/"), &["backup"]), None);
        assert!(still_runs(&process, words));
        script.kill().unwrap();
        // Nobody has asked for its result yet, so the system still lists it.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while still_runs(&process, words) {
            assert!(std::time::Instant::now() < end, "it never ends");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        script.wait().unwrap();
        assert!(!still_runs(&process, words));
    }
}
