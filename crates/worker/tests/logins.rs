//! `git` and `gh` in a real sandbox asking for a login, through everything between them and
//! the server. A stand-in answers in its place.

mod support;

use std::{
    any::Any,
    collections::HashMap,
    fs::File,
    sync::{Arc, Mutex},
    time::Duration,
};

use support::{Elsewhere, Helper, TestDocker, TestSandboxes, no_agents, on_the_host, spec};
use swarm_protocol::{
    HOST_AGENT_REQUESTS, HOST_MODEL_REQUESTS, HOST_QUESTIONS, HOST_REQUESTS,
    SANDBOX_MODEL_REQUESTS,
    address::is_public,
    streams::{self, End, Stream},
    v1::{
        self, Author, FolderAuthor, FromSandbox, Login, LoginRequest, Machine, Sandbox, Sandboxes,
        sandbox::Wanted,
    },
};
use swarm_worker::{
    backend::{Backend, Folders, Spec},
    docker::Docker,
    keeper::Keeper,
    network::Network,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::watch,
    task::JoinSet,
    time::sleep,
};

/// Has `git`, and no `gh`. The tests of the server use it too.
const IMAGE: &str = "swarm-test-git-hosts";
/// Says what it got. Its own login is a file, like the real one's.
const GH: &str = r#"#!/bin/sh
own=/home/agent/own-login
case "$*" in
  "auth token --hostname github.com --no-refresh")
    [ -f /home/agent/old-gh ] && echo "unknown flag: --no-refresh" >&2 && exit 1
    [ -f $own ] && cat $own
    exit;;
  "auth token --hostname github.com")
    [ -f /home/agent/old-gh ] || echo renewed >>/home/agent/renewed
    [ -f $own ] && cat $own
    exit;;
esac
echo "gh $* with ${GH_TOKEN:-none}"
"#;

/// Which sandbox asked, for which host, and with what for a clone.
type Asked = Arc<Mutex<Vec<(String, String, String)>>>;

struct Home {
    /// Cleans up in the end.
    _owner: Box<dyn Any + Send>,
    name: &'static str,
    backend: Arc<dyn Backend>,
    keeper: Keeper,
    _lock: watch::Sender<bool>,
    sandbox: Spec,
    login: Arc<Mutex<Login>>,
    asked: Asked,
    /// Which repository, folder and account each of them named.
    wanted: Asked,
    server: JoinSet<()>,
}

impl Home {
    async fn new() -> Self {
        if on_the_host() {
            // That computer has `git` already.
            let sandboxes = TestSandboxes::new();
            let (name, backend) = (sandboxes.name, sandboxes.backend.clone());
            let sandbox = sandboxes.spec();
            return Self::with(sandboxes, name, backend, sandbox);
        }
        let docker = TestDocker::new();
        let backend = Docker::new(&docker.host, support::helpers());
        Self::in_containers(docker, Arc::new(backend)).await
    }

    async fn in_containers(docker: TestDocker, backend: Arc<dyn Backend>) -> Self {
        make_image().await;
        Self::with(docker, "docker", backend, spec(IMAGE))
    }

    fn with(
        owner: impl Any + Send,
        name: &'static str,
        backend: Arc<dyn Backend>,
        sandbox: Spec,
    ) -> Self {
        let backends = HashMap::from([(name, backend.clone())]);
        let (lock, unlocked) = watch::channel(false);
        // Like in a network with an address of its own for it, which no sandbox may reach. So nothing here needs the internet.
        let network = Network::with_names(100, is_public, |name| {
            (name == "api.github.com").then_some(Some([10, 1, 2, 3].into()))
        });
        let keeper = Keeper::start(backends, network, unlocked, no_agents());
        let mut home = Self {
            _owner: Box::new(owner),
            name,
            backend,
            keeper,
            _lock: lock,
            sandbox,
            login: Arc::default(),
            asked: Arc::default(),
            wanted: Arc::default(),
            server: JoinSet::new(),
        };
        home.connect();
        home
    }

    /// Only known once it runs.
    fn folders(&self) -> Folders {
        self.backend.folders(&self.sandbox.id)
    }

    /// Replaces the connection to the server.
    fn connect(&mut self) {
        let (server, worker) = tokio::io::duplex(64 * 1024);
        let (login, asked) = (self.login.clone(), self.asked.clone());
        let wanted = self.wanted.clone();
        let answer = move |mut stream: Stream| {
            let (login, asked, wanted) = (login.clone(), asked.clone(), wanted.clone());
            async move {
                let from: FromSandbox = streams::read(&mut stream).await.unwrap();
                if from.models {
                    return answer_as_model(stream, &from.sandbox_id).await;
                }
                let request: LoginRequest = streams::read(&mut stream).await.unwrap();
                let one = (from.sandbox_id, request.host, request.clone);
                asked.lock().unwrap().push(one);
                let one = (request.repository, request.folder, request.account);
                wanted.lock().unwrap().push(one);
                let login = login.lock().unwrap().clone();
                streams::write(&mut stream, &login).await.unwrap();
            }
        };
        let asked = HOST_QUESTIONS + HOST_MODEL_REQUESTS + HOST_AGENT_REQUESTS;
        let near = End::Near(HOST_REQUESTS, asked);
        let far = End::Far(HOST_REQUESTS, asked);
        let (_, answering) = streams::connect(server, near, answer);
        let (opener, asking) = streams::connect(worker, far, streams::refuse);
        self.server = JoinSet::new();
        self.server.spawn(answering);
        self.server.spawn(asking);
        self.keeper.reach_server(opener);
    }

    fn want(&self, author: Option<Author>) {
        self.want_with(author, &[]);
    }

    /// Lets it connect to these.
    fn allow(&self, destinations: &[&str]) {
        self.want_with(None, destinations);
    }

    fn want_with(&self, author: Option<Author>, destinations: &[&str]) {
        self.want_all(author, &[], destinations);
    }

    fn want_all(
        &self,
        author: Option<Author>,
        folder_authors: &[(&str, Author)],
        destinations: &[&str],
    ) {
        let one = |(folder, author): &(&str, Author)| FolderAuthor {
            folder: (*folder).into(),
            author: Some(author.clone()),
        };
        let sandbox = Sandbox {
            id: self.sandbox.id.clone(),
            owner_id: self.sandbox.owner.clone(),
            machine_id: self.sandbox.machine.clone(),
            wanted: Wanted::Running.into(),
            has_run: false,
            backend: self.name.into(),
            image: self.sandbox.image.clone(),
            cpu_millis: self.sandbox.cpu_millis,
            memory_mb: self.sandbox.memory_mb,
            author,
            folder_authors: folder_authors.iter().map(one).collect(),
            ..Default::default()
        };
        self.keeper.want(Sandboxes {
            sandboxes: vec![sandbox],
            machines: vec![Machine {
                id: self.sandbox.machine.clone(),
                network: Some(v1::Network {
                    kind: self.sandbox.network.into(),
                    public: false,
                    destinations: destinations.iter().map(|&one| one.into()).collect(),
                }),
                ..Default::default()
            }],
            ..Default::default()
        });
    }

    fn give(&self, password: &str) {
        *self.login.lock().unwrap() = Login {
            username: "x-access-token".into(),
            password: password.into(),
            expires_at: 4_000_000_000,
            problem: String::new(),
        };
    }

    async fn run(&self, script: &str) -> String {
        for _ in 0..200 {
            let opened = self.keeper.open(&self.sandbox.id, &self.sandbox.owner);
            if let Ok(stream) = opened.await {
                let (stdout, stderr, _) = Helper::finish(stream, script).await;
                return stdout + &stderr;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("the sandbox didn't start");
    }

    /// What Git would send to an address.
    async fn git(&self, protocol: &str, host: &str) -> String {
        let ask = "GIT_TERMINAL_PROMPT=0 git credential fill 2>&1";
        self.run(&format!(
            "printf 'protocol={protocol}\\nhost={host}\\n\\n' | {ask}"
        ))
        .await
    }

    fn asked(&self) -> Vec<(String, String, String)> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }

    /// Puts a `gh` there, as an image could have it.
    async fn install_gh(&self) {
        let script =
            format!("cat > /usr/local/bin/gh <<'END'\n{GH}END\nchmod 755 /usr/local/bin/gh");
        let container = format!("swarm-{}", self.sandbox.id);
        let done = Command::new("docker")
            .args(["exec", "-u", "0", &container, "sh", "-c", &script])
            .output()
            .await
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }
}

/// Takes until the program leaves if it asks for that.
async fn answer_as_model(mut stream: Stream, sandbox: &str) {
    let mut request = [0; 1024];
    let length = stream.read(&mut request).await.unwrap();
    if request[..length].starts_with(b"GET /slow ") {
        stream.write_all(b"has a place").await.unwrap();
        while stream
            .read(&mut request)
            .await
            .is_ok_and(|length| length > 0)
        {}
        return;
    }
    let answer = format!("HTTP/1.1 200 OK\r\n\r\na model for {sandbox}");
    stream.write_all(answer.as_bytes()).await.unwrap();
}

async fn make_image() {
    // Docker refuses one of two builds that make the same image at once, if it had nothing of it before.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE_AT_A_TIME.lock().await;
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../server/tests/support");
    let built = Command::new("docker")
        .args(["build", "-q", "-t", IMAGE, "-"])
        .stdin(File::open(format!("{folder}/git.Dockerfile")).unwrap())
        .output()
        .await
        .unwrap();
    assert!(built.status.success(), "{built:?}");
}

#[tokio::test]
async fn git_gets_the_login_only_for_its_own_host() {
    let mut home = Home::new().await;
    home.want(None);
    home.give("ghu_first");

    let seen = home.git("https", "github.com").await;
    assert!(seen.contains("username=x-access-token\n"), "{seen}");
    assert!(seen.contains("password=ghu_first\n"), "{seen}");
    let id = home.sandbox.id.clone();
    let expected = (id, "github.com".to_owned(), String::new());
    assert_eq!(home.asked(), [expected]);

    // Nothing remembers it, so the next command gets the next one.
    home.give("ghu_second");
    let seen = home.git("https", "github.com").await;
    assert!(seen.contains("password=ghu_second\n"), "{seen}");
    home.asked();

    // Nobody is even asked for these.
    for (protocol, host) in [
        ("http", "github.com"),
        ("https", "github.com.evil.test"),
        ("https", "evilgithub.com"),
        ("https", "gist.github.com"),
        ("https", "github.com:8443"),
        ("https", "gitlab.com"),
    ] {
        let seen = home.git(protocol, host).await;
        assert!(!seen.contains("ghu_"), "{protocol} {host}: {seen}");
    }
    assert_eq!(home.asked(), []);

    // A helper that someone set up in the sandbox comes first.
    let own = "git config --global credential.helper '!f() { echo username=alex; echo password=own; }; f'";
    home.run(own).await;
    let seen = home.git("https", "github.com").await;
    assert!(seen.contains("password=own\n"), "{seen}");
    assert_eq!(home.asked(), []);
    home.run("git config --global --unset credential.helper")
        .await;

    // It says why there is none, and works again with the next connection.
    *home.login.lock().unwrap() = Login {
        problem: "Connect GitHub again on the web page.".into(),
        ..Default::default()
    };
    let seen = home.git("https", "github.com").await;
    assert!(seen.contains("Connect GitHub again"), "{seen}");
    home.server.abort_all();
    let seen = home.git("https", "github.com").await;
    assert!(seen.contains("no connection to the server"), "{seen}");
    home.connect();
    home.give("ghu_third");
    let seen = home.git("https", "github.com").await;
    assert!(seen.contains("password=ghu_third\n"), "{seen}");

    // No file has any of them, also not in the memory that looks like files.
    let Folders {
        workspace,
        home: own,
        programs,
    } = home.folders();
    let search = format!(
        "grep -rlE 'ghu_(first|second|third)' {workspace} {own} {programs} /home /tmp /var /etc /run \
         /dev/shm 2>/dev/null"
    );
    let left = home.run(&search).await;
    assert_eq!(left, "");
}

#[tokio::test]
async fn logins_never_wait_for_models() {
    let home = Home::new().await;
    home.want(None);
    home.give("ghu_first");
    // Keeps its side open, as programs do. Each has a file of its own for what it hears. The quick
    // one only comes after that, or it could take one of their places.
    let ask = "ask() { (printf \"GET /$1 HTTP/1.1\\r\\n\\r\\n\"; sleep $2) | nc 127.0.0.1 3129; }";
    let all = SANDBOX_MODEL_REQUESTS;
    let script = format!(
        "{ask}
        for one in $(seq {all}); do ask slow 60 > /tmp/said-$one 2>&1 & done
        until [ $(grep -l 'has a place' /tmp/said-* | wc -l) = {all} ]; do sleep 0.1; done
        for try in $(seq 15); do
            ask quick 1 > /tmp/last
            grep -q 'at once' /tmp/last && break
        done
        cat /tmp/last; echo
        printf 'protocol=https\\nhost=github.com\\n\\n' | git credential fill
        pgrep nc | wc -l
        pkill nc"
    );
    let said = home.run(&script).await;
    assert!(said.starts_with("HTTP/1.1 503 "), "{said}");
    assert!(said.contains("Too many programs in this sandbox"), "{said}");
    assert!(said.contains("password=ghu_first\n"), "{said}");
    assert!(said.ends_with(&format!("\n{all}\n")), "{said}");

    // Their places are free again once they leave.
    let script = format!(
        "{ask}
        for try in $(seq 15); do
            ask quick 1 > /tmp/last
            grep -q 'a model' /tmp/last && break
        done
        cat /tmp/last"
    );
    let said = home.run(&script).await;
    let expected = format!("a model for {}", home.sandbox.id);
    assert!(said.ends_with(&expected), "{said}");
}

#[tokio::test]
async fn gh_gets_the_login_unless_it_has_its_own() {
    let home = Home::new().await;
    home.want(None);
    home.give("ghu_first");

    // Ours says how to get it, and ends like a shell that can't find it.
    let seen = home.run("gh pr create; echo $?").await;
    assert!(
        seen.contains("gh isn't installed in this sandbox"),
        "{seen}"
    );
    assert!(seen.contains("127\n"), "{seen}");
    assert_eq!(home.asked(), []);
    home.install_gh().await;
    assert_eq!(home.run("command -v gh").await, "/.swarm/bin/gh\n");

    // The machine doesn't allow it to talk to GitHub.
    let seen = home.run("gh pr create").await;
    assert!(seen.contains("may not connect to api.github.com"), "{seen}");
    assert!(seen.contains("Ask an administrator"), "{seen}");
    for (elsewhere, why) in [
        ("gh --version", "it needs nothing"),
        ("GH_HOST=github.example gh pr create", "it goes elsewhere"),
        (
            "HTTPS_PROXY= https_proxy= gh pr create",
            "it doesn't use our proxy",
        ),
    ] {
        let seen = home.run(elsewhere).await;
        assert!(!seen.contains("administrator"), "{why}: {seen}");
    }
    home.allow(&["*.github.com"]);
    home.asked();
    let seen = home.run("gh pr create --title 'two words'").await;
    assert_eq!(seen, "gh pr create --title two words with ghu_first\n");

    // These are about a login of its own, which is then the one that counts.
    let seen = home.run("gh auth login").await;
    assert_eq!(seen, "gh auth login with none\n");
    home.asked();
    home.run("echo gho_own > /home/agent/own-login").await;
    let seen = home.run("gh pr create").await;
    assert_eq!(seen, "gh pr create with none\n");
    // Only looking for it doesn't renew it.
    let seen = home.run("ls /home/agent/renewed 2>&1 || true").await;
    assert!(seen.contains("No such file"), "{seen}");
    let seen = home.run("touch /home/agent/old-gh; gh pr create").await;
    assert_eq!(seen, "gh pr create with none\n");
    let seen = home.run("GH_TOKEN=mine gh api user").await;
    assert_eq!(seen, "gh api user with mine\n");
    assert_eq!(home.asked(), []);

    // Without a login, it still does what needs none.
    home.run("rm /home/agent/own-login").await;
    home.give("");
    let seen = home.run("gh api user").await;
    assert_eq!(seen, "gh api user with none\n");
}

#[tokio::test]
async fn commits_have_the_chosen_name() {
    let home = Home::new().await;
    let author = |name: &str| Author {
        name: name.into(),
        email: "alex@swarm.test".into(),
    };
    home.want(Some(author("Alex \"A\" Example")));
    let show = "git config user.name; git config user.email";
    let wait_for = async |expected: &str| {
        let mut seen = String::new();
        for _ in 0..100 {
            seen = home.run(show).await;
            if seen == expected {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(seen, expected);
    };
    wait_for("Alex \"A\" Example\nalex@swarm.test\n").await;

    home.want(Some(author("Alex")));
    wait_for("Alex\nalex@swarm.test\n").await;
    // What someone sets in the sandbox counts more.
    home.run("git config --global user.name Own").await;
    wait_for("Own\nalex@swarm.test\n").await;
    home.want(None);
    wait_for("Own\n").await;
}

#[tokio::test]
async fn sessions_can_have_other_names_and_say_what_they_want_a_login_for() {
    let home = Home::new().await;
    let author = |name: &str| Author {
        name: name.into(),
        email: "alex@swarm.test".into(),
    };
    let (one, two) = (
        "3f0c0000-0000-4000-8000-000000000001",
        "3f0c0000-0000-4000-8000-000000000002",
    );
    // The last one can't get anything else into Git's settings.
    let folders = [
        (one, author("Work")),
        (two, author("Play")),
        ("x\"]\n[core]", author("Bad")),
    ];
    home.want_all(Some(author("Alex")), &folders, &[]);
    // Directly on a host, its folders are only known once it runs.
    home.run("true").await;
    let workspace = home.folders().workspace;
    home.run(&format!(
        "cd {workspace} && git init -q {one} && git init -q {two} && git init -q three"
    ))
    .await;
    let name_in = async |folder: &str, expected: &str| {
        let show = format!("git -C {workspace}/{folder} config user.name");
        for _ in 0..100 {
            if home.run(&show).await == format!("{expected}\n") {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("{folder} should have {expected}");
    };
    name_in(one, "Work").await;
    name_in(two, "Play").await;
    name_in("three", "Alex").await;
    home.want_all(Some(author("Alex")), &folders[..1], &[]);
    name_in(two, "Alex").await;
    name_in(one, "Work").await;
    let left = home.run("ls -A ~ | grep swarm-git").await;
    assert_eq!(left, ".swarm-git\n.swarm-git-0\n");

    // The server hears the folder and the account, although Git itself doesn't say them.
    home.give("ghu_first");
    home.wanted.lock().unwrap().clear();
    home.run(&format!(
        "cd {workspace}/{one} &&
         printf 'protocol=https\\nhost=github.com\\n\\n' | SWARM_GITHUB=work git credential fill"
    ))
    .await;
    let expected = [(String::new(), one.to_owned(), "work".to_owned())];
    assert_eq!(*home.wanted.lock().unwrap(), expected);
}

#[tokio::test]
async fn gh_says_which_repository_it_wants_a_login_for() {
    let home = Home::new().await;
    home.want(None);
    home.run("true").await;
    home.install_gh().await;
    home.give("ghu_first");
    let workspace = home.folders().workspace;
    let folder = "3f0c0000-0000-4000-8000-000000000001";
    home.run(&format!(
        "cd {workspace} && git init -q {folder} && cd {folder} &&
         git remote add origin git@github.com:alex/shop.git &&
         gh pr list; gh pr list -R alex/other"
    ))
    .await;
    let expected = ["alex/shop", "alex/other"]
        .map(|repository| (repository.to_owned(), folder.to_owned(), String::new()));
    assert_eq!(*home.wanted.lock().unwrap(), expected);
}

/// It looks up its user before anything else.
#[tokio::test]
async fn ssh_works_for_the_user_of_a_sandbox() {
    let home = Home::new().await;
    home.want(None);
    // A stand-in inside the sandbox, which says hello and keeps what it is told.
    let connect = "(echo SSH-2.0-stand-in; sleep 2) | timeout 5 nc -l -p 2222 > told &
        sleep 0.5; ssh -v -o BatchMode=yes -p 2222 git@127.0.0.1 2>&1; wait; head -n 1 told";
    let seen = home.run(connect).await;
    assert!(!seen.contains("No user exists"), "{seen}");
    assert!(seen.contains("software version stand-in"), "{seen}");
    let keys = format!("file {}/.ssh/id_", home.folders().home);
    assert!(seen.contains(&keys), "{seen}");
    assert!(seen.contains("\nSSH-2.0-OpenSSH"), "{seen}");
}

#[tokio::test]
async fn git_finds_its_login_and_a_name_in_folders_elsewhere() {
    let docker = TestDocker::new();
    let elsewhere = Elsewhere::new(&docker);
    let home = Home::in_containers(docker, Arc::new(elsewhere)).await;
    home.want(Some(Author {
        name: "Riley".into(),
        email: "riley@swarm.test".into(),
    }));
    home.give("ghu_first");
    let seen = home.git("https", "github.com").await;
    assert!(seen.contains("password=ghu_first\n"), "{seen}");
    let folders = Elsewhere::all(&home.sandbox.id);
    let show =
        "for try in $(seq 50); do git config --show-origin user.name && break; sleep 0.1; done";
    let expected = format!("file:{}/.swarm-git\tRiley\n", folders.home);
    assert_eq!(home.run(show).await, expected);
}
