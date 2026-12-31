//! The settings of the server, in the file `.env` that its scripts and Compose read. Nobody has to look for it.

use std::{env, fs, io, path::PathBuf};

use anyhow::{Context, bail};

use crate::{Computer, system};

/// All that `docs/guide/server.md` explains, with what each one does.
pub const KNOWN: [(&str, &str); 21] = [
    (
        "SWARM_OPEN_TO",
        "Who can open the server: network, or only this computer",
    ),
    (
        "SWARM_ADDRESS",
        "Which address hosts and people get, if this computer has several",
    ),
    ("SWARM_PORT", "The server's port. Usually 8080"),
    (
        "SWARM_PREVIEW_PORT",
        "The first of eight ports for previews. Usually 28080",
    ),
    (
        "SWARM_TIME_ZONE",
        "When a day begins for usage, such as Europe/Berlin",
    ),
    (
        "SWARM_URL",
        "The address that people use, if you have a domain",
    ),
    (
        "SWARM_TLS_CERT",
        "The file with your own certificate for that domain",
    ),
    ("SWARM_TLS_KEY", "The file with the key of that certificate"),
    ("SWARM_PREVIEW_NAME", "A second name, only for previews"),
    (
        "SWARM_PHONES",
        "Whether people can use OpenCode Mobile: on or off. Usually on",
    ),
    (
        "SWARM_PHONES_PORT",
        "The port for phones, without a domain. Usually 28088",
    ),
    (
        "SWARM_PHONES_MEMORY",
        "How much memory phones may use. Usually 2g",
    ),
    (
        "SWARM_PHONES_MOST",
        "How many people can use phones at once",
    ),
    (
        "SWARM_BUILDER_MEMORY",
        "How much memory trying another OpenCode may use. Usually 4g",
    ),
    (
        "SWARM_BACKUP_FOLDER",
        "Where backups go. Best on another disk",
    ),
    ("SWARM_BACKUPS_TO_KEEP", "How many backups stay there"),
    ("SWARM_PROJECT", "Another name in Docker. Usually oc-swarm"),
    ("SWARM_IMAGE", "Another name for the server's image"),
    ("SWARM_IMAGES_FROM", "Your own copy of the images"),
    (
        "SWARM_FILES_FROM",
        "Your own copy of the files of each version",
    ),
    (
        "SWARM_RELEASES_FROM",
        "Your own copy of what GitHub says about versions",
    ),
];
/// These name a file or a folder, and the scripts work in another folder than people.
pub const PATHS: [&str; 3] = ["SWARM_TLS_CERT", "SWARM_TLS_KEY", "SWARM_BACKUP_FOLDER"];

pub struct Settings<'a> {
    computer: &'a Computer,
}

impl<'a> Settings<'a> {
    pub fn of(computer: &'a Computer) -> Self {
        Self { computer }
    }

    fn file(&self) -> PathBuf {
        self.computer.folder.join(".env")
    }

    pub fn read(&self) -> anyhow::Result<String> {
        match fs::read_to_string(self.file()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            other => other.with_context(|| format!("{} can't be read", self.file().display())),
        }
    }

    /// The same as the scripts find: what is set outside counts more than the file.
    pub fn get(&self, name: &str) -> anyhow::Result<Option<String>> {
        let outside = env::var(name).ok().filter(|value| !value.is_empty());
        Ok(outside.or(saved(&self.read()?, name)))
    }

    pub fn show(&self, name: &str) -> anyhow::Result<()> {
        known(name)?;
        match saved(&self.read()?, name) {
            Some(value) => println!("{value}"),
            None => println!("{name} isn't set."),
        }
        Ok(())
    }

    pub fn show_all(&self) -> anyhow::Result<()> {
        let text = self.read()?;
        let is_set = |name| saved(&text, name).map(|value| format!("{name}={value}"));
        let set: Vec<_> = KNOWN.iter().filter_map(|(name, _)| is_set(name)).collect();
        if set.is_empty() {
            println!("Nothing is set, so everything is as usual.");
        } else {
            println!("Set now:\n\n  {}", set.join("\n  "));
        }
        println!("\nAll settings:\n");
        for (name, about) in KNOWN {
            println!("  {name:<22} {about}");
        }
        println!(
            "\nTo change one:          oc-swarm settings SWARM_PORT=9000\n\
             Back to the usual:      oc-swarm settings SWARM_PORT=\n\
             The server uses it after: oc-swarm server"
        );
        Ok(())
    }

    /// An empty value takes the setting away.
    pub fn set(&self, name: &str, value: &str) -> anyhow::Result<()> {
        known(name)?;
        let value = value.trim();
        if value.contains(['\'', '"', '\\']) || value.contains(char::is_control) {
            bail!(
                "A setting can't have quotes, backslashes or several lines. Nothing was changed."
            );
        }
        let value = if PATHS.contains(&name) && !value.is_empty() {
            whole_path(value)?
        } else {
            value.to_owned()
        };
        let before = self.read()?;
        if saved(&before, name).unwrap_or_default() == value {
            println!("{name} is like that already.");
            return Ok(());
        }
        if name == "SWARM_PROJECT" && self.computer.has_server() {
            bail!(
                "SWARM_PROJECT can't change any more, because Docker has the server's data under the name from before. \
                 Nothing was changed."
            );
        }
        self.write(&with(&before, name, &value))?;
        if value.is_empty() {
            println!("{name} is as usual again.");
        } else {
            println!("Saved: {name}={value}");
        }
        if self.computer.has_server() {
            println!("To use it, run: oc-swarm server");
        }
        Ok(())
    }

    /// All at once, because the power may go.
    pub fn write(&self, text: &str) -> anyhow::Result<()> {
        system::write_all_at_once(&self.file(), text.as_bytes()).with_context(|| {
            format!(
                "The settings can't be written to {}. Is the disk full?",
                self.file().display()
            )
        })
    }
}

fn known(name: &str) -> anyhow::Result<()> {
    if KNOWN.iter().any(|(known, _)| *known == name) {
        return Ok(());
    }
    bail!("There is no setting {name}. This shows all of them: oc-swarm settings");
}

/// The last one counts, as for the scripts.
pub fn saved(text: &str, name: &str) -> Option<String> {
    let mut lines = text.lines().rev();
    let value = lines.find_map(|line| line.strip_prefix(name)?.strip_prefix('='))?;
    let value = value.replace(['"', '\'', '\r'], "");
    (!value.is_empty()).then_some(value)
}

pub fn with(text: &str, name: &str, value: &str) -> String {
    let is_it = |line: &&str| {
        line.strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('='))
    };
    let mut lines: Vec<_> = text
        .lines()
        .filter(|line| !is_it(line))
        .map(str::to_owned)
        .collect();
    if !value.is_empty() {
        // Compose would look for other settings behind a $, and for a comment behind a #.
        let is_plain = |one: char| one.is_ascii_alphanumeric() || "_-./:,@%+=".contains(one);
        let quote = if value.chars().all(is_plain) { "" } else { "'" };
        lines.push(format!("{name}={quote}{value}{quote}"));
    }
    lines.iter().map(|line| format!("{line}\n")).collect()
}

fn whole_path(value: &str) -> anyhow::Result<String> {
    // The shell leaves this alone behind a name.
    let path = match value.strip_prefix("~/") {
        Some(rest) => PathBuf::from(env::var_os("HOME").context("HOME isn't set")?).join(rest),
        None => env::current_dir()?.join(value),
    };
    path.into_os_string()
        .into_string()
        .ok()
        .context("This path has letters that a setting can't have")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_line_changes() {
        let text = "# mine\nSWARM_PORT=1\nSWARM_URL=\"https://a.test\"\nSWARM_PORT=2";
        assert_eq!(saved(text, "SWARM_PORT").unwrap(), "2");
        assert_eq!(saved(text, "SWARM_URL").unwrap(), "https://a.test");
        assert_eq!(saved(text, "SWARM_PO"), None);
        let changed = with(text, "SWARM_PORT", "9000");
        assert_eq!(
            changed,
            "# mine\nSWARM_URL=\"https://a.test\"\nSWARM_PORT=9000\n"
        );
        let changed = with(&changed, "SWARM_TLS_KEY", "/a folder/$key#1");
        assert!(changed.ends_with("SWARM_TLS_KEY='/a folder/$key#1'\n"));
        assert_eq!(
            saved(&changed, "SWARM_TLS_KEY").unwrap(),
            "/a folder/$key#1"
        );
        assert_eq!(with("SWARM_PORT=1\n", "SWARM_PORT", ""), "");
    }

    /// Whoever adds a setting to the scripts has to add it here too.
    #[test]
    fn all_settings_of_the_scripts_are_known() {
        // The scripts and this program set these for the scripts and for Compose.
        const INNER: &[&str] = &[
            "SWARM_BUILDER_IMAGE",
            "SWARM_CERTIFICATE_NAMES",
            "SWARM_COMMIT",
            "SWARM_FOLDER",
            "SWARM_HAS_ROOT",
            "SWARM_HOST_IS_NEXT",
            "SWARM_PHONES_ADDRESSES",
            "SWARM_PHONES_IMAGE",
            "SWARM_PHONES_TRIED",
            "SWARM_PREVIEW_PORTS",
            "SWARM_PREVIEW_RANGE",
            "SWARM_PUBLISH",
            "SWARM_TOOK_VERSION",
            "SWARM_UPGRADING",
            "SWARM_VERSION",
        ];
        let deploy = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy");
        let mut used = std::collections::BTreeSet::new();
        for file in fs::read_dir(deploy).unwrap() {
            let file = file.unwrap();
            let name = file.file_name().into_string().unwrap();
            if !file.file_type().unwrap().is_file()
                || name.starts_with('.')
                || name.contains("Dockerfile")
            {
                continue;
            }
            let text = fs::read_to_string(file.path()).unwrap();
            for mark in ["${SWARM_", "$(setting SWARM_"] {
                for part in text.split(mark).skip(1) {
                    let rest = part
                        .split(|one: char| !one.is_ascii_uppercase() && one != '_')
                        .next()
                        .unwrap();
                    used.insert(format!("SWARM_{rest}"));
                }
            }
        }
        // One is only in a comment's form there, and this program itself reads the other.
        used.extend(["SWARM_PHONES_MOST", "SWARM_RELEASES_FROM"].map(str::to_owned));
        used.retain(|name| !INNER.contains(&name.as_str()));
        let known: std::collections::BTreeSet<_> =
            KNOWN.iter().map(|(name, _)| (*name).to_owned()).collect();
        assert_eq!(used, known);
    }
}
