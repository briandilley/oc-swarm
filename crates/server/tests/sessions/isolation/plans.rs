//! What agents of a plan can write, next to a plan of someone else on the same host.

use super::*;
use crate::shared::results;

const NOT_IN_PLAN: &str = "There is no other agent with that number in your plan";

/// An approved plan of someone, and its two sessions.
struct Team<'a> {
    of: &'a Work,
    plan: String,
    sessions: Vec<String>,
}

impl<'a> Team<'a> {
    async fn new(place: &Place, person: &'a Work) -> Self {
        let (by, word) = (&person.browser, person.word);
        let task = |number: &str| {
            json!({
                "title": format!("{word} {number}"), "brief": format!("say: {word}"),
                "machineId": id(&place.home.machine), "sandboxId": person.ids["sandbox"],
                "aiConnectionId": person.ids["ai"], "model": "test-model",
            })
        };
        let new = json!({
            "id": Uuid::new_v4(), "chat": word, "tasks": [task("one"), task("two")],
        });
        let plan = done(person.laptop.post("/delegations", new).await).await;
        let plan = format!("/delegations/{}", plan["id"].as_str().unwrap());
        let approval = json!({ "version": 1, "hours": 1, "messages": 5 });
        done(by.post(&format!("{plan}/approve"), approval).await).await;
        let started = |plan: &Value| {
            let tasks = plan["tasks"].as_array().unwrap().iter();
            let sessions = tasks.filter_map(|task| task["session"]["id"].as_str());
            sessions
                .map(|id| format!("/sessions/{id}"))
                .collect::<Vec<_>>()
        };
        let shown = by.wait_for(&plan, |plan| started(plan).len() == 2).await;
        let sessions = started(&shown);
        for session in &sessions {
            let ends = |entries: &[Value]| !of(entries, "ended").is_empty();
            until_by(place, by, session, 0, ends).await;
        }
        Self {
            of: person,
            plan,
            sessions,
        }
    }

    /// Everything in a session so far.
    async fn entries(&self, place: &Place, session: usize) -> Vec<Value> {
        let all = |entries: &[Value]| !of(entries, "ready").is_empty();
        until_by(place, &self.of.browser, &self.sessions[session], 0, all).await
    }

    async fn sent(&self) -> Value {
        self.of.browser.json(&self.plan).await["messagesSent"].clone()
    }

    /// The prompts of both sessions, and how many messages the plan has counted.
    async fn heard(&self, place: &Place) -> (Vec<Value>, Value) {
        let mut all = Vec::new();
        for session in 0..2 {
            let entries = self.entries(place, session).await;
            all.extend(of(&entries, "prompt").into_iter().cloned());
        }
        (all, self.sent().await)
    }
}

#[tokio::test]
async fn agents_only_write_to_those_of_their_own_plan() {
    let two = Two::new().await;
    let place = &two.place;
    let (alexs, rileys) = tokio::join!(Team::new(place, &two.alex), Team::new(place, &two.riley));
    for (own, other) in [(&rileys, &alexs), (&alexs, &rileys)] {
        let (word, theirs) = (own.of.word, other.of.word);
        let before = other.heard(place).await;
        let after = last_number(&own.entries(place, 0).await);
        let read = last_number(&own.entries(place, 1).await);
        let send = |to: Value| {
            let input = json!({ "agent": to, "message": format!("say: From {word}") });
            format!("team_send: {input}")
        };
        // Numbers are all that an agent can say, and those are of its own plan. OpenCode itself
        // refuses the ID of a session.
        let steps = [
            "team_list: {}".to_owned(),
            send(json!(2)),
            send(json!(3)),
            send(json!(id(&other.sessions[1]))),
            "say: Done".to_owned(),
        ];
        let prompts = format!("{}/prompts", own.sessions[0]);
        let text = json!({ "text": steps.join("\n") });
        done(own.of.browser.post(&prompts, text).await).await;
        let ends = |entries: &[Value]| !of(entries, "ended").is_empty();
        let by = &own.of.browser;
        let told = results(&until_by(place, by, &own.sessions[0], after, ends).await);
        assert_eq!(told.len(), 4, "{told:?}");
        assert!(told[0].contains(&format!("{word} two")), "{told:?}");
        assert!(told[1].starts_with("Sent."), "{told:?}");
        assert!(told[2].starts_with(NOT_IN_PLAN), "{told:?}");
        assert!(!told[3].starts_with("Sent."), "{told:?}");
        assert!(!told[..3].concat().contains(theirs), "{told:?}");

        // It arrived at the other agent of the same plan, and nowhere else.
        let heard = until_by(place, by, &own.sessions[1], read, ends).await;
        let from = json!({ "from": format!("{word} one"), "text": format!("say: From {word}") });
        assert_eq!(of(&heard, "prompt")[0]["message"], from);
        assert_eq!(own.sent().await, 1);
        assert_eq!(other.heard(place).await, before);
    }
}
