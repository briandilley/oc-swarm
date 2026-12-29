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

fn this_program() -> PathBuf {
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
