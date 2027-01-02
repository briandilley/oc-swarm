//! What the swarm fills into the text, so that it's always true. Most of it is whole sentences, because
//! some aren't true everywhere.

/// The words in braces, and what administrators read about each.
pub const PLACEHOLDERS: [(&str, &str); 9] = [
    ("machine", "The name of the machine"),
    (
        "sandbox",
        "What kind of sandbox it is, with its system and size",
    ),
    ("folder", "Where the session works"),
    ("install", "Whether agents are root, and how they install"),
    ("versions", "mise and uv, if the sandbox has them"),
    ("keeps", "How long installed software stays"),
    ("network", "What the sandbox can reach"),
    ("videos", "ffmpeg, if the sandbox has it"),
    ("running", "What happens to programs that keep running"),
];

/// In characters, with everything filled in. It goes along with every request to the AI.
pub const LONGEST: usize = 8_000;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Container,
    VirtualMachine,
    /// An account on the host itself.
    Direct,
}

pub struct Facts {
    pub machine: String,
    pub kind: Kind,
    pub cpu_millis: i32,
    pub memory_mb: i32,
    pub folder: String,
    /// Whether it goes on after the session, for others of the same person.
    pub personal: bool,
    /// Whether it goes to sleep with time. Others only do if their owner needs the place.
    pub sleeps: bool,
    /// Whether it can reach the internet, or only approved sites.
    pub internet: bool,
    pub inside: Inside,
}

/// What only the sandbox itself knows. Whoever works in there can change it, so it's only ever a short
/// name or a yes or no. What is missing isn't mentioned.
#[derive(Default)]
pub struct Inside {
    system: Option<String>,
    root: Option<bool>,
    /// How to install a package of the system.
    installs: Option<&'static str>,
    mise: bool,
    uv: bool,
    ffmpeg: bool,
}

const LONGEST_SYSTEM: usize = 40;

impl Inside {
    /// Reads what `look.sh` says.
    pub fn parse(said: &str) -> Self {
        let mut inside = Self::default();
        for line in said.lines() {
            match line.split_once(' ') {
                Some(("system", name)) => inside.system = system(name),
                Some(("user", id)) => inside.root = id.parse::<u32>().ok().map(|id| id == 0),
                Some(("tool", "mise")) => inside.mise = true,
                Some(("tool", "uv")) => inside.uv = true,
                Some(("tool", "ffmpeg")) => inside.ffmpeg = true,
                Some(("tool", name)) => {
                    let command = match name {
                        "apt-get" => "apt-get update && apt-get install -y …",
                        "apk" => "apk add …",
                        "dnf" => "dnf install -y …",
                        _ => continue,
                    };
                    inside.installs.get_or_insert(command);
                }
                _ => {}
            }
        }
        inside
    }

    /// For showing administrators what a text becomes.
    pub fn example(kind: Kind) -> Self {
        Self {
            system: Some("Debian 13".into()),
            root: Some(kind == Kind::Container),
            installs: Some("apt-get update && apt-get install -y …"),
            mise: true,
            uv: true,
            ffmpeg: true,
        }
    }
}

/// Such as "Debian 13" for "Debian GNU/Linux 13", and "Alpine 3.20" for "Alpine Linux 3.20.10".
fn system(name: &str) -> Option<String> {
    let words = name.split_whitespace();
    let words: Vec<_> = words
        .filter(|word| !["GNU/Linux", "Linux"].contains(word))
        .collect();
    let name = words.join(" ");
    let name = match name.match_indices('.').nth(1) {
        Some((end, _)) => name[..end].to_owned(),
        None => name,
    };
    let fits = |one: char| one.is_ascii_alphanumeric() || " .-".contains(one);
    (!name.is_empty() && name.len() <= LONGEST_SYSTEM && name.chars().all(fits)).then_some(name)
}

fn network(internet: bool) -> &'static str {
    if internet {
        "You can reach the internet."
    } else {
        "You only reach approved sites. If one is blocked, name its address, so that an administrator \
         can allow it."
    }
}

/// For an agent that was told something else before, or may have been.
pub fn network_now(internet: bool) -> String {
    let now = network(internet);
    format!("This is what counts now for the network of your sandbox: {now}")
}

impl Facts {
    /// What stands for a word in braces. Empty if there is nothing true to say.
    fn value(&self, name: &str) -> Option<String> {
        let inside = &self.inside;
        Some(match name {
            "machine" => self.machine.clone(),
            "sandbox" => self.sandbox(),
            "folder" => self.folder.clone(),
            "install" => match (inside.root, inside.installs) {
                (Some(true), Some(how)) => {
                    format!("You're root here, so install what you need, for example with `{how}`.")
                }
                (Some(true), None) => "You're root here, so install what you need.".into(),
                (Some(false), _) => {
                    "You aren't root here, so install into your home folder.".into()
                }
                (None, _) => String::new(),
            },
            "versions" => match (inside.mise, inside.uv) {
                (true, true) => "For other versions of languages, use `mise` or `uv`.",
                (true, false) => "For other versions of languages, use `mise`.",
                (false, true) => "For other versions of Python, use `uv`.",
                (false, false) => "",
            }
            .into(),
            "keeps" => {
                let long = if self.personal {
                    "What you install stays until the user resets the sandbox."
                } else {
                    "What you install stays for this session only."
                };
                let add_to = match self.kind {
                    Kind::Container => "setup script",
                    Kind::VirtualMachine => "image",
                    Kind::Direct => return Some(long.into()),
                };
                format!(
                    "{long} If a project always needs something, suggest adding it to the \
                     machine's {add_to}."
                )
            }
            "network" => network(self.internet).into(),
            "videos" if inside.ffmpeg => {
                "From videos, take single pictures with `ffmpeg` first.".into()
            }
            "videos" => String::new(),
            "running" if self.sleeps => {
                "**Programs that keep running,** such as a web server, end when the sandbox goes to \
                 sleep after a while without work. The user can open their pages from the sandbox's \
                 page in the swarm."
                    .into()
            }
            "running" => {
                "**Programs that keep running,** such as a web server, end if another session of the \
                 user needs this sandbox's place. The user can open their pages from the sandbox's \
                 page in the swarm."
                    .into()
            }
            _ => return None,
        })
    }

    fn sandbox(&self) -> String {
        let system = self.inside.system.as_deref().unwrap_or("Linux");
        let cores = match self.cpu_millis {
            1000 => "1 core".into(),
            millis => format!("{} cores", f64::from(millis) / 1000.0),
        };
        let memory = match self.memory_mb {
            small @ ..1024 => format!("{small} MB"),
            large => format!("{} GB", (f64::from(large) / 1024.0 * 10.0).round() / 10.0),
        };
        let size = format!("{cores} and {memory} of memory");
        let elsewhere = "It isn't the user's own computer, and you can't see files there.";
        match self.kind {
            Kind::Container => {
                let article = match system.starts_with(['A', 'E', 'I', 'O', 'U']) {
                    true => "an",
                    false => "a",
                };
                format!(
                    "Your commands run in a sandbox: {article} {system} container with {size}. \
                     {elsewhere}"
                )
            }
            Kind::VirtualMachine => format!(
                "Your commands run in a sandbox: a virtual machine with {system}, {size}. {elsewhere}"
            ),
            Kind::Direct => {
                // Nothing keeps programs there to their size.
                let size = match system.starts_with("macOS") {
                    true => String::new(),
                    false => format!(", with {size}"),
                };
                format!(
                    "Your commands run in a sandbox: an account of its own directly on a computer \
                     with {system}{size}. It may be on the user's own computer, but you can't see \
                     their files there."
                )
            }
        }
    }
}

/// A part of a text.
#[derive(Debug, PartialEq)]
enum Part<'a> {
    Text(&'a str),
    /// A word in braces, without them.
    Placeholder(&'a str),
}

/// Only small letters in braces are for the swarm, because code has braces too. With two of each, they
/// stay as they are, but with one.
fn parts(text: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        let after = &rest[at + 1..];
        let double = after.starts_with('{');
        let word = &after[usize::from(double)..];
        let length = word
            .find(|one: char| !one.is_ascii_lowercase())
            .unwrap_or(word.len());
        let (word, end) = word.split_at(length);
        if word.is_empty() || !end.starts_with(if double { "}}" } else { "}" }) {
            let (before, next) = rest.split_at(at + 1);
            parts.push(Part::Text(before));
            rest = next;
            continue;
        }
        if double {
            parts.push(Part::Text(&rest[..at]));
            // With the inner braces.
            parts.push(Part::Text(&after[..word.len() + 2]));
            rest = &end[2..];
        } else {
            parts.push(Part::Text(&rest[..at]));
            parts.push(Part::Placeholder(word));
            rest = &end[1..];
        }
    }
    parts.push(Part::Text(rest));
    parts
}

/// The words in braces that the swarm doesn't know, once each.
pub fn unknown(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for part in parts(text) {
        if let Part::Placeholder(name) = part
            && !PLACEHOLDERS.iter().any(|(known, _)| *known == name)
            && !found.contains(&name)
        {
            found.push(name);
        }
    }
    found
}

/// Stops soon after the longest text, because a word in braces can be there many times.
pub fn fill(text: &str, facts: &Facts) -> String {
    let mut filled = String::new();
    // After something empty, the space before it is enough.
    let mut skips_space = false;
    for part in parts(text) {
        match part {
            Part::Text(mut text) => {
                if skips_space && !text.is_empty() {
                    match text.strip_prefix(' ') {
                        Some(rest) => text = rest,
                        None => filled.truncate(filled.trim_end_matches(' ').len()),
                    }
                    skips_space = false;
                }
                filled += text;
            }
            Part::Placeholder(name) => match facts.value(name) {
                Some(value) if value.is_empty() => {
                    skips_space = filled.is_empty() || filled.ends_with([' ', '\n']);
                }
                Some(value) => {
                    skips_space = false;
                    filled += &value;
                }
                None => filled += &format!("{{{name}}}"),
            },
        }
        if filled.len() > 8 * LONGEST {
            break;
        }
    }
    filled.trim().into()
}

#[cfg(test)]
mod tests {
    use super::{super::STANDARD, *};

    const LOOKED: &str = "system Debian GNU/Linux 13\nuser 0\ntool apt-get\ntool mise\ntool uv\n\
                          tool ffmpeg\n";

    fn facts(kind: Kind, personal: bool, said: &str) -> Facts {
        Facts {
            machine: "Workshop".into(),
            kind,
            cpu_millis: 2000,
            memory_mb: 4096,
            folder: "/workspace/one".into(),
            personal,
            sleeps: personal,
            internet: true,
            inside: Inside::parse(said),
        }
    }

    #[test]
    fn the_standard_text_is_what_the_owner_agreed_to() {
        let told = fill(STANDARD, &facts(Kind::Container, true, LOOKED));
        let first = [
            "You're working in OpenCode Swarm, on the machine Workshop. Your commands run in a \
             sandbox: a Debian 13 container with 2 cores and 4 GB of memory. It isn't the user's \
             own computer, and you can't see files there.",
            "**Your folder** is /workspace/one. Other sessions of the same user may have folders next \
             to it. Leave those alone unless you're asked.",
            "**Installing software:** You're root here, so install what you need, for example with \
             `apt-get update && apt-get install -y …`. For other versions of languages, use `mise` or \
             `uv`. Look first whether a tool is already there. What you install stays until the user \
             resets the sandbox. If a project always needs something, suggest adding it to the \
             machine's setup script.",
            "**Network:** You can reach the internet.",
            "**Files from the user** are in `.swarm-files` in your folder. You can look at pictures. \
             From videos, take single pictures with `ffmpeg` first.",
            "**Programs that keep running,** such as a web server, end when the sandbox goes to sleep \
             after a while without work. The user can open their pages from the sandbox's page in the \
             swarm.",
        ];
        assert!(told.starts_with(&first.join("\n\n")), "{told}");
        assert!(told.chars().count() < LONGEST / 3, "{told}");
    }

    #[test]
    fn it_only_says_what_is_true_for_the_sandbox() {
        // Nothing was found out.
        let told = fill(STANDARD, &facts(Kind::VirtualMachine, false, ""));
        for expected in [
            "a sandbox: a virtual machine with Linux, 2 cores and 4 GB of memory. It isn't",
            "software:** Look first whether a tool is already there. What you install stays for this \
             session only. If a project always needs something, suggest adding it to the machine's \
             image.\n",
            "You can look at pictures.\n",
            "a web server, end if another session of the user needs this sandbox's place. The user can",
        ] {
            assert!(told.contains(expected), "{expected}: {told}");
        }
        for wrong in ["root", "mise", "ffmpeg", "sleep", "  ", "{", "setup script"] {
            assert!(!told.contains(wrong), "{wrong}: {told}");
        }

        let mut direct = facts(
            Kind::Direct,
            true,
            "system Ubuntu 24.04\nuser 1001\ntool uv",
        );
        direct.internet = false;
        let told = fill(STANDARD, &direct);
        for expected in [
            "an account of its own directly on a computer with Ubuntu 24.04, with 2 cores and 4 \
             GB of memory. It may be on the user's own computer, but you can't see their files there.",
            "You aren't root here, so install into your home folder. For other versions of Python, \
             use `uv`. Look",
            "until the user resets the sandbox.\n",
            "You only reach approved sites. If one is blocked,",
        ] {
            assert!(told.contains(expected), "{expected}: {told}");
        }
        let mac = facts(Kind::Direct, true, "system macOS 26.1\nuser 502");
        assert!(mac.sandbox().contains("a computer with macOS 26.1. It may"));
    }

    #[test]
    fn an_administrators_own_text_only_changes_where_it_has_a_word_in_braces() {
        let own = "Greet the penguins.\n\n**Programs that keep running** are your own affair.";
        for personal in [true, false] {
            let facts = facts(Kind::Container, personal, LOOKED);
            assert_eq!(fill(own, &facts), own);
            // What the swarm says of programs is true for this sandbox, in any text.
            let running = facts.value("running").unwrap();
            assert!(fill(STANDARD, &facts).contains(&running));
            let with = fill("Greet the penguins. {running} Greet the bears.", &facts);
            assert_eq!(
                with,
                format!("Greet the penguins. {running} Greet the bears.")
            );
        }
    }

    #[test]
    fn sizes_and_systems_read_well() {
        let mut one = facts(
            Kind::Container,
            true,
            "system Alpine Linux 3.22.10\nuser 0\ntool apk",
        );
        (one.cpu_millis, one.memory_mb) = (1000, 1536);
        let said = one.sandbox();
        assert!(
            said.contains("an Alpine 3.22 container with 1 core and 1.5 GB of"),
            "{said}"
        );
        assert!(one.value("install").unwrap().contains("`apk add …`"));
        (one.cpu_millis, one.memory_mb) = (500, 512);
        assert!(one.sandbox().contains("0.5 cores and 512 MB of"));
    }

    #[test]
    fn a_sandbox_cant_write_the_text() {
        for system in [
            "system Debian\u{202e} 13",
            "system Debian`13",
            "system {folder}",
            &format!("system {}", "x".repeat(41)),
            "system ",
        ] {
            let said = format!("{system}\nuser zero\ntool rm -rf /\nanything else");
            let told = fill(
                "{sandbox}|{install}|{versions}",
                &facts(Kind::Container, true, &said),
            );
            assert!(told.starts_with("Your commands run in a sandbox: a Linux container"));
            assert!(told.ends_with("there.||"), "{told}");
        }
    }

    #[test]
    fn only_small_letters_in_braces_are_for_the_swarm() {
        let facts = facts(Kind::Container, true, LOOKED);
        for (text, told) in [
            ("{machine}{machine}", "WorkshopWorkshop"),
            ("{{machine}} {machine}", "{machine} Workshop"),
            ("{ \"a\": {} } ${HOME} {", "{ \"a\": {} } ${HOME} {"),
            ("{{{machine}", "{{Workshop"),
            ("é{machine}é}", "éWorkshopé}"),
        ] {
            assert_eq!(fill(text, &facts), told, "{text}");
            assert_eq!(unknown(text), Vec::<&str>::new(), "{text}");
        }
        assert_eq!(
            unknown("{memroy} {machine} {memroy} {folders}"),
            ["memroy", "folders"]
        );
        assert_eq!(unknown(STANDARD), Vec::<&str>::new());
        for (name, _) in PLACEHOLDERS {
            assert!(facts.value(name).is_some(), "{name}");
            assert!(STANDARD.contains(&format!("{{{name}}}")), "{name}");
        }
    }

    #[test]
    fn a_name_with_braces_stays_a_name() {
        let mut facts = facts(Kind::Container, true, LOOKED);
        facts.machine = "{folder}".into();
        assert_eq!(fill("On {machine}.", &facts), "On {folder}.");
    }

    #[test]
    fn a_text_cant_grow_without_end() {
        let facts = facts(Kind::Container, true, LOOKED);
        let told = fill(&"{keeps}".repeat(100_000), &facts);
        assert!(told.len() < 9 * LONGEST);
    }
}
