//! Everything that sandboxes need: people, a host and a machine.

use std::process::Stdio;

use serde_json::{Value, json};
use tokio::process::{Child, Command};

use super::{
    Server, TestDatabase,
    browser::{Browser, add_machine, done, invite, set_access, set_up},
    command,
    worker::{TestHost, running_host},
};

/// Alex's host with a machine that Riley may use.
pub struct Home {
    pub database: TestDatabase,
    pub server: Server,
    pub alex: Browser,
    pub riley: Browser,
    pub host: String,
    pub worker_files: TestHost,
    pub worker: Child,
    /// Its settings, and how its users see it.
    pub settings: String,
    pub machine: String,
}

impl Home {
    pub async fn new() -> Self {
        Self::with(&[]).await
    }

    /// With more settings for the worker.
    pub async fn with(settings: &[(&str, &str)]) -> Self {
        let (database, server, alex) = set_up().await;
        let (riley_path, riley) = invite(&server, &alex, "riley").await;
        let (host, worker_files, worker) = running_host(&server, &alex, "Tower", settings).await;
        let settings = add_machine(&alex, &host, "Linux containers", "linux").await;
        set_access(&alex, &settings, &riley_path, true).await;
        let machine = format!("/machines/{}", id(&settings));
        Self {
            database,
            server,
            alex,
            riley,
            host,
            worker_files,
            worker,
            settings,
            machine,
        }
    }

    /// At the same address, so that everyone finds it again.
    pub async fn restart_server(&mut self) {
        self.server.process.kill().await.unwrap();
        self.start_server_again().await;
        self.alex.wait_until_online(&self.host, true).await;
    }

    pub async fn start_server_again(&mut self) {
        let address = self.server.url.replace("http://", "");
        let mut command = command(&self.database.url());
        command.env("SWARM_LISTEN", address);
        self.server = Server::run(command).await;
        self.server.wait_for_ready(200).await;
    }

    pub async fn kill_worker(&mut self) {
        self.worker.kill().await.unwrap();
        self.alex.wait_until_online(&self.host, false).await;
    }

    pub async fn start_worker_again(&mut self) {
        (self.worker, self.worker_files.log) = self.worker_files.run_logged();
        self.alex.wait_until_online(&self.host, true).await;
    }

    pub async fn use_image(&self, image: &str) {
        let settings = json!({
            "backend": "docker", "image": image, "cpuMillis": 500, "memoryMb": 128
        });
        let change = json!({ "sandboxes": settings });
        done(self.alex.patch(&self.settings, change).await).await;
    }

    pub async fn create(&self, name: &str) -> String {
        let sandboxes = format!("{}/sandboxes", self.machine);
        let body = json!({ "name": name });
        let added = done(self.riley.post(&sandboxes, body).await).await;
        format!("/sandboxes/{}", added["id"].as_str().unwrap())
    }

    pub async fn wait_until(&self, sandbox: &str, state: &str) -> Value {
        let is = |sandbox: &Value| sandbox["state"] == state;
        self.riley.wait_for(sandbox, is).await
    }

    pub async fn wait_until_gone(&self, sandbox: &str) {
        let list = format!("{}/sandboxes", self.machine);
        let gone = |list: &Value| !list.to_string().contains(id(sandbox));
        self.riley.wait_for(&list, gone).await;
    }

    /// The containers on this host, by any label.
    pub async fn containers(&self, label: &str) -> String {
        docker(&["ps", "-aq", "--filter", &format!("label={label}")]).await
    }

    pub async fn container(&self, sandbox: &str) -> String {
        let label = format!("swarm.sandbox={}", id(sandbox));
        self.containers(&label).await
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // A failed test says what its worker was doing.
        if std::thread::panicking() {
            eprintln!("The worker's log:\n{}", self.worker_files.log.text());
        }
        // Stopped first, or it would make them again.
        let _ = self.worker.start_kill();
        let list = format!("docker ps -aq --filter label=swarm.host={}", id(&self.host));
        std::process::Command::new("sh")
            .args(["-c", &format!("sleep 0.2; {list} | xargs docker rm -f")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
    }
}

pub fn id(path: &str) -> &str {
    path.rsplit('/').next().unwrap()
}

pub async fn docker(args: &[&str]) -> String {
    let output = Command::new("docker").args(args).output().await.unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
