//! A host for tests whose prompts have to wait.

use ed25519_dalek::SigningKey;
use serde_json::json;
use swarm_protocol::{streams, v1::Backend};

use super::{
    Server, TestDatabase,
    browser::{Browser, add_machine, done, invite, set_access, set_up_with},
    home::{id, shares},
    worker::{FakeWorker, add_host, create_code},
};

/// Alex's host with a machine that Riley may use, where no agent ever runs, so all prompts wait.
///
/// That doesn't depend on how long a test takes, because there is nothing that could start an agent daemon.
/// The host is only a connection of this test. It says that everything runs as the server wants it, and
/// refuses each request to it. The real worker starts a daemon as soon as it has downloaded its image.
pub struct WithoutAgents {
    pub database: TestDatabase,
    pub server: Server,
    pub alex: Browser,
    pub riley: Browser,
    /// The machine's settings, and how its users see it.
    pub settings: String,
    pub machine: String,
}

impl WithoutAgents {
    pub async fn new() -> Self {
        Self::with(&[]).await
    }

    /// With more settings for the server.
    pub async fn with(server: &[(&str, &str)]) -> Self {
        let (database, server, alex) = set_up_with(server).await;
        let (riley_path, riley) = invite(&server, &alex, "riley").await;
        let host = add_host(&alex, "Tower").await;
        let code = create_code(&alex, &host).await;
        let mut worker = FakeWorker::connect(&server).await;
        let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
        hello.backends = vec![Backend {
            name: "docker".into(),
            label: "Docker".into(),
            systems: vec!["linux".into()],
            containers: true,
            least_memory_mb: 64,
            ..Default::default()
        }];
        worker.introduce(hello).await.unwrap();
        tokio::spawn(worker.serve(streams::refuse));
        let settings = add_machine(&alex, &host, "Linux containers", "linux").await;
        let change = json!({
            "sandboxes": { "backend": "docker", "image": "test", "cpuMillis": 500, "memoryMb": 128 },
            "network": { "network": "proxy" }, "shares": shares(100, 100)
        });
        done(alex.patch(&settings, change).await).await;
        set_access(&alex, &settings, &riley_path, true).await;
        let machine = format!("/machines/{}", id(&settings));
        Self {
            database,
            server,
            alex,
            riley,
            settings,
            machine,
        }
    }
}
