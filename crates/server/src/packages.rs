//! Fetches the packages for a version of OpenCode that we haven't tested, from the only place where
//! OpenCode publishes them. See #79.
//!
//! Nothing that arrives here counts before it was checked: each package is the same as in our own
//! lock file, or npm has signed its name, version and checksum. The server only reads packages. It
//! never unpacks or runs anything of them. That happens in the builder, which has no network and
//! gets everything from here.
//!
//! What stays open: npm's signature says nothing about which packages another one needs, and doesn't
//! help if someone publishes in OpenCode's name. The builder checks where a package was built, and
//! [`check_origins`] whether that is OpenCode's own place.

mod archive;
mod lock;
#[cfg(test)]
pub mod tests;

use std::{
    collections::{BTreeSet, HashMap},
    fmt,
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use anyhow::{Context, anyhow};
use base64::{Engine, prelude::BASE64_STANDARD};
use flate2::read::MultiGzDecoder;
use futures_util::{StreamExt, TryStreamExt, stream};
use p256::{
    ecdsa::{DerSignature, VerifyingKey, signature::Verifier},
    pkcs8::DecodePublicKey,
};
use reqwest::{Client, StatusCode, redirect};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, value::RawValue};
use sha2::{Digest, Sha512};
use time::{OffsetDateTime, macros::datetime};
use tokio::{sync::Semaphore, task::spawn_blocking, time::timeout};
use url::Url;

use self::lock::{FROM_OPENCODE, Ours, needed_claude_of};
pub use self::lock::{Package, is_name};
use crate::providers::public_tls;

const HOST: &str = "registry.npmjs.org";
/// The package that says the most about a version of OpenCode. All others have the same number.
const OPENCODE: &str = "@opencode/core";
/// Where OpenCode builds its releases. Which branch or tag follows after the name.
const WORKFLOWS: [&str; 2] = [
    "https://github.com/anomalyco/opencode/.github/workflows/release.yml@refs/",
    // For the packages with numbers of their own.
    "https://github.com/anomalyco/opencode/.github/workflows/release-process-daemon.yml@refs/",
];
/// The packages that we have tested.
const OURS: &str = include_str!("../../../agent/package-lock.json");
/// As long as a label of a program can say.
const LONGEST_VERSION: usize = 40;

const CONNECT: Duration = Duration::from_secs(15);
const LONGEST_SILENCE: Duration = Duration::from_secs(30);
/// For a list or a description.
const LONGEST: Duration = Duration::from_secs(60);
/// For an archive. The largest one that we use has 11 MB.
const LONGEST_ARCHIVE: Duration = Duration::from_secs(300);
const LARGEST_ARCHIVE: usize = 64 * 1024 * 1024;
/// One version of a package has about 7 KB, and the names of versions 100 bytes.
const LARGEST_DESCRIPTION: usize = 1024 * 1024;
/// All versions of one package. TypeScript has 2 MB, and 16 MB unpacked.
const LARGEST_LIST: usize = 16 * 1024 * 1024;
const LARGEST_LIST_UNPACKED: usize = 64 * 1024 * 1024;
/// One version of OpenCode needs about 500 requests and 100 MB.
const MOST_REQUESTS: u32 = 5000;
const MOST_BYTES: u64 = 1024 * 1024 * 1024;
const MOST_AT_ONCE: usize = 8;
/// With 2.5.1 instead of 2.6.7, 34 packages are other ones.
const MOST_OTHERS: usize = 500;

/// npm's public keys. They aren't fetched, because whoever could change a package on its way could
/// change them too. If npm changes its key, the swarm needs an update.
const KEYS: [(&str, &str, Option<OffsetDateTime>); 2] = [
    (
        "SHA256:DhQ8wR5APBvFHLF/+Tc+AYvPOdTpcIDqOhxsBHRwC7U",
        "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEY6Ya7W++7aUPzvMTrezH6Ycx3c+HOKYCcNGybJZSCJq/fd7Qa8uuAKtdIkUQtQiEKERhAmE5lMMJhP8OkDOa2g==",
        None,
    ),
    (
        "SHA256:jl3bwswu80PjjokCgh0o2w5c2U4LhQAE57gj9cz1kzA",
        "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE1Olb3zMAFFxXKHiIkQO5cJ3Yhl5i6UPp+IhuteBJbuHcA5UogKo0EWtlWwW6KSaKoTNEYL7JlCQiVnkhBktUgg==",
        Some(datetime!(2025-01-29 00:00 UTC)),
    ),
];

struct Key {
    id: String,
    key: VerifyingKey,
    /// It only counts for what was published before.
    until: Option<OffsetDateTime>,
}

impl Key {
    fn read(id: &str, key: &str, until: Option<OffsetDateTime>) -> anyhow::Result<Self> {
        let key = VerifyingKey::from_public_key_der(&BASE64_STANDARD.decode(key)?);
        Ok(Self {
            id: id.into(),
            key: key.map_err(|error| anyhow!("can't read npm's key: {error}"))?,
            until,
        })
    }
}

/// Why something can't be had, in words that people can read.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// The registry didn't answer, or had a problem of its own. It may work later.
    Unreachable(String),
    /// There is no such package or version.
    Missing,
    /// It isn't what it should be, so nobody may use it.
    Refused(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Unreachable(why) | Self::Refused(why) => why,
            Self::Missing => "There is no such version of OpenCode.",
        })
    }
}

pub type Told<T> = Result<T, Problem>;

/// A version of OpenCode.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Version {
    number: String,
    kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Release,
    /// Also betas, and whatever else has more than three numbers.
    Development,
}

impl Version {
    /// Returns nothing for what can't be one. Only numbers, and no names such as `latest`.
    pub fn parse(text: &str) -> Option<Self> {
        let (numbers, more) = match text.split_once('-') {
            Some((numbers, more)) => (numbers, Some(more)),
            None => (text, None),
        };
        let is_plain = |one: u8| one.is_ascii_alphanumeric() || b"-.".contains(&one);
        let fits = text.len() <= LONGEST_VERSION
            && three(numbers).is_some()
            && more.is_none_or(|more| !more.is_empty() && more.bytes().all(is_plain));
        fits.then(|| Self {
            number: text.into(),
            kind: match more {
                None if numbers != "0.0.0" => Kind::Release,
                _ => Kind::Development,
            },
        })
    }

    pub fn number(&self) -> &str {
        &self.number
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Unknown unless both are releases. The numbers of development versions say nothing.
    pub fn is_newer_than(&self, other: &Self) -> Option<bool> {
        let both = self.kind == Kind::Release && other.kind == Kind::Release;
        both.then(|| three(&self.number) > three(&other.number))
    }
}

fn three(numbers: &str) -> Option<[u32; 3]> {
    let read = |one: &str| {
        let number: u32 = one.parse().ok()?;
        // Otherwise the same version could have two names.
        (number.to_string() == one).then_some(number)
    };
    let all: Option<Vec<_>> = numbers.split('.').map(read).collect();
    all?.try_into().ok()
}

/// What the registry says about a version of OpenCode.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct About {
    pub version: Version,
    /// Not signed, so only for people to read.
    #[serde(with = "time::serde::rfc3339")]
    pub published: OffsetDateTime,
    /// Whether it works with the Claude Code that hosts have. If not, it can't be used. Not signed
    /// either, so the builder has to look at the package itself.
    pub fits_claude: bool,
}

/// All packages that one version needs. Only [`Job::approve`] makes these, after it checked them.
#[derive(Debug)]
pub struct Approved {
    /// By their path at the registry.
    packages: HashMap<String, Package>,
    /// Those that aren't in our own lock file, for the log.
    others: Vec<String>,
}

impl Approved {
    pub fn others(&self) -> &[String] {
        &self.others
    }

    /// The ones from OpenCode that we haven't tested. Each has to prove where it was built.
    pub fn needs_origin(&self) -> Vec<Package> {
        let is_other = |one: &&Package| {
            let name = format!("{} {}", one.name, one.number);
            one.name.starts_with(FROM_OPENCODE) && self.others.contains(&name)
        };
        self.packages.values().filter(is_other).cloned().collect()
    }

    /// Whether OpenCode's own releases built all of these. `origins` has the workflow of each, or
    /// nothing if it proves none.
    pub fn check_origins(&self, origins: &[Origin]) -> Told<()> {
        for package in self.needs_origin() {
            let is_it = |one: &&Origin| one.name == package.name && one.number == package.number;
            let from = origins.iter().find(is_it).and_then(|one| one.from.as_ref());
            let Some(from) = from else {
                return Err(refused(&package, "doesn't prove where it was built"));
            };
            if !WORKFLOWS.iter().any(|known| from.starts_with(known)) {
                return Err(refused(&package, "wasn't built by OpenCode's own releases"));
            }
        }
        Ok(())
    }
}

/// Which workflow built a package, after the builder has checked the proof.
#[derive(Debug, Deserialize)]
pub struct Origin {
    name: String,
    number: String,
    from: Option<String>,
}

/// How the server speaks to npm's registry. Cheap to clone.
#[derive(Clone)]
pub struct Registry {
    client: Client,
    at: Url,
    keys: Arc<[Key]>,
    ours: Arc<Ours>,
}

impl Registry {
    pub fn new() -> anyhow::Result<Self> {
        if let Some(stand_in) = stand_in() {
            return Self::from_setting(&stand_in);
        }
        let keys = KEYS.map(|(id, key, until)| Key::read(id, key, until));
        let keys = keys.into_iter().collect::<anyhow::Result<_>>()?;
        Self::at(Url::parse(&format!("https://{HOST}/"))?, keys)
    }

    fn from_setting(stand_in: &str) -> anyhow::Result<Self> {
        let (at, key) = stand_in.split_once(' ').context("SWARM_TEST_REGISTRY")?;
        Self::at(Url::parse(at)?, [Key::read("test", key, None)?].into())
    }

    fn at(at: Url, keys: Arc<[Key]>) -> anyhow::Result<Self> {
        let client = Client::builder()
            .tls_backend_preconfigured(public_tls()?)
            .https_only(at.scheme() == "https")
            .no_proxy()
            // Packages only come from this one place.
            .redirect(redirect::Policy::none())
            .user_agent("OpenCode-Swarm")
            .connect_timeout(CONNECT)
            .read_timeout(LONGEST_SILENCE)
            .build()?;
        Ok(Self {
            client,
            at,
            keys,
            ours: Arc::new(Ours::read(OURS)?),
        })
    }

    /// The version that this server was tested with.
    pub fn tested(&self) -> &Version {
        self.ours.opencode()
    }

    #[cfg(test)]
    pub fn claude_package(&self) -> Package {
        self.ours.claude_package()
    }

    /// For one look, or for building one version. All of it together has a limit.
    pub fn start(&self) -> Job {
        Job {
            client: self.client.clone(),
            at: self.at.clone(),
            keys: self.keys.clone(),
            ours: self.ours.clone(),
            requests: AtomicU32::new(MOST_REQUESTS),
            bytes: AtomicU64::new(MOST_BYTES),
            places: Semaphore::new(MOST_AT_ONCE),
        }
    }
}

pub struct Job {
    client: Client,
    at: Url,
    keys: Arc<[Key]>,
    ours: Arc<Ours>,
    /// How many are left.
    requests: AtomicU32,
    bytes: AtomicU64,
    places: Semaphore,
}

/// How much one request may bring.
struct Limit {
    bytes: usize,
    unpacked: usize,
    time: Duration,
}

const DESCRIPTION: Limit = Limit {
    bytes: LARGEST_DESCRIPTION,
    unpacked: LARGEST_DESCRIPTION,
    time: LONGEST,
};
const LIST: Limit = Limit {
    bytes: LARGEST_LIST,
    unpacked: LARGEST_LIST_UNPACKED,
    time: LONGEST,
};
const ARCHIVE: Limit = Limit {
    bytes: LARGEST_ARCHIVE,
    unpacked: LARGEST_ARCHIVE,
    time: LONGEST_ARCHIVE,
};

const EVERYTHING: &str = "application/json";
/// Without what only people read. This is what npm asks for when it chooses packages.
pub const SHORT: &str = "application/vnd.npm.install-v1+json";

impl Job {
    /// The newest version of each kind that OpenCode publishes. They can be older than ours.
    pub async fn newest(&self) -> Told<Vec<Version>> {
        let path = format!("-/package/{}/dist-tags", escaped(OPENCODE));
        let tags: HashMap<String, String> =
            parse(&self.get(&path, EVERYTHING, &DESCRIPTION).await?)?;
        let named = ["latest", "beta", "dev"].into_iter();
        let found = named.filter_map(|name| Version::parse(tags.get(name)?));
        let mut versions = Vec::new();
        for version in found {
            if !versions.contains(&version) {
                versions.push(version);
            }
        }
        if versions.is_empty() {
            return Err(unknown_answer());
        }
        Ok(versions)
    }

    /// Whether there is such a version, and what people should know before they try it.
    pub async fn about(&self, version: &Version) -> Told<About> {
        let number = &version.number;
        let description = self.describe(OPENCODE, number).await?;
        let integrity = description.dist.integrity.clone().unwrap_or_default();
        let package = Package {
            name: OPENCODE.into(),
            number: number.clone(),
            integrity,
        };
        // The same description says which Claude Code it needs.
        self.check_signature(&package, &description).await?;
        let needed = needed_claude_of(&description.peer_dependencies);
        Ok(About {
            version: version.clone(),
            published: self.published(OPENCODE, number).await?,
            fits_claude: needed == Some(self.ours.claude()),
        })
    }

    /// All versions of a package, for npm in the builder, which chooses from them. Nothing in there
    /// is checked. That happens in [`Self::approve`], with what npm chose.
    pub async fn list(&self, name: &str) -> Told<Vec<u8>> {
        if !is_name(name) {
            return Err(Problem::Missing);
        }
        self.get(&escaped(name), SHORT, &LIST).await
    }

    /// Checks a lock file that npm wrote for this version. Without this, no package can be had.
    pub async fn approve(&self, lock: &[u8], version: &Version) -> Told<Approved> {
        let needed = self.ours.compare(lock, version).map_err(Problem::Refused)?;
        if needed.others.len() > MOST_OTHERS {
            return Err(Problem::Refused(
                "This version needs too many packages that the swarm wasn't tested with.".into(),
            ));
        }
        stream::iter(needed.others.clone())
            .map(|one| async move {
                let described = self.describe(&one.name, &one.number).await;
                let description = described.map_err(|problem| match problem {
                    Problem::Missing => refused(&one, "isn't at the registry"),
                    other => other,
                })?;
                self.check_signature(&one, &description).await
            })
            .buffer_unordered(MOST_AT_ONCE)
            .try_collect::<()>()
            .await?;
        let others: BTreeSet<_> = needed
            .others
            .iter()
            .map(|one| format!("{} {}", one.name, one.number))
            .collect();
        let all = needed.tested.into_iter().chain(needed.others);
        let all = all.chain([self.ours.claude_package()]);
        Ok(Approved {
            packages: all.map(|one| (one.path(), one)).collect(),
            others: others.into_iter().collect(),
        })
    }

    /// The archive of a package, by its path at the registry, such as `zod/-/zod-4.6.7.tgz`. It is
    /// exactly the one that was approved, and unpacking it is safe.
    pub async fn archive(&self, approved: &Approved, path: &str) -> Told<Vec<u8>> {
        let package = approved.packages.get(path).ok_or(Problem::Missing)?.clone();
        let packed = self.get(path, "*/*", &ARCHIVE).await?;
        in_background(move || {
            if !package.is(&Sha512::digest(&packed)) {
                let why = "has changed on its way, or at the registry";
                return Err(refused(&package, why));
            }
            let checked = archive::check(&packed);
            checked.map_err(|error| {
                refused(&package, &format!("can't be unpacked safely: {error:#}"))
            })?;
            Ok(packed)
        })
        .await?
    }

    /// What there is about where a package was built, for the builder. Nothing in there is checked.
    pub async fn statements(&self, package: &Package) -> Told<Box<RawValue>> {
        let Package { name, number, .. } = package;
        let path = format!("-/npm/v1/attestations/{}@{number}", escaped(name));
        let found = self.get(&path, EVERYTHING, &DESCRIPTION).await;
        parse(&found.map_err(|problem| match problem {
            Problem::Missing => refused(package, "doesn't say where it was built"),
            other => other,
        })?)
    }

    async fn describe(&self, name: &str, number: &str) -> Told<Description> {
        let path = format!("{}/{number}", escaped(name));
        parse(&self.get(&path, EVERYTHING, &DESCRIPTION).await?)
    }

    /// Whether npm signed exactly this name, version and checksum.
    async fn check_signature(&self, package: &Package, description: &Description) -> Told<()> {
        let Package {
            name,
            number,
            integrity,
        } = package;
        let signed = format!("{name}@{number}:{integrity}");
        let mut known = false;
        let mut ended = false;
        for one in &description.dist.signatures {
            let Some(key) = self.keys.iter().find(|key| key.id == one.keyid) else {
                continue;
            };
            known = true;
            let signature = BASE64_STANDARD.decode(&one.sig).ok();
            let signature = signature.and_then(|sig| DerSignature::try_from(sig.as_slice()).ok());
            let fits = signature.is_some_and(|sig| key.key.verify(signed.as_bytes(), &sig).is_ok());
            if !fits {
                continue;
            }
            match key.until {
                None => return Ok(()),
                Some(until) if self.published(name, number).await? < until => return Ok(()),
                Some(_) => ended = true,
            }
        }
        Err(refused(
            package,
            match (ended, known) {
                (true, _) => "is signed with a key of npm that had ended before",
                (_, true) => "doesn't fit npm's signature. Someone may have changed it",
                _ => {
                    "isn't signed with a key of npm that this server knows. Update the swarm, and \
                     try again"
                }
            },
        ))
    }

    /// When a version was published. Only the list with everything says that.
    async fn published(&self, name: &str, number: &str) -> Told<OffsetDateTime> {
        #[derive(Deserialize)]
        struct Everything {
            time: HashMap<String, String>,
        }
        let list = self.get(&escaped(name), EVERYTHING, &LIST).await?;
        let list = in_background(move || parse::<Everything>(&list)).await??;
        let time = list.time.get(number).ok_or(Problem::Missing)?;
        let format = &time::format_description::well_known::Rfc3339;
        OffsetDateTime::parse(time, format).map_err(|_| unknown_answer())
    }

    /// Only for paths that were made here, from names and versions that were checked.
    async fn get(&self, path: &str, accept: &str, limit: &Limit) -> Told<Vec<u8>> {
        let take = |left: u32| left.checked_sub(1);
        if self.requests.fetch_update(Relaxed, Relaxed, take).is_err() {
            return Err(too_much());
        }
        let _place = self.places.acquire().await.map_err(|_| unreachable())?;
        let answer = timeout(limit.time, self.fetch(path, accept, limit)).await;
        let (body, is_packed) = answer.map_err(|_| unreachable())??;
        if !is_packed {
            return Ok(body);
        }
        let most = limit.unpacked;
        in_background(move || {
            let mut unpacked = Vec::new();
            let contents = MultiGzDecoder::new(body.as_slice());
            let read = contents.take(most as u64 + 1).read_to_end(&mut unpacked);
            read.map_err(|_| unknown_answer())?;
            if unpacked.len() > most {
                return Err(too_large());
            }
            Ok(unpacked)
        })
        .await?
    }

    /// Returns the answer, and whether it is still packed.
    async fn fetch(&self, path: &str, accept: &str, limit: &Limit) -> Told<(Vec<u8>, bool)> {
        let address = self.at.join(path).map_err(|_| Problem::Missing)?;
        let request = self.client.get(address).header("accept", accept);
        // Lists get about ten times smaller. Archives are packed already.
        let encoding = if limit.unpacked > limit.bytes {
            "gzip"
        } else {
            "identity"
        };
        let request = request.header("accept-encoding", encoding);
        let mut answer = request.send().await.map_err(failed)?;
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND => return Err(Problem::Missing),
            status if status.is_redirection() => {
                return Err(Problem::Refused(format!(
                    "{HOST} points to another address, and packages may only come from there."
                )));
            }
            status => {
                return Err(Problem::Unreachable(format!(
                    "{HOST} answered with error {}. Try again later.",
                    status.as_u16()
                )));
            }
        }
        let is_packed = match answer.headers().get("content-encoding") {
            None => false,
            Some(name) if name == "gzip" && encoding == "gzip" => true,
            Some(_) => return Err(unknown_answer()),
        };
        let says = answer.content_length().unwrap_or_default();
        if says > limit.bytes as u64 {
            return Err(too_large());
        }
        let mut body = Vec::new();
        while let Some(part) = answer.chunk().await.map_err(failed)? {
            let take = |left: u64| left.checked_sub(part.len() as u64);
            if self.bytes.fetch_update(Relaxed, Relaxed, take).is_err() {
                return Err(too_much());
            }
            body.extend(part);
            if body.len() > limit.bytes {
                return Err(too_large());
            }
        }
        Ok((body, is_packed))
    }
}

/// Tests of the whole server have their own registry: its address, a space and its key.
#[cfg(debug_assertions)]
fn stand_in() -> Option<String> {
    std::env::var("SWARM_TEST_REGISTRY").ok()
}

#[cfg(not(debug_assertions))]
fn stand_in() -> Option<String> {
    None
}

/// What the registry says about one version of a package.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Description {
    dist: Dist,
    #[serde(default)]
    peer_dependencies: Map<String, Value>,
}

#[derive(Deserialize)]
struct Dist {
    integrity: Option<String>,
    #[serde(default)]
    signatures: Vec<Signature>,
}

#[derive(Deserialize)]
struct Signature {
    keyid: String,
    sig: String,
}

/// In the form in which the registry wants a name with an owner.
fn escaped(name: &str) -> String {
    name.replace('/', "%2f")
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Told<T> {
    serde_json::from_slice(body).map_err(|_| unknown_answer())
}

/// For what would hold up others.
async fn in_background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Told<T> {
    spawn_blocking(work).await.map_err(|error| {
        tracing::error!(%error, "can't look at an answer of npm's registry");
        Problem::Unreachable("The server has a problem. Try again later.".into())
    })
}

fn failed(error: reqwest::Error) -> Problem {
    tracing::info!(%error, "npm's registry isn't answering");
    unreachable()
}

fn unreachable() -> Problem {
    Problem::Unreachable(format!("The server can't reach {HOST}."))
}

fn unknown_answer() -> Problem {
    Problem::Refused(format!(
        "{HOST} answers in a way that the server doesn't know."
    ))
}

fn too_large() -> Problem {
    Problem::Refused(format!("{HOST} sent much more than the server expected."))
}

fn too_much() -> Problem {
    Problem::Refused("This needs many more packages than the server expected.".into())
}

fn refused(package: &Package, why: &str) -> Problem {
    Problem::Refused(format!("{} {} {why}.", package.name, package.number))
}
