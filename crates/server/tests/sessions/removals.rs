//! What sessions need can go at any moment, also while something changes in them.

use futures_util::future::join_all;
use reqwest::Response;

use super::*;
use crate::support::browser::invite;

const ROUNDS: usize = 8;

/// Someone who has three sessions on a machine.
struct Work<'a> {
    by: &'a Browser,
    sessions: Vec<String>,
}

impl<'a> Work<'a> {
    async fn start(by: &'a Browser, machine: &str, connection: &str) -> Self {
        let mut sessions = Vec::new();
        for _ in 0..3 {
            let new = json!({
                "machineId": id(machine), "aiConnectionId": connection,
                "model": "test-model", "text": "say: Hello"
            });
            let added = done(by.post("/sessions", new).await).await;
            sessions.push(format!("/sessions/{}", added["id"].as_str().unwrap()));
        }
        Self { by, sessions }
    }

    /// Removes something, while each of the sessions is stopped again and again. A stop holds its
    /// session, and has PostgreSQL look at all that the session needs.
    async fn keeps_stopping(&self, what: &str, removal: impl Future<Output = Response>) {
        let (over, removed) = watch::channel(false);
        let stops = join_all(self.sessions.iter().map(async |session| {
            while !*removed.borrow() {
                let answer = self.by.post(&format!("{session}/stop"), json!({})).await;
                // It may be gone by then, or its owner.
                let status = answer.status();
                assert!(!status.is_server_error(), "{what}: a stop got {status}");
            }
        }));
        let removal = async {
            sleep(Duration::from_millis(30)).await;
            let answer = removal.await;
            over.send(true).unwrap();
            answer
        };
        let (answer, _) = tokio::join!(removal, stops);
        let status = answer.status();
        let text = answer.text().await.unwrap();
        assert!(status.is_success(), "{what}: {status} {text}");
    }
}

async fn connect(by: &Browser, name: &str) -> String {
    let new = json!({
        "name": name, "provider": "compatible", "address": "https://model.test/v1", "key": KEY
    });
    let added = done(by.post("/ai-connections", new).await).await;
    added["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn an_ai_connection_can_go_while_its_agents_stop() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    for round in 0..ROUNDS {
        let connection = connect(riley, &format!("Work {round}")).await;
        let work = Work::start(riley, &place.home.machine, &connection).await;
        let path = format!("/ai-connections/{connection}");
        work.keeps_stopping("a connection", riley.delete(&path))
            .await;
    }
}

#[tokio::test]
async fn a_plan_can_be_signed_out_while_its_agents_stop() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let work = Work::start(riley, &place.home.machine, &place.connection).await;
    for round in 0..ROUNDS {
        // This needs a real service, and only the rows matter here.
        let plan = Uuid::new_v4();
        let insert = format!(
            "BEGIN;
             INSERT INTO ai_connections (id, owner_id, name, provider, agent_id)
                 SELECT '{plan}', owner_id, 'Plan {round}', 'chatgpt-plan', id FROM agents;
             INSERT INTO plans (id, login) VALUES ('{plan}', true);
             UPDATE sessions SET ai_connection_id = '{plan}';
             COMMIT"
        );
        place.home.database.run(&insert).await;
        let path = format!("/chatgpt-plans/{plan}");
        work.keeps_stopping("a plan", riley.delete(&path)).await;
    }
}

#[tokio::test]
async fn a_machine_and_its_host_can_go_while_its_agents_stop() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let holder = person(alex, "riley").await;
    for round in 0..ROUNDS {
        let name = format!("Machine {round}");
        let settings = add_machine(alex, &place.home.host, &name, "linux").await;
        place.home.use_image_for(&settings, IMAGE).await;
        set_access(alex, &settings, &holder, true).await;
        let work = Work::start(riley, &settings, &place.connection).await;
        work.keeps_stopping("a machine", alex.delete(&settings))
            .await;
    }
    let work = Work::start(riley, &place.home.machine, &place.connection).await;
    work.keeps_stopping("a host", alex.delete(&place.home.host))
        .await;
}

/// Otherwise they would still have access.
#[tokio::test]
async fn a_person_can_be_removed_while_their_agents_stop() {
    let place = Place::new().await;
    let alex = &place.home.alex;
    for round in 0..ROUNDS {
        let name = format!("riley{round}");
        let (path, riley) = invite(&place.home.server, alex, &name).await;
        set_access(alex, &place.home.settings, &path, true).await;
        let connection = connect(&riley, "Work").await;
        let work = Work::start(&riley, &place.home.machine, &connection).await;
        work.keeps_stopping("a person", alex.delete(&path)).await;
        let status = riley.get("/sessions").await.status();
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}
