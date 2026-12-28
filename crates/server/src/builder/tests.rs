//! With a stand-in for the container, which says things that the real one never would. `container`
//! has the real one.

#[path = "../../tests/support/builder.rs"]
mod stand_in;

mod container;

use serde_json::Value;
use tempfile::TempDir;
use tokio::{net::UnixStream, task::JoinHandle};

use self::stand_in::{PARTS, StandIn, origins, program};
use super::*;
use crate::packages::tests::{NEXT, Place, archive_of, lock, next, package};

const PATIENCE: Duration = Duration::from_secs(20);

struct Server {
    builder: Builder,
    place: Place,
    folder: TempDir,
    listening: JoinHandle<()>,
}

fn own() -> Value {
    json!({
        "openCode": "2.6.7", "protocol": 45, "oldestWorker": 42, "goesBackTo": ["2.6.4"],
        "source": "a".repeat(64),
    })
}

/// Of a program that was built for the next version.
fn built() -> Value {
    let mut label = own();
    label["openCode"] = json!(NEXT);
    label["goesBackTo"] = json!(["2.6.7"]);
    label["source"] = json!("b".repeat(64));
    label
}

fn listen(builder: &Builder, socket: PathBuf) -> JoinHandle<()> {
    let own = Label::read(&own().to_string()).unwrap();
    let listening = builder.clone().listen(socket, own);
    tokio::spawn(async move { panic!("it stopped: {:?}", listening.await.err()) })
}

impl Server {
    async fn new() -> Self {
        let place = Place::new().await;
        let builder = Builder::new(place.registry.clone());
        let folder = tempfile::tempdir().unwrap();
        let listening = listen(&builder, folder.path().join("socket"));
        Self {
            builder,
            place,
            folder,
            listening,
        }
    }

    async fn container(&self) -> StandIn {
        let socket = self.folder.path().join("socket");
        eventually(|| socket.exists()).await;
        let source = own()["source"].as_str().unwrap().to_owned();
        let late = Instant::now() + PATIENCE;
        loop {
            match StandIn::connect(socket.clone(), &source).await {
                Ok(container) => return container,
                // The one before is just ending.
                Err(StatusCode::CONFLICT) if Instant::now() < late => {
                    sleep(Duration::from_millis(5)).await;
                }
                Err(status) => panic!("refused with {status}"),
            }
        }
    }

    /// One that has just begun to build the next version.
    async fn begun(&self) -> (Build, StandIn) {
        let mut container = self.container().await;
        let build = self.builder.start(&next()).await.unwrap();
        assert_eq!(container.job().await.as_deref(), Some(NEXT));
        (build, container)
    }
}

async fn eventually(is_so: impl Fn() -> bool) {
    let late = Instant::now() + PATIENCE;
    while !is_so() {
        assert!(Instant::now() < late, "this never happened");
        sleep(Duration::from_millis(5)).await;
    }
}

async fn how(build: Build) -> Ended {
    timeout(PATIENCE, build.ended()).await.expect("it goes on")
}

#[track_caller]
fn refused(ended: &Ended) -> &str {
    match &ended.outcome {
        Outcome::Refused { reason } => reason,
        other => panic!("not refused: {other:?}"),
    }
}

#[track_caller]
fn unfinished_because(ended: &Ended) -> &str {
    match &ended.outcome {
        Outcome::Unfinished { reason } => reason,
        other => panic!("finished: {other:?}"),
    }
}

fn states(parts: &[PartState]) -> Vec<PartIs> {
    parts.iter().map(|one| one.state).collect()
}

#[tokio::test]
async fn a_version_is_built_and_comes_back() {
    let server = Server::new().await;
    assert_eq!(server.builder.state(), State::Missing);
    let mut container = server.container().await;
    assert_eq!(server.builder.state(), State::Ready);
    assert_eq!(server.builder.progress(), None);
    let build = server.builder.start(&next()).await.unwrap();
    assert_eq!(server.builder.state(), State::Working);
    assert_eq!(container.job().await.as_deref(), Some(NEXT));

    container.build(&lock(), &built()).await;
    assert_eq!(container.part("basics", "running").await, 204);
    let progress = serde_json::to_value(server.builder.progress().unwrap()).unwrap();
    assert_eq!(progress["build"], json!(build.id));
    assert_eq!(progress["version"]["number"], NEXT);
    let parts = &progress["parts"];
    assert_eq!(parts[1], json!({ "part": "fits", "state": "passed" }));
    assert_eq!(parts[2], json!({ "part": "basics", "state": "running" }));
    assert_eq!(parts[6], json!({ "part": "back", "state": "waiting" }));
    assert_eq!(container.part("basics", "passed").await, 204);
    container.go_through(&PARTS[3..], &[]).await;

    let ended = how(build).await;
    assert_eq!(ended.version, next());
    assert_eq!(states(&ended.parts), [PartIs::Passed; 7]);
    let Outcome::Passed(found) = ended.outcome else {
        panic!("{:?}", ended.outcome);
    };
    assert_eq!(found.packed, program(&built()));
    assert_eq!(found.label.get(), built().to_string());
    // Its container ends, and the next one can come.
    assert_eq!(container.job().await, None);
    assert_eq!(server.builder.state(), State::Missing);
    assert_eq!(container.part("back", "passed").await, StatusCode::GONE);
    server.container().await;
}

#[tokio::test]
async fn only_a_version_without_plans_may_still_be_used() {
    let server = Server::new().await;
    for failing in [&["claude"][..], &["chatgpt"], &["claude", "chatgpt"]] {
        let (build, container) = server.begun().await;
        container.build(&lock(), &built()).await;
        container.go_through(&PARTS[2..], failing).await;
        let ended = how(build).await;
        let failed = ended.parts.iter().filter(|one| one.state == PartIs::Failed);
        assert_eq!(failed.count(), failing.len());
        let Outcome::OnlyPlansFailed(found) = ended.outcome else {
            panic!("{failing:?}: {:?}", ended.outcome);
        };
        assert_eq!(found.packed, program(&built()));
    }
    for (index, part) in PARTS.iter().enumerate().skip(2) {
        if ["claude", "chatgpt"].contains(part) {
            continue;
        }
        let (build, container) = server.begun().await;
        container.build(&lock(), &built()).await;
        // Plans don't work with it either, which changes nothing.
        let failing = ["claude", part];
        container.go_through(&PARTS[2..=index], &failing).await;
        let ended = how(build).await;
        assert_eq!(refused(&ended), Part::ALL[index].problem());
        assert_eq!(ended.parts[index].state, PartIs::Failed);
        let after = &ended.parts[index + 1..];
        assert!(after.iter().all(|one| one.state == PartIs::Waiting));
    }
}

#[tokio::test]
async fn nothing_is_handed_out_or_taken_at_the_wrong_time() {
    let server = Server::new().await;
    let (_build, container) = server.begun().await;
    let archive = format!("/{}", package("@opencode/sdk").path());
    let list = "/@opencode%2fcore";
    let of = async |path: &str| container.get(path).await.0;
    const NO: StatusCode = StatusCode::FORBIDDEN;
    const WRONG: StatusCode = StatusCode::CONFLICT;

    // While npm chooses.
    assert_eq!((of(list).await, of(&archive).await), (StatusCode::OK, NO));
    assert_eq!(container.part("fits", "running").await, WRONG);
    assert_eq!(container.part("packages", "passed").await, WRONG);
    assert_eq!(container.part("packages", "running").await, 204);
    assert_eq!(container.part("packages", "passed").await, WRONG);
    assert_eq!(container.post("program", program(&built())).await.0, WRONG);
    assert_eq!(container.post("origins", "[]").await.0, WRONG);

    // Until OpenCode's packages have proved where they are from.
    let (status, to_prove) = container.post("lock", lock().to_string()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((of(list).await, of(&archive).await), (NO, NO));
    assert_eq!(container.part("packages", "passed").await, WRONG);
    assert_eq!(
        container.post("lock", lock().to_string()).await.0,
        WRONG,
        "there is one lock file"
    );
    let from = "https://github.com/anomalyco/opencode/.github/workflows/release.yml@refs/tags/a";
    let proof = origins(&to_prove, Some(from));
    assert_eq!(container.post("origins", proof.clone()).await.0, 204);
    assert_eq!(container.post("origins", proof).await.0, WRONG);

    // Only what was approved.
    let (status, sdk) = container.get(&archive).await;
    assert_eq!(
        (status, &sdk[..]),
        (StatusCode::OK, &archive_of("@opencode/sdk")[..])
    );
    assert_eq!(of(list).await, StatusCode::NOT_FOUND);
    assert_eq!(
        of("/left-pad/-/left-pad-1.3.0.tgz").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(container.post("program", program(&built())).await.0, WRONG);
    assert_eq!(container.part("packages", "passed").await, 204);
    assert_eq!(container.part("fits", "running").await, 204);
    assert_eq!(container.part("fits", "passed").await, WRONG);
    assert_eq!(container.post("program", program(&built())).await.0, 204);

    // Code of the new version runs from here on.
    assert_eq!((of(list).await, of(&archive).await), (NO, NO));
    assert_eq!(container.post("program", program(&built())).await.0, WRONG);
    assert_eq!(container.post("lock", lock().to_string()).await.0, WRONG);
    assert_eq!(container.part("back", "passed").await, WRONG);
    assert_eq!(container.part("packages", "failed").await, WRONG);
    assert!(server.builder.progress().is_some());
}

#[tokio::test]
async fn only_the_container_with_the_job_can_say_anything_about_it() {
    let server = Server::new().await;
    let (build, mut container) = server.begun().await;
    let token = std::mem::take(&mut container.token);
    for wrong in ["", "x", &Uuid::new_v4().to_string()] {
        container.token = wrong.into();
        for path in ["lock", "origins", "program", "parts"] {
            let told = container.post(path, "{}").await.0;
            assert_eq!(told, StatusCode::FORBIDDEN, "{path}");
        }
    }
    // Something in there could pretend to be the next container.
    let socket = server.folder.path().join("socket");
    let other = StandIn::connect(socket, own()["source"].as_str().unwrap()).await;
    assert_eq!(other.err(), Some(StatusCode::CONFLICT));

    container.token = token;
    for (path, body) in [("parts", "{}"), ("parts", "["), ("origins", "7")] {
        let told = container.post(path, body).await.0;
        assert_eq!(told, StatusCode::BAD_REQUEST, "{path} {body}");
    }
    let large = vec![b' '; LARGEST_MESSAGE + 1];
    let told = container.post("parts", large).await.0;
    assert_eq!(told, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(server.builder.stop(build.id));
}

#[tokio::test]
async fn packages_that_may_not_be_used_end_it() {
    let server = Server::new().await;
    // Which packages npm chose.
    let (build, mut container) = server.begun().await;
    let mut other = lock();
    other["packages"]["node_modules/@opencode/sdk"]["resolved"] = json!("https://evil.test/a.tgz");
    assert_eq!(container.choose(&other).await, StatusCode::FORBIDDEN);
    let ended = how(build).await;
    assert_eq!(
        refused(&ended),
        "@opencode/sdk would come from another place than registry.npmjs.org."
    );
    assert_eq!(container.job().await, None);

    // Who built them.
    for from in [None, Some("https://github.com/somebody/opencode/")] {
        let (build, container) = server.begun().await;
        let (_, to_prove) = container.post("lock", lock().to_string()).await;
        let told = container.post("origins", origins(&to_prove, from)).await.0;
        assert_eq!(told, StatusCode::FORBIDDEN);
        assert!(refused(&how(build).await).contains("built"));
    }

    // What they contain.
    let sdk = package("@opencode/sdk").path();
    server.place.put(&sdk, "something else");
    let (build, container) = server.begun().await;
    assert_eq!(container.choose(&lock()).await, 204);
    let told = container.get(&format!("/{sdk}")).await.0;
    assert_eq!(told, StatusCode::FORBIDDEN);
    assert!(refused(&how(build).await).contains("@opencode/sdk 2.7.0 has changed"));
}

#[tokio::test]
async fn a_registry_that_is_away_says_nothing_about_a_version() {
    let server = Server::new().await;
    let sdk = package("@opencode/sdk").path();
    server
        .place
        .put_with(&sdk, StatusCode::BAD_GATEWAY, &[], "");
    let (build, container) = server.begun().await;
    assert_eq!(container.part("packages", "running").await, 204);
    assert_eq!(container.choose(&lock()).await, 204);
    // npm asks again.
    let told = container.get(&format!("/{sdk}")).await.0;
    assert_eq!(told, StatusCode::SERVICE_UNAVAILABLE);
    assert!(server.builder.progress().is_some());
    assert_eq!(container.part("packages", "failed").await, 204);
    let ended = how(build).await;
    assert!(unfinished_because(&ended).contains("Try again later"));

    // If npm fails for another reason, it's about the version.
    let (build, container) = server.begun().await;
    container.go_through(&["packages"], &["packages"]).await;
    assert_eq!(refused(&how(build).await), Part::Packages.problem());
}

#[tokio::test]
async fn only_a_program_of_this_version_counts() {
    let server = Server::new().await;
    let with = |name: &str, value: Value| {
        let mut label = built();
        label[name] = value;
        program(&label)
    };
    for (what, wrong) in [
        ("another version", with("openCode", json!("2.7.1"))),
        ("another protocol", with("protocol", json!(44))),
        ("a newer worker", with("oldestWorker", json!(45))),
        ("no way back", with("goesBackTo", json!([]))),
        (
            "more ways back",
            with("goesBackTo", json!(["2.6.7", "2.6.4"])),
        ),
        ("no label", program(&json!({}))),
        ("not packed", b"console.log()".to_vec()),
        ("nothing", Vec::new()),
    ] {
        let (build, container) = server.begun().await;
        assert_eq!(container.choose(&lock()).await, 204);
        assert_eq!(container.part("packages", "running").await, 204);
        assert_eq!(container.part("packages", "passed").await, 204);
        assert_eq!(container.part("fits", "running").await, 204);
        let told = container.post("program", wrong).await.0;
        assert_eq!(told, StatusCode::FORBIDDEN, "{what}");
        assert_eq!(unfinished_because(&how(build).await), NOT_BUILT, "{what}");
    }
}

#[tokio::test]
async fn it_can_be_stopped_and_ends_with_either_side() {
    let server = Server::new().await;
    let builder = &server.builder;
    let (build, mut container) = server.begun().await;
    assert!(!builder.stop(Uuid::new_v4()));
    assert!(builder.stop(build.id));
    assert!(!builder.stop(build.id));
    assert!(matches!(how(build).await.outcome, Outcome::Stopped));
    assert_eq!(container.job().await, None);

    // Nobody waits for it any more.
    let (build, mut container) = server.begun().await;
    drop(build);
    assert_eq!(container.job().await, None);
    assert_eq!(builder.progress(), None);

    // The container ends in the middle, also while its program is there already.
    let (build, container) = server.begun().await;
    container.build(&lock(), &built()).await;
    drop(container);
    let ended = how(build).await;
    assert_eq!(unfinished_because(&ended), GONE);
    assert_eq!(ended.parts[1].state, PartIs::Passed);
    assert_eq!(builder.state(), State::Missing);

    // Without a job, too.
    let container = server.container().await;
    drop(container);
    eventually(|| builder.state() == State::Missing).await;

    // The server ends, and another one takes its place.
    let (_build, mut container) = server.begun().await;
    server.listening.abort();
    assert_eq!(container.job().await, None);
    let socket = server.folder.path().join("socket");
    let after = Builder::new(server.place.registry.clone());
    let _listening = listen(&after, socket.clone());
    let source = own()["source"].as_str().unwrap().to_owned();
    let late = Instant::now() + PATIENCE;
    // Nobody listens at the old one.
    while UnixStream::connect(&socket).await.is_err() {
        assert!(Instant::now() < late, "it never listens again");
        sleep(Duration::from_millis(5)).await;
    }
    let _container = StandIn::connect(socket, &source).await.ok().unwrap();
    assert_eq!((after.state(), after.progress()), (State::Ready, None));
}

/// What it tried could ask for the next job, as long as anything still runs there.
#[tokio::test]
async fn nothing_takes_the_place_of_a_container_that_hasnt_ended() {
    let server = Server::new().await;
    let builder = &server.builder;
    let socket = server.folder.path().join("socket");
    let source = own()["source"].as_str().unwrap().to_owned();
    for is_stopped in [true, false] {
        let (build, mut container) = server.begun().await;
        container.stay();
        if is_stopped {
            assert!(builder.stop(build.id));
        } else {
            container.build(&lock(), &built()).await;
            container.go_through(&PARTS[2..], &[]).await;
        }
        how(build).await;
        assert_eq!(container.job().await, None, "it hears that this is over");
        for _ in 0..20 {
            let other = StandIn::connect(socket.clone(), &source).await;
            assert_eq!(other.err(), Some(StatusCode::CONFLICT));
            assert_eq!(builder.state(), State::Missing);
            sleep(Duration::from_millis(5)).await;
        }
        drop(container);
        server.container().await;
        eventually(|| builder.state() == State::Missing).await;
    }

    // Nobody gets a job from that, however long they wait.
    let (build, container) = server.begun().await;
    container.stay();
    drop(build);
    tokio::time::pause();
    let told = builder.start(&next()).await.err();
    assert_eq!(told, Some(NotStarted::Missing));
}

#[tokio::test]
async fn one_that_takes_too_long_is_stopped() {
    let server = Server::new().await;
    let (build, mut container) = server.begun().await;
    tokio::time::pause();
    let ended = build.ended().await;
    tokio::time::resume();
    assert_eq!(unfinished_because(&ended), TOO_LONG);
    assert_eq!(container.job().await, None);
}

#[tokio::test]
async fn it_only_starts_if_it_can() {
    let server = Server::new().await;
    let builder = &server.builder;
    assert_ne!(builder.registry().tested(), &next());
    for other in ["0.0.0-dev-1628", "2.8.0-beta.1"] {
        let other = Version::parse(other).unwrap();
        let told = builder.start(&other).await.err();
        assert_eq!(told, Some(NotStarted::OnlyReleases));
    }
    // One at a time.
    let (build, container) = server.begun().await;
    assert_eq!(
        builder.start(&next()).await.err(),
        Some(NotStarted::Working)
    );
    drop((build, container));

    // The next container takes a moment.
    let soon = async {
        sleep(Duration::from_millis(200)).await;
        server.container().await
    };
    let (build, container) = tokio::join!(async { builder.start(&next()).await }, soon);
    drop((build.ok().unwrap(), container));

    let socket = server.folder.path().join("socket");
    let other = StandIn::connect(socket, &"c".repeat(64))
        .await
        .ok()
        .unwrap();
    assert_eq!(builder.state(), State::Unfitting);
    assert_eq!(
        builder.start(&next()).await.err(),
        Some(NotStarted::Unfitting)
    );
    drop(other);
    eventually(|| builder.state() == State::Missing).await;
    tokio::time::pause();
    assert_eq!(
        builder.start(&next()).await.err(),
        Some(NotStarted::Missing)
    );
}

#[tokio::test]
async fn nobody_else_can_open_the_socket() {
    let server = Server::new().await;
    server.container().await;
    let socket = server.folder.path().join("socket");
    let mode = fs::metadata(socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}
