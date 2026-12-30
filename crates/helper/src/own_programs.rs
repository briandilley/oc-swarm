//! Programs that agents and people install in their home folder. That works without root, and stays when the
//! sandbox stops. Commands of ours never find them, because anything in a sandbox could put another `git`
//! there.

use std::{
    env::var_os,
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Where `pip` and `uv`, `mise`, `cargo` and `pnpm` put them.
const FOLDERS: [&str; 4] = [
    ".local/bin",
    ".local/share/mise/shims",
    ".cargo/bin",
    ".local/share/pnpm/bin",
];
/// Any of these says which language somebody wants.
const LANGUAGES: [&str; 3] = ["LANG", "LC_ALL", "LC_CTYPE"];
/// Where Debian and Fedora keep that of the name below.
const LOCALES: [&str; 2] = ["/usr/lib/locale/C.utf8", "/usr/lib/locale/C.UTF-8"];

/// Also those that aren't there yet, because the next command may use them.
pub fn folders() -> Vec<PathBuf> {
    let home = var_os("HOME").filter(|home| Path::new(home).is_absolute());
    let of = |home: OsString| FOLDERS.map(|folder| Path::new(&home).join(folder)).into();
    home.map(of).unwrap_or_default()
}

/// Without this, many programs show other letters than those of English as question marks.
pub fn language() -> impl Iterator<Item = (OsString, OsString)> {
    let is_chosen = LANGUAGES
        .iter()
        .any(|name| var_os(name).is_some_and(|value| !value.is_empty()));
    let exists = LOCALES.iter().any(|path| Path::new(path).exists());
    let chosen = (!is_chosen && exists).then(|| ("LANG".into(), "C.UTF-8".into()));
    chosen.into_iter()
}
