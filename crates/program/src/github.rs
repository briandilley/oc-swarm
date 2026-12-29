//! What GitHub says about the versions that are out. ADR 0069 says what that is trusted for.

use std::process::Command;

use anyhow::{Context, bail};
use serde::{Deserialize, de::DeserializeOwned};

use crate::{Computer, settings::Settings};

/// Someone can have a copy of both, such as in a network without the internet. Files from there are checked in the same way.
/// What it says about versions has their checksums, so whoever runs that copy is trusted like GitHub.
const ABOUT: &str = "https://api.github.com/repos/briandilley/oc-swarm";
const FILES: &str = "https://github.com/briandilley/oc-swarm/releases/download";

pub struct GitHub {
    about: String,
    files: String,
}

#[derive(Deserialize)]
struct Published {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
}

#[derive(Deserialize)]
struct Reference {
    object: Object,
}

#[derive(Deserialize)]
struct Object {
    sha: String,
    r#type: String,
}

#[derive(Deserialize)]
struct Tag {
    tag: String,
    message: String,
    object: Object,
}

#[derive(Deserialize)]
struct Compared {
    status: String,
}

/// A version that is out, as its tag says.
pub struct Version {
    pub name: String,
    pub commit: String,
    pub message: String,
}

/// The newest one of each kind that everybody can get.
pub struct Newest {
    pub stable: Option<String>,
    pub beta: Option<String>,
}

/// One file of a version, and how to recognize it.
pub struct Download {
    pub sum: String,
    pub size: u64,
}

impl Version {
    /// Whatever else the tag says, only whole lines of this form count, and only one for each part.
    pub fn download(&self, part: &str, processor: &str) -> anyhow::Result<Option<Download>> {
        let lines = self.message.lines().filter_map(|line| {
            let words: Vec<_> = line.split(' ').collect();
            let ["download", found, for_processor, sum, size] = words[..] else {
                return None;
            };
            if (found, for_processor) != (part, processor) {
                return None;
            }
            let sum = sum.strip_prefix("sha256:")?;
            let is_sum = sum.len() == 64
                && sum
                    .bytes()
                    .all(|one| matches!(one, b'0'..=b'9' | b'a'..=b'f'));
            is_sum.then_some(Download {
                sum: sum.into(),
                size: size.parse().ok()?,
            })
        });
        let mut lines: Vec<_> = lines.collect();
        if lines.len() > 1 {
            bail!(
                "Stop: the tag of version {} names two downloads for one part, and no real version does. Nothing was \
                 changed. Tell the maintainers.",
                self.name
            );
        }
        Ok(lines.pop())
    }
}

/// How an answer without a version looks.
enum Answer<T> {
    Found(T),
    Missing,
}

impl GitHub {
    pub fn of(computer: &Computer) -> anyhow::Result<Self> {
        let settings = Settings::of(computer);
        let from = |name, usual: &str| -> anyhow::Result<String> {
            let chosen = settings.get(name)?.unwrap_or_else(|| usual.into());
            Ok(chosen.trim_end_matches('/').to_owned())
        };
        Ok(Self {
            about: from("SWARM_RELEASES_FROM", ABOUT)?,
            files: from("SWARM_FILES_FROM", FILES)?,
        })
    }

    /// Nobody goes by the order of numbers, because a later version can correct them.
    pub fn newest(&self) -> anyhow::Result<Newest> {
        let all = match self.ask::<Vec<Published>>("releases?per_page=100")? {
            Answer::Found(all) => all,
            Answer::Missing => Vec::new(),
        };
        let of_kind = |beta| {
            let of_kind = all
                .iter()
                .filter(|one| !one.draft && one.prerelease == beta);
            let named = of_kind.filter_map(|one| {
                let name = one.tag_name.strip_prefix('v')?;
                Some((
                    one.published_at.as_ref()?,
                    is_version(name).then_some(name)?,
                ))
            });
            named.max().map(|(_, name)| name.to_owned())
        };
        Ok(Newest {
            stable: of_kind(false),
            beta: of_kind(true),
        })
    }

    pub fn version(&self, name: &str) -> anyhow::Result<Version> {
        let missing = || anyhow::anyhow!("There is no version {name}. Nothing was changed.");
        if !is_version(name) {
            bail!("{name} isn't a version. They look like 0.1.0 or 0.1.0-beta.2.");
        }
        let Answer::Found(Reference { object }) = self.ask(&format!("git/ref/tags/v{name}"))?
        else {
            return Err(missing());
        };
        if object.r#type != "tag" {
            bail!("Version {name} has no tag of ours. Nothing was changed. Tell the maintainers.");
        }
        let Answer::Found(tag) = self.ask::<Tag>(&format!("git/tags/{}", object.sha))? else {
            return Err(missing());
        };
        if tag.tag != format!("v{name}") || tag.object.r#type != "commit" {
            bail!(
                "The tag of version {name} is for something else. Nothing was changed. Tell the maintainers."
            );
        }
        Ok(Version {
            name: name.into(),
            commit: tag.object.sha,
            message: tag.message,
        })
    }

    /// Whether the second commit has everything that the first one has.
    pub fn has_all(&self, of: &str, commit: &str) -> anyhow::Result<bool> {
        if of == commit {
            return Ok(true);
        }
        // Somebody built the first one from a commit that nobody else has.
        let Answer::Found(compared) =
            self.ask::<Compared>(&format!("compare/{of}...{commit}?per_page=1"))?
        else {
            return Ok(false);
        };
        Ok(matches!(compared.status.as_str(), "ahead" | "identical"))
    }

    pub fn file(&self, version: &str, name: &str) -> String {
        format!("{}/v{version}/{name}", self.files)
    }

    fn ask<T: DeserializeOwned>(&self, what: &str) -> anyhow::Result<Answer<T>> {
        let address = format!("{}/{what}", self.about);
        let output = curl(&address)
            .args([
                "-sS",
                "--max-time",
                "60",
                "--retry",
                "2",
                "-H",
                "accept: application/vnd.github+json",
            ])
            .args(["-w", "\n%{http_code}", &address])
            .output()
            .context(NO_CURL)?;
        let later = "Nothing was changed. Try again later.";
        if !output.status.success() {
            bail!(
                "{} doesn't answer: {}\n{later}",
                self.about,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let (text, status) = text.rsplit_once('\n').unwrap_or_default();
        match status {
            "200" => {
                let read = serde_json::from_str(text);
                let read = read.with_context(|| {
                    format!("{address} says something that this program doesn't know. {later}")
                })?;
                Ok(Answer::Found(read))
            }
            "404" | "422" => Ok(Answer::Missing),
            "403" | "429" => bail!(
                "GitHub only answers some questions per hour for everyone behind the same address, and that was too many. \
                 Nothing was changed. Try again in an hour."
            ),
            other => bail!("{} answers with the error {other}. {later}", self.about),
        }
    }
}

pub const NO_CURL: &str =
    "This needs the program curl. Install it, and run this again. Nothing was changed.";

/// Without anyone's settings for curl, because those could turn off the check of who answers. From an address with
/// HTTPS, nothing leads to one without.
pub fn curl(address: &str) -> Command {
    let mut command = Command::new("curl");
    command.args(["-q", "-L"]);
    if address.starts_with("https://") {
        command.args(["--proto", "=https"]);
    }
    command
}

pub fn is_version(name: &str) -> bool {
    let is_number = |text: &str| {
        !text.is_empty() && text.len() < 8 && text.bytes().all(|one| one.is_ascii_digit())
    };
    let (number, beta) = match name.split_once("-beta.") {
        Some((number, beta)) => (number, Some(beta)),
        None => (name, None),
    };
    number.split('.').count() == 3 && number.split('.').chain(beta).all(is_number)
}
