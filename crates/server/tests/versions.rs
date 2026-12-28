//! Newer versions of OpenCode than the one that the server came with, with a stand-in for npm.

mod support;

use std::time::Duration;

use ed25519_dalek::SigningKey;
use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use sqlx::PgConnection;
use support::{
    Server, TestDatabase,
    browser::{Browser, done, invite, refused, set_up},
    building::{self, Building, label, write_program},
    programs,
    registry::{self, PUBLISHED, Registry, tested},
    worker::{FakeWorker, add_host, create_code},
};
use swarm_protocol::v1::{HostPrograms, ProgramState, program_state::State, worker_message::Body};
use tempfile::TempDir;
use tokio::time::sleep;
use uuid::Uuid;

const NEXT: &str = "98.0.0";
const AFTER: &str = "99.0.0";

struct Place {
    database: TestDatabase,
    server: Server,
    alex: Browser,
    registry: Registry,
    builder: Building,
    /// With the program that the server comes with.
    folder: TempDir,
}

impl Place {
    /// A server that could look every second, but was never told to.
    async fn new() -> Self {
        let (database, server, alex) = set_up().await;
        let registry = Registry::start().await;
        registry.publish("latest", &tested());
        let mut place = Self {
            database,
            server,
            alex,
            registry,
            builder: Building::start(),
            folder: TempDir::new().unwrap(),
        };
        place.updated(&label(&tested(), &[], &"a".repeat(64))).await;
        place
    }

    /// As after an update of the swarm, with a program that has this label. Returns its checksum.
    async fn updated(&mut self, label: &str) -> String {
        let own = write_program(&self.folder.path().join("own.gz"), label);
        self.builder.fits(label);
        self.start_again().await;
        own
    }

    async fn start_again(&mut self) {
        let own = self.folder.path().join("own.gz");
        let settings = [
            (registry::SETTING.into(), self.registry.setting.clone()),
            (building::SETTING.into(), self.builder.setting()),
            (programs::SETTING.into(), own.to_str().unwrap().into()),
            ("SWARM_TEST_VERSION_LOOKS".into(), "1".into()),
        ];
        self.server.process.kill().await.unwrap();
        self.server.start_again(&self.database, &settings).await;
    }

    async fn newer(&self) -> Value {
        self.alex.json("/programs").await["newer"].take()
    }

    async fn looks(&self) -> Value {
        done(self.alex.post("/programs/look", Value::Null).await).await;
        self.newer().await
    }

    async fn set_looking(&self, looks: bool) {
        let body = json!({ "looks": looks });
        done(self.alex.send(Method::PUT, "/programs/looking", body).await).await;
    }

    async fn tries(&self, version: &str) -> Response {
        let body = json!({ "version": version });
        self.alex.post("/programs/try", body).await
    }

    /// Waits until the last try has ended, and returns how.
    async fn ended(&self, version: &str) -> Value {
        let ended = |all: &Value| {
            let tries = &all["tries"];
            tries["running"].is_null() && tries["last"]["version"] == version
        };
        let mut shown = self.alex.wait_for("/programs", ended).await;
        shown["tries"]["last"].take()
    }

    /// Waits until the builder is at this part.
    async fn is_at(&self, part: &str) -> Value {
        let is = |all: &Value| {
            let parts = all["tries"]["running"]["parts"].as_array();
            let mut parts = parts.into_iter().flatten();
            parts.any(|one| *one == json!({ "part": part, "state": "running" }))
        };
        let mut shown = self.alex.wait_for("/programs", is).await;
        shown["tries"]["running"].take()
    }

    async fn audit(&self) -> String {
        self.alex.json("/audit").await.to_string()
    }
}

#[tokio::test]
async fn an_administrator_looks_for_a_new_release() {
    let place = Place::new().await;
    let shown = place.newer().await;
    assert_eq!(shown["tested"], tested());
    assert_eq!(shown["looks"], false);
    assert_eq!(shown["lookedAt"], Value::Null);
    assert_eq!(shown["newest"], Value::Null);

    // The newest one is the one that we have, which only takes one small answer.
    let shown = place.looks().await;
    assert!(shown["lookedAt"].is_string(), "{shown}");
    assert_eq!(shown["newest"], Value::Null);
    assert_eq!(place.registry.asked().len(), 1);

    // Development versions don't count, whatever their number.
    place.registry.publish("dev", &format!("{AFTER}-dev-1"));
    assert_eq!(place.looks().await["newest"], Value::Null);
    place.registry.publish("latest", NEXT);
    let newest = json!({ "version": NEXT, "publishedAt": PUBLISHED, "fitsClaude": true });
    assert_eq!(place.looks().await["newest"], newest);

    // Only a version that is new here needs more than one small answer.
    place.registry.asked();
    assert_eq!(place.looks().await["newest"], newest);
    assert_eq!(place.registry.asked().len(), 1);
    let other = json!("0.0.1");
    place.registry.publish_for("latest", AFTER, &other, AFTER);
    let shown = place.looks().await;
    assert_eq!(shown["newest"]["version"], AFTER);
    assert_eq!(shown["newest"]["fitsClaude"], false);

    // It was taken back.
    place.registry.publish("latest", &tested());
    assert_eq!(place.looks().await["newest"], Value::Null);
}

#[tokio::test]
async fn without_an_answer_the_page_keeps_what_it_knew() {
    let place = Place::new().await;
    place.registry.publish("latest", NEXT);
    let before = place.looks().await;
    assert_eq!(before["problem"], "");
    place.registry.set_down(true);
    let shown = place.looks().await;
    let problem = shown["problem"].as_str().unwrap();
    assert!(problem.contains("Try again later."), "{problem}");
    assert_eq!(shown["newest"], before["newest"]);
    assert_eq!(shown["lookedAt"], before["lookedAt"]);
    place.registry.set_down(false);
    assert_eq!(place.looks().await["problem"], "");

    // Signed for another version, as if someone had changed it.
    let claude = json!("0.0.1");
    place.registry.publish_for("latest", AFTER, &claude, NEXT);
    let shown = place.looks().await;
    let problem = shown["problem"].as_str().unwrap();
    assert!(problem.contains("npm's signature"), "{problem}");
    assert_eq!(shown["newest"]["version"], NEXT);
}

#[tokio::test]
async fn it_only_looks_by_itself_once_someone_turned_that_on() {
    let mut place = Place::new().await;
    place.registry.publish("latest", NEXT);
    // It had the chance several times.
    sleep(Duration::from_secs(4)).await;
    assert_eq!(place.registry.asked(), Vec::<String>::new());

    place.set_looking(true).await;
    let found = |all: &Value| all["newer"]["newest"]["version"] == NEXT;
    place.alex.wait_for("/programs", found).await;
    place.registry.asked();
    // Not again on the same day, also after a restart.
    place.start_again().await;
    sleep(Duration::from_secs(4)).await;
    assert_eq!(place.registry.asked(), Vec::<String>::new());
    let yesterday = "UPDATE installation SET looked_at = now() - interval '25 hours'";
    place.database.run(yesterday).await;
    let asked = async {
        while place.registry.asked().is_empty() {
            sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(support::PATIENCE, asked)
        .await
        .unwrap();

    place.set_looking(false).await;
    place.database.run(yesterday).await;
    place.registry.asked();
    sleep(Duration::from_secs(4)).await;
    assert_eq!(place.registry.asked(), Vec::<String>::new());
    let events = place.audit().await;
    for one in ["Turned on looking", "Turned off looking"] {
        assert_eq!(events.matches(one).count(), 1, "{events}");
    }
}

#[tokio::test]
async fn riley_cant_look() {
    let place = Place::new().await;
    let (_, riley) = invite(&place.server, &place.alex, "riley").await;
    let looking = json!({ "looks": true });
    for answer in [
        riley.get("/programs").await,
        riley.post("/programs/look", Value::Null).await,
        riley
            .post("/programs/try", json!({ "version": NEXT }))
            .await,
        riley
            .delete(&format!("/programs/try/{}", Uuid::new_v4()))
            .await,
        riley
            .send(Method::PUT, "/programs/looking", looking.clone())
            .await,
    ] {
        refused(answer, StatusCode::FORBIDDEN).await;
    }
    let by_device = riley.by_device("/programs/look", Value::Null).await;
    assert_eq!(by_device.status(), StatusCode::NOT_FOUND);
    assert_eq!(place.registry.asked(), Vec::<String>::new());
    assert_eq!(place.newer().await["looks"], false);
}

const PROGRAMS: &str = "SELECT coalesce(string_agg(encode(sha256, 'hex') || ' ' || tested || ' ' ||
    own || ' ' || array_to_string(failing_plans, ','), ';'), '') FROM agent_programs WHERE NOT own";

#[tokio::test]
async fn a_version_that_passes_waits_for_someone_to_choose_it() {
    let place = Place::new().await;
    place.registry.publish("latest", NEXT);
    let sum = place.builder.hands_in(NEXT, &tested());
    place.builder.does(json!({ "hold": "sandbox" }));
    done(place.tries(NEXT).await).await;
    let running = place.is_at("sandbox").await;
    assert_eq!(running["version"], NEXT);
    assert_eq!(running["by"], "alex");
    let states = running["parts"].as_array().unwrap().iter();
    let states: Vec<_> = states.map(|one| one["state"].as_str().unwrap()).collect();
    let expected = [
        "passed", "passed", "passed", "running", "waiting", "waiting", "waiting",
    ];
    assert_eq!(states, expected);
    // One at a time.
    refused(place.tries(NEXT).await, StatusCode::CONFLICT).await;

    place.builder.does(json!({}));
    let last = place.ended(NEXT).await;
    assert_eq!(last["state"], "passed", "{last}");
    assert_eq!(last["program"], sum.as_str());
    let programs = place.database.text(PROGRAMS).await;
    assert_eq!(programs, format!("{sum} false false "));
    let events = place.audit().await;
    assert!(events.contains("It passed the check"), "{events}");
    // It isn't offered as the one of this server.
    let shown = place.alex.json("/programs").await;
    assert_eq!(shown["openCode"], tested());

    // Another one takes its place, because no host has it.
    place.registry.publish("latest", AFTER);
    let next = place.builder.hands_in(AFTER, &tested());
    done(place.tries(AFTER).await).await;
    assert_eq!(place.ended(AFTER).await["program"], next.as_str());
    let programs = place.database.text(PROGRAMS).await;
    assert_eq!(programs, format!("{next} false false "));
}

#[tokio::test]
async fn a_passed_version_is_still_there_after_a_restart() {
    let mut place = Place::new().await;
    place.registry.publish("latest", NEXT);
    let sum = place.builder.hands_in(NEXT, &tested());
    done(place.tries(NEXT).await).await;
    place.ended(NEXT).await;
    place.start_again().await;
    assert_eq!(place.ended(NEXT).await["program"], sum.as_str());
}

#[tokio::test]
async fn only_a_failure_about_plans_leaves_a_choice() {
    let place = Place::new().await;
    place.registry.publish("latest", NEXT);
    let sum = place.builder.hands_in(NEXT, &tested());
    let both = json!({ "failed": ["claude", "chatgpt"] });
    for (does, plans) in [
        (json!({ "failed": ["claude"] }), "claude"),
        (both, "claude,chatgpt"),
    ] {
        place.builder.does(does);
        done(place.tries(NEXT).await).await;
        let last = place.ended(NEXT).await;
        assert_eq!(last["program"], sum.as_str());
        let programs = place.database.text(PROGRAMS).await;
        assert_eq!(programs, format!("{sum} false false {plans}"));
        // So that the next one is another try.
        place.database.run("DELETE FROM tried_versions").await;
    }
    let events = place.audit().await;
    let said = "It passed, but not with these plans: claude, chatgpt";
    assert!(events.contains(said), "{events}");
    place
        .database
        .run("DELETE FROM agent_programs WHERE NOT own")
        .await;

    // With anything else, nobody can have it, also if a plan failed too.
    for failed in ["packages", "fits", "basics", "sandbox", "back"] {
        place.builder.does(json!({ "failed": ["claude", failed] }));
        done(place.tries(NEXT).await).await;
        let last = place.ended(NEXT).await;
        assert_eq!(last["state"], "refused", "{failed}: {last}");
        assert_eq!(last["program"], Value::Null);
        let parts = last["parts"].as_array().unwrap();
        assert!(parts.contains(&json!({ "part": failed, "state": "failed" })));
        place.database.run("DELETE FROM tried_versions").await;
    }
    assert_eq!(place.database.text(PROGRAMS).await, "");
    let events = place.audit().await;
    assert_eq!(events.matches("It can't be used.").count(), 5, "{events}");
}

#[tokio::test]
async fn only_newer_releases_can_be_tried() {
    let place = Place::new().await;
    let is_ready = |all: &Value| all["tries"]["builder"] == "ready";
    place.alex.wait_for("/programs", is_ready).await;
    let own = tested();
    for (version, says) in [
        ("", "Enter the number of a release"),
        ("latest", "Enter the number of a release"),
        ("98.0.0-dev-1", "Enter the number of a release"),
        ("0.0.0", "Enter the number of a release"),
        ("../98.0.0", "Enter the number of a release"),
        (own.as_str(), "Enter a newer version"),
        ("1.0.0", "Enter a newer version"),
        (NEXT, "There is no OpenCode 98.0.0."),
    ] {
        let answer = place.tries(version).await;
        assert_eq!(answer.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let answer = answer.text().await.unwrap();
        assert!(answer.contains(says), "{version}: {answer}");
    }
    let claude = json!("0.0.1");
    place.registry.publish_for("latest", NEXT, &claude, NEXT);
    let answer = place.tries(NEXT).await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let answer = answer.text().await.unwrap();
    assert!(answer.contains("another Claude Code"), "{answer}");
    place.registry.set_down(true);
    assert_eq!(place.tries(NEXT).await.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(place.database.count("tried_versions").await, "0");
}

#[tokio::test]
async fn a_builder_that_starts_again_after_a_try_isnt_missing() {
    let place = Place::new().await;
    place.registry.publish("latest", NEXT);
    place.builder.hands_in(NEXT, &tested());
    place.builder.does(json!({ "hold": "back" }));
    done(place.tries(NEXT).await).await;
    place.is_at("back").await;
    place.builder.stays_away();
    place.builder.does(json!({}));
    place.ended(NEXT).await;
    let is_missing = |all: &Value| all["tries"]["builder"] == "missing";
    let shown = place.alex.wait_for("/programs", is_missing).await;
    assert_eq!(shown["tries"]["restarts"], true);

    // It should have been there long ago.
    let earlier = "UPDATE tried_versions SET ended_at = now() - interval '2 minutes'";
    place.database.run(earlier).await;
    let shown = place.alex.json("/programs").await;
    assert_eq!(shown["tries"]["builder"], "missing");
    assert_eq!(shown["tries"]["restarts"], false);
}

#[tokio::test]
async fn a_try_that_doesnt_end_says_nothing_about_the_version() {
    let mut place = Place::new().await;
    place.registry.publish("latest", NEXT);
    place.builder.hands_in(NEXT, &tested());
    place.builder.does(json!({ "hold": "fits" }));
    done(place.tries(NEXT).await).await;
    let running = place.is_at("fits").await;
    let other = format!("/programs/try/{}", Uuid::new_v4());
    refused(place.alex.delete(&other).await, StatusCode::CONFLICT).await;
    let this = format!("/programs/try/{}", running["id"].as_str().unwrap());
    done(place.alex.delete(&this).await).await;
    assert_eq!(place.ended(NEXT).await["state"], "stopped");
    refused(place.alex.delete(&this).await, StatusCode::CONFLICT).await;
    let events = place.audit().await;
    assert!(events.contains("Stopped trying a version"), "{events}");

    done(place.tries(NEXT).await).await;
    place.is_at("fits").await;
    place.start_again().await;
    let last = place.ended(NEXT).await;
    assert_eq!(last["state"], "unfinished");
    assert_eq!(last["problem"], "The server was restarted meanwhile.");
    assert_eq!(place.database.text(PROGRAMS).await, "");
}

/// Two hosts, and a server that came with a program. Both of them have that one.
struct Hosts {
    place: Place,
    attic: Host,
    garage: Host,
}

struct Host {
    id: String,
    key: SigningKey,
    worker: FakeWorker,
}

impl Host {
    async fn join(place: &Place, name: &str, key: u8) -> Self {
        let host = add_host(&place.alex, name).await;
        let code = create_code(&place.alex, &host).await;
        let key = SigningKey::from_bytes(&[key; 32]);
        let mut worker = FakeWorker::connect(&place.server).await;
        let hello = worker.hello(&key, &code);
        assert_eq!(worker.introduce(hello).await, Ok(()));
        let id = host.rsplit('/').next().unwrap().into();
        Self { id, key, worker }
    }

    async fn connect(&mut self, place: &Place) {
        self.worker = FakeWorker::connect(&place.server).await;
        let hello = self.worker.hello(&self.key, "");
        assert_eq!(self.worker.introduce(hello).await, Ok(()));
    }

    /// Says that these work here. Its worker came with something older.
    async fn has(&mut self, programs: &[&str]) {
        let state = |sum: &&str| ProgramState {
            sha256: bytes(sum),
            state: State::Ready.into(),
            ..Default::default()
        };
        let told = HostPrograms {
            own_label: label("1.0.0", &[], &"f".repeat(64)),
            own_sha256: vec![9; 32],
            only_own: false,
            states: programs.iter().map(state).collect(),
        };
        self.worker.send(Body::Programs(told)).await;
    }

    /// Reads lists until this program is on one, or isn't any more.
    async fn is_offered(&mut self, sum: &str, offered: bool) {
        let read = async {
            loop {
                let list = self.worker.wanted_programs().await;
                let programs = list.map(|list| list.programs).unwrap_or_default();
                if programs.iter().any(|one| one.sha256 == bytes(sum)) == offered {
                    return;
                }
            }
        };
        tokio::time::timeout(support::PATIENCE, read).await.unwrap();
    }
}

fn bytes(sum: &str) -> Vec<u8> {
    let byte = |at| u8::from_str_radix(&sum[at..at + 2], 16).unwrap();
    (0..sum.len()).step_by(2).map(byte).collect()
}

impl Hosts {
    async fn new() -> (Self, String) {
        let mut place = Place::new().await;
        let own = place.updated(&label(&tested(), &[], &"a".repeat(64))).await;
        let mut attic = Host::join(&place, "Attic", 1).await;
        let mut garage = Host::join(&place, "Garage", 2).await;
        attic.has(&[&own]).await;
        garage.has(&[&own]).await;
        let ready = |all: &Value| {
            let hosts = all["hosts"].as_array().unwrap();
            hosts.iter().all(|host| host["state"] == "ready")
        };
        place.alex.wait_for("/programs", ready).await;
        let hosts = Self {
            place,
            attic,
            garage,
        };
        done(hosts.choose(&own, None, &[]).await).await;
        (hosts, own)
    }

    async fn choose(&self, sum: &str, host: Option<&Host>, without: &[&str]) -> Response {
        let mark = self.place.alex.json("/programs").await["mark"].take();
        let hosts = host.map(|host| vec![&host.id]);
        let body = json!({ "program": sum, "hosts": hosts, "without": without, "mark": mark });
        self.place.alex.post("/programs/use", body).await
    }

    async fn goes_back(&self, host: &Host) -> Response {
        let mark = self.place.alex.json("/programs").await["mark"].take();
        let body = json!({ "hosts": [host.id], "mark": mark });
        self.place.alex.post("/programs/back", body).await
    }

    /// Attic, and then Garage, as administrators see them.
    async fn shown(&self) -> [Value; 2] {
        let mut shown = self.place.alex.json("/programs").await;
        let hosts: Vec<Value> = serde_json::from_value(shown["hosts"].take()).unwrap();
        hosts.try_into().unwrap()
    }

    /// Builds a version that passes, or only fails with these plans. Returns its checksum.
    async fn build(&self, version: &str, failed: &[&str]) -> String {
        self.place.registry.publish("latest", version);
        let sum = self.place.builder.hands_in(version, &self.tested().await);
        self.place.builder.does(json!({ "failed": failed }));
        self.place.database.run("DELETE FROM tried_versions").await;
        done(self.place.tries(version).await).await;
        assert_eq!(self.place.ended(version).await["program"], sum.as_str());
        sum
    }

    /// The version that the server came with.
    async fn tested(&self) -> String {
        let shown = self.place.alex.json("/programs").await;
        shown["openCode"].as_str().unwrap().into()
    }

    /// As after an update of the swarm.
    async fn update(&mut self, label: &str) -> String {
        let own = self.place.updated(label).await;
        self.attic.connect(&self.place).await;
        self.garage.connect(&self.place).await;
        own
    }
}

#[tokio::test]
async fn one_host_gets_it_first_and_goes_back() {
    let (mut hosts, own) = Hosts::new().await;
    let next = hosts.build(NEXT, &[]).await;
    // Passing alone brings it to nobody.
    hosts.garage.has(&[&own]).await;
    hosts.garage.is_offered(&next, false).await;
    done(hosts.choose(&next, Some(&hosts.garage), &[]).await).await;
    hosts.garage.is_offered(&next, true).await;
    hosts.attic.has(&[&own]).await;
    hosts.attic.is_offered(&next, false).await;

    let [attic, garage] = hosts.shown().await;
    assert_eq!(attic["untested"], Value::Null);
    assert_eq!(attic["openCode"], tested());
    let untested = &garage["untested"];
    assert_eq!(garage["openCode"], NEXT);
    assert!(untested["since"].is_string(), "{garage}");
    assert_eq!(untested["failingPlans"], json!([]));
    assert_eq!(untested["missesFixes"], false);
    assert_eq!(untested["canTakeOwn"], true);
    let listed = hosts.place.alex.json("/hosts").await;
    let named: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|host| &host["untestedOpenCode"])
        .collect();
    assert_eq!(named, [&Value::Null, &json!(NEXT)]);

    // The next one that nobody tested doesn't take the place of the tested one.
    hosts.garage.has(&[&own, &next]).await;
    let after = hosts.build(AFTER, &[]).await;
    done(hosts.choose(&after, Some(&hosts.garage), &[]).await).await;
    let [_, garage] = hosts.shown().await;
    assert_eq!(garage["openCode"], AFTER);
    assert_eq!(garage["goesBackTo"], tested());

    // Then all of them, and back on one.
    done(hosts.choose(&after, None, &[]).await).await;
    done(hosts.goes_back(&hosts.garage).await).await;
    let [attic, garage] = hosts.shown().await;
    assert_eq!(attic["openCode"], AFTER);
    assert_eq!(
        (&garage["openCode"], &garage["untested"]),
        (&json!(tested()), &Value::Null)
    );
    let events = hosts.place.audit().await;
    let own = tested();
    for said in [
        format!("From {own} to {NEXT}. Nobody tested it with the swarm"),
        format!("From {AFTER} to {own}"),
    ] {
        assert!(events.contains(&said), "{said}: {events}");
    }
}

#[tokio::test]
async fn going_back_to_an_older_tested_version_leaves_a_tried_one_alone() {
    let (mut hosts, own) = Hosts::new().await;
    let newer = label("97.0.0", &[&tested()], &"b".repeat(64));
    let newer = hosts.update(&newer).await;
    hosts.attic.has(&[&own, &newer]).await;
    hosts.garage.has(&[&own, &newer]).await;
    let ready = |all: &Value| {
        let hosts = all["hosts"].as_array().unwrap();
        hosts.iter().all(|host| host["state"] == "ready")
    };
    hosts.place.alex.wait_for("/programs", ready).await;
    done(hosts.choose(&newer, None, &[]).await).await;
    let next = hosts.build(NEXT, &[]).await;
    let before = hosts.place.alex.json("/programs").await["mark"].take();
    done(hosts.choose(&next, Some(&hosts.garage), &[]).await).await;
    let [attic, garage] = hosts.shown().await;
    assert_eq!(attic["goesBackTo"], tested());
    assert_eq!(garage["goesBackTo"], "97.0.0");

    // A page from before still has the button for all hosts.
    let all = json!({ "mark": before });
    let answer = hosts.place.alex.post("/programs/back", all).await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let wanted = hosts.place.database.text(WANTED).await;
    assert_eq!(wanted, format!("Attic {newer};Garage {next}"));

    done(hosts.goes_back(&hosts.attic).await).await;
    let wanted = hosts.place.database.text(WANTED).await;
    assert_eq!(wanted, format!("Attic {own};Garage {next}"));
    let [_, garage] = hosts.shown().await;
    assert_eq!(garage["openCode"], NEXT);
    assert_eq!(garage["goesBackTo"], "97.0.0");
}

#[tokio::test]
async fn nobody_stops_agents_with_a_plan_by_accident() {
    let (hosts, _) = Hosts::new().await;
    let next = hosts.build(NEXT, &["claude"]).await;
    for without in [&[][..], &["chatgpt"], &["claude", "chatgpt"]] {
        let answer = hosts.choose(&next, Some(&hosts.garage), without).await;
        assert_eq!(answer.status(), StatusCode::CONFLICT);
        let answer = answer.text().await.unwrap();
        assert!(answer.contains("these plans: Claude."), "{answer}");
    }
    assert_eq!(hosts.shown().await[1]["untested"], Value::Null);
    done(hosts.choose(&next, Some(&hosts.garage), &["claude"]).await).await;
    let [_, garage] = hosts.shown().await;
    assert_eq!(garage["untested"]["failingPlans"], json!(["claude"]));
    let events = hosts.place.audit().await;
    let said = "and it doesn't work with these plans: Claude";
    assert!(events.contains(said), "{events}");
}

#[tokio::test]
async fn after_an_update_of_the_swarm_a_host_keeps_it_until_someone_chooses() {
    let (mut hosts, _) = Hosts::new().await;
    let next = hosts.build(NEXT, &[]).await;
    done(hosts.choose(&next, Some(&hosts.garage), &[]).await).await;

    // The swarm was tested with something older. Nothing is built or changed by itself.
    let own = label("97.0.0", &[], &"b".repeat(64));
    let own = hosts.update(&own).await;
    hosts.garage.has(&[]).await;
    hosts.garage.is_offered(&next, true).await;
    let [_, garage] = hosts.shown().await;
    assert_eq!(garage["openCode"], NEXT);
    assert_eq!(garage["untested"]["missesFixes"], true);
    assert_eq!(garage["untested"]["canTakeOwn"], false);
    let shown = hosts.place.alex.json("/programs").await;
    assert_eq!(shown["tries"]["running"], Value::Null);
    assert_eq!(shown["tries"]["last"]["outdated"], true);

    // Others don't get the old build, and nobody tried the way to the older one.
    let answer = hosts.choose(&next, Some(&hosts.attic), &[]).await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let answer = answer.text().await.unwrap();
    assert!(answer.contains("Build and check it again"), "{answer}");
    let answer = hosts.choose(&own, Some(&hosts.garage), &[]).await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let answer = answer.text().await.unwrap();
    assert!(
        answer.contains("on these hosts") && answer.contains("Garage"),
        "{answer}"
    );
    done(hosts.choose(&own, None, &[]).await).await;
    let [attic, garage] = hosts.shown().await;
    assert_eq!(attic["openCode"], "97.0.0");
    assert_eq!(garage["openCode"], NEXT);

    // Building it again helps, because its check tries that way.
    let again = hosts.build(NEXT, &[]).await;
    assert_ne!(again, next);
    done(hosts.choose(&again, Some(&hosts.garage), &[]).await).await;
    let [_, garage] = hosts.shown().await;
    assert_eq!(garage["untested"]["missesFixes"], false);
    assert_eq!(garage["untested"]["canTakeOwn"], true);
    done(hosts.choose(&own, Some(&hosts.garage), &[]).await).await;
    assert_eq!(hosts.shown().await[1]["untested"], Value::Null);

    // With something newer in the swarm, there is nothing to build again.
    done(hosts.choose(&again, Some(&hosts.garage), &[]).await).await;
    let own = label(AFTER, &[], &"c".repeat(64));
    let own = hosts.update(&own).await;
    let [_, garage] = hosts.shown().await;
    assert_eq!(garage["untested"]["missesFixes"], true);
    assert_eq!(garage["untested"]["canTakeOwn"], true);
    done(hosts.choose(&own, None, &[]).await).await;
    assert_eq!(hosts.shown().await[1]["openCode"], AFTER);
}

impl Place {
    /// Has every change of this kind wait while a test holds the returned connection.
    async fn pause(&self, when: &str) -> PgConnection {
        let stop = format!(
            "CREATE FUNCTION pause() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN PERFORM pg_advisory_xact_lock(79); RETURN NULL; END $$;
             CREATE TRIGGER pause AFTER {when} FOR EACH ROW EXECUTE FUNCTION pause();"
        );
        self.database.run(&stop).await;
        self.database.hold("SELECT pg_advisory_xact_lock(79)").await
    }

    /// Waits until this many changes wait for others.
    async fn waiting(&self, count: &str) {
        let waiting = "SELECT count(*)::text FROM pg_stat_activity
            WHERE datname = current_database() AND wait_event_type = 'Lock'";
        let wait = async {
            while self.database.text(waiting).await != count {
                sleep(Duration::from_millis(50)).await;
            }
        };
        let waited = tokio::time::timeout(support::PATIENCE, wait).await;
        waited.expect("nothing waited for the other one");
    }
}

/// Whether the program that each host should run is there.
const WANTED: &str =
    "SELECT string_agg(h.name || ' ' || encode(p.sha256, 'hex'), ';' ORDER BY h.name)
    FROM hosts h LEFT JOIN agent_programs p ON p.sha256 = wanted_program";

#[tokio::test]
async fn a_program_stays_if_someone_chooses_it_while_another_try_ends() {
    let (hosts, own) = Hosts::new().await;
    let place = &hosts.place;
    let next = hosts.build(NEXT, &[]).await;
    place.registry.publish("latest", AFTER);
    let after = place.builder.hands_in(AFTER, &tested());
    place.builder.does(json!({ "hold": "back" }));
    done(place.tries(AFTER).await).await;
    place.is_at("back").await;
    // Counts also what is taken back, so a try that is saved again shows.
    let count = "CREATE SEQUENCE saves;
        CREATE FUNCTION note_save() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN PERFORM nextval('saves'); RETURN NULL; END $$;
        CREATE TRIGGER note_save AFTER UPDATE ON tried_versions FOR EACH ROW
            WHEN (OLD.state = 'running') EXECUTE FUNCTION note_save();";
    place.database.run(count).await;

    let held = place.pause("UPDATE OF wanted_program ON hosts").await;
    let choice = hosts.choose(&next, Some(&hosts.garage), &[]);
    let meanwhile = async {
        place.waiting("1").await;
        place.builder.does(json!({}));
        // The try has ended, and would forget the program.
        place.waiting("2").await;
        drop(held);
    };
    let (answer, ()) = tokio::join!(choice, meanwhile);
    done(answer).await;
    assert_eq!(place.ended(AFTER).await["program"], after.as_str());
    let wanted = place.database.text(WANTED).await;
    assert_eq!(wanted, format!("Attic {own};Garage {next}"));
    let saves = "SELECT last_value::text FROM saves";
    assert_eq!(place.database.text(saves).await, "1");
}

#[tokio::test]
async fn a_program_that_is_being_forgotten_cant_be_chosen() {
    let (hosts, own) = Hosts::new().await;
    let place = &hosts.place;
    let next = hosts.build(NEXT, &[]).await;
    place.registry.publish("latest", AFTER);
    place.builder.hands_in(AFTER, &tested());
    let held = place.pause("DELETE ON agent_programs").await;
    done(place.tries(AFTER).await).await;
    place.waiting("1").await;
    let choice = hosts.choose(&next, Some(&hosts.garage), &[]);
    let meanwhile = async {
        place.waiting("2").await;
        drop(held);
    };
    let (answer, ()) = tokio::join!(choice, meanwhile);
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let answer = answer.text().await.unwrap();
    assert!(answer.contains("Look at the page again"), "{answer}");
    let wanted = place.database.text(WANTED).await;
    assert_eq!(wanted, format!("Attic {own};Garage {own}"));
}

#[tokio::test]
async fn a_new_check_counts_for_further_hosts() {
    let (hosts, own) = Hosts::new().await;
    let next = hosts.build(NEXT, &[]).await;
    done(hosts.choose(&next, Some(&hosts.garage), &[]).await).await;

    // The same program again, and now a plan fails. The host that has it keeps it, and says so.
    assert_eq!(hosts.build(NEXT, &["claude"]).await, next);
    let [_, garage] = hosts.shown().await;
    assert_eq!(garage["openCode"], NEXT);
    assert_eq!(garage["untested"]["failingPlans"], json!(["claude"]));
    let answer = hosts.choose(&next, Some(&hosts.attic), &[]).await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let answer = answer.text().await.unwrap();
    assert!(answer.contains("these plans: Claude."), "{answer}");
    done(hosts.choose(&next, Some(&hosts.attic), &["claude"]).await).await;
    done(hosts.choose(&own, Some(&hosts.attic), &[]).await).await;

    // Then everything fails. Someone may still look at the page from before.
    hosts.place.builder.does(json!({ "failed": ["basics"] }));
    done(hosts.place.tries(NEXT).await).await;
    let refused = |all: &Value| all["tries"]["last"]["state"] == "refused";
    hosts.place.alex.wait_for("/programs", refused).await;
    let answer = hosts.choose(&next, Some(&hosts.attic), &["claude"]).await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let answer = answer.text().await.unwrap();
    assert!(answer.contains("failed its last check"), "{answer}");
    let [attic, garage] = hosts.shown().await;
    assert_eq!(
        (&attic["openCode"], &garage["openCode"]),
        (&json!(tested()), &json!(NEXT))
    );
}

#[tokio::test]
async fn what_the_database_refuses_ends_the_try() {
    let place = Place::new().await;
    place.registry.publish("latest", NEXT);
    // The server doesn't need this part of a label, and PostgreSQL can't store it.
    let mut label: Value =
        serde_json::from_str(&label(NEXT, &[&tested()], &"d".repeat(64))).unwrap();
    label["more"] = json!("\0");
    place.builder.hands_in_with(&label.to_string());
    done(place.tries(NEXT).await).await;
    let last = place.ended(NEXT).await;
    assert_eq!(last["state"], "unfinished", "{last}");
    assert_eq!(
        last["problem"],
        "The server couldn't save what came out. Its log says more."
    );
    assert_eq!(last["program"], Value::Null);
    assert_eq!(place.database.text(PROGRAMS).await, "");
}

#[tokio::test]
async fn the_same_program_counts_again_once_it_was_built_after_an_update() {
    let (mut hosts, _) = Hosts::new().await;
    let next = hosts.build(NEXT, &[]).await;
    done(hosts.choose(&next, Some(&hosts.garage), &[]).await).await;
    hosts.update(&label(&tested(), &[], &"b".repeat(64))).await;
    assert_eq!(hosts.shown().await[1]["untested"]["missesFixes"], true);
    assert_eq!(hosts.build(NEXT, &[]).await, next);
    assert_eq!(hosts.shown().await[1]["untested"]["missesFixes"], false);
    done(hosts.choose(&next, Some(&hosts.attic), &[]).await).await;
}
