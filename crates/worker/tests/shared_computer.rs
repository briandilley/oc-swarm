//! The helper on a computer that several people's sandboxes share. Two user numbers in one container
//! stand for their accounts, because that is all that keeps them apart there.

mod support;

use std::{env::consts::ARCH, process::Stdio, time::Duration};

use support::{HAS_IPV6, Helper, TestDocker, helpers, reply};
use swarm_protocol::{
    SHARES_COMPUTER, WORKSPACE,
    streams::{self, Stream},
    v1::{
        Connect, ListPorts, Login, LoginRequest, helper_reply::Body,
        helper_request::Body as Request,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::{sleep, timeout},
};

const ALEX: u32 = 70001;
const RILEY: u32 = 70002;
/// Longer than small programs take to start, also on a busy computer.
const PATIENCE: Duration = Duration::from_secs(30);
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
            .args([&self.name, "sh", "-c"])
            .arg(format!(
                "exec /programs/helper serve {SHARES_COMPUTER} 2>> /tmp/errors-{user}"
            ))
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

    async fn ports(&self) -> Vec<u32> {
        let mut stream = self.helper.ask(Request::ListPorts(ListPorts {})).await;
        let Some(Body::Ports(all)) = reply(&mut stream).await else {
            panic!("no list of ports");
        };
        all.ports.iter().map(|port| port.number).collect()
    }

    async fn wait_for(&self, expected: &[u32]) {
        let mut ports = Vec::new();
        let wait = async {
            while ports != expected {
                sleep(Duration::from_millis(50)).await;
                ports = self.ports().await;
            }
        };
        let waited = timeout(PATIENCE, wait).await;
        assert!(waited.is_ok(), "never {expected:?}, but {ports:?}");
    }

    /// Starts a program that tells everyone on this port whose it is.
    async fn listen(&self, address: &str, port: u32) -> Stream {
        let tell = format!("exec nc -lk -s {address} -p {port} -e sh -c 'read line; id -u'");
        self.helper.start(&tell).await
    }

    /// Whose program answers on a port, or why none does.
    async fn whose(&self, port: u32) -> Result<String, String> {
        let mut stream = self.helper.ask(Request::Connect(Connect { port })).await;
        match reply(&mut stream).await {
            Some(Body::Done(_)) => {}
            Some(Body::Problem(problem)) => return Err(problem),
            other => panic!("{other:?}"),
        }
        let mut answer = String::new();
        // It may end before it hears this.
        let _ = stream.write_all(b"whose?\n").await;
        let _ = stream.flush().await;
        let _ = stream.read_to_string(&mut answer).await;
        Ok(answer.trim().into())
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

/// Otherwise people would be told to try again shortly, for ever.
#[tokio::test]
async fn says_why_there_are_no_logins() {
    let computer = Computer::new().await;
    let folder = format!("{}/.swarm-logins", home(ALEX));
    let in_the_way = format!(
        "mkdir -p {0}; echo mine > {folder}; chown {ALEX} {folder}",
        home(ALEX)
    );
    computer.as_root(&in_the_way).await;
    let alex = computer.account(ALEX, "ghu_alex").await;
    for _ in 0..2 {
        let answer = alex.run(GIT).await;
        let reason = format!("can't open a socket in {folder}: Not a directory");
        assert!(answer.contains(&reason), "{answer}");
    }
    // It goes on by itself.
    assert_eq!(
        alex.run("cat ~/.swarm-logins; rm ~/.swarm-logins").await,
        "mine\n"
    );
    let answer = alex.run(GIT).await;
    assert!(answer.contains("password=ghu_alex\n"), "{answer}");
    assert_eq!(alex.run("ls -A ~/.swarm-logins").await, "socket\n");
    let errors = alex.run(&format!("cat /tmp/errors-{ALEX}")).await;
    assert_eq!(errors.lines().count(), 1, "{errors}");
    assert!(
        errors.contains("can't open the socket for logins: Not a directory"),
        "{errors}"
    );
}

#[tokio::test]
async fn each_account_only_has_its_own_ports() {
    let computer = Computer::new().await;
    let alex = computer.account(ALEX, "").await;
    let riley = computer.account(RILEY, "").await;
    let nothing = |port: u32| Err(format!("Nothing answers on port {port}."));

    // The helper has none of its own here, so these are free.
    let _one = alex.listen("127.0.0.1", 3128).await;
    let _two = alex.listen("0.0.0.0", 3129).await;
    let _three = riley.listen("0.0.0.0", 8000).await;
    alex.wait_for(&[3128, 3129]).await;
    riley.wait_for(&[8000]).await;
    let models = "echo ${SWARM_MODELS_URL-none}";
    assert_eq!(alex.run(models).await, "none\n");
    for port in [3128, 3129] {
        assert_eq!(alex.whose(port).await, Ok(ALEX.to_string()));
        assert_eq!(riley.whose(port).await, nothing(port));
    }
    assert_eq!(riley.whose(8000).await, Ok(RILEY.to_string()));

    // Nobody even notices that others tried. This one ends with its first connection.
    let once = "nc -l -s 127.0.0.1 -p 8001 -e true; echo ended";
    let _once = riley.helper.start(once).await;
    riley.wait_for(&[8000, 8001]).await;
    assert_eq!(alex.whose(8001).await, nothing(8001));
    riley.wait_for(&[8000, 8001]).await;

    // Both have the same port, at different addresses.
    let _four = riley.listen("127.0.0.1", 8002).await;
    let newer = !alex.run(HAS_IPV6).await.is_empty();
    let address = if newer { "::1" } else { "127.0.0.2" };
    let _five = alex.listen(address, 8002).await;
    if !newer {
        eprintln!("This Docker has no IPv6 in containers, and nothing connects to other addresses");
        riley.wait_for(&[8000, 8001, 8002]).await;
        assert_eq!(alex.whose(8002).await, nothing(8002));
        return;
    }
    alex.wait_for(&[3128, 3129, 8002]).await;
    riley.wait_for(&[8000, 8001, 8002]).await;
    assert_eq!(alex.whose(8002).await, Ok(ALEX.to_string()));
    assert_eq!(riley.whose(8002).await, Ok(RILEY.to_string()));
}

/// Keeps the program from accepting anything until this file is there.
fn busy_until(file: &str) -> String {
    format!(
        "const nap = new Int32Array(new SharedArrayBuffer(4))
        while (!require(\"fs\").existsSync(\"{file}\")) Atomics.wait(nap, 0, 0, 20)"
    )
}

/// Returns once a connection to this port waits for its program.
async fn waits_at(account: &Account, port: u32) {
    let is_there = format!(
        "until awk '$2 ~ /:{port:04X}$/ && $4 == \"01\" && $10 == 0' /proc/net/tcp | grep -q .
        do sleep 0.1; done"
    );
    assert_eq!(account.helper.shell(&is_there).await.2, 0);
}

#[tokio::test]
async fn a_program_can_take_its_time_to_accept() {
    let computer = Computer::new().await;
    let alex = computer.account(ALEX, "").await;
    let listen = |port: u32, file: &str| {
        let busy = busy_until(file);
        format!(
            "exec node -e '
                const server = require(\"net\").createServer((socket) =>
                    socket.on(\"data\", () => socket.end(String(process.getuid()))))
                server.listen({port}, \"127.0.0.1\", 1, () => {{ {busy} }})'"
        )
    };
    let _late = alex.helper.start(&listen(8000, "/tmp/go")).await;
    let _never = alex.helper.start(&listen(8001, "/tmp/never")).await;
    alex.wait_for(&[8000, 8001]).await;

    let late = async {
        let connect = Request::Connect(Connect { port: 8000 });
        let mut stream = alex.helper.ask(connect).await;
        waits_at(&alex, 8000).await;
        let early = timeout(Duration::from_secs(1), reply(&mut stream)).await;
        assert!(
            early.is_err(),
            "connected before anyone accepted: {early:?}"
        );
        alex.run("touch /tmp/go").await;
        assert!(matches!(reply(&mut stream).await, Some(Body::Done(_))));
        drop(stream);
        assert_eq!(alex.whose(8000).await, Ok(ALEX.to_string()));
    };
    let never = async {
        // Linux only lets two of them wait for this program, and doesn't answer the others.
        let ask = || alex.whose(8001);
        let answers = tokio::join!(ask(), ask(), ask(), ask());
        for answer in <[_; 4]>::from(answers) {
            let problem = answer.unwrap_err();
            let expected =
                "The program on port 8001 hasn't accepted the connection for 15 seconds.";
            assert!(problem.starts_with(expected), "{problem}");
        }
    };
    tokio::join!(late, never);
}

/// Linux accepts a connection first, and says whose it is a moment later. The port may be Alex's by
/// then. Nobody can stop Linux in between, so this looks the same from outside for longer: the port
/// is Alex's while the connection waits, and Riley's program is the one that gets it.
#[tokio::test]
async fn whoever_has_the_port_may_not_get_the_connection() {
    let computer = Computer::new().await;
    let alex = computer.account(ALEX, "").await;
    let busy = busy_until("/tmp/go");
    let program = format!(
        "const server = require(\"net\").createServer((socket) => {{
            socket.on(\"error\", () => {{}})
            socket.on(\"close\", () => require(\"fs\").writeFileSync(\"/tmp/closed\", \"\"))
            socket.on(\"data\", (data) => {{
                require(\"fs\").appendFileSync(\"/tmp/heard\", data)
                socket.end(String(process.geteuid()))
            }})
        }})
        process.seteuid({ALEX})
        server.listen(8000, \"127.0.0.1\", () => {{
            process.seteuid(0)
            process.seteuid({RILEY})
            {busy}
        }})"
    );
    run_docker(&["exec", "-d", &computer.name, "node", "-e", &program]).await;
    alex.wait_for(&[8000]).await;

    let go = async {
        waits_at(&alex, 8000).await;
        computer.as_root("touch /tmp/go").await;
    };
    let (answer, ()) = tokio::join!(alex.whose(8000), go);
    assert_eq!(answer, Err("Nothing answers on port 8000.".into()));
    // It did get the connection, but nothing came through.
    let heard =
        "until [ -e /tmp/closed ]; do sleep 0.1; done; stat -c %u /tmp/closed; ls /tmp/heard";
    let heard = alex.run(heard).await;
    assert!(heard.starts_with(&format!("{RILEY}\n")), "{heard}");
    assert!(heard.contains("No such file"), "{heard}");
}

/// Looking at whose port it is before connecting isn't enough: here, that went wrong for about one in
/// four connections.
#[tokio::test]
async fn a_port_that_changes_hands_never_leads_to_others() {
    let computer = Computer::new().await;
    let alex = computer.account(ALEX, "").await;
    let riley = computer.account(RILEY, "").await;
    let take_turns = "exec node -e '
        const take = () => {
            const server = require(\"net\").createServer((socket) => {
                socket.on(\"error\", () => {})
                socket.on(\"data\", () => socket.end(String(process.getuid())))
            })
            server.on(\"error\", () => setTimeout(take))
            server.listen(8000, \"127.0.0.1\", () => setTimeout(() => {
                server.close()
                setTimeout(take, 2)
            }, 4))
        }
        take()'";
    let _alex = alex.helper.start(take_turns).await;
    let _riley = riley.helper.start(take_turns).await;
    let (mut answered, mut refused) = (0, 0);
    let ask = async {
        while answered < 200 {
            match alex.whose(8000).await.as_deref() {
                Ok("70001") => answered += 1,
                // It has just closed the port.
                Ok("") => {}
                Ok(other) => panic!("{other} answered after {answered} right answers"),
                Err(_) => refused += 1,
            }
        }
    };
    let asked = timeout(2 * PATIENCE, ask).await;
    assert!(asked.is_ok(), "{answered} answered, {refused} refused");
    assert!(refused > 0);
}
