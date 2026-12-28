//! How much agent daemons may use, and what happens if that isn't enough.

use super::{support::commands::Running, *};

impl Place {
    async fn size(&self, cpu: u32, memory: u32) {
        let agents = json!({ "agentCpuMillis": cpu, "agentMemoryMb": memory });
        let change = json!({ "agents": agents });
        done(self.home.alex.patch(&self.home.host, change).await).await;
    }

    /// Has the daemon stop because nobody had anything to do for a while.
    pub(super) async fn puts_daemon_to_sleep(&self) {
        let idle = "UPDATE sessions SET active_at = now() - interval '20 minutes'";
        self.home.database.run(idle).await;
        let daemon = self.daemon().await;
        let sleeps = async {
            while docker(&["inspect", "-f", "{{.State.Running}}", &daemon]).await == "true" {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(60), sleeps).await.unwrap();
    }

    /// Waits until the daemon may use this much.
    async fn has_size(&self, cpu: u32, memory: u32) {
        let expected = format!("{} {}", u64::from(cpu) * 1_000_000, u64::from(memory) << 20);
        let mut last = String::new();
        let has = async {
            while last != expected {
                let format = "{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}}";
                last = docker(&["inspect", "-f", format, &self.daemon().await]).await;
                sleep(Duration::from_millis(100)).await;
            }
        };
        assert!(
            timeout(Duration::from_secs(30), has).await.is_ok(),
            "{last}"
        );
    }

    async fn started_at(&self) -> String {
        docker(&[
            "inspect",
            "-f",
            "{{.State.StartedAt}}",
            &self.daemon().await,
        ])
        .await
    }
}

#[tokio::test]
async fn daemons_get_another_size_without_losing_work() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    place.asked.hold(true);
    let session = place.start("say: One|!").await;
    place.wait_for_state(&session, "working").await;
    place.has_size(1000, 1024).await;
    let started = place.started_at().await;
    let taken = alex.json(&place.home.host).await["taken"]["memoryMb"].clone();

    // It counts toward the limits of the host.
    place.size(1500, 1536).await;
    place.has_size(1500, 1536).await;
    let more = alex.json(&place.home.host).await["taken"]["memoryMb"].clone();
    assert_eq!(more.as_i64().unwrap(), taken.as_i64().unwrap() + 512);
    // Less memory could end what it does, so that waits.
    place.size(500, 1024).await;
    place.has_size(500, 1536).await;
    assert_eq!(place.started_at().await, started);
    assert_eq!(alex.json(&place.home.host).await["taken"]["memoryMb"], more);
    place.asked.hold(false);
    let after = last_number(&turn(&place, &session, 0).await);

    let daemon = place.daemon().await;
    place.puts_daemon_to_sleep().await;
    place.prompt(&session, "say: Two").await;
    turn(&place, &session, after).await;
    place.has_size(500, 1024).await;
    // The same one, with everything in it.
    assert_eq!(place.daemon().await, daemon);

    let wrong = StatusCode::UNPROCESSABLE_ENTITY;
    let small = json!({ "agents": { "agentCpuMillis": 1000, "agentMemoryMb": 1023 } });
    let reason = refused(alex.patch(&place.home.host, small.clone()).await, wrong).await;
    assert!(reason.contains("at least 1 GB"), "{reason}");
    let answer = riley.patch(&place.home.host, small).await;
    assert!(answer.status().is_client_error());
    let events = audit(alex).await;
    let label = "Changed how much agent daemons on a host may use";
    let last = events.iter().rfind(|event| event[1] == label).unwrap();
    assert_eq!(
        last[3],
        "0.5 CPU, 1024 MB memory. Was 1.5 CPU, 1536 MB memory"
    );
}

#[tokio::test]
async fn a_daemon_without_memory_says_so_in_its_sessions() {
    let place = Place::new().await;
    let quiet = place.start("say: One").await;
    turn(&place, &quiet, 0).await;
    let waiting = place.start("slow: sleep 4246\nsay: Waiting").await;
    allowed_turn(&place, &waiting, 0).await;
    let waits = |shown: &Value| shown["background"].is_string();
    place.home.riley.wait_for(&waiting, waits).await;
    place.asked.hold(true);
    let sessions = [
        place.start("say: Two|!").await,
        place.start("say: Two|!").await,
    ];
    for session in &sessions {
        place.wait_for_state(session, "working").await;
    }
    // Linux would choose the largest, which this makes sure is the daemon.
    let fill = "for daemon in $(pgrep -f '^node /home/agent/.swarm-daemon.mjs$'); do
            echo 1000 > /proc/$daemon/oom_score_adj; done
        node -e 'for (const all = [];;) {
            all.push(Buffer.alloc(8 << 20, 1));
            Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20) }' || true";
    docker(&["exec", &place.daemon().await, "sh", "-c", fill]).await;

    for session in &sessions {
        let reason = stopped_because(&place, session).await;
        assert!(reason.contains("ran out of memory together"), "{reason}");
        assert!(reason.contains("Send a prompt"), "{reason}");
    }
    let reason = stopped_because(&place, &waiting).await;
    let expected = "ran out of memory together. A command in the background was ended: sleep 4246.";
    assert!(reason.contains(expected), "{reason}");
    let shown = place.home.riley.json(&quiet).await;
    assert_eq!(shown["stoppedBecause"], Value::Null);
    place.asked.hold(false);
    let after = latest(&place, &sessions[0]).await;
    place.prompt(&sessions[0], "say: Three").await;
    turn(&place, &sessions[0], after).await;
    let shown = place.home.riley.json(&sessions[0]).await;
    assert_eq!(shown["stoppedBecause"], Value::Null);
}

async fn latest(place: &Place, session: &str) -> i64 {
    last_number(&until(place, session, 0, |all| !of(all, "started").is_empty()).await)
}

#[tokio::test]
async fn nobody_can_use_up_what_others_need() {
    let place = Place::new().await;
    let (alex, home) = (&place.home.alex, &place.home);
    set_access(alex, &home.settings, &person(alex, "alex").await, true).await;
    let new = json!({ "name": "Greedy" });
    let path = format!("{}/sandboxes", home.machine);
    let greedy = done(alex.post(&path, new).await).await;
    let greedy = format!("/sandboxes/{}", greedy["id"].as_str().unwrap());
    alex.wait_for(&greedy, |sandbox| sandbox["state"] == "running")
        .await;
    let mut greed = Vec::new();
    for script in [
        "for one in 1 2 3 4 5 6 7 8; do while :; do :; done & done; wait",
        "while :; do tail /dev/zero; done",
        "for one in $(seq 5000); do sleep 1000 & done; wait",
    ] {
        greed.push(Running::start(alex, &greedy, script).await);
    }
    sleep(Duration::from_secs(5)).await;

    // Riley has a new session, whose agent uses its sandbox.
    let session = place.start("say: One").await;
    timeout(Duration::from_secs(60), turn(&place, &session, 0))
        .await
        .unwrap();
    let sandbox = place.sandbox(&session).await;
    assert_eq!(home.inside(&sandbox, "echo fine").await, "fine");
    drop(greed);
    done(alex.delete(&greedy).await).await;
}
