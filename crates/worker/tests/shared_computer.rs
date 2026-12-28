//! The helper on a computer that several people's sandboxes share. Two user numbers in one container
//! stand for their accounts, because that is all that keeps them apart there.

mod support;

use std::{env::consts::ARCH, process::Stdio};

use support::{Helper, TestDocker, helpers};
use swarm_protocol::{
    SHARES_COMPUTER, WORKSPACE,
    streams::{self, Stream},
    v1::{Login, LoginRequest},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

const ALEX: u32 = 70001;
const RILEY: u32 = 70002;
/// What Git runs to get a login.
const GIT: &str =
    "printf 'protocol=https\\nhost=github.com\\n\\n' | /programs/helper git-login get 2>&1";
const NO_HELPER: &str = "This sandbox isn't connected to OpenCode Swarm right now";

struct Computer {
    name: String,
    _docker: TestDocker,
}

impl Computer {
    async fn new() -> Self {
        let docker = TestDocker::new();
        let name = format!("swarm-{}", docker.host);
        let label = format!("--label=swarm.host={}", docker.host);
        let sleep = ["node:24-alpine", "sleep", "3600"];
        let run = ["run", "-d", "--init", "--network=none", &label, "--name"];
        run_docker(&[&run[..], &[&name], &sleep].concat()).await;
        let helper = helpers()[0].join(format!("swarm-helper-{ARCH}"));
        let computer = Self {
            name,
            _docker: docker,
        };
        computer.as_root("mkdir /programs /accounts").await;
        let into = format!("{}:/programs/helper", computer.name);
        run_docker(&["cp", helper.to_str().unwrap(), &into]).await;
        computer.as_root("chmod 755 /programs/helper").await;
        computer
    }

    async fn as_root(&self, script: &str) {
        run_docker(&["exec", &self.name, "sh", "-c", script]).await;
    }

    /// Starts the helper in someone's account, who gets this login for `git`.
    async fn account(&self, user: u32, password: &'static str) -> Account {
        let (home, workspace) = (home(user), format!("/accounts/{user}/workspace"));
        self.as_root(&format!(
            "mkdir -p {home} {workspace} && chown {user}:{user} {home} {workspace} && chmod 700 {home}"
        ))
        .await;
        let mut helper = Command::new("docker")
            .args(["exec", "--interactive", "--workdir=/"])
            .arg(format!("--user={user}:{user}"))
            .arg(format!("--env=HOME={home}"))
            .arg(format!("--env={}={workspace}", WORKSPACE.0))
            .args([&self.name, "/programs/helper", "serve", SHARES_COMPUTER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdin, stdout) = (helper.stdin.take().unwrap(), helper.stdout.take().unwrap());
        let io = tokio::io::join(stdout, stdin);
        let helper = Helper::over(io, move |stream| give_login(stream, password));
        Account { helper }
    }
}

fn home(user: u32) -> String {
    format!("/accounts/{user}/home")
}

async fn run_docker(arguments: &[&str]) {
    let done = Command::new("docker").args(arguments).output().await;
    let done = done.unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
}

/// What the worker and the server do.
async fn give_login(mut stream: Stream, password: &str) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let Ok(byte) = stream.read_u8().await else {
            return;
        };
        head.push(byte);
    }
    assert!(head.starts_with(b"CONNECT logins.swarm:80 "), "{head:?}");
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
    let _ = stream.flush().await;
    if streams::read::<LoginRequest>(&mut stream).await.is_ok() {
        let login = Login {
            username: "x-access-token".into(),
            password: password.into(),
            ..Default::default()
        };
        let _ = streams::write(&mut stream, &login).await;
    }
}

struct Account {
    helper: Helper,
}

impl Account {
    async fn run(&self, script: &str) -> String {
        let (stdout, stderr, _) = self.helper.shell(script).await;
        stdout + &stderr
    }
}

#[tokio::test]
async fn logins_stay_with_the_account_that_they_are_for() {
    let computer = Computer::new().await;
    let alex = computer.account(ALEX, "ghu_alex").await;
    let riley = computer.account(RILEY, "ghu_riley").await;
    let gives = |password: &str| format!("password={password}\n");
    assert!(alex.run(GIT).await.contains(&gives("ghu_alex")));
    assert!(riley.run(GIT).await.contains(&gives("ghu_riley")));
    // Everyone would see a name without a file.
    let names = riley.run("grep swarm /proc/net/unix").await;
    assert!(!names.contains('@'), "{names}");

    let folder = format!("{}/.swarm-logins", home(ALEX));
    let socket = format!("{folder}/socket");
    let git_there = format!("export SWARM_LOGINS={socket}; {GIT}");
    let ask = format!(
        "node -e '
            const socket = require(\"net\").connect(\"{socket}\")
            socket.on(\"error\", (error) => console.log(error.code))
            socket.on(\"data\", (data) => (console.log(String(data).trim()), socket.end()))
            socket.on(\"close\", () => console.log(\"closed\"))
            socket.write(\"CONNECT logins.swarm:80 HTTP/1.1\\r\\n\\r\\n\")'"
    );
    assert_eq!(alex.run(&ask).await, "HTTP/1.1 200 OK\nclosed\n");
    assert_eq!(riley.run(&ask).await, "EACCES\nclosed\n");

    // Even if Alex opens the folder by mistake.
    let open = format!("chmod 755 ~; chmod 777 {folder} {socket}");
    assert_eq!(alex.run(&open).await, "");
    let answer = riley.run(&ask).await;
    assert!(
        answer.ends_with("closed\n") && !answer.contains("HTTP"),
        "{answer}"
    );
    let answer = riley.run(&git_there).await;
    assert!(answer.contains(NO_HELPER), "{answer}");

    // Nor can Riley's program answer in place of the helper, or hear what is asked.
    let instead = format!(
        "rm {socket}; exec node -e '
            const server = require(\"net\").createServer((socket) => {{
                socket.on(\"data\", (data) => {{
                    console.log(\"heard\", String(data))
                    if (String(data).startsWith(\"CONNECT\")) socket.write(\"HTTP/1.1 200 OK\\r\\n\\r\\n\")
                    else socket.destroy()
                }})
                socket.on(\"error\", () => {{}})
                socket.on(\"close\", () => (console.log(\"left\"), process.exit()))
            }})
            server.listen(\"{socket}\", () => require(\"fs\").chmodSync(\"{socket}\", 0o777))'"
    );
    let instead = riley.helper.start(&instead).await;
    let is_there =
        format!("until [ \"$(stat -c '%u %a' {socket})\" = '{RILEY} 777' ]; do sleep 0.1; done");
    assert_eq!(alex.helper.shell(&is_there).await.2, 0);
    let answer = alex.run(&format!("export SWARM_CLONE=secret; {GIT}")).await;
    assert!(answer.contains(NO_HELPER), "{answer}");
    assert_eq!(Helper::rest(instead).await.0, "left\n");

    // The next helper closes the folder again.
    drop(alex);
    let alex = computer.account(ALEX, "ghu_later").await;
    assert!(alex.run(GIT).await.contains(&gives("ghu_later")));
    let rights = alex.run(&format!("stat -c '%u %a' {folder}")).await;
    assert_eq!(rights, format!("{ALEX} 700\n"));
}
