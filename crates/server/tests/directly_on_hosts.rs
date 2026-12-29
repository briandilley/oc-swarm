//! Sandboxes in accounts directly on a host, with a stand-in for the worker. What the real one
//! does with them is in its own tests.

mod support;

use std::time::Duration;

use ed25519_dalek::SigningKey;
use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{
        Browser, PASSWORD, add, add_machine, audit, done, invite, person, refused, set_access,
        set_up,
    },
    home::shares,
    worker::{FakeWorker, add_host, create_code},
};
use swarm_protocol::{
    ACCOUNTS, OLDEST_WORKER, PROTOCOL_VERSION,
    v1::{
        Backend, Backends, Limits, NetworkKind, SandboxReport, SandboxReports, sandbox::Wanted,
        sandbox_report::Status, worker_message,
    },
};
use tokio::time::{sleep, timeout};

/// What an honest worker says about them.
fn accounts(problem: &str) -> Backend {
    Backend {
        name: ACCOUNTS.into(),
        label: "Directly on the host".into(),
        systems: vec!["linux".into()],
        problem: problem.into(),
        networks: vec![NetworkKind::Normal.into()],
        least_memory_mb: 64,
        ..Default::default()
    }
}

fn docker() -> Backend {
    Backend {
        name: "docker".into(),
        label: "Docker".into(),
        systems: vec!["linux".into()],
        containers: true,
        networks: vec![NetworkKind::Proxy.into(), NetworkKind::Normal.into()],
        ..Default::default()
    }
}

/// Alex's host, with a machine that Riley may use.
struct Tower {
    database: TestDatabase,
    server: Server,
    alex: Browser,
    riley: Browser,
    host: String,
    settings: String,
    machine: String,
}

impl Tower {
    async fn new() -> Self {
        Self::with("linux").await
    }

    async fn with(system: &str) -> Self {
        let (database, server, alex) = set_up().await;
        let (_, riley) = invite(&server, &alex, "riley").await;
        let host = add_host(&alex, "Tower").await;
        let settings = add_machine(&alex, &host, "Linux", system).await;
        set_access(&alex, &settings, &person(&alex, "riley").await, true).await;
        let machine = format!("/machines/{}", id(&settings));
        Self {
            database,
            server,
            alex,
            riley,
            host,
            settings,
            machine,
        }
    }

    /// With this key, and this ID of the computer's last start.
    async fn connect(&self, key: u8, boot_id: &str, backends: Vec<Backend>) -> FakeWorker {
        let known = self.alex.json(&self.host).await["joined"] == true;
        let code = if known {
            String::new()
        } else {
            create_code(&self.alex, &self.host).await
        };
        self.connect_with(key, &code, boot_id, backends).await
    }

    async fn connect_with(
        &self,
        key: u8,
        code: &str,
        boot_id: &str,
        backends: Vec<Backend>,
    ) -> FakeWorker {
        let mut worker = FakeWorker::connect(&self.server).await;
        let mut hello = worker.hello(&SigningKey::from_bytes(&[key; 32]), code);
        hello.boot_id = boot_id.into();
        hello.backends = backends;
        worker.introduce(hello).await.unwrap();
        worker
    }

    async fn allow(&self, server: &str) -> Response {
        let path = format!("{}/direct", self.host);
        let body = json!({ "server": server });
        self.alex.send(Method::PUT, &path, body).await
    }

    async fn turn_off(&self) {
        let path = format!("{}/direct", self.host);
        done(self.alex.delete(&path).await).await;
    }

    async fn is_on(&self) -> Value {
        self.alex.json(&self.host).await["direct"].clone()
    }

    /// The host shows what its worker said last.
    async fn shows(&self, problem: &str) {
        let shown = |host: &Value| {
            let mut all = host["backends"].as_array().unwrap().iter();
            all.any(|one| one["name"] == ACCOUNTS && one["problem"] == problem)
        };
        self.alex.wait_for(&self.host, shown).await;
    }

    async fn choose(&self, backend: &str) -> Response {
        let image = if backend == ACCOUNTS { "" } else { "test" };
        let sandboxes =
            json!({ "backend": backend, "image": image, "cpuMillis": 500, "memoryMb": 128 });
        let change = json!({ "sandboxes": sandboxes, "shares": shares(5, 5) });
        self.alex.patch(&self.settings, change).await
    }

    async fn network(&self, network: &str) -> Response {
        let change = json!({ "network": { "network": network } });
        self.alex.patch(&self.settings, change).await
    }

    async fn create(&self, name: &str) -> String {
        let list = format!("{}/sandboxes", self.machine);
        let made = add(&self.riley, &list, json!({ "name": name })).await;
        id(&made).into()
    }

    async fn state(&self, sandbox: &str, expected: &str) -> Value {
        let path = format!("/sandboxes/{sandbox}");
        let is_so = |sandbox: &Value| sandbox["state"] == expected;
        self.riley.wait_for(&path, is_so).await
    }

    async fn run(&self, sandbox: &str, running: bool) -> Response {
        let path = format!("/sandboxes/{sandbox}");
        let change = json!({ "running": running });
        self.riley.patch(&path, change).await
    }

    /// What the audit log says about turning it on and off.
    async fn log(&self) -> Vec<[String; 3]> {
        let all = audit(&self.alex).await.into_iter();
        let ours = all.filter(|[_, label, ..]| label.contains("directly on a host"));
        ours.map(|[actor, label, about, detail]| {
            assert_eq!(about, "Tower");
            [actor, label, detail]
        })
        .collect()
    }
}

fn id(path: &str) -> &str {
    path.rsplit('/').next().unwrap()
}

const ON: &str = "Let sandboxes run directly on a host";
const OFF: &str = "Turned off sandboxes directly on a host";
const ELSEWHERE: &str = "They said that the swarm's server runs on another computer";
const NORMAL: NetworkKind = NetworkKind::Normal;

#[tokio::test]
async fn alex_turns_them_on_for_a_host_that_can() {
    let tower = Tower::new().await;
    // Nobody knows yet what it can.
    let reason = refused(
        tower.allow("elsewhere").await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    assert!(reason.await.contains("Connect it first"));

    let problem = "This computer has no systemd.";
    let mut worker = tower
        .connect(1, "another", vec![docker(), accounts(problem)])
        .await;
    tower.shows(problem).await;
    let told = refused(
        tower.allow("elsewhere").await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    assert_eq!(told.await, problem);
    assert_eq!(tower.is_on().await, false);

    let fixed = Backends {
        backends: vec![docker(), accounts("")],
    };
    worker.send(worker_message::Body::Backends(fixed)).await;
    tower.shows("").await;
    // Off by default, also for whoever goes around the page.
    let reason = refused(
        tower.choose(ACCOUNTS).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    assert!(reason.await.contains("Turn on"));
    for wrong in [
        json!({}),
        json!({ "server": "maybe" }),
        json!({ "server": "here", "on": true }),
    ] {
        let path = format!("{}/direct", tower.host);
        let answer = tower.alex.send(Method::PUT, &path, wrong.clone()).await;
        assert!(answer.status().is_client_error(), "{wrong}");
    }
    let path = format!("{}/direct", tower.host);
    for method in [Method::PUT, Method::DELETE] {
        let answer = tower
            .riley
            .send(method, &path, json!({ "server": "here" }))
            .await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(tower.is_on().await, false);

    // Twice is once.
    for _ in 0..2 {
        done(tower.allow("elsewhere").await).await;
    }
    assert_eq!(tower.is_on().await, true);
    done(tower.allow("here").await).await;
    for _ in 0..2 {
        tower.turn_off().await;
    }
    assert_eq!(tower.is_on().await, false);
    let here = "The swarm's server may run on this computer too, which they accepted";
    let expected = [
        ["alex", ON, ELSEWHERE],
        ["alex", ON, here],
        ["alex", OFF, ""],
    ];
    assert_eq!(tower.log().await, expected);
}

#[tokio::test]
async fn riley_works_in_one_until_alex_turns_them_off() {
    let tower = Tower::new().await;
    let mut worker = tower
        .connect(1, "another", vec![docker(), accounts("")])
        .await;
    done(tower.allow("elsewhere").await).await;

    // They never have the proxy, whichever is chosen first.
    done(tower.network("proxy").await).await;
    let reason = refused(
        tower.choose(ACCOUNTS).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    assert!(reason.await.contains("always have the normal network"));
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    let reason = refused(
        tower.network("proxy").await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    assert!(reason.await.contains("always have the normal network"));

    let [runs, sleeps, stopped] = [
        tower.create("Runs").await,
        tower.create("Sleeps").await,
        tower.create("Stopped").await,
    ];
    let (running, off) = (Status::Running, Status::Stopped);
    for one in [&runs, &sleeps, &stopped] {
        let follow = worker.follow_with(one, Wanted::Running, running, NORMAL);
        follow.await;
        tower.state(one, "running").await;
    }
    done(tower.run(&stopped, false).await).await;
    worker.follow(&stopped, Wanted::Stopped, off).await;
    tower.state(&stopped, "stopped").await;
    tower
        .database
        .run(&format!(
            "UPDATE sandboxes SET wanted = 'stopped', reported = 'stopped', asleep_since = now()
             WHERE id = '{sleeps}'"
        ))
        .await;
    tower.state(&sleeps, "asleep").await;

    tower.turn_off().await;
    worker.follow(&runs, Wanted::Stopped, off).await;
    for one in [&runs, &sleeps] {
        let shown = tower.state(one, "stopped").await;
        let why = shown["stoppedBecause"].as_str().unwrap();
        assert!(why.contains("turned off this kind of sandbox"), "{why}");
    }
    // Riley stopped this one, and nobody else did.
    let shown = tower.state(&stopped, "stopped").await;
    assert_eq!(shown["stoppedBecause"], Value::Null);
    for one in [&runs, &sleeps, &stopped] {
        let reason = refused(tower.run(one, true).await, StatusCode::CONFLICT).await;
        assert!(reason.contains("turned off sandboxes"), "{reason}");
    }
    let shown = tower.riley.json(&tower.machine).await;
    let reason = shown["unavailable"].as_str().unwrap();
    assert!(reason.contains("turned off sandboxes"), "{reason}");
    let list = format!("{}/sandboxes", tower.machine);
    let more = tower.riley.post(&list, json!({ "name": "More" })).await;
    refused(more, StatusCode::CONFLICT).await;
    // Getting rid of one still works.
    done(tower.riley.delete(&format!("/sandboxes/{stopped}")).await).await;
    let gone = Status::Gone;
    worker.follow(&stopped, Wanted::Deleted, gone).await;

    // On again, nothing starts by itself. The machine is as it was.
    done(tower.allow("elsewhere").await).await;
    assert_eq!(tower.alex.json(&tower.settings).await["backend"], ACCOUNTS);
    tower.state(&runs, "stopped").await;
    done(tower.run(&runs, true).await).await;
    let follow = worker.follow_with(&runs, Wanted::Running, running, NORMAL);
    follow.await;
    tower.state(&runs, "running").await;
    let off = ["alex", OFF, "1 sandbox stopped"];
    let expected = [["alex", ON, ELSEWHERE], off, ["alex", ON, ELSEWHERE]];
    assert_eq!(tower.log().await, expected);
}

/// What a Mac says about them, where agents can run like that too. It has an answer for each.
fn on_a_mac(problem: &str, agents: &str) -> Backend {
    Backend {
        systems: vec!["macos".into()],
        agents: agents.is_empty(),
        agents_problem: Some(agents.into()),
        ..accounts(problem)
    }
}

impl Tower {
    /// Why Riley can't have an agent on the machine, if so.
    async fn no_agents(&self) -> String {
        let shown = self.riley.json(&self.machine).await;
        shown["noAgents"].as_str().unwrap_or_default().into()
    }

    async fn sign_in_to_claude(&self) -> Response {
        let machine = id(&self.settings);
        let new = json!({ "machineId": machine, "name": "Mine" });
        self.riley.post("/claude-plans", new).await
    }

    /// The agent daemon that the server wants next, if any.
    async fn agent(worker: &mut FakeWorker, wanted: Wanted) -> String {
        let asked = async {
            loop {
                let list = worker.list().await.sandboxes;
                let agent = list.into_iter().find(|one| one.agent.is_some());
                if let Some(agent) = agent.filter(|one| one.wanted() == wanted) {
                    return agent.backend;
                }
            }
        };
        timeout(Duration::from_secs(20), asked).await.unwrap()
    }
}

#[tokio::test]
async fn an_agent_runs_like_that_on_a_mac_without_containers_and_stays_there() {
    let tower = Tower::with("macos").await;
    let mut worker = tower.connect(1, "", vec![on_a_mac("", "")]).await;
    // Not before an administrator wants that.
    let or_else = "or to turn on sandboxes that run directly on it";
    assert!(tower.no_agents().await.contains(or_else));
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    assert_eq!(tower.no_agents().await, "");
    done(tower.sign_in_to_claude().await).await;
    assert_eq!(Tower::agent(&mut worker, Wanted::Running).await, ACCOUNTS);

    // It has conversations there, so it doesn't move once Docker works.
    let both = Backends {
        backends: vec![docker(), on_a_mac("", "")],
    };
    worker.send(worker_message::Body::Backends(both)).await;
    let has_docker = |host: &Value| host["backends"].as_array().unwrap().len() == 2;
    tower.alex.wait_for(&tower.host, has_docker).await;
    assert_eq!(tower.no_agents().await, "");
    assert_eq!(Tower::agent(&mut worker, Wanted::Running).await, ACCOUNTS);

    tower.turn_off().await;
    assert_eq!(Tower::agent(&mut worker, Wanted::Stopped).await, ACCOUNTS);
    let off = "Your agent on this machine runs directly on its computer, and an administrator has \
        turned that off.";
    assert_eq!(tower.no_agents().await, off);
    let again = refused(tower.sign_in_to_claude().await, StatusCode::CONFLICT);
    assert_eq!(again.await, off);
}

#[tokio::test]
async fn an_agent_gets_a_container_where_there_are_some() {
    let tower = Tower::with("macos").await;
    let mut worker = tower.connect(1, "", vec![docker(), on_a_mac("", "")]).await;
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    done(tower.sign_in_to_claude().await).await;
    assert_eq!(Tower::agent(&mut worker, Wanted::Running).await, "docker");

    // It waits for Docker, because it can't take its conversations along.
    let broken = Backend {
        problem: "Docker isn't running.".into(),
        ..docker()
    };
    let backends = vec![broken, on_a_mac("", "")];
    let told = worker_message::Body::Backends(Backends { backends });
    worker.send(told).await;
    let is_broken = |host: &Value| host["backends"][0]["problem"] == "Docker isn't running.";
    tower.alex.wait_for(&tower.host, is_broken).await;
    assert!(tower.no_agents().await.contains("Docker isn't running."));
}

impl Tower {
    /// What a Mac's worker says next, once the host shows it.
    async fn tell(&self, worker: &mut FakeWorker, backend: Backend) {
        // Something that changes each time.
        let least = self.alex.json(&self.host).await["backends"][0]["leastMemoryMb"].clone();
        let least = u32::try_from(least.as_u64().unwrap()).unwrap() + 1;
        let backend = Backend {
            least_memory_mb: least,
            ..backend
        };
        let backends = vec![backend];
        let told = worker_message::Body::Backends(Backends { backends });
        worker.send(told).await;
        let is_new = |host: &Value| host["backends"][0]["leastMemoryMb"] == least;
        self.alex.wait_for(&self.host, is_new).await;
    }
}

#[tokio::test]
async fn a_mac_offers_sandboxes_and_agents_apart() {
    let tower = Tower::with("macos").await;
    let neither = on_a_mac("No sandboxes yet.", "No agents yet.");
    let mut worker = tower.connect(1, "", vec![neither.clone()]).await;
    let no = StatusCode::UNPROCESSABLE_ENTITY;
    let reason = refused(tower.allow("elsewhere").await, no).await;
    assert_eq!(reason, "No sandboxes yet.");
    done(tower.network("normal").await).await;

    // Only agents.
    let agents = on_a_mac("No sandboxes yet.", "");
    tower.tell(&mut worker, agents.clone()).await;
    done(tower.allow("elsewhere").await).await;
    let reason = refused(tower.choose(ACCOUNTS).await, no).await;
    assert_eq!(reason, "No sandboxes yet.");

    // Only sandboxes.
    tower
        .tell(&mut worker, on_a_mac("", "No agents yet."))
        .await;
    done(tower.choose(ACCOUNTS).await).await;
    assert!(tower.no_agents().await.contains("can't run containers"));
    refused(tower.sign_in_to_claude().await, StatusCode::CONFLICT).await;

    // Both, and then an agent that is there already reads why it can't go on.
    tower.tell(&mut worker, on_a_mac("", "")).await;
    assert_eq!(tower.no_agents().await, "");
    done(tower.sign_in_to_claude().await).await;
    tower.tell(&mut worker, agents).await;
    assert_eq!(tower.no_agents().await, "");
    tower.tell(&mut worker, neither).await;
    assert!(tower.no_agents().await.ends_with(" No agents yet."));
}

/// It said the same about both, so nobody knows whether that is still true for each.
#[tokio::test]
async fn an_older_worker_on_a_mac_offers_neither() {
    let tower = Tower::with("macos").await;
    let older = |problem| Backend {
        agents: true,
        agents_problem: None,
        ..on_a_mac(problem, "")
    };
    let mut worker = tower.connect(1, "", vec![older("")]).await;
    let no = StatusCode::UNPROCESSABLE_ENTITY;
    let reason = refused(tower.allow("elsewhere").await, no).await;
    assert!(reason.contains("too old to say"), "{reason}");
    tower.tell(&mut worker, older("Turned off.")).await;
    let reason = refused(tower.allow("elsewhere").await, no).await;
    assert_eq!(reason, "Turned off.");

    // It was updated, turned on, and then somebody installed the older one again.
    tower.tell(&mut worker, on_a_mac("", "")).await;
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    assert_eq!(tower.no_agents().await, "");
    tower.tell(&mut worker, older("")).await;
    assert!(tower.no_agents().await.contains("can't run containers"));
}

/// It takes from the same as the sandboxes beside it.
#[tokio::test]
async fn an_agent_like_that_counts_for_the_limits_of_the_host() {
    let tower = Tower::with("macos").await;
    let with = |memory_mb| Backend {
        most: Some(Limits {
            memory_mb: Some(memory_mb),
            ..Default::default()
        }),
        ..on_a_mac("", "")
    };
    let mut worker = tower.connect(1, "", vec![with(1000)]).await;
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    // An agent has 1 GB, and a sandbox 128 MB.
    let reason = refused(tower.sign_in_to_claude().await, StatusCode::CONFLICT).await;
    let limit = "memory limit for sandboxes that run directly";
    assert!(reason.contains(limit), "{reason}");

    let backends = vec![with(1200)];
    let more = worker_message::Body::Backends(Backends { backends });
    worker.send(more).await;
    let has_more = |host: &Value| host["backends"][0]["most"]["memoryMb"] == 1200;
    tower.alex.wait_for(&tower.host, has_more).await;
    done(tower.sign_in_to_claude().await).await;
    tower.create("One").await;
    let shown = tower.riley.json(&tower.machine).await;
    let reason = shown["full"]["reason"].as_str().unwrap_or_default();
    assert!(reason.contains(limit), "{shown}");
}

/// Nothing keeps an agent to its allowed destinations there, whatever a host says.
#[tokio::test]
async fn an_agent_never_runs_like_that_on_linux() {
    let tower = Tower::new().await;
    let claims = Backend {
        agents: true,
        agents_problem: Some(String::new()),
        ..accounts("")
    };
    let _worker = tower.connect(1, "another", vec![claims]).await;
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    assert!(tower.no_agents().await.contains("can't run containers"));
    refused(tower.sign_in_to_claude().await, StatusCode::CONFLICT).await;
}

/// Its sandbox would start by itself as soon as there is a place, and keep the prompt waiting for days.
#[tokio::test]
async fn a_prompt_that_waits_for_one_starts_nothing_later() {
    let tower = Tower::new().await;
    let mut worker = tower
        .connect(1, "another", vec![docker(), accounts("")])
        .await;
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    let one = json!({ "shares": shares(5, 1) });
    done(tower.alex.patch(&tower.settings, one).await).await;
    let first = tower.create("First").await;
    let running = Status::Running;
    let follow = worker.follow_with(&first, Wanted::Running, running, NORMAL);
    follow.await;
    let connection = json!({
        "name": "AI", "provider": "compatible", "address": "https://model.test/v1",
        "key": "sk-test-0123456789",
    });
    let ai = done(tower.riley.post("/ai-connections", connection).await).await;
    let new = json!({
        "machineId": id(&tower.machine), "aiConnectionId": ai["id"], "model": "small",
        "text": "Hello",
    });
    let session = done(tower.riley.post("/sessions", new).await).await;
    let session = format!("/sessions/{}", session["id"].as_str().unwrap());
    let waits = "SELECT (waits_since IS NOT NULL)::text FROM sessions";
    assert_eq!(tower.database.text(waits).await, "true");

    tower.turn_off().await;
    assert_eq!(tower.database.text(waits).await, "false");
    let shown = tower.riley.json(&session).await.to_string();
    assert!(shown.contains("turned off this kind of sandbox"), "{shown}");
    done(tower.allow("elsewhere").await).await;
    // Longer than the server takes to look who can go on.
    sleep(Duration::from_secs(11)).await;
    let running = "SELECT count(*)::text FROM sandboxes WHERE wanted = 'running'";
    assert_eq!(tower.database.text(running).await, "0");
}

#[tokio::test]
async fn turning_them_off_leaves_containers_alone() {
    let tower = Tower::new().await;
    let mut worker = tower
        .connect(1, "another", vec![docker(), accounts("")])
        .await;
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    let direct = tower.create("Direct").await;
    let running = Status::Running;
    let follow = worker.follow_with(&direct, Wanted::Running, running, NORMAL);
    follow.await;
    tower.state(&direct, "running").await;
    // The one that is there stays as it is.
    done(tower.choose("docker").await).await;
    let container = tower.create("Container").await;
    let follow = worker.follow_with(&container, Wanted::Running, running, NORMAL);
    follow.await;
    tower.state(&container, "running").await;
    tower.turn_off().await;
    let stopped = Status::Stopped;
    worker.follow(&direct, Wanted::Stopped, stopped).await;
    tower.state(&direct, "stopped").await;
    tower.state(&container, "running").await;
    refused(tower.run(&direct, true).await, StatusCode::CONFLICT).await;

    // One that runs directly on the host can't get the proxy, so it stops with that.
    done(tower.allow("elsewhere").await).await;
    done(tower.run(&direct, true).await).await;
    let follow = worker.follow_with(&direct, Wanted::Running, running, NORMAL);
    follow.await;
    done(tower.network("proxy").await).await;
    worker.follow(&direct, Wanted::Stopped, stopped).await;
    tower.state(&direct, "stopped").await;
    let reason = refused(tower.run(&direct, true).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("only allows the proxy"), "{reason}");
    let log = audit(&tower.alex).await;
    let changed = log.iter().rfind(|entry| entry[1].contains("may connect"));
    let detail = &changed.unwrap()[3];
    assert!(detail.ends_with(". 1 sandbox stopped"), "{detail}");
}

/// Root on the host decides that, whatever an administrator allows here.
#[tokio::test]
async fn all_of_them_together_have_the_limits_of_the_host() {
    let tower = Tower::new().await;
    let mut offered = accounts("");
    offered.most = Some(Limits {
        sandboxes: Some(3),
        cpu_millis: Some(9000),
        memory_mb: Some(300),
        ..Default::default()
    });
    let mut worker = tower.connect(1, "another", vec![docker(), offered]).await;
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    // Containers don't count for it, before or after.
    done(tower.choose("docker").await).await;
    let running = Status::Running;
    let container = tower.create("Container").await;
    let follow = worker.follow_with(&container, Wanted::Running, running, NORMAL);
    follow.await;
    done(tower.choose(ACCOUNTS).await).await;
    assert_eq!(tower.riley.json(&tower.machine).await["room"], 2);
    let mut all = Vec::new();
    for name in ["One", "Two"] {
        let one = tower.create(name).await;
        let follow = worker.follow_with(&one, Wanted::Running, running, NORMAL);
        follow.await;
        all.push(one);
    }
    // Each has 128 MB. The third may exist, but not run.
    let shown = tower.riley.json(&tower.machine).await;
    let reason = shown["full"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("memory limit for sandboxes that run directly"),
        "{reason}"
    );
    let third = tower.create("Three").await;
    refused(tower.run(&third, true).await, StatusCode::CONFLICT).await;
    done(tower.run(&all[0], false).await).await;
    done(tower.run(&third, true).await).await;
    let list = format!("{}/sandboxes", tower.machine);
    let fourth = tower.riley.post(&list, json!({ "name": "Four" })).await;
    let reason = refused(fourth, StatusCode::CONFLICT).await;
    assert!(
        reason.contains("sandbox limit for sandboxes that run directly"),
        "{reason}"
    );
    done(tower.choose("docker").await).await;
    tower.create("Another container").await;
}

/// Only Linux has something that both can compare.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_servers_own_computer_needs_more() {
    use swarm_protocol::boot_id;

    let tower = Tower::new().await;
    let worker = tower.connect(1, &boot_id(), vec![accounts("")]).await;
    assert_eq!(tower.alex.json(&tower.host).await["besideServer"], true);
    // Whoever says something else is surely wrong.
    let reason = refused(
        tower.allow("elsewhere").await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    assert!(reason.await.contains("runs on this computer too"));
    assert_eq!(tower.is_on().await, false);
    done(tower.allow("here").await).await;
    assert_eq!(tower.is_on().await, true);
    // It stays on when it connects again.
    drop(worker);
    let worker = tower.connect(1, &boot_id(), vec![accounts("")]).await;
    assert_eq!(tower.is_on().await, true);

    // Someone said that the server is elsewhere, and later it turns out to be here.
    drop(worker);
    let worker = tower.connect(1, "another", vec![accounts("")]).await;
    assert_eq!(tower.alex.json(&tower.host).await["besideServer"], false);
    done(tower.allow("elsewhere").await).await;
    drop(worker);
    let _worker = tower.connect(1, &boot_id(), vec![accounts("")]).await;
    assert_eq!(tower.is_on().await, false);
    let log = tower.log().await;
    let why = "The swarm's server runs on this computer too, which nobody had accepted";
    assert_eq!(*log.last().unwrap(), ["", OFF, why]);
}

/// They were turned on for the computer that had the old key.
#[tokio::test]
async fn a_host_that_joins_again_starts_without_them() {
    let tower = Tower::new().await;
    let worker = tower.connect(1, "another", vec![accounts("")]).await;
    done(tower.allow("here").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    let sandbox = tower.create("Tests").await;
    drop(worker);
    let code = create_code(&tower.alex, &tower.host).await;
    let mut worker = tower
        .connect_with(2, &code, "third", vec![accounts("")])
        .await;
    assert_eq!(tower.is_on().await, false);
    let stopped = Status::Stopped;
    worker.follow(&sandbox, Wanted::Stopped, stopped).await;
    tower.state(&sandbox, "stopped").await;
    let why = "The host joined again, and may be another computer now. 1 sandbox stopped";
    assert_eq!(*tower.log().await.last().unwrap(), ["", OFF, why]);
}

/// The backup may be from before they were turned off, and its new server on any computer.
#[tokio::test]
async fn a_restored_server_starts_without_them() {
    let mut tower = Tower::new().await;
    let worker = tower.connect(1, "another", vec![accounts("")]).await;
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    let sandbox = tower.create("Tests").await;
    drop(worker);
    tower.server.process.kill().await.unwrap();
    tower.database.finish_restore().await;
    tower.server.start_again(&tower.database, &[]).await;
    done(tower.alex.sign_in("alex", PASSWORD).await).await;
    done(tower.alex.post("/open", Value::Null).await).await;
    done(tower.riley.sign_in("riley", PASSWORD).await).await;

    let _worker = tower.connect(1, "another", vec![accounts("")]).await;
    assert_eq!(tower.is_on().await, false);
    let reason = refused(tower.run(&sandbox, true).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("turned off sandboxes"), "{reason}");
    let why = "The server was restored from a backup, and may be on another computer now";
    assert_eq!(*tower.log().await.last().unwrap(), ["", OFF, why]);
    done(tower.allow("elsewhere").await).await;
    done(tower.run(&sandbox, true).await).await;
}

#[tokio::test]
async fn older_workers_go_on_without_them() {
    let tower = Tower::new().await;
    for version in [OLDEST_WORKER, PROTOCOL_VERSION - 1] {
        let code = match version {
            OLDEST_WORKER => create_code(&tower.alex, &tower.host).await,
            _ => String::new(),
        };
        let mut worker = FakeWorker::connect(&tower.server).await;
        let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
        hello.protocol_version = version;
        hello.backends = vec![docker()];
        worker.introduce(hello).await.unwrap();
        let shown = tower.alex.json(&tower.host).await;
        assert_eq!(shown["direct"], false);
        assert_eq!(shown["besideServer"], false);
        let refusal = tower.allow("here").await;
        let reason = refused(refusal, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(reason.contains("with a new worker"), "{reason}");
        done(tower.network("proxy").await).await;
        done(tower.choose("docker").await).await;
        let sandbox = tower.create(&format!("With {version}")).await;
        let (wanted, status) = (Wanted::Running, Status::Running);
        worker.follow(&sandbox, wanted, status).await;
        tower.state(&sandbox, "running").await;
    }
}

/// Riley's agent daemon ends, and the server notes that in all of its sessions. At the same moment, a
/// change stops some of them, and then has something to do with the first one. Nobody may lose what they
/// may no longer have only until PostgreSQL ends that change, because it found it waiting for the other.
/// `first` is what the first session has.
async fn goes_through(first: &str, change: impl AsyncFnOnce(&Tower) -> Response) -> Tower {
    let tower = Tower::new().await;
    let mut worker = tower
        .connect(1, "another", vec![docker(), accounts("")])
        .await;
    done(tower.allow("elsewhere").await).await;
    done(tower.network("normal").await).await;
    done(tower.choose(ACCOUNTS).await).await;
    let sandbox = tower.create("Direct").await;
    let follow = worker.follow_with(&sandbox, Wanted::Running, Status::Running, NORMAL);
    follow.await;
    tower.state(&sandbox, "running").await;
    let [agent, one, two, three] =
        [9, 1, 2, 3].map(|n| format!("{n}0000000-0000-4000-8000-000000000000"));
    // Nothing gets a place on a host that drains, so the first one goes on waiting.
    let database = &tower.database;
    let work = format!(
        "UPDATE hosts SET draining = true;
         INSERT INTO agents (id, host_id, owner_id, backend, reported)
             SELECT '{agent}', host_id, owner_id, 'docker', 'preparing'
             FROM sandboxes s JOIN machines m ON m.id = machine_id;
         INSERT INTO sessions (id, owner_id, agent_id, machine_id, machine_name, sandbox_id, model, working)
             SELECT new.id::uuid, owner_id, '{agent}', machine_id, 'Linux', s.id, 'small', new.id <> '{one}'
             FROM sandboxes s, (VALUES ('{one}'), ('{two}'), ('{three}')) AS new (id);
         UPDATE sessions SET {first} WHERE id = '{one}'"
    );
    database.run(&work).await;
    let hold = async |session: &str| {
        let hold = format!("SELECT 1 FROM sessions WHERE id = '{session}' FOR UPDATE");
        database.hold(&hold).await
    };
    let waits = async |what: &str, query: &str| {
        let waiting = format!(
            "SELECT count(*)::text FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock' AND {query}"
        );
        let waits = async {
            while database.text(&waiting).await == "0" {
                sleep(Duration::from_millis(50)).await;
            }
        };
        let waited = timeout(Duration::from_secs(20), waits).await;
        waited.unwrap_or_else(|_| panic!("{what} never waited"));
    };

    // The server comes to the first one, and the change to the last.
    let held = (hold(&one).await, hold(&three).await);
    let report = SandboxReport {
        id: agent,
        status: Status::Stopped.into(),
        ..Default::default()
    };
    let reports = SandboxReports {
        reports: vec![report],
        ..Default::default()
    };
    worker
        .send(worker_message::Body::SandboxReports(reports))
        .await;
    let all = "LIKE '%FROM sessions WHERE agent_id = $1 ORDER BY id FOR UPDATE%'";
    waits("the server", &format!("query {all}")).await;
    let both = async {
        // Not by how it ends, because PostgreSQL only shows how a long one begins.
        let other = format!("query LIKE '%sessions%' AND query NOT {all}");
        waits("the change", &other).await;
        let (first, last) = held;
        drop(first);
        // PostgreSQL looks once whether someone who waits holds up others, after a second. After that, it
        // would be the change that finds out, and ends.
        sleep(Duration::from_secs(2)).await;
        drop(last);
    };
    let (answer, ()) = tokio::join!(change(&tower), both);
    done(answer).await;
    let stopping =
        "SELECT string_agg(left(id::text, 1), '' ORDER BY id) FROM sessions WHERE stopping";
    assert_eq!(database.text(stopping).await, "23");
    tower
}

const WAITS: &str = "waits_since = now(), waits_for = 'draining'";
const WAITING: &str = "SELECT count(*)::text FROM sessions WHERE waits_since IS NOT NULL";

#[tokio::test]
async fn they_can_be_turned_off_while_an_agent_daemon_ends() {
    let tower = goes_through(WAITS, async |tower| {
        tower.alex.delete(&format!("{}/direct", tower.host)).await
    })
    .await;
    assert_eq!(tower.is_on().await, false);
    assert_eq!(tower.database.text(WAITING).await, "0");
}

#[tokio::test]
async fn access_can_be_taken_away_while_an_agent_daemon_ends() {
    let tower = goes_through(WAITS, async |tower| {
        let riley = person(&tower.alex, "riley").await;
        let riley = riley.replace("/people/", "person-");
        let path = format!("{}/access/{riley}", tower.settings);
        tower.alex.delete(&path).await
    })
    .await;
    assert_eq!(tower.database.text(WAITING).await, "0");
    let status = tower.riley.get(&tower.machine).await.status();
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_host_can_be_disconnected_while_an_agent_daemon_ends() {
    let tower = goes_through("lost = true", async |tower| {
        let path = format!("{}/revoke", tower.host);
        tower.alex.post(&path, json!({})).await
    })
    .await;
    assert_eq!(tower.alex.json(&tower.host).await["revoked"], true);
}
