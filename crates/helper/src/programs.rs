//! What runs in the sandbox, for its owner to read once it is over.

use std::{collections::BTreeSet, path::Path};

use rustix::process::getpid;
use swarm_protocol::v1::Programs;

use crate::processes;

const MOST_NAMES: usize = 20;
/// These say nothing about what someone runs. What they start is there too.
const SHELLS: [&str; 7] = ["sh", "bash", "dash", "ash", "zsh", "fish", "busybox"];
/// One file that is many programs. Only the process knows which one it is.
const MANY: [&str; 3] = ["busybox", "coreutils", "toybox"];

/// Never says how a program was started, because its arguments may be secret.
pub fn running() -> Programs {
    let own = processes::file(getpid());
    let own = own.as_deref().and_then(file_name);
    let names = processes::all().filter_map(|process| {
        let file = processes::file(process)?;
        // The first one of a container goes on after a newer file replaced its own.
        if file_name(&file) == own || processes::is_system(&file) {
            return None;
        }
        let name = name_of(&file, || processes::name(process))?;
        (!SHELLS.contains(&name.as_str())).then_some(name)
    });
    let names: BTreeSet<String> = names.collect();
    Programs {
        names: names.into_iter().take(MOST_NAMES).collect(),
    }
}

/// By its file, because a process can call itself anything. Node calls its own "MainThread".
fn name_of(file: &Path, own_name: impl FnOnce() -> Option<String>) -> Option<String> {
    let name = file_name(file)?;
    if MANY.contains(&name.as_str()) {
        return own_name();
    }
    Some(name)
}

fn file_name(file: &Path) -> Option<String> {
    Some(file.file_name()?.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_called_like_their_files() {
        let name = |file: &str| name_of(Path::new(file), || Some("sleep".into())).unwrap();
        assert_eq!(name("/usr/local/bin/node"), "node");
        assert_eq!(name("/bin/busybox"), "sleep");
    }
}
