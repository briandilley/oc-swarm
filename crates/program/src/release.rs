//! Which version this program is, and what belongs to it.

use crate::github::Version;

/// The scripts in `deploy/` read this as `release.txt`: the version, its commit, and a line for each download. Without
/// such lines, someone built this program themselves.
pub struct Release {
    pub text: String,
}

impl Release {
    pub fn own() -> Self {
        #[cfg(debug_assertions)]
        if let Some(text) = for_tests() {
            return Self { text };
        }
        let text = format!(
            "version {}\ncommit {}\n{}",
            env!("SWARM_VERSION"),
            env!("SWARM_COMMIT"),
            include_str!(concat!(env!("OUT_DIR"), "/downloads.txt"))
        );
        Self { text }
    }

    /// Another version that is out.
    pub fn of(version: &Version) -> Self {
        let mut text = format!("version {}\ncommit {}\n", version.name, version.commit);
        let lines = version.message.lines();
        for line in lines.filter(|line| line.starts_with("download ")) {
            text += &format!("{line}\n");
        }
        Self { text }
    }

    fn value(&self, name: &str) -> &str {
        let mut lines = self.text.lines();
        lines
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
            .unwrap_or_default()
    }

    pub fn version(&self) -> &str {
        self.value("version")
    }

    pub fn commit(&self) -> &str {
        self.value("commit")
    }

    /// Whether this is a version that everybody can get.
    pub fn is_published(&self) -> bool {
        self.text.lines().any(|line| line.starts_with("download "))
    }
}

/// Tests need programs of several versions. They write this at the end of a copy, and only a build for tests reads it.
#[cfg(debug_assertions)]
fn for_tests() -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(std::env::current_exe().ok()?).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(16 * 1024)))
        .ok()?;
    let mut end = Vec::new();
    file.read_to_end(&mut end).ok()?;
    let end = String::from_utf8_lossy(&end);
    // Put together here, so that the program itself doesn't have it.
    let mark = ["\n# release", "for tests\n"].join(" ");
    Some(end.rsplit_once(&mark)?.1.to_owned())
}
