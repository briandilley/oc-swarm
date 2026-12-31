//! Agent daemons without containers of their own. Two user numbers in one container stand for their
//! accounts, because that is all that keeps them apart there. The rest is real: the worker's keeper,
//! the helper and the daemon's program.

mod support;

use std::{collections::HashMap, env::consts::ARCH, process::Stdio, sync::Arc, time::Duration};

use async_trait::async_trait;
use support::{Helper, PROXY, TestDocker, helpers, no_claude, no_programs, reply, spec};
use swarm_protocol::{
    AGENT_DAEMON, AGENT_PORT, SHARES_COMPUTER, WORKSPACE,
    v1::{
        Agent, Connect, Machine, Network, NetworkKind, Sandbox, Sandboxes, helper_reply::Body,
        helper_request::Body as Request, sandbox::Wanted,
    },
};
use swarm_worker::{
    agents::{IMAGE, Program},
    backend::{
        About, Activity, Backend, Condition, Failure, Folders, Found, Io, Readiness, Spec, System,
    },
    keeper::Keeper,
    network,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::watch,
    time::{sleep, timeout},
};

const ALEX: u32 = 70001;
const RILEY: u32 = 70002;
/// Includes the time that a daemon takes to start on a busy computer.
const PATIENCE: Duration = Duration::from_secs(90);
/// Any ID, for an AI connection and a session.
const CONNECTION: &str = "33333333-3333-4333-8333-333333333333";
/// Stands in for an AI service. Its agent writes a file, and then says that it is done.
const SERVICE: &str = r#"
require("node:http").createServer(async (request, response) => {
  let text = ""
  for await (const part of request) text += part
  const { messages, tools } = JSON.parse(text)
  const input = JSON.stringify({ path: "note.txt", content: "Bread" })
  const call = { index: 0, id: "one", type: "function", function: { name: "write", arguments: input } }
  const uses = tools && messages.at(-1).role === "user"
  const say = (delta, finish_reason = null) =>
    response.write(`data: ${JSON.stringify({ id: "x", created: 1, model: "small", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason }] })}\n\n`)
  response.writeHead(200, { "content-type": "text/event-stream" })
  say(uses ? { tool_calls: [call] } : { content: "Done" })
  say({}, uses ? "tool_calls" : "stop")
  response.end("data: [DONE]\n\n")
}).listen(8000, "127.0.0.1")
"#;

/// Runs daemons in accounts that are there already.
struct Computer {
    name: String,
    /// The user number and owner for each ID.
    daemons: HashMap<String, (u32, &'static str)>,
}

impl Computer {
    async fn new(docker: &TestDocker, daemons: HashMap<String, (u32, &'static str)>) -> Self {
        let name = format!("swarm-{}", docker.host);
        let label = format!("--label=swarm.host={}", docker.host);
        let run = ["run", "-d", "--init", "--network=none", &label, "--name"];
        run_docker(&[&run[..], &[&name, IMAGE, "sleep", "3600"]].concat()).await;
        let computer = Self { name, daemons };
        computer.as_root("mkdir /programs /accounts").await;
        let helper = helpers()[0].join(format!("swarm-helper-{ARCH}"));
        let into = format!("{}:/programs/helper", computer.name);
        run_docker(&["cp", helper.to_str().unwrap(), &into]).await;
        computer.as_root("chmod 755 /programs/helper").await;
        for (user, _) in computer.daemons.values() {
            let Folders {
                home, workspace, ..
            } = folders(*user);
            let make = format!(
                "mkdir -p {home} {workspace}; chown {user}:{user} {home} {workspace}; chmod 700 {home}"
            );
            computer.as_root(&make).await;
        }
        computer
    }

    async fn as_root(&self, script: &str) -> String {
        run_docker(&["exec", &self.name, "sh", "-c", script]).await
    }

    /// Runs something next to a daemon, as its account.
    async fn inside(&self, id: &str, script: &str) -> String {
        let user = format!("--user={0}:{0}", self.daemons[id].0);
        run_docker(&["exec", &user, &self.name, "sh", "-c", script]).await
    }
}

fn folders(user: u32) -> Folders {
    let within = |name: &str| format!("/accounts/{user}/{name}");
    Folders {
        workspace: within("workspace"),
        home: within("home"),
        programs: "/programs".into(),
    }
}

async fn run_docker(arguments: &[&str]) -> String {
    let done = Command::new("docker").args(arguments).output().await;
    let done = done.unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
    String::from_utf8(done.stdout).unwrap()
}

#[async_trait]
impl Backend for Computer {
    fn about(&self) -> About {
        About {
            label: "Accounts",
            systems: &["linux"],
            containers: true,
            agents: Some(System::Linux),
            least_memory_mb: 64,
            networks: &[PROXY],
        }
    }

    async fn readiness(&self) -> Readiness {
        Readiness::default()
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        let found = self.daemons.iter().map(|(id, (_, owner))| Found {
            root: false,
            no_root: None,
            earlier_setup: false,
            id: id.clone(),
            owner: (*owner).into(),
            machine: String::new(),
            condition: Condition::Running,
            network: PROXY,
            problem: None,
        });
        Ok(found.collect())
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure> {
        let user = self.daemons[id].0;
        let Folders {
            home, workspace, ..
        } = folders(user);
        let mut helper = Command::new("docker")
            .args(["exec", "--interactive", "--workdir=/"])
            .arg(format!("--user={user}:{user}"))
            .arg(format!("--env=HOME={home}"))
            .arg(format!("--env={}={workspace}", WORKSPACE.0))
            .args([&self.name, "/programs/helper", "serve"])
            .args([SHARES_COMPUTER, AGENT_DAEMON])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdin, stdout) = (helper.stdin.take().unwrap(), helper.stdout.take().unwrap());
        Ok(Box::new(tokio::io::join(stdout, stdin)))
    }

    fn folders(&self, id: &str) -> Folders {
        folders(self.daemons[id].0)
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        Ok(HashMap::new())
    }

    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
        Ok(HashMap::new())
    }

    async fn create(&self, _: &Spec) -> Result<(), Failure> {
        unreachable!("they are there already")
    }

    async fn start(&self, _: &str, _: NetworkKind) -> Result<(), Failure> {
        unreachable!("they always run")
    }

    async fn stop(&self, _: &str) -> Result<(), Failure> {
        Ok(())
    }

    async fn delete(&self, _: &str) -> Result<(), Failure> {
        unreachable!("they stay")
    }
}

/// Asks a daemon in the way that the server does.
async fn ask(keeper: &Keeper, (id, owner): (&str, &str), path: &str, body: &str) -> String {
    let asked = async {
        let mut stream = loop {
            // It may still be starting.
            match keeper.open_agent(id, owner).await {
                Ok(stream) => break stream,
                Err(_) => sleep(Duration::from_millis(200)).await,
            }
        };
        let length = body.len();
        let request = format!(
            "POST /{path} HTTP/1.1\r\nHost: agent\r\nContent-Length: {length}\r\n\
             Connection: close\r\n\r\n{body}"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    };
    timeout(PATIENCE, asked).await.unwrap()
}

#[tokio::test]
async fn daemons_in_accounts_work_and_never_reach_each_other() {
    let docker = TestDocker::new();
    let own = spec(support::IMAGE);
    docker.backend.create(&own).await.unwrap();
    assert_eq!(
        docker.inside(&own.id, "mkdir -m 777 /workspace/one").await,
        ""
    );
    let (alexs, rileys) = (spec("").id, spec("").id);
    let daemons = [
        (alexs.clone(), (ALEX, "alex")),
        (rileys.clone(), (RILEY, "riley")),
    ];
    let computer = Arc::new(Computer::new(&docker, HashMap::from(daemons)).await);

    let containers = swarm_worker::docker::Docker::new(&docker.host, helpers());
    let backends = HashMap::from([
        ("docker", Arc::new(containers) as Arc<dyn Backend>),
        ("computer", computer.clone() as _),
    ]);
    let (_lock, unlocked) = watch::channel(false);
    let program = Program {
        folders: helpers(),
        claude: no_claude(),
        sent: no_programs(),
    };
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, program);
    let daemon = |id: &str, owner: &str| Sandbox {
        id: id.into(),
        owner_id: owner.into(),
        wanted: Wanted::Running.into(),
        has_run: true,
        backend: "computer".into(),
        cpu_millis: 500,
        memory_mb: 512,
        agent: Some(Agent::default()),
        ..Default::default()
    };
    let sandbox = Sandbox {
        id: own.id.clone(),
        owner_id: own.owner.clone(),
        machine_id: own.machine.clone(),
        wanted: Wanted::Running.into(),
        has_run: true,
        backend: "docker".into(),
        image: own.image.clone(),
        cpu_millis: own.cpu_millis,
        memory_mb: own.memory_mb,
        ..Default::default()
    };
    keeper.want(Sandboxes {
        sandboxes: vec![daemon(&alexs, "alex"), daemon(&rileys, "riley"), sandbox],
        machines: vec![Machine {
            id: own.machine.clone(),
            network: Some(Network {
                kind: PROXY.into(),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    });

    // Both answer, and only as their own accounts.
    let (alex, riley) = ((&*alexs, "alex"), (&*rileys, "riley"));
    for of in [alex, riley] {
        let answer = ask(&keeper, of, "sessions", "null").await;
        assert!(answer.contains(r#"{"sessions":[]}"#), "{answer}");
    }
    for (id, user) in [(&alexs, ALEX), (&rileys, RILEY)] {
        let own = format!("stat -c %u /accounts/{user}/home/.swarm-daemon/opencode.db");
        assert_eq!(computer.inside(id, &own).await, format!("{user}\n"));
        let rights = format!("stat -c '%u %a' {}/.swarm-agent", folders(user).home);
        assert_eq!(computer.inside(id, &rights).await, format!("{user} 700\n"));
    }
    assert_eq!(
        computer.as_root("ls -d /home/agent 2>&1 || true").await,
        "ls: /home/agent: No such file or directory\n"
    );
    // Nothing listens on a port that everybody could open.
    let ports = "cat /proc/net/tcp /proc/net/tcp6 | awk '$4 == \"0A\"'";
    assert_eq!(computer.as_root(ports).await, "");

    // Neither gets to the other, nor to what leads from there to the worker.
    let reach = |user: u32, folder: &str| {
        format!(
            "node -e '
                const socket = require(\"net\").connect(\"/accounts/{user}/home/{folder}/socket\")
                socket.on(\"connect\", () => (console.log(\"open\"), socket.destroy()))
                socket.on(\"error\", (error) => console.log(error.code))'
            ls /accounts/{user}/home 2>&1 | grep -c denied"
        )
    };
    for folder in [".swarm-agent", ".swarm-logins"] {
        assert_eq!(
            computer
                .inside(&alexs, &format!("{} || true", reach(ALEX, folder)))
                .await,
            "open\n0\n"
        );
        assert_eq!(
            computer.inside(&alexs, &reach(RILEY, folder)).await,
            "EACCES\n1\n"
        );
        assert_eq!(
            computer.inside(&rileys, &reach(ALEX, folder)).await,
            "EACCES\n1\n"
        );
    }

    // Each daemon only reaches the sandboxes of its owner.
    let read = |user: u32| {
        let connect = format!("CONNECT {}.sandbox:80 HTTP/1.1", own.id);
        format!(
            "node -e '
                const socket = require(\"net\").connect(\"/accounts/{user}/home/.swarm-logins/socket\")
                socket.write(\"{connect}\\r\\n\\r\\n\")
                socket.on(\"data\", (data) => (console.log(String(data).split(\"\\r\\n\")[0]), socket.destroy()))'"
        )
    };
    let ready = "HTTP/1.1 200 Connection established\n";
    assert_eq!(computer.inside(&rileys, &read(RILEY)).await, ready);
    let refused = "HTTP/1.1 502 Bad Gateway\n";
    assert_eq!(computer.inside(&alexs, &read(ALEX)).await, refused);

    // Riley's agent works in Riley's sandbox.
    let service = ["exec", "-d", &computer.name, "node", "-e", SERVICE];
    run_docker(&service).await;
    let connections = format!(
        r#"{{"services":[{{"id":"{CONNECTION}","provider":"compatible","address":"http://127.0.0.1:8000/v1",
        "key":"secret","models":["small"]}}],"plan":false}}"#
    );
    let answer = ask(&keeper, riley, "connections", &connections).await;
    assert!(answer.starts_with("HTTP/1.1 204 "), "{answer}");
    let prompt = format!(
        r#"{{"id":"msg_{CONNECTION}","text":"Write it down","message":null,"files":[],"sandbox":"{}",
        "folder":"one","connection":"{CONNECTION}","model":"small","plan":false,"first":true}}"#,
        own.id
    );
    let worked = async {
        let path = format!("sessions/{CONNECTION}/prompts");
        while !ask(&keeper, riley, &path, &prompt)
            .await
            .starts_with("HTTP/1.1 204 ")
        {
            sleep(Duration::from_millis(200)).await;
        }
        while docker.inside(&own.id, "cat /workspace/one/note.txt").await != "Bread" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(PATIENCE, worked).await.unwrap();

    // One that crashes comes back, although its socket is still there.
    let end = "for one in $(pgrep -f '^node .*swarm-daemon.mjs$'); do
        kill -9 $one 2> /dev/null && echo ended; done; true";
    assert_eq!(computer.inside(&rileys, end).await, "ended\n");
    let back = async {
        // The old one may still get the first of these.
        while !ask(&keeper, riley, "sessions", "null")
            .await
            .contains(CONNECTION)
        {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(PATIENCE, back).await.unwrap();

    // The helper only leads to a daemon of its own account, whatever is in its place.
    let folder = format!("{}/.swarm-agent", folders(ALEX).home);
    let instead = format!(
        "rm -r {folder}; mkdir -m 755 {folder}; node -e '
            const server = require(\"net\").createServer((socket) => (console.log(\"heard\"), socket.end()))
            server.listen(\"{folder}/socket\", () => require(\"fs\").chmodSync(\"{folder}/socket\", 0o777))
            setTimeout(() => process.exit(), 5000)'"
    );
    let (heard, refused) = tokio::join!(computer.as_root(&instead), async {
        let is_there =
            format!("until [ \"$(stat -c %a {folder}/socket)\" = 777 ]; do sleep 0.1; done");
        computer
            .inside(&alexs, &format!("{is_there} 2> /dev/null"))
            .await;
        let helper = Helper::connect(&*computer, &alexs).await;
        let port = AGENT_PORT.into();
        reply(&mut helper.ask(Request::Connect(Connect { port })).await).await
    });
    let expected = "The agent isn't answering.".into();
    assert_eq!(refused, Some(Body::Problem(expected)));
    assert_eq!(heard, "heard\n");
}
