//! How much agent daemons may use, and what happens if that isn't enough.

use super::*;

impl Place {
    async fn size(&self, cpu: u32, memory: u32) {
        let agents = json!({ "agentCpuMillis": cpu, "agentMemoryMb": memory });
        let change = json!({ "agents": agents });
        done(self.home.alex.patch(&self.home.host, change).await).await;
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
    place.size(500, 768).await;
    place.has_size(500, 1536).await;
    assert_eq!(place.started_at().await, started);
    assert_eq!(alex.json(&place.home.host).await["taken"]["memoryMb"], more);
    place.asked.hold(false);
    let after = last_number(&turn(&place, &session, 0).await);

    let idle = "UPDATE sessions SET active_at = now() - interval '20 minutes'";
    place.home.database.run(idle).await;
    let daemon = place.daemon().await;
    let sleeps = async {
        while docker(&["inspect", "-f", "{{.State.Running}}", &daemon]).await == "true" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(60), sleeps).await.unwrap();
    place.prompt(&session, "say: Two").await;
    turn(&place, &session, after).await;
    place.has_size(500, 768).await;
    // The same one, with everything in it.
    assert_eq!(place.daemon().await, daemon);

    let wrong = StatusCode::UNPROCESSABLE_ENTITY;
    let small = json!({ "agents": { "agentCpuMillis": 1000, "agentMemoryMb": 128 } });
    let reason = refused(alex.patch(&place.home.host, small.clone()).await, wrong).await;
    assert!(reason.contains("at least 512 MB"), "{reason}");
    let answer = riley.patch(&place.home.host, small).await;
    assert!(answer.status().is_client_error());
    let events = audit(alex).await;
    let label = "Changed how much agent daemons on a host may use";
    let last = events.iter().rfind(|event| event[1] == label).unwrap();
    assert_eq!(
        last[3],
        "0.5 CPU, 768 MB memory. Was 1.5 CPU, 1536 MB memory"
    );
}
