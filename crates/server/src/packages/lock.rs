//! The rules for a lock file of npm, which lists every package that an agent daemon is made of.
//!
//! npm writes it in the builder, for a version of OpenCode that we haven't tested. What it says
//! comes from the registry, and only some of that is signed: not which packages another one needs.
//! So the rules are about what each package could change here, and not only about where it is from.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, ensure};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{HOST, OPENCODE, Version};

/// Ours has 441 entries in 200 KB.
const LARGEST: usize = 4 * 1024 * 1024;
const MOST_PACKAGES: usize = 2000;
/// As npm's own.
const LONGEST_NAME: usize = 214;
const LONGEST_NUMBER: usize = 100;
const FOLDER: &str = "node_modules/";
/// The packages of OpenCode that our agent daemon names itself.
const NAMED: [&str; 3] = [OPENCODE, "@opencode/plugin", "@opencode/sdk"];
pub const FROM_OPENCODE: &str = "@opencode/";
/// OpenCode doesn't publish these with its releases, so they have numbers of their own.
const OWN_NUMBERS: &str = "@opencode/pty";
/// What else the build starts by its name.
const STARTED: [&str; 5] = ["env", "node", "npm", "npx", "sh"];
const CLAUDE: &str = "@anthropic-ai/claude-agent-sdk";
/// Of its version in `crates/worker/src/claude.rs`. Change both together.
const CLAUDE_INTEGRITY: &str = "sha512-mAe4zIFRL9BejcFHQVc+D0gxrMR/7mDt5GgdekfWB2DNWZebHoeGhgP2R3rZ/BcEZnW10nSGV2IwWyywwZw83Q==";
/// All that npm writes about a package that comes from a registry under its own name.
const KNOWN: [&str; 20] = [
    "bin",
    "cpu",
    "dependencies",
    "deprecated",
    "dev",
    "devOptional",
    "engines",
    "funding",
    "hasInstallScript",
    "integrity",
    "libc",
    "license",
    "optional",
    "optionalDependencies",
    "os",
    "peer",
    "peerDependencies",
    "peerDependenciesMeta",
    "resolved",
    "version",
];

/// One package, as a lock file names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub name: String,
    pub number: String,
    /// The SHA-512 of its archive, in npm's way of writing it.
    pub integrity: String,
}

impl Package {
    /// Where the registry has it.
    pub fn path(&self) -> String {
        let Self { name, number, .. } = self;
        let last = name.rsplit('/').next().unwrap_or_default();
        format!("{name}/-/{last}-{number}.tgz")
    }

    /// Whether this is its archive.
    pub fn is(&self, sha512: &[u8]) -> bool {
        self.integrity == format!("sha512-{}", BASE64_STANDARD.encode(sha512))
    }

    /// `place` is the folder that it goes to.
    fn read(place: &str, about: &Map<String, Value>) -> Result<Self, String> {
        let name = name_at(place).ok_or("The lock file has a package in an unknown folder.")?;
        let unknown = about.keys().find(|key| !KNOWN.contains(&key.as_str()));
        if unknown.is_some() {
            // Such as a link, or another package under this name.
            return Err(format!(
                "The lock file says something about {name} that the server doesn't know."
            ));
        }
        let text = |key| about.get(key).and_then(Value::as_str).unwrap_or_default();
        let found = Self {
            name: name.into(),
            number: text("version").into(),
            integrity: text("integrity").into(),
        };
        if !is_number(&found.number) {
            return Err(format!("The lock file has no usable version of {name}."));
        }
        if text("resolved") != format!("https://{HOST}/{}", found.path()) {
            return Err(format!("{name} would come from another place than {HOST}."));
        }
        let sum = found.integrity.strip_prefix("sha512-");
        let sum = sum.and_then(|sum| BASE64_STANDARD.decode(sum).ok());
        if sum.is_none_or(|sum| sum.len() != 64) {
            return Err(format!("{name} has no usable checksum."));
        }
        Ok(found)
    }
}

/// The lock file of the agent daemon that this server was tested with.
pub struct Ours {
    lock: Lock,
    opencode: Version,
    /// The version of Anthropic's package that OpenCode needs, and that hosts have.
    claude: String,
    packages: HashMap<(String, String), String>,
}

#[derive(Deserialize)]
struct Lock {
    packages: BTreeMap<String, Map<String, Value>>,
    #[serde(flatten)]
    others: Map<String, Value>,
}

/// What npm needs for another version of OpenCode.
#[derive(Debug)]
pub struct Needed {
    /// The same as with the version that we tested.
    pub tested: Vec<Package>,
    pub others: Vec<Package>,
}

impl Ours {
    pub fn read(text: &str) -> anyhow::Result<Self> {
        let lock: Lock = serde_json::from_str(text)?;
        let mut packages = HashMap::new();
        for (place, about) in lock.packages.iter().filter(|(place, _)| !place.is_empty()) {
            let one = Package::read(place, about).map_err(anyhow::Error::msg)?;
            packages.insert((one.name, one.number), one.integrity);
        }
        let opencode = lock.packages.get(&format!("{FOLDER}{OPENCODE}"));
        let opencode = opencode.context("our lock file has no OpenCode")?;
        let claude =
            needed_claude(opencode).context("OpenCode doesn't name Anthropic's package")?;
        let number = opencode["version"].as_str().and_then(Version::parse);
        let ours = Self {
            claude: claude.into(),
            opencode: number.context("our OpenCode has no usable version")?,
            packages,
            lock,
        };
        ensure!(ours.tools().count() > 0, "our lock file has no tools");
        let daemon = ours.daemon(&ours.opencode);
        ensure!(
            daemon.is_some() && daemon.as_ref() == ours.lock.packages.get(""),
            "our lock file isn't for the agent daemon"
        );
        Ok(ours)
    }

    pub fn opencode(&self) -> &Version {
        &self.opencode
    }

    pub fn claude(&self) -> &str {
        &self.claude
    }

    /// The tests of agents with a Claude plan need this one, and no lock file has it. Its license
    /// doesn't let us pass it on, so our images come without it too.
    pub fn claude_package(&self) -> Package {
        Package {
            name: CLAUDE.into(),
            number: self.claude.clone(),
            integrity: CLAUDE_INTEGRITY.into(),
        }
    }

    /// What builds the agent daemon, which are npm's `dev` entries.
    fn tools(&self) -> impl Iterator<Item = (&String, &Map<String, Value>)> {
        let all = self.lock.packages.iter();
        all.filter(|(_, about)| is_tool(about))
    }

    /// Returns what is needed for this version of OpenCode, or why the lock file isn't for that.
    /// Whether the registry has signed the others isn't checked yet.
    pub fn compare(&self, text: &[u8], version: &Version) -> Result<Needed, String> {
        if text.len() > LARGEST {
            return Err("The lock file is too large.".into());
        }
        let lock: Lock = serde_json::from_slice(text)
            .map_err(|_| "The lock file isn't one that the server can read.")?;
        if lock.packages.len() > MOST_PACKAGES {
            return Err("The lock file has too many packages.".into());
        }
        if lock.others != self.lock.others || lock.packages.get("") != self.daemon(version).as_ref()
        {
            return Err("The lock file isn't for our agent daemon with this version.".into());
        }
        self.check_tools(&lock)?;
        for name in NAMED {
            if !lock.packages.contains_key(&format!("{FOLDER}{name}")) {
                return Err(format!("The lock file doesn't have {name}."));
            }
        }
        let mut found: HashMap<(String, String), Package> = HashMap::new();
        for (place, about) in lock.packages.iter().filter(|(place, _)| !place.is_empty()) {
            let one = Package::read(place, about)?;
            let Package { name, number, .. } = &one;
            let own_number = name == OWN_NUMBERS || name.starts_with(&format!("{OWN_NUMBERS}-"));
            if name.starts_with(FROM_OPENCODE) && !own_number && *number != version.number {
                return Err(format!(
                    "{name} has version {number}, and not {} like OpenCode.",
                    version.number
                ));
            }
            if name == OPENCODE {
                check_claude(needed_claude(about), &self.claude)?;
            }
            let key = (one.name.clone(), one.number.clone());
            let before = found.get(&key).map(|one| &one.integrity);
            if [before, self.packages.get(&key)]
                .into_iter()
                .flatten()
                .any(|other| *other != one.integrity)
            {
                return Err(format!(
                    "{} {} isn't the same package that the swarm knows. Someone may have changed it.",
                    one.name, one.number
                ));
            }
            found.insert(key, one);
        }
        let (tested, others) = found
            .into_iter()
            .partition::<HashMap<_, _>, _>(|(key, _)| self.packages.contains_key(key));
        Ok(Needed {
            tested: tested.into_values().collect(),
            others: others.into_values().collect(),
        })
    }

    /// What our lock file says about the agent daemon itself, with another version of OpenCode.
    fn daemon(&self, version: &Version) -> Option<Map<String, Value>> {
        let mut daemon = self.lock.packages.get("")?.clone();
        let needs = daemon.get_mut("dependencies")?.as_object_mut()?;
        for name in NAMED {
            needs.insert(name.into(), version.number.clone().into());
        }
        Some(daemon)
    }

    /// They run in the builder before the new program is handed in. So nothing may change them, or
    /// be found in their place.
    fn check_tools(&self, lock: &Lock) -> Result<(), String> {
        const CHANGED: &str = "The lock file changes the tools that build the agent daemon.";
        let tools = || lock.packages.iter().filter(|(_, about)| is_tool(about));
        if !tools().eq(self.tools()) {
            return Err(CHANGED.into());
        }
        let names = |about: &Map<String, Value>| -> Vec<String> {
            let programs = about.get("bin").and_then(Value::as_object);
            let names = programs.into_iter().flat_map(Map::keys);
            names.cloned().collect()
        };
        let mut programs = Vec::from(STARTED.map(String::from));
        programs.extend(self.tools().flat_map(|(_, about)| names(about)));
        for (place, about) in lock.packages.iter().filter(|(_, about)| !is_tool(about)) {
            // A tool finds what is in its own folder first.
            let inside = self.tools().any(|(tool, _)| {
                let rest = place.strip_prefix(tool.as_str());
                rest.is_some_and(|rest| rest.starts_with('/'))
            });
            // Only programs of packages at the top are in the folder where we start ours.
            let at_top = place.matches(FOLDER).count() == 1;
            let hides = at_top && names(about).iter().any(|name| programs.contains(name));
            // npm writes the names in a map, and nothing else says how it reads another form.
            let odd = about.get("bin").is_some_and(|bin| !bin.is_object());
            if inside || hides || odd {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }
}

fn is_tool(about: &Map<String, Value>) -> bool {
    let has = |key| {
        about
            .get(key)
            .is_some_and(|value| *value != Value::Bool(false))
    };
    has("dev") || has("devOptional")
}

fn needed_claude(about: &Map<String, Value>) -> Option<&str> {
    needed_claude_of(about.get("peerDependencies")?.as_object()?)
}

/// Which Anthropic's package OpenCode needs, from its `peerDependencies`.
pub fn needed_claude_of(peers: &Map<String, Value>) -> Option<&str> {
    peers.get(CLAUDE)?.as_str()
}

/// Hosts have one version of Anthropic's package, and OpenCode says which one it needs.
fn check_claude(needed: Option<&str>, ours: &str) -> Result<(), String> {
    if needed == Some(ours) {
        return Ok(());
    }
    Err("This version of OpenCode needs another Claude Code than the one that hosts have.".into())
}

/// The name of a package in its folder. Others can be inside of that of another one.
fn name_at(place: &str) -> Option<&str> {
    let mut rest = place;
    loop {
        rest = rest.strip_prefix(FOLDER)?;
        let Some((name, _)) = rest.split_once("/node_modules/") else {
            return is_name(rest).then_some(rest);
        };
        if !is_name(name) {
            return None;
        }
        rest = &rest[name.len() + 1..];
    }
}

/// Only names that mean the same in an address and as a folder.
pub fn is_name(name: &str) -> bool {
    let is_part = |part: &str| {
        let is_plain = |one: u8| one.is_ascii_alphanumeric() || b"-_.~".contains(&one);
        !part.is_empty()
            && !part.starts_with('.')
            && part != "node_modules"
            && part.bytes().all(is_plain)
    };
    let fits = match name.strip_prefix('@') {
        Some(rest) => rest
            .split_once('/')
            .is_some_and(|(owner, name)| is_part(owner) && is_part(name)),
        None => is_part(name),
    };
    fits && name.len() <= LONGEST_NAME
}

fn is_number(number: &str) -> bool {
    let is_plain = |one: u8| one.is_ascii_alphanumeric() || b"-.".contains(&one);
    number.len() <= LONGEST_NUMBER
        && number.starts_with(|one: char| one.is_ascii_digit())
        && number.bytes().all(is_plain)
}
