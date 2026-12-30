//! Programs that agents and people install in their home folder. That works without root, and stays when the
//! sandbox stops. Commands of ours never find them, because anything in a sandbox could put another `git`
//! there.

use std::{
    env::{split_paths, var_os},
    ffi::{OsStr, OsString},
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

/// All folders with programs, the system's first. In prepared images, `/usr/local` belongs to whoever works
/// there, so what's in it only counts for commands of ours if the system has no such program.
pub fn system_first(path: &OsStr) -> impl Iterator<Item = PathBuf> {
    let (local, system): (Vec<_>, Vec<_>) =
        split_paths(path).partition(|folder| folder.starts_with("/usr/local"));
    system.into_iter().chain(local)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ours_prefer_the_programs_of_the_system() {
        let path = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/opt/tools";
        let folders: Vec<_> = system_first(OsStr::new(path)).collect();
        let expected = [
            "/usr/sbin",
            "/usr/bin",
            "/opt/tools",
            "/usr/local/sbin",
            "/usr/local/bin",
        ];
        assert_eq!(folders, expected.map(PathBuf::from));
    }
}
