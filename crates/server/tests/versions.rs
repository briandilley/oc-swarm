//! Newer versions of OpenCode than the one that the server came with, with a stand-in for npm.

mod support;

use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{Browser, done, invite, refused, set_up},
    registry::{self, PUBLISHED, Registry, tested},
};
use tokio::time::sleep;

const NEXT: &str = "98.0.0";
const AFTER: &str = "99.0.0";

struct Place {
    database: TestDatabase,
    server: Server,
    alex: Browser,
    registry: Registry,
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
        };
        place.start_again().await;
        place
    }

    async fn start_again(&mut self) {
        let settings = [
            (registry::SETTING.into(), self.registry.setting.clone()),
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
