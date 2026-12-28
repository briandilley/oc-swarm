//! Newer versions of OpenCode than the one that the server came with, with a stand-in for npm.

mod support;

use std::time::Duration;

use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{Browser, done, invite, refused, set_up},
    building::{self, Building, label, write_program},
    programs,
    registry::{self, PUBLISHED, Registry, tested},
};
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
