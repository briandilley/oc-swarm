//! With a registry on this computer, which has a key of its own. Nothing here asks npm, except for
//! one test that only runs by hand.

use std::{
    io::Write,
    sync::{Mutex, PoisonError},
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderMap, HeaderName, HeaderValue},
    response::IntoResponse,
};
use flate2::{Compression, write::GzEncoder};
use p256::{
    ecdsa::{SigningKey, signature::Signer},
    pkcs8::EncodePublicKey,
};
use serde_json::json;
use tokio::net::TcpListener;

use super::{
    archive::tests::{entry, pack},
    *,
};

pub const NEXT: &str = "2.7.0";

type Answers = Arc<Mutex<HashMap<String, (StatusCode, HeaderMap, Bytes)>>>;

/// Changes a lock file.
type Change<'a> = &'a dyn Fn(&mut Value);

/// A registry of our own.
pub struct Place {
    pub registry: Registry,
    answers: Answers,
    asked: Arc<Mutex<Vec<String>>>,
    /// Works, but only for what was published before 2025.
    old: SigningKey,
    key: SigningKey,
}

fn key_of(id: &str, key: &SigningKey, until: Option<OffsetDateTime>) -> Key {
    let public = key.verifying_key().to_public_key_der().unwrap();
    Key::read(id, &BASE64_STANDARD.encode(public.as_bytes()), until).unwrap()
}

async fn serve(
    answer: impl Fn(Request) -> axum::response::Response + Clone + Send + Sync + 'static,
) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let routes = Router::new().fallback(async move |request: Request| answer(request));
    tokio::spawn(async move { axum::serve(listener, routes).await });
    Url::parse(&format!("http://{at}/")).unwrap()
}

impl Place {
    /// Has everything for the next version of OpenCode.
    pub async fn new() -> Self {
        let place = Self::empty().await;
        for name in from_opencode() {
            place.publish(&name);
        }
        let times = json!({ "time": { NEXT: "2026-12-28T10:00:00.000Z" } });
        place.put("@opencode%2fcore", times.to_string());
        place
    }

    pub async fn empty() -> Self {
        let answers = Answers::default();
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let (all, log) = (answers.clone(), asked.clone());
        let at = serve(move |request| {
            let path = request.uri().path().trim_start_matches('/').to_owned();
            let found = all.lock().unwrap().get(&path).cloned();
            log.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(path);
            found
                .unwrap_or((StatusCode::NOT_FOUND, HeaderMap::new(), "\"no\"".into()))
                .into_response()
        })
        .await;
        let old = SigningKey::from_slice(&[7; 32]).unwrap();
        let key = SigningKey::from_slice(&[8; 32]).unwrap();
        let keys = [
            key_of("now", &key, None),
            key_of("old", &old, Some(datetime!(2025-01-29 00:00 UTC))),
        ];
        Self {
            registry: Registry::at(at, keys.into()).unwrap(),
            answers,
            asked,
            old,
            key,
        }
    }

    pub fn put(&self, path: &str, body: impl Into<Bytes>) {
        self.put_with(path, StatusCode::OK, &[], body);
    }

    pub fn put_with(
        &self,
        path: &str,
        status: StatusCode,
        with: &[(&str, &str)],
        body: impl Into<Bytes>,
    ) {
        let with = with.iter().map(|(name, value)| {
            let name: HeaderName = name.parse().unwrap();
            (name, HeaderValue::from_str(value).unwrap())
        });
        let answer = (status, with.collect(), body.into());
        self.answers.lock().unwrap().insert(path.into(), answer);
    }

    fn publish(&self, name: &str) {
        let archive = archive_of(name);
        let one = package(name);
        self.put(&one.path(), archive);
        self.sign(&one);
        self.put(&statements_of(&one), r#"{"attestations":[]}"#);
    }

    pub fn sign(&self, one: &Package) {
        self.describe(one, &[("now", &self.key)], &one.integrity);
    }

    /// Signed for this checksum by these.
    fn describe(&self, one: &Package, by: &[(&str, &SigningKey)], integrity: &str) {
        let signed = format!("{}@{}:{integrity}", one.name, one.number);
        let sign = |(id, key): &(&str, &SigningKey)| {
            let signature: DerSignature = key.sign(signed.as_bytes());
            json!({ "keyid": id, "sig": BASE64_STANDARD.encode(signature.as_bytes()) })
        };
        let signatures: Vec<_> = by.iter().map(sign).collect();
        let about = json!({
            "name": one.name,
            "version": one.number,
            "dist": { "integrity": one.integrity, "signatures": signatures },
            "peerDependencies": { "@anthropic-ai/claude-agent-sdk": self.registry.ours.claude() },
        });
        let path = format!("{}/{}", escaped(&one.name), one.number);
        self.put(&path, about.to_string());
    }

    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    async fn approve(&self, lock: &Value) -> Told<Approved> {
        let lock = lock.to_string();
        self.registry
            .start()
            .approve(lock.as_bytes(), &next())
            .await
    }

    /// Why this lock file isn't accepted.
    async fn problem(&self, lock: &Value) -> String {
        reason(self.approve(lock).await)
    }
}

#[track_caller]
fn reason<T: std::fmt::Debug>(told: Told<T>) -> String {
    match told {
        Err(Problem::Refused(reason)) => reason,
        other => panic!("not refused: {other:?}"),
    }
}

pub fn next() -> Version {
    Version::parse(NEXT).unwrap()
}

pub fn archive_of(name: &str) -> Vec<u8> {
    let about = json!({ "name": name, "version": NEXT }).to_string();
    pack(&[entry(b'0', "package/package.json", about.as_bytes())])
}

fn integrity_of(archive: &[u8]) -> String {
    format!("sha512-{}", BASE64_STANDARD.encode(Sha512::digest(archive)))
}

/// Where the registry has what proves where a package was built.
pub fn statements_of(one: &Package) -> String {
    let name = escaped(&one.name);
    format!("-/npm/v1/attestations/{name}@{}", one.number)
}

pub fn package(name: &str) -> Package {
    Package {
        name: name.into(),
        number: NEXT.into(),
        integrity: integrity_of(&archive_of(name)),
    }
}

/// Everything that comes with a release of OpenCode.
pub fn from_opencode() -> Vec<String> {
    let ours: Value = serde_json::from_str(OURS).unwrap();
    let tested = ours["packages"]["node_modules/@opencode/core"]["version"].clone();
    let all = ours["packages"].as_object().unwrap().iter();
    let from = all.filter(|(place, about)| {
        place.starts_with("node_modules/@opencode/") && about["version"] == tested
    });
    let names = from.map(|(place, _)| place["node_modules/".len()..].to_owned());
    names.collect()
}

fn set(lock: &mut Value, place: &str, one: &Package) {
    let about = &mut lock["packages"][place];
    about["version"] = json!(one.number);
    about["resolved"] = json!(format!("https://registry.npmjs.org/{}", one.path()));
    about["integrity"] = json!(one.integrity);
}

/// As npm writes it for the next version.
pub fn lock() -> Value {
    let mut lock: Value = serde_json::from_str(OURS).unwrap();
    for name in from_opencode() {
        set(&mut lock, &format!("node_modules/{name}"), &package(&name));
    }
    for name in ["core", "plugin", "sdk"] {
        lock["packages"][""]["dependencies"][format!("@opencode/{name}")] = json!(NEXT);
    }
    lock
}

/// The lock file with one more change.
fn with(change: impl FnOnce(&mut Value)) -> Value {
    let mut lock = lock();
    change(&mut lock);
    lock
}

#[tokio::test]
async fn a_new_version_comes_from_the_registry_unchanged() {
    let place = Place::new().await;
    let approved = place.approve(&lock()).await.unwrap();
    let names = from_opencode();
    assert!(names.len() > 5);
    let expected: Vec<_> = names.iter().map(|name| format!("{name} {NEXT}")).collect();
    assert_eq!(approved.others(), expected);
    // We tested all others, so nobody has to ask for these.
    assert_eq!(place.asked().len(), names.len());

    let job = place.registry.start();
    for name in &names {
        let path = package(name).path();
        assert_eq!(job.archive(&approved, &path).await, Ok(archive_of(name)));
    }
    let before = place.asked().len();
    for path in ["left-pad/-/left-pad-1.3.0.tgz", "@opencode/sdk", "../a", ""] {
        assert_eq!(job.archive(&approved, path).await, Err(Problem::Missing));
    }
    assert_eq!(place.asked().len(), before);
}

/// The tests of an agent need Anthropic's package, and no lock file names it.
#[tokio::test]
async fn anthropics_package_comes_too_and_only_the_one_that_hosts_have() {
    let place = Place::new().await;
    let approved = place.approve(&lock()).await.unwrap();
    let claude = place.registry.ours.claude_package();
    // Hosts take the same one.
    let worker = include_str!("../../../worker/src/claude.rs");
    assert!(worker.contains(&format!("\"https://{HOST}/{}\"", claude.path())));
    let job = place.registry.start();
    place.put(&claude.path(), archive_of("another"));
    let changed = reason(job.archive(&approved, &claude.path()).await);
    assert!(changed.contains("has changed"), "{changed}");
}

#[tokio::test]
async fn a_changed_package_is_refused() {
    let place = Place::new().await;
    let approved = place.approve(&lock()).await.unwrap();
    let job = place.registry.start();
    let changed = async |path: &str| reason(job.archive(&approved, path).await);

    let sdk = package("@opencode/sdk").path();
    let mut archive = archive_of("@opencode/sdk");
    let middle = archive.len() / 2;
    archive[middle] ^= 1;
    place.put(&sdk, archive);
    assert!(
        changed(&sdk)
            .await
            .contains("@opencode/sdk 2.7.0 has changed")
    );
    place.put(&sdk, "");
    assert!(changed(&sdk).await.contains("has changed"));

    // Also one that we tested.
    let known = approved.packages.values().find(|one| one.name == "yaml");
    let known = known.unwrap().path();
    place.put(&known, archive_of("yaml"));
    assert!(changed(&known).await.contains("has changed"));

    // Its checksum in the lock file doesn't help, because npm has signed another one.
    let other = Package {
        integrity: integrity_of(b"other"),
        ..package("@opencode/sdk")
    };
    let lock = with(|lock| set(lock, "node_modules/@opencode/sdk", &other));
    assert!(
        place
            .problem(&lock)
            .await
            .contains("doesn't fit npm's signature")
    );
}

#[tokio::test]
async fn only_npms_signature_counts() {
    let place = Place::new().await;
    let sdk = package("@opencode/sdk");
    let good = &sdk.integrity;
    let (now, old) = (("now", &place.key), ("old", &place.old));

    // For another checksum, or with another key under this name.
    place.describe(&sdk, &[now], &integrity_of(b"other"));
    assert!(
        place
            .problem(&lock())
            .await
            .contains("doesn't fit npm's signature")
    );
    place.describe(&sdk, &[("now", &place.old)], good);
    assert!(
        place
            .problem(&lock())
            .await
            .contains("doesn't fit npm's signature")
    );
    // With a key that nobody knows here, or not at all.
    for by in [&[("new", &place.key)][..], &[]] {
        place.describe(&sdk, by, good);
        assert!(place.problem(&lock()).await.contains("Update the swarm"));
    }
    // One of several is enough.
    place.describe(&sdk, &[("new", &place.old), now], good);
    place.approve(&lock()).await.unwrap();

    // The old key ended in January 2025.
    place.describe(&sdk, &[old], good);
    let published = |when: &str| {
        let times = json!({ "time": { NEXT: when } });
        place.put("@opencode%2fsdk", times.to_string());
    };
    published("2025-01-29T00:00:00.000Z");
    assert!(place.problem(&lock()).await.contains("had ended"));
    published("2025-01-28T23:59:59.999Z");
    place.approve(&lock()).await.unwrap();

    let gone = "@opencode%2fsdk/2.7.0";
    place.answers.lock().unwrap().remove(gone);
    assert!(
        place
            .problem(&lock())
            .await
            .contains("isn't at the registry")
    );
}

#[tokio::test]
async fn packages_come_from_nowhere_else() {
    let place = Place::new().await;
    let sdk = "node_modules/@opencode/sdk";
    for address in [
        "https://evil.test/@opencode/sdk/-/sdk-2.7.0.tgz",
        "http://registry.npmjs.org/@opencode/sdk/-/sdk-2.7.0.tgz",
        "https://registry.npmjs.org.evil.test/@opencode/sdk/-/sdk-2.7.0.tgz",
        "https://registry.npmjs.org@evil.test/@opencode/sdk/-/sdk-2.7.0.tgz",
        "https://registry.npmjs.org/@opencode/sdk/-/sdk-2.6.7.tgz",
        "https://registry.npmjs.org/@opencode/core/-/core-2.7.0.tgz",
        "https://registry.npmjs.org/@opencode/sdk/-/sdk-2.7.0.tgz?a",
        "git+ssh://git@github.com/a/b.git",
        "file:../sdk.tgz",
        "",
    ] {
        let lock = with(|lock| lock["packages"][sdk]["resolved"] = json!(address));
        let told = place.problem(&lock).await;
        assert!(told.contains("from another place"), "{address}: {told}");
    }
    assert!(place.asked().is_empty());

    // The registry itself can't lead there either.
    let asked = Arc::new(AtomicU32::new(0));
    let count = asked.clone();
    let other = serve(move |_| {
        count.fetch_add(1, Relaxed);
        "{}".into_response()
    })
    .await;
    let approved = place.approve(&lock()).await.unwrap();
    let job = place.registry.start();
    let path = package("@opencode/sdk").path();
    for status in [301, 302, 303, 307, 308] {
        let status = StatusCode::from_u16(status).unwrap();
        for path in [&path, "@opencode%2fsdk/2.7.0", "@opencode%2fsdk"] {
            place.put_with(path, status, &[("location", other.as_str())], "");
        }
        let told = [
            reason(job.archive(&approved, &path).await),
            reason(job.list("@opencode/sdk").await),
            place.problem(&lock()).await,
        ];
        for told in told {
            assert!(told.contains("points to another address"), "{told}");
        }
    }
    assert_eq!(asked.load(Relaxed), 0);
}

#[tokio::test]
async fn nothing_changes_the_tools_that_build() {
    let place = Place::new().await;
    let esbuild = "node_modules/esbuild";
    let extra = |lock: &mut Value, at: &str, name: &str| {
        lock["packages"][at] = json!({});
        set(lock, at, &package(name));
    };
    let changes: [Change; 9] = [
        &|lock| set(lock, esbuild, &package("esbuild")),
        &|lock| lock["packages"][esbuild]["bin"] = json!({ "esbuild": "bin/other" }),
        &|lock| {
            drop(
                lock["packages"][esbuild]
                    .as_object_mut()
                    .unwrap()
                    .remove("dev"),
            )
        },
        &|lock| drop(lock["packages"].as_object_mut().unwrap().remove(esbuild)),
        &|lock| lock["packages"]["node_modules/yaml"]["dev"] = json!(true),
        // esbuild would find this one first.
        &|lock| {
            let inside = "node_modules/esbuild/node_modules/@esbuild/linux-x64";
            extra(lock, inside, "@esbuild/linux-x64");
        },
        // Would be started instead of ours.
        &|lock| lock["packages"]["node_modules/yaml"]["bin"] = json!({ "tsc": "bin.mjs" }),
        &|lock| lock["packages"]["node_modules/yaml"]["bin"] = json!({ "node": "bin.mjs" }),
        &|lock| lock["packages"]["node_modules/yaml"]["bin"] = json!("bin.mjs"),
    ];
    for (index, change) in changes.iter().enumerate() {
        let told = place.problem(&with(change)).await;
        assert!(told.contains("changes the tools"), "{index}: {told}");
    }
    assert!(place.asked().is_empty());

    // OpenCode 2.5.1 has a TypeScript of its own, which is in nobody's way.
    let own = "node_modules/@opencode/simulation/node_modules/typescript";
    let lock = with(|lock| {
        extra(lock, own, "typescript");
        lock["packages"][own]["bin"] = json!({ "tsc": "bin/tsc" });
    });
    place.publish("typescript");
    let approved = place.approve(&lock).await.unwrap();
    assert!(approved.others().contains(&"typescript 2.7.0".to_owned()));
}

#[tokio::test]
async fn a_lock_file_names_only_what_belongs_to_this_version() {
    let place = Place::new().await;
    let sdk = "node_modules/@opencode/sdk";
    let yaml = "node_modules/yaml";
    let changes: [(&str, Change); 17] = [
        ("doesn't know", &|lock| {
            lock["packages"][yaml]["link"] = json!(true)
        }),
        ("doesn't know", &|lock| {
            lock["packages"][yaml]["inBundle"] = json!(true)
        }),
        // Another package under this name.
        ("doesn't know", &|lock| {
            lock["packages"][yaml]["name"] = json!("evil")
        }),
        ("unknown folder", &|lock| {
            lock["packages"]["../evil"] = json!({})
        }),
        ("unknown folder", &|lock| {
            lock["packages"]["node_modules/.bin"] = json!({})
        }),
        ("unknown folder", &|lock| {
            lock["packages"]["node_modules/a/../b"] = json!({})
        }),
        ("no usable version", &|lock| {
            lock["packages"][sdk]["version"] = json!("../1")
        }),
        ("no usable checksum", &|lock| {
            lock["packages"][sdk]["integrity"] = json!("sha1-aaaa")
        }),
        ("no usable checksum", &|lock| {
            let both = format!("{0} {0}", package("@opencode/sdk").integrity);
            lock["packages"][sdk]["integrity"] = json!(both);
        }),
        // The same version as ours with other contents.
        ("Someone may have changed it", &|lock| {
            lock["packages"][yaml]["integrity"] = json!(integrity_of(b"other"));
        }),
        ("like OpenCode", &|lock| {
            let older = Package {
                number: "2.6.9".into(),
                ..package("@opencode/server")
            };
            set(lock, "node_modules/@opencode/server", &older);
        }),
        ("another Claude Code", &|lock| {
            let peers = &mut lock["packages"]["node_modules/@opencode/core"]["peerDependencies"];
            peers["@anthropic-ai/claude-agent-sdk"] = json!("99.0.0");
        }),
        ("doesn't have @opencode/sdk", &|lock| {
            lock["packages"].as_object_mut().unwrap().remove(sdk);
        }),
        ("for our agent daemon", &|lock| {
            lock["packages"][""]["dependencies"]["evil"] = json!("1.0.0");
        }),
        ("for our agent daemon", &|lock| {
            lock["lockfileVersion"] = json!(2)
        }),
        ("for our agent daemon", &|lock| {
            lock["dependencies"] = json!({})
        }),
        ("can read", &|lock| lock["packages"] = json!([])),
    ];
    for (expected, change) in changes {
        let told = place.problem(&with(change)).await;
        assert!(told.contains(expected), "{expected}: {told}");
    }
    let job = place.registry.start();
    for (expected, text) in [
        ("can read", "{".into()),
        ("too large", " ".repeat(5 * 1024 * 1024)),
    ] {
        let told = reason(job.approve(text.as_bytes(), &next()).await);
        assert!(told.contains(expected), "{told}");
    }
    // The right one, but for another version.
    let other = Version::parse("2.8.0").unwrap();
    let told = job.approve(lock().to_string().as_bytes(), &other).await;
    assert!(reason(told).contains("with this version"));
    assert!(place.asked().is_empty());
}

#[tokio::test]
async fn only_opencodes_own_releases_count() {
    let place = Place::new().await;
    let approved = place.approve(&lock()).await.unwrap();
    let release =
        "https://github.com/anomalyco/opencode/.github/workflows/release.yml@refs/heads/dev";
    let with = |name: &str, from: Option<&str>| -> Vec<Origin> {
        let all = approved.needs_origin().into_iter().map(|one| Origin {
            name: one.name.clone(),
            number: one.number.clone(),
            from: if one.name == name {
                from.map(String::from)
            } else {
                Some(release.into())
            },
        });
        all.collect()
    };
    let sdk = "@opencode/sdk";
    assert_eq!(approved.needs_origin().len(), from_opencode().len());
    assert_eq!(approved.check_origins(&with(sdk, Some(release))), Ok(()));
    let daemon = release.replace("release.yml", "release-process-daemon.yml");
    assert_eq!(approved.check_origins(&with(sdk, Some(&daemon))), Ok(()));
    for other in [
        "https://github.com/somebody/opencode/.github/workflows/release.yml@refs/heads/dev",
        "https://github.com/anomalyco/other/.github/workflows/release.yml@refs/heads/dev",
        "https://github.com/anomalyco/opencode/.github/workflows/test.yml@refs/heads/dev",
        "https://github.com/anomalyco/opencode/.github/workflows/release.yml",
        "https://evil.test/anomalyco/opencode/.github/workflows/release.yml@refs/heads/dev",
        "",
    ] {
        let told = reason(approved.check_origins(&with(sdk, Some(other))));
        assert_eq!(
            told,
            "@opencode/sdk 2.7.0 wasn't built by OpenCode's own releases."
        );
    }
    let mut others = with(sdk, None);
    let unproven = "@opencode/sdk 2.7.0 doesn't prove where it was built.";
    assert_eq!(reason(approved.check_origins(&others)), unproven);
    others.retain(|one| one.name != sdk);
    assert_eq!(reason(approved.check_origins(&others)), unproven);
    for one in &mut others {
        one.number = "2.6.0".into();
    }
    assert!(reason(approved.check_origins(&others)).contains("doesn't prove"));

    // The registry has nothing that the builder could check.
    let job = place.registry.start();
    assert!(job.statements(&package(sdk)).await.is_ok());
    let at = statements_of(&package(sdk));
    place.answers.lock().unwrap().remove(&at);
    let told = reason(job.statements(&package(sdk)).await.map(|_| ()));
    assert_eq!(told, "@opencode/sdk 2.7.0 doesn't say where it was built.");
}

#[tokio::test]
async fn archives_that_lead_elsewhere_are_refused() {
    let place = Place::new().await;
    let archive = pack(&[entry(b'2', "package/a", b"")]);
    let sdk = Package {
        integrity: integrity_of(&archive),
        ..package("@opencode/sdk")
    };
    place.describe(&sdk, &[("now", &place.key)], &sdk.integrity);
    place.put(&sdk.path(), archive);
    // npm signed it, and it is still not safe.
    let lock = with(|lock| set(lock, "node_modules/@opencode/sdk", &sdk));
    let approved = place.approve(&lock).await.unwrap();
    let told = place.registry.start().archive(&approved, &sdk.path()).await;
    assert_eq!(
        reason(told),
        "@opencode/sdk 2.7.0 can't be unpacked safely: it has a link."
    );
}

#[tokio::test]
async fn answers_have_a_largest_size() {
    let place = Place::new().await;
    let job = place.registry.start();
    let gzip = |contents: &[u8]| {
        let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
        packed.write_all(contents).unwrap();
        packed.finish().unwrap()
    };
    let packed = [("content-encoding", "gzip")];
    place.put_with("effect", StatusCode::OK, &packed, gzip(b"{}"));
    assert_eq!(job.list("effect").await, Ok(b"{}".to_vec()));

    // Small on its way, and huge once it is unpacked.
    let huge = gzip(&vec![b' '; LARGEST_LIST_UNPACKED + 1]);
    assert!(huge.len() < LARGEST_LIST);
    place.put_with("effect", StatusCode::OK, &packed, huge);
    assert!(reason(job.list("effect").await).contains("much more"));
    place.put_with("effect", StatusCode::OK, &packed, "not packed");
    assert!(reason(job.list("effect").await).contains("doesn't know"));
    let other = [("content-encoding", "br")];
    place.put_with("effect", StatusCode::OK, &other, "{}");
    assert!(reason(job.list("effect").await).contains("doesn't know"));
    // It says so itself.
    place.put("effect", vec![b' '; LARGEST_LIST + 1]);
    assert!(reason(job.list("effect").await).contains("much more"));

    // Never ends, and doesn't say so.
    let endless = serve(|_| {
        let part = Bytes::from(vec![b' '; 64 * 1024]);
        let parts = stream::repeat_with(move || Ok::<_, std::io::Error>(part.clone()));
        Body::from_stream(parts).into_response()
    })
    .await;
    let registry = Registry::at(endless, place.registry.keys.clone()).unwrap();
    let job = registry.start();
    assert!(reason(job.newest().await).contains("much more"));
    assert!(reason(job.list("effect").await).contains("much more"));

    // All of them together have a limit, too.
    let job = Job {
        requests: AtomicU32::new(3),
        bytes: AtomicU64::new(LARGEST_DESCRIPTION as u64),
        ..registry.start()
    };
    assert!(reason(job.list("effect").await).contains("many more packages"));
    let place_job = Job {
        requests: AtomicU32::new(3),
        ..place.registry.start()
    };
    for _ in 0..3 {
        assert_eq!(place_job.list("zod").await, Err(Problem::Missing));
    }
    let before = place.asked().len();
    assert!(reason(place_job.list("zod").await).contains("many more packages"));
    assert_eq!(place.asked().len(), before);
}

#[tokio::test]
async fn only_names_of_packages_are_asked_for() {
    let place = Place::new().await;
    let job = place.registry.start();
    for name in [
        "",
        ".",
        "..",
        "../a",
        "a/b",
        "/a",
        "@a",
        "@a/b/c",
        "@/b",
        "a?b",
        "a#b",
        "a%2f..",
        "a b",
        "https://evil.test/",
        "-/all/..",
        "node_modules",
        ".bin",
        "a\\b",
    ] {
        assert_eq!(job.list(name).await, Err(Problem::Missing), "{name}");
    }
    assert!(place.asked().is_empty());
}

#[tokio::test]
async fn looks_for_versions() {
    let place = Place::new().await;
    let job = place.registry.start();
    let tags = "-/package/@opencode%2fcore/dist-tags";
    let has = json!({
        "latest": NEXT, "beta": "2.8.0-beta.1", "dev": "0.0.0-dev-1628",
        "reserved": "0.0.0-reserved", "evil": "9.9.9",
    });
    place.put(tags, has.to_string());
    let newest = job.newest().await.unwrap();
    let newest: Vec<_> = newest
        .iter()
        .map(|one| (one.number(), one.kind()))
        .collect();
    let expected = [
        (NEXT, Kind::Release),
        ("2.8.0-beta.1", Kind::Development),
        ("0.0.0-dev-1628", Kind::Development),
    ];
    assert_eq!(newest, expected);

    let about = job.about(&next()).await.unwrap();
    assert_eq!(about.published, datetime!(2026-12-28 10:00 UTC));
    assert!(about.fits_claude);
    let shown = serde_json::to_value(&about).unwrap();
    let expected = json!({
        "version": { "number": NEXT, "kind": "release" },
        "published": "2026-12-28T10:00:00Z",
        "fitsClaude": true,
    });
    assert_eq!(shown, expected);
    let missing = Version::parse("2.9.0").unwrap();
    assert_eq!(job.about(&missing).await, Err(Problem::Missing));

    // Nobody signed what it says about this one.
    let core = package("@opencode/core");
    place.describe(&core, &[("now", &place.key)], &integrity_of(b"other"));
    assert!(reason(job.about(&next()).await).contains("doesn't fit npm's signature"));
    for wrong in ["[]", "{}", "<html>", r#"{"latest": "<b>1</b>"}"#] {
        place.put(tags, wrong);
        assert!(
            reason(job.newest().await).contains("doesn't know"),
            "{wrong}"
        );
    }
}

#[tokio::test]
async fn without_the_internet_it_says_so() {
    let place = Place::new().await;
    let keys = &place.registry.keys;
    // Nobody listens there.
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = Url::parse(&format!("http://{}/", free.local_addr().unwrap())).unwrap();
    drop(free);
    let job = Registry::at(at, keys.clone()).unwrap().start();
    let expected = Problem::Unreachable("The server can't reach registry.npmjs.org.".into());
    assert_eq!(job.newest().await, Err(expected.clone()));
    assert_eq!(job.about(&next()).await, Err(expected.clone()));
    let told = job.approve(lock().to_string().as_bytes(), &next()).await;
    assert_eq!(told.unwrap_err(), expected);

    // A problem there is no reason to refuse a version for good.
    for status in [429, 500, 503] {
        let status = StatusCode::from_u16(status).unwrap();
        place.put_with("@opencode%2fsdk/2.7.0", status, &[], "");
        let told = place.approve(&lock()).await.unwrap_err();
        assert!(matches!(told, Problem::Unreachable(_)), "{told:?}");
    }
}

/// Time only passes here while everything waits.
#[tokio::test(start_paused = true)]
async fn nobody_waits_forever_for_the_registry() {
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = Url::parse(&format!("http://{}/", silent.local_addr().unwrap())).unwrap();
    let key = key_of("now", &SigningKey::from_slice(&[8; 32]).unwrap(), None);
    let job = Registry::at(at, [key].into()).unwrap().start();
    let told = job.newest().await;
    assert!(matches!(told, Err(Problem::Unreachable(_))), "{told:?}");
}

#[test]
fn versions_are_releases_or_development_versions() {
    let read = |text: &str| Version::parse(text).map(|version| version.kind);
    for release in ["2.7.0", "0.1.0", "10.20.30"] {
        assert_eq!(read(release), Some(Kind::Release), "{release}");
    }
    for other in ["0.0.0-dev-1628", "2.7.0-beta.1", "0.0.0"] {
        assert_eq!(read(other), Some(Kind::Development), "{other}");
    }
    let long = format!("1.0.0-{}", "a".repeat(40));
    for wrong in [
        "",
        "latest",
        "2.7",
        "2.7.0.1",
        "v2.7.0",
        "02.7.0",
        "+2.7.0",
        "2.7.0-",
        "2.7.0 ",
        "2.7.0/..",
        "2.7.0-a/b",
        "2.7.0+a",
        "^2.7.0",
        "2.7.99999999999",
        &long,
    ] {
        assert_eq!(read(wrong), None, "{wrong}");
    }
    let newer = |one: &str, other: &str| {
        Version::parse(one)
            .unwrap()
            .is_newer_than(&Version::parse(other).unwrap())
    };
    assert_eq!(newer("2.10.0", "2.9.9"), Some(true));
    assert_eq!(newer("2.7.0", "2.7.0"), Some(false));
    assert_eq!(newer("0.0.0-dev-1628", "2.7.0"), None);
    assert_eq!(Registry::new().unwrap().tested().kind(), Kind::Release);
}

/// Real signatures of npm, with both of its keys.
#[test]
fn npms_own_keys_fit_what_npm_signed() {
    let registry = Registry::new().unwrap();
    for (key, signed, signature) in [
        (
            0,
            "@opencode/sdk@2.6.7:sha512-/9NLfZCX8/wvqLQJr4dhMZF+vfI/rOMWVvrBMC5gs02c+8I2ojOMqPpiSOC28F/1S3QYglRNrJHtpRhuS4RkuQ==",
            "MEUCIHIe9haQYNZ8sCw4m4TzJ2URnDMWKHXgxHheQtH30dHCAiEAq/c6uhApbkdsn1vI5HhSNvGwVT8AC5QOZguz04RKYWE=",
        ),
        (
            1,
            "ms@2.1.3:sha512-6FlzubTLZG3J2a/NVCAleEhjzq5oxgHyaCU9yYXvcLsvoVaHJq/s5xXI6/XXP6tz7R9xAOtHnSO/tXtF3WRTlA==",
            "MEYCIQCpp8dz4QhYMwrrNgFARRXozR4wAyDcUVNXEBw0PmSj+wIhALlCZH2KJyCo9qv/3CfMFsvx9bXKQNQBOqmLstIPXP2L",
        ),
    ] {
        let signature = BASE64_STANDARD.decode(signature).unwrap();
        let signature = DerSignature::try_from(signature.as_slice()).unwrap();
        let key = &registry.keys[key].key;
        key.verify(signed.as_bytes(), &signature).unwrap();
        let other = signed.replace("sha512-", "sha512-a");
        key.verify(other.as_bytes(), &signature).unwrap_err();
    }
    assert_eq!(registry.keys[0].until, None);
    assert!(registry.keys[1].until.is_some());
}

/// By hand, with a lock file that `npm run try` or npm wrote for a version of OpenCode:
///
/// `LOCK=<file> cargo test -p swarm-server the_real_registry -- --ignored --nocapture`
///
/// Only fetches the packages that we haven't tested, unless `EVERY` is set. That is about 550 MB.
#[tokio::test]
#[ignore = "asks npm's real registry, only by hand"]
async fn the_real_registry_answers_as_we_expect() {
    let registry = Registry::new().unwrap();
    let text = std::fs::read(std::env::var("LOCK").unwrap()).unwrap();
    let lock: Value = serde_json::from_slice(&text).unwrap();
    let number = &lock["packages"]["node_modules/@opencode/core"]["version"];
    let version = Version::parse(number.as_str().unwrap()).unwrap();
    let job = registry.start();
    println!("newest: {:?}", job.newest().await.unwrap());
    println!("this one: {:?}", job.about(&version).await.unwrap());
    println!(
        "a list: {} bytes",
        job.list("typescript").await.unwrap().len()
    );
    let approved = job.approve(&text, &version).await.unwrap();
    println!("others: {:?}", approved.others());
    let every = std::env::var("EVERY").is_ok();
    let (mut count, mut bytes) = (0, 0);
    for (path, one) in &approved.packages {
        let name = format!("{} {}", one.name, one.number);
        if every || approved.others.contains(&name) {
            count += 1;
            bytes += job.archive(&approved, path).await.unwrap().len();
        }
    }
    println!("{count} archives with {bytes} bytes");
}
