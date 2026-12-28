//! Prompts that wait while a daemon changes to another program, or is about to.

use super::*;

impl Place {
    async fn set_daemon(&self, what: &str) {
        let sql = format!("UPDATE agents SET {what}");
        self.home.database.run(&sql).await;
    }

    /// Waits until this session says that OpenCode is being updated.
    pub(super) async fn waits_for_update(&self, session: &str) {
        let waits = |session: &Value| {
            let problem = session["problem"].as_str().unwrap_or_default();
            session["state"] == "starting" && problem.contains("OpenCode is being updated")
        };
        self.home.riley.wait_for(session, waits).await;
        // Longer than the server takes to look again.
        sleep(Duration::from_secs(5)).await;
        assert!(waits(&self.home.riley.json(session).await));
    }
}

#[tokio::test]
async fn prompts_wait_for_an_update_but_not_forever() {
    let place = Place::new().await;
    let busy = place.start("shell: ls").await;
    let question = asks(&place, &busy, 0).await;
    let idle = place.start("say: Hello").await;
    let before = last_number(&turn(&place, &idle, 0).await);

    // So that the busy one can finish.
    place.set_daemon("held_since = now()").await;
    place.prompt(&idle, "say: After the others").await;
    place.waits_for_update(&idle).await;
    allow(&place, &busy, &question).await;
    let done = last_number(&turn(&place, &busy, 0).await);
    place
        .set_daemon("held_since = now() - interval '7 minutes'")
        .await;
    let before = last_number(&turn(&place, &idle, before).await);

    // While it changes, nobody gets anything. No worker can run this one, so it never says that it
    // does.
    let label = json!({ "openCode": "9.0.0", "protocol": 9999, "oldestWorker": 9999,
        "goesBackTo": [], "source": "f".repeat(64) });
    let sql = format!(
        "INSERT INTO agent_programs (sha256, size, packed, own, label)
         VALUES (sha256('new'), 3, 'new', false, '{label}');
         UPDATE hosts SET wanted_program = sha256('new')"
    );
    place.home.database.run(&sql).await;
    place
        .set_daemon("changing_since = now(), wanted_program = sha256('new')")
        .await;
    place.prompt(&idle, "say: After the change").await;
    place.prompt(&busy, "say: This too").await;
    place.waits_for_update(&idle).await;
    place.waits_for_update(&busy).await;
    // Its host never said how that went.
    place
        .set_daemon("changing_since = now() - interval '3 minutes'")
        .await;
    turn(&place, &idle, before).await;
    turn(&place, &busy, done).await;
}
