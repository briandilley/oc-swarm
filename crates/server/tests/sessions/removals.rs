//! What sessions need can go at any moment, also while something changes in them.

use futures_util::future::join_all;
use reqwest::Response;

use super::{shared::Laptop, *};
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
             INSERT INTO ai_connections (id, owner_id, name, provider)
                 SELECT '{plan}', owner_id, 'Plan {round}', 'chatgpt-plan' FROM agents;
             INSERT INTO plan_logins (id, plan_id, agent_id, login)
                 SELECT gen_random_uuid(), '{plan}', id, true FROM agents;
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

/// The call needs its person and its session too. If it took them in another order than the removal, PostgreSQL
/// would end one of the two, and that could be the removal.
#[tokio::test]
async fn a_person_can_be_removed_while_their_agent_calls_a_shared_tool() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    laptop.share().await;
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let session = place.start("say: Hello").await;
        turn(&place, &session, 0).await;
        sessions.push(session);
    }
    // A removal takes them in this order.
    sessions.sort();
    let [calls, last] = &sessions[..] else {
        unreachable!()
    };

    let database = &place.home.database;
    let waits = async |what: &str, query: &str| {
        let waiting = format!(
            "SELECT count(*)::text FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock' AND ({query})"
        );
        let waits = async {
            while database.text(&waiting).await == "0" {
                sleep(Duration::from_millis(50)).await;
            }
        };
        let waited = timeout(Duration::from_secs(20), waits).await;
        waited.unwrap_or_else(|_| panic!("{what} never waited"));
    };
    let removes = async {
        // The call looks here last before it is added.
        let looks = "LOCK TABLE shared_approvals IN ACCESS EXCLUSIVE MODE";
        let looks = database.hold(looks).await;
        let work = "shared_browser_open: {}\nsay: Never said";
        place.prompt(calls, work).await;
        waits("the call", "query LIKE '%FROM shared_approvals%'").await;

        // Then the removal gets the call's session, and waits for the other one.
        let hold = format!(
            "SELECT 1 FROM sessions WHERE id = '{}' FOR UPDATE",
            id(last)
        );
        let held = database.hold(&hold).await;
        let path = person(alex, "riley").await;
        let removal = async {
            let answer = alex.delete(&path).await;
            (answer.status(), answer.text().await.unwrap())
        };
        let both = async {
            waits(
                "the removal",
                "query LIKE '%FROM sessions WHERE owner_id%FOR UPDATE%'",
            )
            .await;
            drop(looks);
            let adds = "query LIKE '%INSERT INTO shared_calls%' OR query LIKE '%FOR KEY SHARE%'";
            waits("adding the call", adds).await;
            // PostgreSQL looks once whether someone who waits holds up others, after a second. For the call that
            // is over then, so it would be the removal that finds out, and ends.
            sleep(Duration::from_secs(2)).await;
            drop(held);
        };
        tokio::join!(removal, both).0
    };
    // It stays in touch like OpenCode does, or nobody would call it.
    let stays = async {
        let next = json!({ "window": laptop.window, "running": [] });
        loop {
            laptop.post("/sharing/next", next.clone()).await;
            sleep(Duration::from_millis(100)).await;
        }
    };
    let (status, text) = tokio::select! {
        removed = removes => removed,
        () = stays => unreachable!(),
    };
    assert!(status.is_success(), "{status} {text}");
    let status = riley.get("/sessions").await.status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(database.count("shared_calls").await, "0");
}
