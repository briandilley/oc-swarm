//! What administrators have done with an image before sandboxes are made from it, with a stand-in for the
//! worker. See `crates/worker/tests/setups.rs` for the real one.

mod support;

use ed25519_dalek::SigningKey;
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    PATIENCE, Server, TestDatabase,
    browser::{
        Browser, add, add_machine, audit, done, invite, person, refused, set_access, set_up,
    },
    worker::{FakeWorker, add_host, create_code},
};
use swarm_protocol::{
    PROTOCOL_VERSION,
    v1::{
        Backend, HostSetups, NetworkKind, Sandbox, SandboxReport, SandboxReports, Sandboxes, Setup,
        SetupResult, SetupState, sandbox::Wanted, sandbox_report::Status, setup_state::State,
        worker_message::Body,
    },
};
use tokio::time::timeout;

/// Stands for something in a script that nobody else may read.
const SECRET: &str = "word-in-the-script";

struct Place {
    database: TestDatabase,
    server: Server,
    alex: Browser,
    riley: Browser,
    host: String,
    key: SigningKey,
}

impl Place {
    /// With a host whose worker speaks this version.
    async fn new(version: u32) -> (Self, FakeWorker) {
        let (database, server, alex) = set_up().await;
        let (_, riley) = invite(&server, &alex, "riley").await;
        let host = add_host(&alex, "Tower").await;
        let code = create_code(&alex, &host).await;
        let place = Self {
            key: SigningKey::from_bytes(&[7; 32]),
            database,
            server,
            alex,
            riley,
            host,
        };
        let worker = place.connect(version, &code).await;
        (place, worker)
    }

    async fn connect(&self, version: u32, code: &str) -> FakeWorker {
        self.connect_with(version, code, "").await
    }

    /// As if the host's Docker had known holes.
    async fn connect_with(&self, version: u32, code: &str, root_warning: &str) -> FakeWorker {
        let mut worker = FakeWorker::connect(&self.server).await;
        let mut hello = worker.hello(&self.key, code);
        hello.protocol_version = version;
        hello.backends = vec![Backend {
            name: "docker".into(),
            label: "Docker".into(),
            systems: vec!["linux".into()],
            containers: true,
            networks: vec![NetworkKind::Normal.into(), NetworkKind::Proxy.into()],
            root_warning: root_warning.into(),
            ..Default::default()
        }];
        assert_eq!(worker.introduce(hello).await, Ok(()));
        worker
    }

    /// A machine that Riley may use. Returns its settings path.
    async fn machine(&self, name: &str, network: &str, script: &str) -> String {
        let machine = add_machine(&self.alex, &self.host, name, "linux").await;
        let riley = person(&self.alex, "riley").await;
        set_access(&self.alex, &machine, &riley, true).await;
        self.choose(&machine, "debian:13", script).await;
        let network = json!({ "network": { "network": network } });
        done(self.alex.patch(&machine, network).await).await;
        machine
    }

    async fn choose(&self, machine: &str, image: &str, script: &str) {
        let change = json!({ "sandboxes": {
            "backend": "docker", "image": image, "script": script, "cpuMillis": 500, "memoryMb": 128
        } });
        done(self.alex.patch(machine, change).await).await;
    }

    async fn shown(&self, machine: &str) -> Value {
        self.alex.json(machine).await["setup"].take()
    }

    /// Waits until the machine's page shows this.
    async fn shows(&self, machine: &str, expected: impl Fn(&Value) -> bool) -> Value {
        let shown = self.alex.wait_for(machine, |one| expected(&one["setup"]));
        shown.await["setup"].take()
    }
}

/// Reads lists until one is as expected.
async fn list_with(worker: &mut FakeWorker, expected: impl Fn(&Sandboxes) -> bool) -> Sandboxes {
    let read = async {
        loop {
            let list = worker.list().await;
            if expected(&list) {
                return list;
            }
        }
    };
    timeout(PATIENCE, read).await.unwrap()
}

fn setups(list: &Sandboxes) -> &[Setup] {
    list.setups.as_ref().map_or(&[], |all| &all.setups)
}

/// The one with this script, once it is on the list.
async fn setup_with(worker: &mut FakeWorker, script: &str) -> Setup {
    let fits = |one: &&Setup| one.script == format!("{script}\n") && !one.only_keep;
    let list = list_with(worker, |list| setups(list).iter().any(|one| fits(&one))).await;
    setups(&list).iter().find(fits).unwrap().clone()
}

fn state(setup: &Setup, state: State) -> SetupState {
    let has_result = state == State::Ready;
    SetupState {
        sha256: setup.sha256.clone(),
        state: state.into(),
        asked: setup.asked,
        result: has_result.then(|| SetupResult {
            asked: setup.asked,
            made_at: 1_700_000_000,
            seconds: 170,
            size_bytes: 1_900_000_000,
            missing: vec!["git".into(), "<b>".into()],
        }),
        ..Default::default()
    }
}

async fn tell(worker: &mut FakeWorker, states: Vec<SetupState>) {
    let told = HostSetups {
        states,
        disk_bytes: 2_000_000_000,
    };
    worker.send(Body::Setups(told)).await;
}

#[tokio::test]
async fn a_machine_has_its_image_prepared_and_falls_back_if_that_fails() {
    let (place, mut worker) = Place::new(PROTOCOL_VERSION).await;
    let first = format!("echo {SECRET}");
    let machine = place.machine("Workshop", "normal", &first).await;

    // The host hears of it without any sandbox.
    let one = setup_with(&mut worker, &first).await;
    assert_eq!(
        (one.backend.as_str(), one.image.as_str()),
        ("docker", "debian:13")
    );
    assert_eq!((one.network(), one.asked), (NetworkKind::Normal, 0));
    assert_eq!(place.shown(&machine).await["progress"], Value::Null);

    let id = machine.rsplit('/').next().unwrap();
    let list = format!("/machines/{id}/sandboxes");
    let sandbox = add(&place.riley, &list, json!({ "name": "One" })).await;
    let sandbox = format!("/sandboxes/{}", sandbox.rsplit('/').next().unwrap());
    let own = |list: &Sandboxes| -> Option<Sandbox> { list.sandboxes.first().cloned() };
    let list = list_with(&mut worker, |list| own(list).is_some()).await;
    let made = own(&list).unwrap();
    assert_eq!(made.setup.as_ref(), Some(&one.sha256));
    assert_eq!(list.machines[0].earlier_setup, None);

    // What the script said is for administrators only, as plain text.
    let failed = SetupState {
        problem: "The script ended with 1.".into(),
        output: format!("\u{1b}[1m{SECRET}\0 is wrong"),
        ..state(&one, State::Failed)
    };
    tell(&mut worker, vec![failed]).await;
    let shown = place
        .shows(&machine, |one| one["progress"]["state"] == "failed")
        .await;
    assert_eq!(shown["progress"]["output"], format!("[1m{SECRET} is wrong"));
    assert_eq!(shown["progress"]["problem"], "The script ended with 1.");
    assert_eq!(shown["usesEarlier"], false);
    for path in [
        "/machines".to_owned(),
        format!("/machines/{id}"),
        sandbox.clone(),
    ] {
        let text = place.riley.json(&path).await.to_string();
        assert!(!text.contains(SECRET), "{path}: {text}");
    }
    refused(place.riley.get(&machine).await, StatusCode::FORBIDDEN).await;
    // The list of hosts doesn't need it either.
    assert!(!place.alex.json("/hosts").await.to_string().contains(SECRET));

    // The sandbox that waits gets the next script, because it isn't made yet.
    place.choose(&machine, "debian:13", "true").await;
    let two = setup_with(&mut worker, "true").await;
    assert_ne!(one.sha256, two.sha256);
    let list = list_with(&mut worker, |list| {
        own(list).unwrap().setup.as_ref() == Some(&two.sha256)
    });
    // One that never worked isn't kept.
    assert_eq!(setups(&list.await).len(), 1);
}

#[tokio::test]
async fn the_last_one_that_worked_stays_until_the_next_one_does() {
    let (place, mut worker) = Place::new(PROTOCOL_VERSION).await;
    let machine = place.machine("Workshop", "normal", "echo 1").await;
    let one = setup_with(&mut worker, "echo 1").await;
    tell(&mut worker, vec![state(&one, State::Ready)]).await;
    let shown = place
        .shows(&machine, |one| one["progress"]["state"] == "ready")
        .await;
    assert_eq!(shown["progress"]["seconds"], 170);
    assert_eq!(shown["progress"]["sizeBytes"], 1_900_000_000);
    assert_eq!(shown["progress"]["madeAt"], "2023-11-14T22:13:20Z");
    // Only what the page can explain.
    assert_eq!(shown["progress"]["missing"], json!(["git"]));
    assert_eq!(
        place.alex.json(&place.host).await["setupsBytes"],
        2_000_000_000
    );

    place.choose(&machine, "debian:13", "echo 2").await;
    let two = setup_with(&mut worker, "echo 2").await;
    let kept = |list: &Sandboxes| {
        let earlier = setups(list)
            .iter()
            .any(|it| it.sha256 == one.sha256 && it.only_keep);
        earlier && list.machines[0].earlier_setup.as_ref() == Some(&one.sha256)
    };
    place.choose(&machine, "debian:13", "echo 3").await;
    // The second never worked, so the first is still the one to go back to.
    let list = list_with(&mut worker, |list| {
        kept(list) && setups(list)[0].script == "echo 3\n"
    });
    let list = list.await;
    assert_eq!(setups(&list).len(), 2);
    assert!(setups(&list).iter().all(|it| it.sha256 != two.sha256));

    let three = setups(&list)[0].clone();
    tell(
        &mut worker,
        vec![state(&three, State::Failed), state(&one, State::Ready)],
    )
    .await;
    place
        .shows(&machine, |one| one["usesEarlier"] == true)
        .await;

    // Whoever gets a sandbox now hears that it has the earlier tools.
    let id = machine.rsplit('/').next().unwrap();
    let list = format!("/machines/{id}/sandboxes");
    done(place.riley.post(&list, json!({ "name": "One" })).await).await;
    let has_one = |list: &Sandboxes| !list.sandboxes.is_empty();
    let sandbox = list_with(&mut worker, has_one).await.sandboxes[0].clone();
    let report = SandboxReport {
        id: sandbox.id.clone(),
        status: Status::Running.into(),
        earlier_setup: true,
        ..Default::default()
    };
    worker
        .send(Body::SandboxReports(SandboxReports {
            reports: vec![report],
            ..Default::default()
        }))
        .await;
    let path = format!("/sandboxes/{}", sandbox.id);
    let shown = place
        .riley
        .wait_for(&path, |one| one["state"] == "running")
        .await;
    assert_eq!(shown["earlierSetup"], true);

    // Alex has it run again. What the host still says about the attempt before doesn't count.
    let again = format!("{machine}/setup");
    refused(
        place.riley.post(&again, Value::Null).await,
        StatusCode::FORBIDDEN,
    )
    .await;
    done(place.alex.post(&again, Value::Null).await).await;
    done(place.alex.post(&again, Value::Null).await).await;
    let list = list_with(&mut worker, |list| setups(list)[0].asked > 0).await;
    let asked = setups(&list)[0].clone();
    tell(&mut worker, vec![state(&three, State::Failed)]).await;
    tell(&mut worker, vec![state(&asked, State::Running)]).await;
    place
        .shows(&machine, |one| one["progress"]["state"] == "running")
        .await;
    tell(&mut worker, vec![state(&asked, State::Ready)]).await;
    // Now nothing needs the first any more.
    list_with(&mut worker, |list| {
        setups(list).len() == 1 && list.machines[0].earlier_setup.is_none()
    })
    .await;
    assert_eq!(place.shown(&machine).await["usesEarlier"], false);

    // Once it is made, a sandbox stays as it is.
    place.choose(&machine, "debian:13", "echo 4").await;
    let four = setup_with(&mut worker, "echo 4").await;
    let setup = place
        .database
        .text("SELECT encode(setup, 'hex') FROM sandboxes")
        .await;
    assert_ne!(setup, hex(&four.sha256));

    // The log says that the script changed, but not to what.
    let events = audit(&place.alex).await;
    let changed: Vec<_> = events
        .iter()
        .filter(|event| event[1] == "Changed how a machine runs sandboxes")
        .map(|event| event[3].as_str())
        .collect();
    assert_eq!(
        changed,
        [
            "Docker, debian:13, 0.5 CPU, 128 MB, with another script. Was Off",
            "Another script for its image",
            "Another script for its image",
            "Prepares its image again",
            "Another script for its image",
        ]
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test]
async fn machines_share_what_is_the_same_with_the_stricter_network() {
    let (place, mut worker) = Place::new(PROTOCOL_VERSION).await;
    let one = place.machine("One", "normal", "true").await;
    // Browsers send lines like this.
    place.machine("Two", "proxy", "true\r\n\r\n").await;
    let both = list_with(&mut worker, |list| {
        setups(list)
            .iter()
            .any(|one| one.network() == NetworkKind::Proxy && !one.only_keep)
    });
    let both = both.await;
    assert_eq!(setups(&both).len(), 1);

    // Without a script, the host still looks whether the image is there.
    place.choose(&one, "alpine:3.20", "").await;
    let list = list_with(&mut worker, |list| setups(list).len() == 2).await;
    let plain = setups(&list)
        .iter()
        .find(|one| one.script.is_empty())
        .unwrap();
    assert_eq!(plain.image, "alpine:3.20");
    let id = one.rsplit('/').next().unwrap();
    let path = format!("/machines/{id}/sandboxes");
    done(place.riley.post(&path, json!({ "name": "One" })).await).await;
    let has_one = |list: &Sandboxes| !list.sandboxes.is_empty();
    let list = list_with(&mut worker, has_one).await;
    assert_eq!(
        (list.sandboxes[0].setup.as_ref(), &*list.sandboxes[0].image),
        (None, "alpine:3.20")
    );

    // A host only speaks for what its own machines use.
    let foreign = Setup {
        sha256: vec![1; 32],
        ..Default::default()
    };
    tell(
        &mut worker,
        vec![state(&foreign, State::Ready), state(plain, State::Ready)],
    )
    .await;
    place
        .shows(&one, |one| one["progress"]["state"] == "ready")
        .await;
    assert_eq!(place.database.count("host_setups").await, "1");

    // Nothing is left of a machine that is gone.
    done(place.alex.delete(&one).await).await;
    assert_eq!(place.database.count("host_setups").await, "0");
}

/// The script is root there anyway, and what it adds has to work without root too.
#[tokio::test]
async fn an_older_docker_prepares_images_although_agents_are_not_root() {
    let (place, _) = Place::new(PROTOCOL_VERSION).await;
    let warning = "This host has Docker 28.1.1, which has known security holes.";
    let mut worker = place.connect_with(PROTOCOL_VERSION, "", warning).await;
    let machine = place.machine("Workshop", "normal", "true").await;
    let settings = place.alex.json(&machine).await;
    assert_eq!(settings["root"], "auto");
    let setup = setup_with(&mut worker, "true").await;
    let list = format!(
        "/machines/{}/sandboxes",
        machine.rsplit('/').next().unwrap()
    );
    done(place.riley.post(&list, json!({ "name": "One" })).await).await;
    let has_one = |list: &Sandboxes| !list.sandboxes.is_empty();
    let first = list_with(&mut worker, has_one).await.sandboxes.remove(0);
    assert_eq!(
        (first.root, first.setup),
        (false, Some(setup.sha256.clone()))
    );

    // Only if an administrator wants that.
    done(place.alex.patch(&machine, json!({ "root": "on" })).await).await;
    done(place.riley.post(&list, json!({ "name": "Two" })).await).await;
    let of_two = |one: &Sandbox| one.id != first.id;
    let has_two = |list: &Sandboxes| list.sandboxes.iter().any(of_two);
    let list = list_with(&mut worker, has_two).await;
    let second = list.sandboxes.into_iter().find(of_two).unwrap();
    assert_eq!((second.root, second.setup), (true, Some(setup.sha256)));
}

#[tokio::test]
async fn an_older_worker_never_makes_a_sandbox_without_the_script() {
    let (place, mut worker) = Place::new(46).await;
    let machine = place.machine("Workshop", "normal", "true").await;
    assert_eq!(place.shown(&machine).await["needsUpdate"], true);
    let id = machine.rsplit('/').next().unwrap();
    let list = format!("/machines/{id}/sandboxes");
    let new = json!({ "name": "One" });
    let reason = refused(
        place.riley.post(&list, new.clone()).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert!(reason.contains("too old to prepare the image"), "{reason}");

    // Without the script, it can.
    place.choose(&machine, "debian:13", "").await;
    done(place.riley.post(&list, new).await).await;
    let has_one = |list: &Sandboxes| !list.sandboxes.is_empty();
    list_with(&mut worker, has_one).await;
    // Nor if the script comes before the sandbox was made.
    place.choose(&machine, "debian:13", "true").await;
    list_with(&mut worker, |list| {
        has_one(list) && list.sandboxes[0].wanted() == Wanted::Stopped
    })
    .await;
    // It goes on once the worker is new enough.
    let mut worker = place.connect(PROTOCOL_VERSION, "").await;
    list_with(&mut worker, |list| {
        has_one(list) && list.sandboxes[0].wanted() == Wanted::Running
    })
    .await;
}

#[tokio::test]
async fn the_page_knows_the_standard_setup() {
    let (place, _worker) = Place::new(PROTOCOL_VERSION).await;
    let machine = place.machine("Workshop", "normal", "true").await;
    let standard = place.shown(&machine).await["standard"].take();
    assert_eq!(standard["image"], "debian:13");
    let script = standard["script"].as_str().unwrap();
    place.choose(&machine, "debian:13", script).await;
    let shown = place.shown(&machine).await;
    assert_eq!(
        (&shown["script"], &shown["standardChanged"]),
        (&standard["script"], &json!(false))
    );

    // As after an update that brought another one.
    let older = "UPDATE machines SET script = 'true', script_standard = sha256('older')";
    place.database.run(older).await;
    assert_eq!(place.shown(&machine).await["standardChanged"], true);
    let keep = format!("{machine}/setup/keep");
    done(place.alex.post(&keep, json!({})).await).await;
    let shown = place.shown(&machine).await;
    assert_eq!(
        (&shown["script"], &shown["standardChanged"]),
        (&json!("true"), &json!(false))
    );

    // Older pages and devices don't know of scripts, and leave it alone.
    let change = json!({ "sandboxes": {
        "backend": "docker", "image": "debian:13", "cpuMillis": 600, "memoryMb": 128
    } });
    done(place.alex.patch(&machine, change).await).await;
    assert_eq!(place.shown(&machine).await["script"], "true");

    let long = json!({ "sandboxes": {
        "backend": "docker", "image": "debian:13", "script": "x".repeat(64 * 1024 + 1),
        "cpuMillis": 600, "memoryMb": 128
    } });
    let reason = refused(
        place.alex.patch(&machine, long).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(reason.contains("too long"), "{reason}");
}
