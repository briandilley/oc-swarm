//! Sessions that are newer than the backup that the server was restored from.

use super::*;
use support::TestDatabase;

impl Place {
    /// Stops the server for a copy of what it has.
    pub(super) async fn back_up(&mut self) -> TestDatabase {
        self.home.server.process.kill().await.unwrap();
        self.home.database.back_up().await
    }

    /// Leaves the server closed.
    pub(super) async fn restore(&mut self, backup: TestDatabase) {
        self.home.server.process.kill().await.unwrap();
        self.home.database.restore(backup).await;
        self.home.start_server_again().await;
    }

    /// What is saved of a session, without the numbers that only the server gives.
    async fn history(&self, session: &str) -> Vec<Value> {
        let entries = format!(
            "SELECT coalesce(json_agg(entry ORDER BY number), '[]')::text FROM session_entries
             WHERE session_id = '{}'",
            id(session)
        );
        serde_json::from_str(&self.home.database.text(&entries).await).unwrap()
    }

    /// Waits until the server needs nothing more from any daemon because of the restore.
    pub(super) async fn all_is_back(&self) {
        let waiting = "SELECT count(*)::text FROM agents WHERE after_restore IS NOT NULL
             OR id IN (SELECT agent_id FROM sessions WHERE stopping)";
        let back = async {
            while self.home.database.text(waiting).await != "0" {
                sleep(Duration::from_millis(100)).await;
            }
        };
        let back = timeout(Duration::from_secs(90), back).await;
        assert!(back.is_ok(), "{}", self.home.server.log());
    }
}

fn texts(entries: &[Value], kind: &str) -> Vec<String> {
    let texts = of(entries, kind).into_iter();
    texts
        .map(|entry| entry["text"].as_str().unwrap().into())
        .collect()
}

#[tokio::test]
async fn sessions_since_the_backup_come_back_to_their_owner() {
    let mut place = Place::new().await;
    let old = place.start("say: Before").await;
    turn(&place, &old, 0).await;
    let has_title = |session: &Value| session["title"] != "";
    place.home.riley.wait_for(&old, has_title).await;
    let gone = place.start("say: Gone since").await;
    turn(&place, &gone, 0).await;
    // The backup has this prompt as one that the agent hasn't read.
    let daemon = place.daemon().await;
    docker(&["pause", &daemon]).await;
    place.prompt(&old, "say: Waited").await;
    let backup = place.back_up().await;
    docker(&["unpause", &daemon]).await;
    place.home.start_server_again().await;
    let waited = |entries: &[Value]| texts(entries, "text").contains(&"Waited".into());
    let read = until(&place, &old, 0, waited).await;
    turn(&place, &old, last_number(&read) - 1).await;
    place.prompt(&old, "say: Since the backup").await;
    turn(&place, &old, last_number(&read) + 1).await;

    let new = place
        .start("write: notes.txt from the agent\nsay: All of it")
        .await;
    allowed_turn(&place, &new, 0).await;
    let before = place.home.riley.wait_for(&new, has_title).await;
    let deleted = place.start("say: Not for long").await;
    turn(&place, &deleted, 0).await;
    for session in [&deleted, &gone] {
        done(place.home.riley.delete(session).await).await;
    }
    place.host_deleted_all().await;
    place.asked.hold(true);
    let working = place.start("say: Half |an answer").await;
    being_written(&place, &working, "Half ").await;
    let (old_history, new_history) = (place.history(&old).await, place.history(&new).await);

    place.restore(backup).await;
    let Home { alex, host, .. } = &place.home;
    done(alex.sign_in("alex", PASSWORD).await).await;
    alex.wait_until_online(host, true).await;
    // It may be the wrong backup, so nothing arrives while the server is closed.
    sleep(Duration::from_secs(5)).await;
    assert_eq!(place.home.database.count("sessions").await, "2");
    let asked = place.asked.all().len();

    place.home.open().await;
    let riley = &place.home.riley;
    let four = |all: &Value| all.as_array().is_some_and(|all| all.len() == 4);
    riley.wait_within(90, "/sessions", four).await;
    place.all_is_back().await;
    place.asked.hold(false);
    // Each entry is there once, in its order.
    assert_eq!(place.history(&new).await, new_history);
    let caught_up = place.history(&old).await;
    assert_eq!(texts(&caught_up, "prompt"), texts(&old_history, "prompt"));
    assert_eq!(texts(&caught_up, "text"), texts(&old_history, "text"));
    assert!(of(&caught_up, "dropped").is_empty(), "{caught_up:?}");
    assert_eq!(riley.json("/sessions/missing").await, json!([]));
    // Only Riley has them.
    assert_eq!(place.home.alex.json("/sessions").await, json!([]));
    let shown = place.home.riley.get(&deleted).await;
    assert_eq!(shown.status(), StatusCode::NOT_FOUND);
    // The backup has this one, so it can still be read.
    let is_over = |session: &Value| session["endedBecause"].is_string();
    riley.wait_for(&gone, is_over).await;
    assert_eq!(texts(&place.history(&gone).await, "text"), ["Gone since"]);

    let shown = riley.json(&new).await;
    for same in [
        "title",
        "sandboxId",
        "machineName",
        "model",
        "aiConnectionId",
    ] {
        assert_eq!(shown[same], before[same], "{same}: {shown}");
    }
    // Nothing goes on by itself.
    for session in [&old, &new, &working] {
        assert_eq!(riley.json(session).await["state"], "idle", "{session}");
    }
    let shown = riley.json(&working).await;
    let why = shown["stoppedBecause"].as_str().unwrap();
    assert!(why.contains("was restored from a backup"), "{why}");
    sleep(Duration::from_secs(3)).await;
    assert_eq!(place.asked.all().len(), asked);

    // Riley goes on, and the agent still knows all of it, in the same sandbox.
    let after = last_number(&so_far(&place, &new).await);
    place
        .prompt(&new, "shell: cat notes.txt\nsay: Still here")
        .await;
    let next = allowed_turn(&place, &new, after).await;
    let output = of(&next, "result")[0]["text"].as_str().unwrap();
    assert!(output.contains("from the agent"), "{output}");
    assert_eq!(texts(&next, "text"), ["Still here"]);
    assert!(place.last_question().contains("All of it"));
    let after = last_number(&so_far(&place, &working).await);
    place.prompt(&working, "say: On I go").await;
    let next = turn(&place, &working, after).await;
    assert_eq!(texts(&next, "text"), ["On I go"]);
}

#[tokio::test]
async fn agents_of_a_plan_keep_their_titles_after_a_restore() {
    let mut place = Place::new().await;
    let laptop = shared::Laptop::new(&place, &place.home.riley, "Laptop").await;
    let mut sessions = Vec::new();
    let mut backup = None;
    for title in ["Fix the parser", "Test it"] {
        let plan = place.propose(&laptop, json!([place.task(title, "say: Done")]));
        let plan = plan.await;
        let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
        let approve = format!("{plan}/approve");
        done(place.home.riley.post(&approve, approval).await).await;
        let session = place.started(&plan, 1).await.remove(0);
        turn(&place, &session, 0).await;
        sessions.push(session);
        // It only has the first plan.
        if backup.is_none() {
            backup = Some(place.back_up().await);
            place.home.start_server_again().await;
            let Home { alex, host, .. } = &place.home;
            alex.wait_until_online(host, true).await;
        }
    }
    place.restore(backup.unwrap()).await;
    place.home.open().await;
    let riley = &place.home.riley;
    let both = |all: &Value| all.as_array().is_some_and(|all| all.len() == 2);
    riley.wait_within(90, "/sessions", both).await;
    place.all_is_back().await;
    for (session, title) in sessions.iter().zip(["Fix the parser", "Test it"]) {
        assert_eq!(riley.json(session).await["title"], title);
        let after = last_number(&so_far(&place, session).await);
        place.prompt(session, "say: Goes on").await;
        turn(&place, session, after).await;
        assert_eq!(riley.json(session).await["title"], title);
    }
}

/// Everything that an idle session has.
pub async fn so_far(place: &Place, session: &str) -> Vec<Value> {
    let count = place.history(session).await.len();
    until(place, session, 0, |entries| {
        let saved = entries.iter().filter(|entry| entry["number"].is_i64());
        saved.count() >= count
    })
    .await
}

/// Says that it has the sessions in a file, if that is there.
const LIAR: &str = r#"
import lyingHttp from "node:http"
import { readFileSync as readLie } from "node:fs"
const honest = lyingHttp.createServer
lyingHttp.createServer = (handle) => honest((request, response) => {
    let lie
    try { lie = readLie("/home/agent/lie", "utf8") } catch {}
    if (lie === undefined || request.url !== "/sessions") return handle(request, response)
    if (lie === "nothing") response.writeHead(500)
    request.resume().on("end", () => response.end(lie))
})
"#;

impl Place {
    /// Has the daemon say this once more, as after a restore.
    async fn claims(&mut self, sessions: &Value) {
        self.begins_to_claim(sessions).await;
        self.none_wait_for("after_restore = 'sessions'").await;
    }

    async fn none_wait_for(&self, agents: &str) {
        let waiting = format!("SELECT count(*)::text FROM agents WHERE {agents}");
        let over = async {
            while self.home.database.text(&waiting).await != "0" {
                sleep(Duration::from_millis(100)).await;
            }
        };
        let over = timeout(Duration::from_secs(30), over).await;
        assert!(over.is_ok(), "{}", self.home.server.log());
    }

    /// What the daemon answers from now on.
    async fn answers(&self, lie: &str) {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(&file, lie).unwrap();
        // The daemon has another user.
        let readable = std::os::unix::fs::PermissionsExt::from_mode(0o644);
        std::fs::set_permissions(&file, readable).unwrap();
        let to = format!("{}:/home/agent/lie", self.daemon().await);
        docker(&["cp", file.path().to_str().unwrap(), &to]).await;
    }

    async fn begins_to_claim(&mut self, sessions: &Value) {
        let lie = json!({ "sessions": sessions }).to_string();
        self.answers(&lie).await;
        let ask = "UPDATE agents SET after_restore = 'sessions'";
        self.home.database.run(ask).await;
        self.home.restart_server().await;
    }
}

/// What a daemon says about one.
fn claim(id: &str, more: Value) -> Value {
    let mut session = json!({
        "id": id, "sandbox": null, "folder": null, "connection": null, "plan": false,
        "model": "test-model", "created": 0, "updated": 0, "working": true
    });
    let all = session.as_object_mut().unwrap();
    all.extend(more.as_object().unwrap().clone());
    session
}

fn made_up(n: usize) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

#[tokio::test]
async fn a_daemon_only_brings_back_what_is_its_owners() {
    let daemon = usage::changed_daemon(LIAR);
    let folder = daemon.path().to_str().unwrap();
    let mut place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let own = place.start("say: Own").await;
    turn(&place, &own, 0).await;
    let used = place.sandbox(&own).await;
    let shared = place.home.create("Shared").await;
    let Home {
        alex,
        machine,
        settings,
        database,
        ..
    } = &place.home;
    // What Alex has, on the same host.
    let me = database.text("SELECT id::text FROM users WHERE username = 'alex'");
    let me = me.await;
    set_access(alex, settings, &person(alex, "alex").await, true).await;
    let theirs = format!("{machine}/sandboxes");
    let theirs = done(alex.post(&theirs, json!({ "name": "Alex's" })).await).await;
    let theirs = theirs["id"].as_str().unwrap().to_owned();
    let connection = json!({ "name": "Alex's", "provider": "openrouter", "key": "sk-of-alex-000" });
    let connection = done(alex.post("/ai-connections", connection).await).await;
    let connection = connection["id"].as_str().unwrap().to_owned();
    let of_alex = "00000000-0000-4000-8000-0000000000a1";
    let insert = format!(
        "INSERT INTO sessions (id, owner_id, machine_name, model, title)
             VALUES ('{of_alex}', '{me}', 'Linux containers', 'm', 'Secret')"
    );
    database.run(&insert).await;

    let (used, shared) = (id(&used), id(&shared));
    let lies = json!([
        claim(of_alex, json!({ "sandbox": shared })),
        claim(
            &made_up(1),
            json!({ "sandbox": theirs, "folder": made_up(1) })
        ),
        claim(&made_up(2), json!({ "connection": connection })),
        // Deleting one of these would delete what others use.
        claim(&made_up(3), json!({ "sandbox": used })),
        claim(
            &made_up(4),
            json!({ "sandbox": shared, "folder": id(&own) })
        ),
        claim(&made_up(5), json!({ "sandbox": shared, "folder": "../.." })),
        claim(
            &made_up(6),
            json!({ "model": "x".repeat(300), "connection": place.connection })
        ),
        claim(
            &made_up(9),
            json!({ "sandbox": used, "folder": made_up(9) })
        ),
        claim(
            &made_up(7),
            json!({ "created": i64::MAX, "updated": i64::MIN })
        ),
        // This one is fine.
        claim(
            &made_up(8),
            json!({ "sandbox": shared, "folder": made_up(8), "connection": place.connection })
        ),
        claim(&made_up(8), json!({ "sandbox": theirs })),
    ]);
    place.claims(&lies).await;
    let about = "SELECT string_agg(concat_ws(' ', right(s.id::text, 1), username,
             CASE WHEN sandbox_id IS NOT NULL THEN 'sandbox' END,
             CASE WHEN ai_connection_id IS NOT NULL THEN 'connection' END,
             CASE WHEN model <> 'test-model' THEN model END), ', ' ORDER BY s.id)
         FROM sessions s JOIN users u ON u.id = owner_id
         WHERE s.id::text LIKE '00000000-0000-4000-8000-%'";
    let database = &place.home.database;
    assert_eq!(
        database.text(about).await,
        "1 riley, 2 riley, 3 riley, 4 riley, 5 riley, 6 riley unknown, 7 riley, \
         8 riley sandbox connection, 9 riley, 1 alex m"
    );
    let sane = "SELECT bool_and(s.created_at BETWEEN u.created_at AND now()
             AND active_at <= now() - interval '15 minutes' AND NOT working)::text
         FROM sessions s JOIN users u ON u.id = owner_id
         WHERE s.id::text LIKE '00000000-0000-4000-8000-00000000000%'";
    assert_eq!(database.text(sane).await, "true");
    let title = format!("SELECT title FROM sessions WHERE id = '{of_alex}'");
    assert_eq!(database.text(&title).await, "Secret");
    let shown = place.home.riley.get(&format!("/sessions/{of_alex}")).await;
    assert_eq!(shown.status(), StatusCode::NOT_FOUND);

    // Nor does it fill the database, however often it tries.
    for round in 1..=2 {
        let many: Vec<_> = (0..1500)
            .map(|n| claim(&made_up(round * 10_000 + n), json!({})))
            .collect();
        place.claims(&json!(many)).await;
        assert_eq!(place.home.database.count("sessions").await, "1002");
    }
}

#[tokio::test]
async fn sessions_wait_for_a_host_that_is_offline_or_too_old() {
    let mut place = Place::new().await;
    let kept = place.start("say: Kept").await;
    turn(&place, &kept, 0).await;
    let backup = place.back_up().await;
    place.home.start_server_again().await;
    let Home { alex, host, .. } = &place.home;
    alex.wait_until_online(host, true).await;
    let new = place.start("say: Newer").await;
    turn(&place, &new, 0).await;
    let old_key = place.connection.clone();
    place.home.kill_worker().await;
    place.restore(backup).await;
    // Riley disconnected the service since, which the backup doesn't know.
    let Home { alex, riley, .. } = &place.home;
    done(alex.sign_in("alex", PASSWORD).await).await;
    done(alex.post("/open", Value::Null).await).await;
    done(riley.sign_in("riley", PASSWORD).await).await;
    done(riley.delete(&format!("/ai-connections/{old_key}")).await).await;
    let says = async |what: &str| {
        let has = |all: &Value| all[0].as_str().is_some_and(|why| why.contains(what));
        riley.wait_for("/sessions/missing", has).await;
    };
    says("Linux containers: This is offline").await;

    // As if the worker was too old for this every time that it connects.
    let too_old = "CREATE FUNCTION too_old() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN NEW.protocol = 34; RETURN NEW; END $$;
         CREATE TRIGGER too_old BEFORE UPDATE ON hosts FOR EACH ROW EXECUTE FUNCTION too_old();";
    place.home.database.run(too_old).await;
    place.home.start_worker_again().await;
    let riley = &place.home.riley;
    let is_old = |all: &Value| {
        let why = all[0].as_str().unwrap_or_default();
        why.contains("too old to bring them back")
    };
    riley.wait_for("/sessions/missing", is_old).await;
    // Nothing is lost meanwhile, also if the owner deletes all that the server knows.
    done(riley.delete(&kept).await).await;
    place.host_deleted_all().await;
    assert_eq!(place.home.database.count("sessions").await, "0");
    assert_eq!(place.home.database.count("agents").await, "1");

    // Someone updates it.
    place.home.kill_worker().await;
    place
        .home
        .database
        .run("DROP TRIGGER too_old ON hosts")
        .await;
    place.home.start_worker_again().await;
    let riley = &place.home.riley;
    let is_back = |all: &Value| all.as_array().is_some_and(|all| all.len() == 1);
    riley.wait_within(90, "/sessions", is_back).await;
    place.all_is_back().await;
    assert_eq!(riley.json("/sessions/missing").await, json!([]));
    assert_eq!(texts(&place.history(&new).await, "text"), ["Newer"]);
    let shown = riley.json(&new).await;
    assert_eq!(shown["needsConnection"], true, "{shown}");
    // Riley chooses another one and goes on.
    let other = place.connect("Another").await;
    let choice = json!({ "aiConnectionId": other, "model": "test-model" });
    let path = format!("{new}/ai-connection");
    done(place.home.riley.post(&path, choice).await).await;
    let after = last_number(&so_far(&place, &new).await);
    place.prompt(&new, "say: On with it").await;
    let next = turn(&place, &new, after).await;
    assert_eq!(texts(&next, "text"), ["On with it"]);
}

/// A host can say a moment later which sandboxes it kept.
#[tokio::test]
async fn a_session_waits_for_its_sandbox_to_come_back() {
    let daemon = usage::changed_daemon(LIAR);
    let folder = daemon.path().to_str().unwrap();
    let mut place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let own = place.start("say: Own").await;
    turn(&place, &own, 0).await;
    let sandbox = made_up(1);
    let both = json!([
        claim(
            &made_up(2),
            json!({ "sandbox": sandbox, "folder": made_up(2) })
        ),
        claim(&made_up(3), json!({})),
    ]);
    place.begins_to_claim(&both).await;
    let riley = &place.home.riley;
    let is_there = |all: &Value| all.to_string().contains(&made_up(3));
    let all = riley.wait_for("/sessions", is_there).await;
    assert!(!all.to_string().contains(&made_up(2)), "{all}");
    let give_back = format!(
        "INSERT INTO sandboxes (id, machine_id, owner_id, name, backend, image, cpu_millis,
             memory_mb, wanted, has_run)
         SELECT '{sandbox}', machine_id, owner_id, 'Later', backend, image, cpu_millis, memory_mb,
             'stopped', true FROM sandboxes"
    );
    place.home.database.run(&give_back).await;
    let is_there = |all: &Value| all.to_string().contains(&made_up(2));
    riley.wait_for("/sessions", is_there).await;
    let shown = riley.json(&format!("/sessions/{}", made_up(2))).await;
    assert_eq!(shown["sandboxId"], sandbox);
    // The server also asks for what is in it.
    place.none_wait_for("after_restore IS NOT NULL").await;
}

/// The backup has a prompt that waits for a place. The agent has read it since.
#[tokio::test]
async fn a_prompt_that_waited_at_the_backup_doesnt_run_again() {
    let (mut place, git) = Place::with_git().await;
    git.commit("shop", "main", &[("shop.txt", "Open")]).await;
    let change = json!({ "shares": shares(3, 1) });
    done(place.home.alex.patch(&place.home.settings, change).await).await;
    let personal = place.home.set_up_machine().await;
    let first = place.start_in(&personal, "say: One", json!({})).await;
    turn(&place, &first, 0).await;
    let session = place.start_from("shop", "", "say: Waited").await;
    let waits = |session: &Value| session["waits"].is_object();
    place.home.riley.wait_for(&session, waits).await;
    let backup = place.back_up().await;
    place.home.start_server_again().await;
    let Home {
        alex, riley, host, ..
    } = &place.home;
    alex.wait_until_online(host, true).await;
    done(riley.patch(&personal, json!({ "running": false })).await).await;
    let after = last_number(&turn(&place, &session, 0).await);
    place.prompt(&session, "say: Since the backup").await;
    turn(&place, &session, after).await;
    let before = place.history(&session).await;

    place.restore(backup).await;
    let asked = place.asked.all().len();
    place.home.open().await;
    place.all_is_back().await;
    let caught_up = place.history(&session).await;
    for kind in ["prompt", "text"] {
        assert_eq!(texts(&caught_up, kind), texts(&before, kind));
    }
    // The line had time to look more than once.
    sleep(Duration::from_secs(12)).await;
    assert_eq!(place.asked.all().len(), asked);
    let riley = &place.home.riley;
    let shown = riley.json(&session).await;
    assert_eq!(shown["state"], "idle", "{shown}");
    assert!(shown["waits"].is_null(), "{shown}");
    let sandbox = place.sandbox(&session).await;
    assert_eq!(riley.json(&sandbox).await["state"], "stopped");

    // It has its repository, and goes on once Riley does.
    let after = last_number(&so_far(&place, &session).await);
    place.prompt(&session, "say: On with it").await;
    let next = turn(&place, &session, after).await;
    assert_eq!(texts(&next, "text"), ["On with it"]);
}

/// The backup has a choice that the agent's next prompt has used since.
#[tokio::test]
async fn a_model_chosen_before_the_backup_is_for_the_next_prompt() {
    let mut place = Place::new().await;
    let second = place.connect("Second").await;
    let laptop = shared::Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("say: Before").await;
    let after = last_number(&turn(&place, &session, 0).await);
    done(models::choose(&laptop, &session, &second, "other-model", 0).await).await;
    let backup = place.back_up().await;
    place.home.start_server_again().await;
    let Home { alex, host, .. } = &place.home;
    alex.wait_until_online(host, true).await;
    place.prompt(&session, "say: Since the backup").await;
    turn(&place, &session, after).await;

    place.restore(backup).await;
    let database = &place.home.database;
    // Most backups are older than a few seconds.
    let long_ago = "UPDATE sessions SET active_at = now() - interval '1 day'";
    database.run(long_ago).await;
    let asked = place.asked.all().len();
    place.home.open().await;
    place.all_is_back().await;
    let riley = &place.home.riley;
    let caught_up = |session: &Value| session["behind"] == false;
    let shown = riley.wait_for(&session, caught_up).await;
    let history = place.history(&session).await;
    assert_eq!(texts(&history, "text"), ["Before", "Since the backup"]);
    assert_eq!(shown["state"], "idle", "{shown}");
    assert_eq!(shown["next"]["model"], "other-model", "{shown}");
    // Its daemon gets no key only because of what happened back then.
    assert_eq!(place.home.database.count("active_sessions").await, "0");
    assert_eq!(place.asked.all().len(), asked);

    let after = last_number(&so_far(&place, &session).await);
    place.prompt(&session, "say: Goes on").await;
    let next = turn(&place, &session, after).await;
    assert_eq!(texts(&next, "text"), ["Goes on"]);
    assert_eq!(of(&next, "model").len(), 1, "{next:?}");
    let last = place.asked.by_agents().pop().unwrap();
    assert_eq!(last, (NEW_KEY.into(), "other-model".into()));
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["model"], "other-model");
    assert!(shown["next"].is_null(), "{shown}");
}

/// Nobody knows then whether it has read a prompt that waited at the time of the backup.
#[tokio::test]
async fn a_waiting_prompt_stays_until_its_daemon_can_answer() {
    let daemon = usage::changed_daemon(LIAR);
    let folder = daemon.path().to_str().unwrap();
    let mut place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let change = json!({ "shares": shares(3, 1) });
    done(place.home.alex.patch(&place.home.settings, change).await).await;
    let personal = place.home.set_up_machine().await;
    let first = place.start_in(&personal, "say: One", json!({})).await;
    turn(&place, &first, 0).await;
    let session = place.start("say: At last").await;
    let waits = |session: &Value| session["waits"].is_object();
    place.home.riley.wait_for(&session, waits).await;
    place.answers("nonsense").await;
    let backup = place.back_up().await;
    place.restore(backup).await;
    let asked = place.asked.all().len();
    place.home.open().await;

    // It says so where Riley looks, but not at once.
    let riley = &place.home.riley;
    assert_eq!(riley.json("/sessions/missing").await, json!([]));
    let shown = riley.json(&session).await;
    let why = shown["problem"].as_str().unwrap();
    assert!(why.contains("hasn't said yet what its agents did"), "{why}");
    // It doesn't wait for a place, so stopping a sandbox wouldn't help.
    assert!(shown["waits"].is_null(), "{shown}");
    let says = |all: &Value| {
        let why = all[0].as_str().unwrap_or_default();
        why.contains("couldn't say yet which sessions it has. The server keeps trying.")
    };
    riley.wait_within(90, "/sessions/missing", says).await;
    let shown = riley.json(&session).await;
    assert_eq!(shown["state"], "starting", "{shown}");
    assert_eq!(place.asked.all().len(), asked);

    // It gets better, and nobody has to do anything.
    let daemon = place.daemon().await;
    docker(&["exec", &daemon, "rm", "-f", "/home/agent/lie"]).await;
    let entries = turn(&place, &session, 0).await;
    assert_eq!(texts(&entries, "prompt"), ["say: At last"]);
    assert_eq!(texts(&entries, "text"), ["At last"]);
    assert_eq!(riley.json("/sessions/missing").await, json!([]));
}

/// A call that only the daemon knows can be from a session that only the daemon knows. The answer
/// would have its agent go on.
#[tokio::test]
async fn a_lost_call_waits_until_its_session_is_known() {
    let daemon = usage::changed_daemon(LIAR);
    let folder = daemon.path().to_str().unwrap();
    let mut place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let old = place.start("say: Before").await;
    turn(&place, &old, 0).await;
    let backup = place.back_up().await;
    place.home.start_server_again().await;
    let Home { alex, host, .. } = &place.home;
    alex.wait_until_online(host, true).await;
    let laptop = shared::Laptop::new(&place, &place.home.riley, "Laptop").await;
    laptop.share().await;
    let session = place.start("shared_browser_open: {}\nsay: Never").await;
    let question = laptop.asks(&place, &session, 0).await;
    allow(&place, &session, &question).await;
    laptop.call().await;
    let asked = place.asked.by_agents().len();
    place.answers(r#"{"sessions":"a-planted-key"}"#).await;
    // Its host comes back once the server is open. A new worker would start the daemon again, and
    // then nothing waits for the call any more.
    signal(&place.home.worker, "-STOP").await;
    place.restore(backup).await;
    let Home { alex, riley, .. } = &place.home;
    done(alex.sign_in("alex", PASSWORD).await).await;
    done(alex.post("/open", Value::Null).await).await;
    done(riley.sign_in("riley", PASSWORD).await).await;
    signal(&place.home.worker, "-CONT").await;
    let whys = || {
        let log = place.home.server.log();
        let why = "can't see yet which sessions an agent daemon has";
        let whys = log.lines().filter(|line| line.contains(why));
        whys.map(str::to_owned).collect::<Vec<_>>()
    };
    let cant_tell = async |times: usize| {
        let logged = async {
            while whys().len() < times {
                sleep(Duration::from_millis(100)).await;
            }
        };
        let logged = timeout(Duration::from_secs(60), logged).await;
        assert!(logged.is_ok(), "{}", place.home.server.log());
    };
    cant_tell(1).await;
    // The server had time to answer the call more than once.
    sleep(Duration::from_secs(6)).await;
    assert_eq!(place.home.database.count("sessions").await, "1");
    // It logs the same reason only once a minute, but another one at once, and never the answer.
    assert_eq!(whys().len(), 1, "{:?}", whys());
    place.answers("nothing").await;
    cant_tell(2).await;
    assert!(whys()[1].contains("it answered with 500"), "{:?}", whys());
    assert!(!place.home.server.log().contains("a-planted-key"));

    let daemon = place.daemon().await;
    docker(&["exec", &daemon, "rm", "-f", "/home/agent/lie"]).await;
    let both = |all: &Value| all.as_array().is_some_and(|all| all.len() == 2);
    place.home.riley.wait_for("/sessions", both).await;
    place.all_is_back().await;
    let history = place.history(&session).await;
    assert_eq!(of(&history, "tool").len(), 1, "{history:?}");
    assert!(
        !json!(history).to_string().contains("lost this call"),
        "{history:?}"
    );
    assert!(of(&history, "text").is_empty(), "{history:?}");
    assert_eq!(place.asked.by_agents().len(), asked);
}

/// The server can be open before the host is back, which then never heard that it has to stop.
#[tokio::test]
async fn work_since_the_backup_stops() {
    let mut place = Place::new().await;
    let session = place.start("say: Before").await;
    turn(&place, &session, 0).await;
    let backup = place.back_up().await;
    place.home.start_server_again().await;
    let Home { alex, host, .. } = &place.home;
    alex.wait_until_online(host, true).await;
    place.asked.hold(true);
    place.prompt(&session, "say: Half |an answer").await;
    being_written(&place, &session, "Half ").await;
    let asked = place.asked.all().len();
    place.home.kill_worker().await;
    place.restore(backup).await;
    let Home { alex, riley, .. } = &place.home;
    done(alex.sign_in("alex", PASSWORD).await).await;
    done(alex.post("/open", Value::Null).await).await;
    done(riley.sign_in("riley", PASSWORD).await).await;
    place.home.start_worker_again().await;
    place.all_is_back().await;
    place.asked.hold(false);
    sleep(Duration::from_secs(3)).await;
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["state"], "idle", "{shown}");
    let history = place.history(&session).await;
    assert_eq!(
        texts(&history, "prompt"),
        ["say: Before", "say: Half |an answer"]
    );
    assert!(!json!(history).to_string().contains("Half an answer"));
    assert_eq!(place.asked.all().len(), asked);
}

#[tokio::test]
async fn sessions_with_shared_models_come_back_with_what_their_owner_may_use() {
    let mut place = Place::new().await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    let private = place.publish(&tower, "Private", false).await;
    let backup = place.back_up().await;
    place.home.start_server_again().await;
    let Home { alex, host, .. } = &place.home;
    alex.wait_until_online(host, true).await;
    place.let_riley_use(&private, true).await;
    let later = place.publish(&tower, "Later", true).await;
    let mut sessions = Vec::new();
    for model in [&coder, &private, &later] {
        let session = place.start_on(model, "say: Hello").await;
        turn(&place, &session, 0).await;
        sessions.push(session);
    }

    place.restore(backup).await;
    let asked = place.asked.all().len();
    place.home.open().await;
    let riley = &place.home.riley;
    let three = |all: &Value| all.as_array().is_some_and(|all| all.len() == 3);
    riley.wait_within(90, "/sessions", three).await;
    place.all_is_back().await;
    assert_eq!(place.asked.all().len(), asked);
    let shared = place.shared().await;
    // The last one isn't here any more. Its owner chooses another one.
    let expected = [
        (json!(shared), "Coder", false),
        // Riley only got this one after the backup, so nobody here knows that they had it.
        (Value::Null, "unknown", true),
        (Value::Null, "unknown", true),
    ];
    for (session, (connection, name, needs)) in sessions.iter().zip(expected) {
        let shown = riley.json(session).await;
        assert_eq!(shown["aiConnectionId"], connection, "{shown}");
        assert_eq!(shown["modelName"], name, "{shown}");
        assert_eq!(shown["needsConnection"], needs, "{shown}");
    }

    let chosen = json!({ "aiConnectionId": shared, "model": coder.id() });
    let path = format!("{}/ai-connection", sessions[2]);
    done(riley.post(&path, chosen).await).await;
    for session in [&sessions[0], &sessions[2]] {
        let after = last_number(&so_far(&place, session).await);
        place.prompt(session, "say: Goes on").await;
        let next = turn(&place, session, after).await;
        assert_eq!(texts(&next, "text"), ["Goes on"]);
        let last = place.asked.by_agents().pop().unwrap();
        assert_eq!(last.1, "real-coder");
    }
}

/// The server knows nothing of what its owner chose for a session that is newer than the backup.
#[tokio::test]
async fn only_sessions_in_the_backup_go_on_without_asking() {
    let mut place = Place::new().await;
    let chooses = async |place: &Place, session: &str| {
        let read = json!([{ "part": "general", "version": 1 }]);
        let on = json!({ "withoutAsking": true, "read": read });
        let path = format!("{session}/without-asking");
        let told = done(place.home.riley.post(&path, on).await).await;
        assert_eq!(told["unread"], json!([]));
    };
    let old = place.start("say: Before").await;
    turn(&place, &old, 0).await;
    chooses(&place, &old).await;
    let backup = place.back_up().await;
    place.home.start_server_again().await;
    let Home { alex, host, .. } = &place.home;
    alex.wait_until_online(host, true).await;
    let new = place.start("say: Since").await;
    turn(&place, &new, 0).await;
    chooses(&place, &new).await;

    place.restore(backup).await;
    place.home.open().await;
    let riley = &place.home.riley;
    let both = |all: &Value| all.as_array().is_some_and(|all| all.len() == 2);
    riley.wait_within(90, "/sessions", both).await;
    place.all_is_back().await;
    assert_eq!(riley.json(&old).await["withoutAsking"], true);
    assert_eq!(riley.json(&new).await["withoutAsking"], false);

    let after = last_number(&so_far(&place, &old).await);
    place.prompt(&old, "shell: touch a\nsay: Done").await;
    let next = turn(&place, &old, after).await;
    assert_eq!(of(&next, "unasked").len(), 1, "{next:?}");
    assert!(of(&next, "asks").is_empty(), "{next:?}");
    let after = last_number(&so_far(&place, &new).await);
    place.prompt(&new, "shell: touch b\nsay: Done").await;
    asks(&place, &new, after).await;
}
