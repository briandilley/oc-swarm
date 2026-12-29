//! The real container, with the settings of `deploy/compose.yaml` and real packages of the older
//! OpenCode. `./check-images` builds the image, gets the packages and runs these. The registry is a
//! stand-in, so nothing here asks npm.

use std::{
    collections::BTreeMap,
    env,
    io::Read,
    path::Path,
    process::{Command as Now, Stdio},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use flate2::read::GzDecoder;
use serde_json::Map;
use tokio::process::Command;

use super::*;
use crate::packages::{Package, tests::statements_of};

const SETTINGS: &str = include_str!("../../../../../deploy/compose.yaml");
/// The real parts take about five minutes on a computer with time.
const LONG: Duration = Duration::from_secs(25 * 60);

fn agent(file: &str) -> PathBuf {
    let agent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agent");
    agent.join(file)
}

fn read_json(file: &str) -> Value {
    serde_json::from_slice(&fs::read(agent(file)).unwrap()).unwrap()
}

/// The version of OpenCode that the older daemon has.
fn older() -> Version {
    let lock = read_json("older/package-lock.json");
    let number = &lock["packages"]["node_modules/@opencode/core"]["version"];
    Version::parse(number.as_str().unwrap()).unwrap()
}

/// From npm's own cache.
fn archive_of(cache: &str, one: &Package) -> std::io::Result<Vec<u8>> {
    let sum = one.integrity.strip_prefix("sha512-").unwrap();
    let sum = BASE64_STANDARD.decode(sum).unwrap();
    let sum: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
    fs::read(format!(
        "{cache}/{}/{}/{}",
        &sum[..2],
        &sum[2..4],
        &sum[4..]
    ))
}

/// npm's registry, as far as both lock files know it. The archives are from npm's own cache.
async fn registry() -> Place {
    let place = Place::empty().await;
    let cache = env::var("SWARM_TEST_PACKAGES").expect("run ./check-images");
    let [ours, older] = ["package-lock.json", "older/package-lock.json"].map(read_json);
    let mut statements = String::new();
    let packed = fs::File::open(agent("older/statements.json.gz")).unwrap();
    GzDecoder::new(packed)
        .read_to_string(&mut statements)
        .unwrap();
    let statements: Value = serde_json::from_str(&statements).unwrap();
    let mut lists: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for lock in [&ours, &older] {
        for (at, about) in lock["packages"].as_object().unwrap() {
            let Some((_, name)) = at.rsplit_once("node_modules/") else {
                continue;
            };
            let text = |key: &str| about[key].as_str().unwrap().to_owned();
            let one = Package {
                name: name.into(),
                number: text("version"),
                integrity: text("integrity"),
            };
            let mut described = about.clone();
            let fields = described.as_object_mut().unwrap();
            for ours in [
                "dev",
                "optional",
                "devOptional",
                "peer",
                "resolved",
                "integrity",
            ] {
                fields.remove(ours);
            }
            described["name"] = json!(name);
            described["dist"] =
                json!({ "tarball": text("resolved"), "integrity": text("integrity") });
            let list = lists.entry(name.into()).or_default();
            list.insert(one.number.clone(), described);
            // Those for other kinds of computers aren't there, and nobody asks for them.
            if let Ok(archive) = archive_of(&cache, &one) {
                place.put(&one.path(), archive);
            }
            place.sign(&one);
            if let Some(found) = statements.get(name)
                && one.number == self::older().number()
            {
                place.put(&statements_of(&one), found.to_string());
            }
        }
    }
    let claude = place.registry.claude_package();
    place.put(
        &claude.path(),
        archive_of(&cache, &claude).expect("run ./check-images"),
    );
    for (name, versions) in lists {
        let latest = versions.keys().next_back().unwrap().clone();
        let list = json!({ "name": name, "dist-tags": { "latest": latest }, "versions": versions });
        place.put(&name.replace('/', "%2f"), list.to_string());
    }
    place
}

/// The server and the container beside it.
struct Both {
    server: Server,
    name: String,
}

impl Both {
    async fn start(image: &str) -> Self {
        Self::start_with(image, &[]).await
    }

    /// The last of the same settings counts.
    async fn start_with(image: &str, settings: &[&str]) -> Self {
        let place = registry().await;
        let builder = Builder::new(place.registry.clone());
        let folder = tempfile::tempdir().unwrap();
        let listening = listen_for(&builder, image, folder.path().join("server.sock")).await;
        let name = format!("swarm-builder-test-{}", Uuid::new_v4().simple());
        let user = docker(&["run", "--rm", "--entrypoint", "id", image, "-u"]).await;
        assert_eq!(user.trim(), "65532");
        let mut arguments: Vec<String> = ["run", "-d", "--label", "swarm.host=builder-test"]
            .map(String::from)
            .into();
        // As in an installation, both are the same user. Here it is the one who runs the tests.
        let user = fs::metadata(folder.path()).unwrap();
        let user = std::os::unix::fs::MetadataExt::uid(&user);
        arguments.extend(["--user".into(), format!("{user}:{user}")]);
        arguments.extend(["--name".into(), name.clone()]);
        arguments.extend(flags());
        arguments.extend(settings.iter().map(|one| one.to_string()));
        let socket = format!("{}:/run/builder:ro", folder.path().display());
        arguments.extend(["-v".into(), socket, image.into()]);
        docker(&arguments.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let server = Server {
            builder,
            place,
            folder,
            listening,
        };
        let both = Self { server, name };
        both.is_ready().await;
        both
    }

    async fn is_ready(&self) {
        let late = Instant::now() + Duration::from_secs(60);
        while self.server.builder.state() != State::Ready {
            if Instant::now() > late {
                let state = self.server.builder.state();
                panic!("{state:?}: {}", docker(&["logs", &self.name]).await);
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    async fn begin(&self) -> Build {
        let started = self.server.builder.start(&older()).await;
        started.unwrap_or_else(|why| panic!("{why}"))
    }

    /// Waits until it works on this part.
    async fn is_at(&self, part: Part) {
        let late = Instant::now() + LONG;
        loop {
            let progress = self.server.builder.progress().expect("it ended before");
            if progress.parts[part as usize].state == PartIs::Running {
                return;
            }
            assert!(Instant::now() < late, "it never came to {part:?}");
            sleep(Duration::from_millis(50)).await;
        }
    }

    async fn inside(&self, words: &[&str]) -> String {
        docker(&[&["exec", &self.name][..], words].concat()).await
    }

    async fn passes(&self, build: Build) -> Program {
        let ended = timeout(LONG, build.ended()).await.expect("it goes on");
        match ended.outcome {
            Outcome::Passed(program) => program,
            other => panic!("{other:?}\n{:#?}", ended.parts),
        }
    }
}

impl Drop for Both {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = Now::new("docker").args(["logs", &self.name]).status();
        }
        let _ = Now::new("docker")
            .args(["rm", "-fv", &self.name])
            .stdout(Stdio::null())
            .status();
    }
}

/// With the label of the program in this image.
async fn listen_for(builder: &Builder, image: &str, socket: PathBuf) -> JoinHandle<()> {
    let program = "/swarm/target/sandbox/agent-daemon.mjs";
    let label = docker(&["run", "--rm", "--entrypoint", "head", image, "-n1", program]).await;
    let label = label.trim().strip_prefix("// swarm-agent ").unwrap();
    let listening = builder.clone().listen(socket, Label::read(label).unwrap());
    tokio::spawn(async move { panic!("it stopped: {:?}", listening.await.err()) })
}

/// The settings of the container in `deploy/compose.yaml`, as Docker takes them. So these tests
/// can't pass with others than an installation has.
fn flags() -> Vec<String> {
    let (_, service) = SETTINGS.split_once("\n  builder:\n").unwrap();
    let is_inside = |line: &&str| line.is_empty() || line.starts_with("    ");
    let mut flags = Vec::new();
    for line in service.lines().take_while(is_inside) {
        let setting = line.strip_prefix("    ").unwrap_or_default();
        if setting.is_empty() || setting.starts_with([' ', '#']) {
            continue;
        }
        let (name, value) = setting.split_once(':').unwrap();
        let value = value.trim();
        let flag = match name {
            "build" | "image" => continue,
            // The tests have a folder for it.
            "volumes" => {
                assert_eq!(value, r#"["builder-socket:/run/builder:ro"]"#);
                continue;
            }
            "read_only" => {
                assert_eq!(value, "true");
                flags.push("--read-only".into());
                continue;
            }
            "restart" => "--restart",
            "network_mode" => "--network",
            "ipc" => "--ipc",
            "cap_drop" => "--cap-drop",
            "security_opt" => "--security-opt",
            "tmpfs" => "--tmpfs",
            "mem_limit" => "--memory",
            "memswap_limit" => "--memory-swap",
            "pids_limit" => "--pids-limit",
            "oom_score_adj" => "--oom-score-adj",
            "cpu_shares" => "--cpu-shares",
            "cpu_period" => "--cpu-period",
            "cpu_quota" => "--cpu-quota",
            other => panic!("the tests don't know {other}"),
        };
        let value = value.trim_matches(['[', ']', '"']);
        // Such as `${NAME:-4g}`.
        let value = value.rsplit_once(":-").map_or(value, |(_, it)| it);
        flags.extend([flag.to_string(), value.trim_matches('}').to_string()]);
    }
    flags
}

async fn docker(arguments: &[&str]) -> String {
    let done = Command::new("docker").args(arguments).output().await;
    let done = done.unwrap();
    let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let errors = said(&done.stderr);
    assert!(done.status.success(), "docker {arguments:?}: {errors}");
    said(&done.stdout) + &errors
}

fn image() -> String {
    env::var("SWARM_BUILDER_IMAGE").expect("run ./check-images")
}

#[tokio::test]
#[ignore = "needs the image of the container, see ./check-images"]
async fn the_older_open_code_goes_the_whole_way() {
    let both = Both::start(&image()).await;
    let build = both.begin().await;
    let program = tokio::select! {
        program = both.passes(build) => program,
        () = tell(&both) => unreachable!(),
    };
    let label = Label::read(program.label.get()).unwrap();
    assert_eq!(label.open_code, older().number());
    let tested = both.server.builder.registry().tested().number();
    assert_eq!(label.goes_back_to, [tested]);
    println!("the program has {} bytes", program.size);
    both.is_ready().await;
}

/// A small computer can't make a good version look bad.
#[tokio::test]
#[ignore = "needs the image of the container, see ./check-images"]
async fn too_little_memory_says_nothing_about_a_version() {
    let small = ["--memory", "1g", "--memory-swap", "1g"];
    let both = Both::start_with(&image(), &small).await;
    let build = both.begin().await;
    let ended = timeout(LONG, build.ended()).await.expect("it goes on");
    let said = docker(&["logs", &both.name]).await;
    println!("{ended:?}\n{said}");
    assert_eq!(unfinished_because(&ended), GONE);
    assert!(said.contains("there wasn't enough memory to"));
    both.is_ready().await;
}

/// How long each part takes, and how much memory it needs. Files count too.
async fn tell(both: &Both) {
    let began = Instant::now();
    let (mut before, mut most) = (None, 0);
    loop {
        let parts = both.server.builder.progress().map(|it| it.parts);
        let running = parts.and_then(|all| {
            let one = all.into_iter().find(|one| one.state == PartIs::Running);
            one.map(|one| one.part)
        });
        if running != before {
            println!(
                "{:?}: {running:?}, {} MB before",
                began.elapsed(),
                most >> 20
            );
            (before, most) = (running, 0);
        }
        // It may just be ending.
        let mut now = Command::new("docker");
        now.args(["exec", &both.name, "cat", "/sys/fs/cgroup/memory.current"]);
        let now = now.output().await.unwrap().stdout;
        let now = String::from_utf8_lossy(&now).trim().parse::<u64>();
        most = most.max(now.unwrap_or_default());
        sleep(Duration::from_millis(500)).await;
    }
}

/// Also with someone who wants to leave something.
#[tokio::test]
#[ignore = "needs the image of the container, see ./check-images"]
async fn nothing_of_a_job_gets_out_or_stays() {
    let probed = format!("{}-hostile", image());
    let folder = tempfile::tempdir().unwrap();
    let test = include_str!("hostile.test.mjs");
    fs::write(folder.path().join("hostile.test.mjs"), test).unwrap();
    // All others would take minutes, and passed above.
    let dockerfile = format!(
        "FROM {}\nUSER 0\nWORKDIR /swarm/agent\nRUN rm tests/*.test.*; \
         for one in tests/claude-plans tests/chatgpt tests/requests older/back; do \
         echo > $one.test.mjs; done\nCOPY hostile.test.mjs tests/\nUSER 65532:65532\n",
        image()
    );
    fs::write(folder.path().join("Dockerfile"), dockerfile).unwrap();
    docker(&[
        "build",
        "-q",
        "-t",
        &probed,
        folder.path().to_str().unwrap(),
    ])
    .await;
    let both = Both::start(&probed).await;

    let started = async || {
        let when = "{{.State.StartedAt}} {{.RestartCount}}";
        docker(&["inspect", "-f", when, &both.name]).await
    };
    let first = started().await;
    let build = both.begin().await;
    both.passes(build).await;
    both.is_ready().await;
    assert_ne!(started().await, first);
    assert_eq!(both.inside(&["ls", "-A", "/work"]).await, "");
    // It looks for what the first one left.
    let build = both.begin().await;
    both.passes(build).await;

    // Stopped in the middle.
    both.is_ready().await;
    let build = both.begin().await;
    both.is_at(Part::Basics).await;
    assert!(both.inside(&["ls", "-A", "/work"]).await.contains("src"));
    assert!(both.server.builder.stop(build.id));
    assert!(matches!(build.ended().await.outcome, Outcome::Stopped));
    both.is_ready().await;
    assert_eq!(both.inside(&["ls", "-A", "/work"]).await, "");

    // Its first process is kept from ending, and what it tried asks for the next job all the time.
    // Nothing in there can stop that process like this, but could keep it busy.
    let build = both.begin().await;
    both.is_at(Part::Sandbox).await;
    docker(&["kill", "-s", "STOP", &both.name]).await;
    let refusals = async || {
        let ask = "cat /work/asked 2>/dev/null || true";
        let asked = both.inside(&["sh", "-c", ask]).await;
        assert!(asked.lines().all(|one| one == "409"), "{asked}");
        asked.lines().count()
    };
    let late = Instant::now() + Duration::from_secs(60);
    while refusals().await == 0 {
        assert!(Instant::now() < late, "nothing pretends to be the next one");
        sleep(Duration::from_millis(50)).await;
    }
    assert!(both.server.builder.stop(build.id));
    assert!(matches!(build.ended().await.outcome, Outcome::Stopped));
    let before = refusals().await;
    while refusals().await < before + 50 {
        assert!(Instant::now() < late, "it doesn't ask any more");
        assert_eq!(both.server.builder.state(), State::Missing);
    }
    // As the server's log says.
    docker(&["restart", "-t", "0", &both.name]).await;
    both.is_ready().await;
    assert_eq!(both.inside(&["ls", "-A", "/work"]).await, "");

    // The container ends in the middle, such as with too little memory.
    let build = both.begin().await;
    both.is_at(Part::Packages).await;
    docker(&["restart", "-t", "0", &both.name]).await;
    assert_eq!(unfinished_because(&build.ended().await), GONE);
    both.is_ready().await;

    // The server ends in the middle.
    let _build = both.begin().await;
    both.is_at(Part::Packages).await;
    both.server.listening.abort();
    let after = Builder::new(both.server.place.registry.clone());
    let socket = both.server.folder.path().join("server.sock");
    let listening = listen_for(&after, &probed, socket).await;
    let late = Instant::now() + Duration::from_secs(60);
    while after.state() != State::Ready {
        assert!(Instant::now() < late, "it never came back");
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(both.inside(&["ls", "-A", "/work"]).await, "");
    listening.abort();
    drop(both);
    docker(&["image", "rm", &probed]).await;
}
