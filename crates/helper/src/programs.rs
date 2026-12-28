//! What runs in the sandbox, for its owner to read once it is over.

use std::{collections::BTreeSet, fs, path::Path};

use rustix::process::Pid;
use swarm_protocol::v1::Programs;

use crate::commands::processes;

const MOST_NAMES: usize = 20;
/// These say nothing about what someone runs. What they start is there too.
const SHELLS: [&str; 7] = ["sh", "bash", "dash", "ash", "zsh", "fish", "busybox"];
/// One file that is many programs. Only the process knows which one it is.
const MANY: [&str; 3] = ["busybox", "coreutils", "toybox"];

/// Never says how a program was started, because its arguments may be secret.
pub fn running() -> Programs {
    let own = fs::read_link("/proc/self/exe").unwrap_or_default();
    let own = file_name(&own);
    let names = processes().filter_map(|process| {
        let folder = format!("/proc/{}", process_number(process));
        // Fails for what belongs to Linux itself, and for what has just ended.
        let file = fs::read_link(format!("{folder}/exe")).ok()?;
        // The first one of a container goes on after a newer file replaced its own.
        if file_name(&file) == own {
            return None;
        }
        let name = name_of(&file, || fs::read_to_string(format!("{folder}/comm")).ok())?;
        (!SHELLS.contains(&name.as_str())).then_some(name)
    });
    let names: BTreeSet<String> = names.collect();
    Programs {
        names: names.into_iter().take(MOST_NAMES).collect(),
    }
}

fn process_number(process: Pid) -> i32 {
    process.as_raw_nonzero().get()
}

/// By its file, because a process can call itself anything. Node calls its own "MainThread".
fn name_of(file: &Path, own_name: impl FnOnce() -> Option<String>) -> Option<String> {
    let name = file_name(file)?;
    if MANY.contains(&name.as_str()) {
        return own_name().map(|name| name.trim().to_owned());
    }
    Some(name)
}

/// Also of a file that was replaced or deleted since, such as by an update.
fn file_name(file: &Path) -> Option<String> {
    let name = file.file_name()?.to_string_lossy();
    Some(name.strip_suffix(" (deleted)").unwrap_or(&name).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_called_like_their_files() {
        let name = |file: &str| name_of(Path::new(file), || Some("sleep\n".into())).unwrap();
        assert_eq!(name("/usr/local/bin/node"), "node");
        assert_eq!(name("/usr/bin/postgres (deleted)"), "postgres");
        assert_eq!(name("/bin/busybox"), "sleep");
    }
}
