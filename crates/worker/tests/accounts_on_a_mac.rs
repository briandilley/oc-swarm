//! The worker of a Mac with the real program that makes accounts. It uses up an account there, and
//! that stays. So only a person starts these, one after the other, as the user who may ask:
//!
//! ```sh
//! cargo test -p swarm-worker --test accounts_on_a_mac -- --ignored --test-threads=1 --nocapture
//! ```
#![cfg(target_os = "macos")]

mod support;

use std::{
    collections::HashMap,
    env, fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use support::{Helper, helpers, no_claude, no_programs, reply, spec};
use swarm_protocol::{
    ACCOUNTS,
    streams::Stream,
    v1::{
        Agent, ClaudeAccount, ClaudeSignIn, EndTerminals, NetworkKind, Sandbox, Sandboxes,
        ShowTerminal, StartClaudeSignIn, TerminalSize, claude_sign_in::Body as Asked,
        end_terminals::Which, helper_reply::Body, sandbox::Wanted,
    },
};
use swarm_worker::{
    accounts::{Accounts, SOCKET},
    agents::Program,
    backend::{Activity, Backend, Condition, Spec},
    claude::{Checked, Claude, Source},
    keeper::Keeper,
    network,
    node::Node,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
    time::{sleep, timeout},
};

/// Somebody who has nothing else on that Mac.
const OWNER: &str = "0b1c2d3e-4f50-4a6b-8c7d-000000000102";
const NORMAL: NetworkKind = NetworkKind::Normal;
const PATIENCE: Duration = Duration::from_secs(30);

fn worker(notes: &Path) -> Accounts {
    let socket = env::var("SWARM_TEST_SOCKET").unwrap_or(SOCKET.into());
    Accounts::new(notes.into(), "test", Path::new(&socket), programs())
}

fn programs() -> Vec<PathBuf> {
    let programs = env::var("SWARM_TEST_PROGRAMS").map(|folder| vec![folder.into()]);
    programs.unwrap_or_else(|_| helpers())
}

fn sandbox() -> Spec {
    Spec {
        owner: OWNER.into(),
        network: NORMAL,
        memory_mb: 512,
        cpu_millis: 1000,
        ..spec("")
    }
}

async fn condition(worker: &Accounts, id: &str) -> Option<Condition> {
    let all = worker.list().await.unwrap();
    all.iter().find(|one| one.id == id).map(|one| one.condition)
}

async fn activity(worker: &Accounts, id: &str) -> Option<Activity> {
    worker.activity().await.unwrap()[id]
}

/// Something that the helper loses sight of, in `perl` because macOS has no `setsid`.
const ESCAPE: &str = r#"perl -MPOSIX -e 'exit if fork; setsid; exit if fork; %ENV = (); close $_ for *STDIN, *STDOUT, *STDERR; exec "/bin/sleep", "1004"'"#;

#[tokio::test]
#[ignore = "needs the real program for accounts, and uses up an account"]
async fn a_sandbox_works_and_is_measured() {
    let notes = tempfile::tempdir().unwrap();
    let worker = worker(notes.path());
    let readiness = worker.readiness().await;
    println!("{readiness:?}");
    assert_eq!(readiness.problem, None);

    let sandbox = sandbox();
    let id = &*sandbox.id;
    let began = Instant::now();
    worker.create(&sandbox).await.unwrap();
    println!("made and started after {:?}", began.elapsed());
    assert_eq!(condition(&worker, id).await, Some(Condition::Running));
    let folders = worker.folders(id);
    let helper = Helper::connect(&worker, id).await;
    let (said, problem, code) = helper.shell("pwd; echo ~; id -un; id -G; umask").await;
    println!("{said}{problem}");
    assert_eq!(code, 0);
    let expected = format!("{}\n{}\n", folders.workspace, folders.home);
    assert!(said.starts_with(&expected), "{said}");
    let (said, problem, _) = helper.shell("git config --get-all credential.helper").await;
    assert_eq!(said.lines().last(), Some(""), "{said:?} {problem}");

    let used = worker.disk_use().await.unwrap()[id];
    helper
        .shell("dd if=/dev/random of=large bs=1048576 count=30; sync")
        .await;
    let more = worker.disk_use().await.unwrap()[id] - used;
    println!("{used} bytes on disk, and {more} more with a file of 30 MB");
    assert!((30 << 20..32 << 20).contains(&more), "{more}");

    let before = activity(&worker, id).await.unwrap();
    let busy = "perl -e '$x = \"x\" x 100_000_000; print \"ready\\n\"; $| = 1; $end = time + 4; 1 while time < $end'";
    let mut running = helper.start(&format!("({busy}); sleep 1003")).await;
    sleep(Duration::from_secs(2)).await;
    let now = activity(&worker, id).await.unwrap();
    println!("before: {before:?}, with a busy program: {now:?}");
    assert!(now.memory_bytes > before.memory_bytes + (90 << 20));
    let said = reply(&mut running).await;
    assert_eq!(said, Some(Body::Stdout("ready\n".into())));
    sleep(Duration::from_secs(3)).await;
    // The busy program has ended since, but still counts.
    let after = activity(&worker, id).await.unwrap();
    println!("after that program's end: {after:?}");
    assert!(after.cpu_time >= now.cpu_time);
    assert!(after.memory_bytes < now.memory_bytes);

    helper.shell(ESCAPE).await;
    let began = Instant::now();
    worker.stop(id).await.unwrap();
    println!("stopped after {:?}", began.elapsed());
    assert_eq!(condition(&worker, id).await, Some(Condition::Stopped));
    assert!(helper.has_ended().await);
    assert!(activity(&worker, id).await.is_none());

    worker.start(id, NORMAL).await.unwrap();
    let helper = Helper::connect(&worker, id).await;
    let said = helper.shell("ls; pgrep -f '[s]leep 100'").await.0;
    assert_eq!(said, "large\n");
    let began = Instant::now();
    worker.delete(id).await.unwrap();
    println!("deleted after {:?}", began.elapsed());
    assert_eq!(worker.list().await.unwrap(), []);
}

/// For what only root can do or see. Whoever runs this does it once the file `ready` is there, and then deletes
/// the file.
async fn until_root_is_done() {
    let ready = env::temp_dir().join("ready");
    fs::write(&ready, "").unwrap();
    let began = Instant::now();
    while ready.exists() {
        assert!(
            began.elapsed() < PATIENCE,
            "nobody with root rights was there"
        );
        sleep(Duration::from_millis(100)).await;
    }
}

/// Only root can end the program that waits for the end of a sandbox. Without that, there is nothing to see.
#[tokio::test]
#[ignore = "needs the real program for accounts, and somebody with root rights"]
async fn sees_what_nobody_watches_any_more() {
    let notes = tempfile::tempdir().unwrap();
    let first = worker(notes.path());
    let sandbox = sandbox();
    let id = &*sandbox.id;
    first.create(&sandbox).await.unwrap();
    let helper = Helper::connect(&first, id).await;
    helper.shell(ESCAPE).await;
    until_root_is_done().await;
    assert_eq!(condition(&first, id).await, Some(Condition::Running));
    drop(first);
    assert!(helper.has_ended().await);
    sleep(Duration::from_secs(3)).await;

    let second = worker(notes.path());
    assert_eq!(condition(&second, id).await, Some(Condition::Stopping));
    println!("something still runs, and the next worker sees it");
    second.stop(id).await.unwrap();
    assert_eq!(condition(&second, id).await, Some(Condition::Stopped));
    second.start(id, NORMAL).await.unwrap();
    assert_eq!(condition(&second, id).await, Some(Condition::Running));
    second.delete(id).await.unwrap();
}

/// Answers and counts what comes through the proxy of a daemon.
async fn hear(mut stream: Stream, asked: Arc<AtomicUsize>) {
    asked.fetch_add(1, Ordering::Relaxed);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read_buf(&mut head).await.unwrap_or_default() == 0 {
            return;
        }
    }
    let answer = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nheard";
    let _ = stream.write_all(answer.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn sum(file: &Path) -> String {
    let sum = Sha256::digest(fs::read(file).unwrap());
    sum.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Offers the real Claude Code in this file, so that nobody downloads one for this.
fn offer(file: &Path) -> Source {
    let contents = Arc::new(fs::read(file).unwrap());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/claude", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let _ = client.read(&mut [0; 4096]);
            let length = contents.len();
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
            let _ = client.write_all(head.as_bytes());
            let _ = client.write_all(&contents);
        }
    });
    Source::default().or_stand_in(Some(format!("{address} {}", sum(file))))
}

/// Up to the question for the code, which nobody answers. It reaches nothing on the internet.
async fn begins_to_sign_in(keeper: &Keeper, agent: &str) {
    let mut ready = keeper.claude();
    let is_ready = ready.wait_for(|claude| claude.ready);
    timeout(PATIENCE * 2, is_ready).await.unwrap().unwrap();
    let asked = async |asked| {
        let asked = ClaudeSignIn { body: Some(asked) };
        keeper.sign_in_to_claude(agent, OWNER, asked).await.unwrap()
    };
    let (id, sign_in) = (spec("").id, "one".to_owned());
    let start = Asked::Start(StartClaudeSignIn {
        id: id.clone(),
        account: ClaudeAccount::Plan.into(),
        size: Some(TerminalSize {
            columns: 400,
            rows: 24,
        }),
        sign_in: sign_in.clone(),
        own_folder: true,
    });
    // The daemon gets its copy of Claude Code a moment after the worker has it.
    let began = Instant::now();
    let said = loop {
        let started = reply(&mut asked(start.clone()).await).await;
        assert!(matches!(started, Some(Body::Done(_))), "{started:?}");
        let show = Asked::Show(ShowTerminal {
            id: id.clone(),
            sign_in: sign_in.clone(),
            ..Default::default()
        });
        let mut page = asked(show).await;
        let mut said = String::new();
        let asks = async {
            while !said.contains("Paste code") {
                match reply(&mut page).await {
                    Some(Body::Stdout(shown)) => said.push_str(&String::from_utf8_lossy(&shown)),
                    Some(Body::Exit(_)) | None => return false,
                    Some(_) => {}
                }
            }
            true
        };
        if timeout(PATIENCE, asks).await.unwrap_or_default() {
            break said;
        }
        assert!(began.elapsed() < PATIENCE * 2, "{said}");
        sleep(Duration::from_secs(1)).await;
    };
    let host = said.split("https://").nth(1).unwrap_or_default();
    let host: String = host.chars().take_while(|one| *one != '/').collect();
    println!("Claude Code asks for the code of a sign-in at {host}");
    let end = Asked::End(EndTerminals {
        which: Some(Which::SignIn(sign_in)),
        ..Default::default()
    });
    let ended = reply(&mut asked(end).await).await;
    println!("signing in was ended: {ended:?}");
}

/// The worker with an agent of `OWNER`, for which the program that makes accounts needs an account.
struct Running {
    id: String,
    backend: Arc<Accounts>,
    keeper: Keeper,
    _lock: watch::Sender<bool>,
}

impl Running {
    fn start(notes: &Path, id: String, claude: Option<Arc<Claude>>) -> Self {
        tracing_subscriber::fmt().with_ansi(false).init();
        let path = env::var("SWARM_TEST_NODE").expect("SWARM_TEST_NODE has to be the path of Node");
        let path = PathBuf::from(path);
        let sum = sum(&path);
        let backend = Arc::new(worker(notes).with_node(Node::at(Checked { path, sum })));
        let network = network::Network::new(100);
        let (lock, unlocked) = watch::channel(false);
        let wants_claude = claude.is_some();
        let runs = Program {
            folders: programs(),
            claude: claude.unwrap_or_else(no_claude),
            sent: no_programs(),
        };
        let backends = HashMap::from([(ACCOUNTS, backend.clone() as Arc<dyn Backend>)]);
        let keeper = Keeper::start(backends, network, unlocked, runs);
        keeper.want(Sandboxes {
            sandboxes: vec![Sandbox {
                id: id.clone(),
                owner_id: OWNER.into(),
                wanted: Wanted::Running.into(),
                backend: ACCOUNTS.into(),
                cpu_millis: 1000,
                memory_mb: 1024,
                agent: Some(Agent {
                    destinations: vec!["ai.test".into()],
                    claude: wants_claude,
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        });
        Self {
            id,
            backend,
            keeper,
            _lock: lock,
        }
    }

    async fn answers(&self, patience: Duration) {
        let began = Instant::now();
        let answers = async {
            loop {
                if let Ok(mut stream) = self.keeper.open_agent(&self.id, OWNER).await {
                    let request = "POST /sessions HTTP/1.1\r\nHost: agent\r\nContent-Length: 4\r\n\
                        Connection: close\r\n\r\nnull";
                    stream.write_all(request.as_bytes()).await.unwrap();
                    stream.flush().await.unwrap();
                    let mut answer = String::new();
                    stream.read_to_string(&mut answer).await.unwrap();
                    return answer;
                }
                sleep(Duration::from_secs(1)).await;
            }
        };
        let answer = timeout(patience, answers).await.unwrap();
        assert!(answer.contains(r#"{"sessions":[]}"#), "{answer}");
        println!("it answered after {:?}", began.elapsed());
    }
}

/// When this Mac started.
fn started() -> String {
    let said = Command::new("sysctl")
        .args(["-n", "kern.boottime"])
        .output();
    String::from_utf8(said.unwrap().stdout).unwrap()
}

/// Whoever runs this has launchd start it with the Mac, and restarts the Mac once the file `started` is in the
/// folder `SWARM_TEST_NOTES`. Then it runs again by itself.
#[tokio::test]
#[ignore = "needs the real program for accounts, and a restart of the Mac"]
async fn an_agent_comes_back_after_a_restart() {
    let notes = env::var("SWARM_TEST_NOTES").expect("SWARM_TEST_NOTES has to be a folder");
    let notes = Path::new(&notes);
    let (mark, agent) = (notes.join("started"), notes.join("agent"));
    let before = fs::read_to_string(&mark).ok();
    if before.is_none() {
        fs::write(&agent, spec("").id).unwrap();
    }
    let id = fs::read_to_string(&agent).unwrap();
    let running = Running::start(&notes.join("worker"), id, None);
    // Everything starts at the same time then.
    running.answers(PATIENCE * 6).await;
    let helper = Helper::connect(&*running.backend, &running.id).await;
    let Some(before) = before else {
        let (_, problem, code) = helper.shell("echo kept > ~/before; sync").await;
        assert_eq!(code, 0, "{problem}");
        fs::write(&mark, started()).unwrap();
        println!("ready for the restart");
        return std::future::pending().await;
    };
    assert_ne!(before, started(), "this Mac hasn't been restarted");
    assert_eq!(helper.shell("cat ~/before").await.0, "kept\n");
    println!("its files are still there");
    let Running {
        id,
        backend,
        keeper,
        ..
    } = running;
    drop(keeper);
    backend.stop(&id).await.unwrap();
    backend.delete(&id).await.unwrap();
    println!("and it is deleted now");
}

/// Nobody but the agent may use what it may reach. This test itself is somebody else on the Mac. `SWARM_TEST_CLAUDE` is
/// the path of the real Claude Code.
#[tokio::test]
#[ignore = "needs the real program for accounts, and leaves one for agents of this owner"]
async fn an_agent_has_an_account_and_its_destinations_to_itself() {
    let notes = tempfile::tempdir().unwrap();
    let claude = env::var("SWARM_TEST_CLAUDE").expect("SWARM_TEST_CLAUDE has to be a path too");
    let claude = Claude::new(notes.path().join("claude"), offer(Path::new(&claude)));
    let running = Running::start(notes.path(), spec("").id, Some(claude));
    running.answers(PATIENCE * 2).await;
    let Running {
        id,
        backend,
        keeper,
        _lock,
    } = running;
    begins_to_sign_in(&keeper, &id).await;

    // It gets out through the proxy, and only there.
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let connection = backend.connect(&id).await.unwrap();
    let helper = Helper::over(connection, move |stream| hear(stream, count.clone()));
    let outside = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let outside = outside.local_addr().unwrap().port();
    let (said, problem, _) = helper.shell("id -u; echo $http_proxy").await;
    println!("{said}{problem}");
    let mut lines = said.lines();
    let user = lines.next().unwrap();
    let proxy = lines.next().unwrap().strip_prefix("http://").unwrap();
    let asks = "curl -sS -m 9 http://ai.test/one";
    let (heard, problem, _) = helper.shell(asks).await;
    assert_eq!((&*heard, &*problem), ("heard", ""));
    assert_eq!(asked.load(Ordering::Relaxed), 1);
    let around = format!("unset http_proxy HTTP_PROXY; nc -z -w 3 127.0.0.1 {outside} && echo out");
    assert_eq!(helper.shell(&around).await.0, "");
    // Nothing that macOS would start later, without the profile. Never as somebody who has files of their own.
    if env::var_os("SWARM_TEST_ROOT_LOOKS").is_some() {
        let later = "mkdir -p ~/Library/LaunchAgents; \
            touch ~/Library/LaunchAgents/one.plist ~/.forward; mkdir ~/.ssh; \
            echo '* * * * * true' | crontab -; \
            launchctl submit -l swarm-try-later -- /usr/bin/true";
        println!("tried to leave something: {}", helper.shell(later).await.1);
        until_root_is_done().await;
        let left = "ls -d ~/Library/LaunchAgents/one.plist ~/.forward ~/.ssh 2>/dev/null";
        assert_eq!(helper.shell(left).await.0, "");
    }

    // Another account does get to the port, but no further.
    let mut other = TcpStream::connect(proxy).await.unwrap();
    let request = "GET http://ai.test/two HTTP/1.1\r\nHost: ai.test\r\nConnection: close\r\n\r\n";
    let _ = other.write_all(request.as_bytes()).await;
    let mut said = String::new();
    let _ = timeout(PATIENCE, other.read_to_string(&mut said))
        .await
        .unwrap();
    assert_eq!(said, "");
    assert_eq!(asked.load(Ordering::Relaxed), 1);
    println!("another account got nothing through {proxy}");

    // Nor to its files and its socket. Everybody sees its command lines.
    let home = PathBuf::from(backend.folders(&id).home);
    let refused = fs::read_dir(&home).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
    let socket = std::os::unix::net::UnixStream::connect(home.join(".swarm-agent/socket"));
    assert_eq!(socket.unwrap_err().kind(), ErrorKind::PermissionDenied);
    let lines = Command::new("ps")
        .args(["-axww", "-o", "uid=,command="])
        .output();
    let lines = String::from_utf8_lossy(&lines.unwrap().stdout).into_owned();
    for line in lines.lines().filter(|line| line.trim().starts_with(user)) {
        println!("ps: {}", line.chars().take(300).collect::<String>());
    }

    drop(keeper);
    backend.stop(&id).await.unwrap();
    assert!(helper.has_ended().await);
    backend.delete(&id).await.unwrap();
    // The account stays one for agents.
    let sandbox = sandbox();
    let refused = backend.create(&sandbox).await.unwrap_err();
    println!("a sandbox of the same person: {}", refused.describe());
    backend.delete(&sandbox.id).await.unwrap();
}
