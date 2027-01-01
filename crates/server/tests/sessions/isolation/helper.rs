//! Agents are root in containers, so one can put another program in the place of our helper. Here
//! Riley's does, and says everything that a helper can say, at the wrong time and about Alex's
//! work. Meanwhile, Alex works on the same host.

use super::{
    inside::{in_sandbox, through},
    *,
};
use crate::support::Peak;
use futures_util::future::join_all;
use std::process::Stdio;
use swarm_protocol::{
    LOGINS, MODELS, SANDBOX_CONNECTIONS, SANDBOX_REQUESTS,
    streams::{self, End, Opener, Stream},
    v1::{
        Done, Entries, Entry, File, Folders, FromSandbox, HelperReply, HelperRequest, LeftOut,
        Listed, Login, LoginRequest, OpenSandbox, Packed, Port, Ports, Programs, Resolved,
        Terminal, TerminalBusy, TerminalMoved, TerminalShown, Terminals, entry::Kind,
        helper_reply::Body as Reply, helper_request::Body as Request, left_out::Reason,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy, join, sink},
    process::Command,
};

/// Where the program in the sandbox and this test meet, inside of the sandbox.
const MEETS: &str = "4711";

/// Longer than an answer to anything takes that isn't meant to go on.
const LONGEST: Duration = Duration::from_secs(30);
/// How long each lie without an end goes on.
const GOES_ON: Duration = Duration::from_secs(3);
/// What the server and the worker may each take in addition, however much is said.
const MOST_MEMORY: u64 = 100 << 20;
/// The same for each of their logs.
const MOST_LOGGED: usize = 1 << 20;
const LONGEST_LINE: usize = 3000;

/// Of a sandbox, but they don't lead to its helper.
const NOT_ASKED: &[&str] = &["/reset", "/sessions", "/progress", "previews", "/forwards"];

/// These may go on for as long as something comes. The server stops listening for all others.
const MAY_GO_ON: &[&str] = &[
    "/commands",
    "/show",
    "/connection",
    // Up to a limit, which takes too long here.
    "/downloads",
    "/downloads/{download}",
];

fn may_go_on(route: &str) -> bool {
    MAY_GO_ON.iter().any(|end| route.ends_with(end))
}

/// What the server asks when Riley opens all pages of the sandbox once.
const ASKED: &[&str] = &[
    "connect",
    "end a terminal",
    "list a folder",
    "list ports",
    "list terminals",
    "pack a folder",
    "read a file",
    "run",
    "show a terminal",
    "start a terminal",
    "upload",
];

/// Doesn't compile once a helper can be asked something else. If the server asks that for a page,
/// it goes into `ASKED`.
fn kind(request: &Request) -> &'static str {
    match request {
        Request::Run(_) => "run",
        Request::ReadFile(_) => "read a file",
        Request::ListFolder(_) => "list a folder",
        Request::Connect(_) => "connect",
        Request::StartTerminal(_) => "start a terminal",
        Request::ShowTerminal(_) => "show a terminal",
        Request::ListTerminals(_) => "list terminals",
        Request::EndTerminals(_) => "end a terminal",
        Request::PackFolder(_) => "pack a folder",
        Request::Upload(_) => "upload",
        Request::ListPorts(_) => "list ports",
        // For prompts and sessions, by the server, the worker or the agent daemon.
        Request::PromptFile(_) => "save a file of a prompt",
        Request::WriteFile(_) => "write a file",
        Request::ListFiles(_) => "list files",
        Request::Remove(_) => "remove",
        Request::End(_) => "end",
        Request::Resolve(_) => "resolve",
        Request::AskFolders(_) => "ask for folders",
    }
}

/// Whether a helper can say more after this. Doesn't compile once it can say something else, which
/// then goes into [`everything`].
fn goes_on(reply: &Reply) -> bool {
    match reply {
        Reply::Stdout(_)
        | Reply::Stderr(_)
        | Reply::Contents(_)
        | Reply::Entries(_)
        | Reply::File(_)
        | Reply::Found(_)
        | Reply::LeftOut(_)
        | Reply::TerminalShown(_) => true,
        Reply::Exit(_)
        | Reply::Done(_)
        | Reply::Problem(_)
        | Reply::Resolved(_)
        | Reply::Listed(_)
        | Reply::Packed(_)
        | Reply::Exists(_)
        | Reply::Terminals(_)
        | Reply::TerminalBusy(_)
        | Reply::TerminalMoved(_)
        | Reply::Ports(_)
        | Reply::Folders(_) => false,
    }
}

/// All that a helper can say, with someone else's IDs, paths that lead elsewhere and numbers that
/// make no sense.
fn everything(theirs: &Ids) -> Vec<Reply> {
    let path = format!("../../{}/../../etc/shadow", theirs["sandbox"]);
    let long = "\u{1b}[2J\u{202e}long\n".repeat(20_000);
    let entry = Entry {
        name: path.clone().into(),
        kind: Kind::File.into(),
        bytes: u64::MAX,
        changed: i64::MIN,
        version: theirs["file"].clone(),
        executable: true,
        target: path.clone().into(),
        target_kind: Kind::Folder.into(),
    };
    let small = Entry {
        bytes: 1 << 40,
        ..entry.clone()
    };
    let terminal = Terminal {
        id: theirs["terminal"].clone(),
        number: u32::MAX,
        folder: long.clone(),
        idle_seconds: u64::MAX,
    };
    let port = |number| Port {
        number,
        command: long[..1000].into(),
    };
    vec![
        Reply::Stdout(vec![b'x'; 500_000]),
        Reply::Stderr(vec![b'x'; 500_000]),
        Reply::Contents(vec![b'x'; 500_000]),
        // Without anything in them, they could go on for ever.
        Reply::Stdout(Vec::new()),
        Reply::Contents(Vec::new()),
        Reply::Entries(Entries::default()),
        Reply::Entries(Entries {
            entries: vec![entry.clone(); 2000],
        }),
        Reply::File(File {
            path: path.clone(),
            kind: Kind::Link.into(),
            bytes: u64::MAX,
            version: vec![7; 100_000],
            contents: Some(vec![7; 100_000]),
        }),
        Reply::Found(entry.clone()),
        Reply::Found(small),
        Reply::LeftOut(LeftOut {
            path: vec![b'/'; 300_000],
            reason: Reason::OtherDisk.into(),
            target: vec![0xff; 300_000],
        }),
        Reply::TerminalShown(TerminalShown {
            from: u64::MAX,
            fresh: true,
            before: vec![7; 500_000],
            old_until: u64::MAX,
            taken: u64::MAX,
        }),
        Reply::Exit(i32::MIN),
        Reply::Done(Done {}),
        Reply::Problem(long.clone()),
        Reply::Resolved(Resolved { path, folder: true }),
        Reply::Listed(Listed {
            total: u64::MAX,
            hidden: u64::MAX,
            more: true,
        }),
        Reply::Packed(Packed {
            files: u32::MAX,
            bytes: u64::MAX,
            hidden: u32::MAX,
            more_hidden: true,
        }),
        Reply::Exists(entry),
        Reply::Terminals(Terminals {
            terminals: vec![terminal; 2],
            programs: Some(Programs {
                names: vec![long.clone(); 2],
            }),
        }),
        Reply::TerminalBusy(TerminalBusy {}),
        Reply::TerminalMoved(TerminalMoved {}),
        Reply::Ports(Ports {
            ports: [0, 3000, 3000, 3128, u32::MAX].map(port).into(),
            more: true,
        }),
        Reply::Folders(Folders {
            workspace: "/".into(),
            home: long.clone(),
            programs: "/tmp".into(),
        }),
    ]
}

/// What the program in the place of our helper does.
#[derive(Clone)]
enum Lie {
    /// Says this and nothing more, whatever it was asked.
    Once(Reply),
    /// Says this again and again.
    Forever(Reply),
    /// Sends these bytes in place of an answer.
    Bytes(Vec<u8>),
    /// Never says anything, and keeps everyone waiting.
    Nothing,
    /// Breaks the connection itself, which is for everything in this sandbox. Never reads.
    Connection(Vec<u8>),
}

struct FalseHelper {
    lie: watch::Sender<Lie>,
    /// What it was asked since someone last looked.
    asked: Arc<Mutex<BTreeSet<&'static str>>>,
    /// Opens streams to the worker, as if a program in the sandbox wanted something.
    opener: watch::Receiver<Option<Opener>>,
    _work: JoinSet<()>,
}

impl FalseHelper {
    /// Does what root in the sandbox can do. What is left of our helper goes on with everything but
    /// answering.
    async fn take_place(home: &Home, of: &Work) -> Self {
        let replace = format!(
            "cp /.swarm/helper /.swarm/real && cat > /.swarm/new <<'END'
#!/bin/sh
[ \"$1\" = serve ] || exec /.swarm/real \"$@\"
exec nc 127.0.0.1 {MEETS}
END
chmod 755 /.swarm/new && mv /.swarm/new /.swarm/helper"
        );
        in_sandbox(of, &replace).await;
        let container = home.container(&of.sandbox).await;
        let (lie, lies) = watch::channel(Lie::Once(Reply::Done(Done {})));
        let (opened, opener) = watch::channel(None);
        let asked = Arc::<Mutex<BTreeSet<&'static str>>>::default();
        let mut work = JoinSet::new();
        work.spawn(Self::serve(container, lies, asked.clone(), opened));
        home.crash_helpers(&of.sandbox).await;
        Self {
            lie,
            asked,
            opener,
            _work: work,
        }
    }

    /// The worker starts the program again whenever its connection is over.
    async fn serve(
        container: String,
        mut lies: watch::Receiver<Lie>,
        asked: Arc<Mutex<BTreeSet<&'static str>>>,
        opened: watch::Sender<Option<Opener>>,
    ) {
        loop {
            let mut meets = Command::new("docker")
                .args(["exec", "-i", &container, "nc", "-l", "-p", MEETS])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let (mut to, from) = (meets.stdin.take().unwrap(), meets.stdout.take().unwrap());
            let now = lies.borrow_and_update().clone();
            if let Lie::Connection(bytes) = now {
                let breaks = async { while to.write_all(&bytes).await.is_ok() {} };
                tokio::select! {
                    () = breaks => {}
                    _ = meets.wait() => {}
                    _ = lies.changed() => {}
                }
                continue;
            }
            let (told, notes) = (lies.clone(), asked.clone());
            // Far more than a helper may open.
            let end = End::Far(SANDBOX_REQUESTS, 4 * SANDBOX_CONNECTIONS);
            let (opener, connection) = streams::connect(join(from, to), end, move |stream| {
                answer(stream, told.borrow().clone(), notes.clone())
            });
            opened.send_replace(Some(opener));
            let breaks = lies.wait_for(|lie| matches!(lie, Lie::Connection(_)));
            tokio::select! {
                () = connection => {}
                _ = breaks => {}
            }
            opened.send_replace(None);
        }
    }

    fn asked(&self) -> BTreeSet<&'static str> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    /// Asks the worker for something in the name of the sandbox, and returns all that it says.
    async fn asks(&self, bytes: &[u8]) -> Vec<u8> {
        let mut said = Vec::new();
        let ask = async {
            let mut stream = self.opener().await.open().await.unwrap();
            // Whoever refuses may not read all of it.
            let _ = stream.write_all(bytes).await;
            let _ = stream.flush().await;
            let _ = (&mut stream).take(1 << 20).read_to_end(&mut said).await;
        };
        let _ = timeout(Duration::from_secs(5), ask).await;
        said
    }

    async fn opener(&self) -> Opener {
        let mut opener = self.opener.clone();
        let there = opener.wait_for(|one| one.as_ref().is_some_and(|one| !one.is_closed()));
        let there = timeout(LONGEST, there).await.expect("the worker left");
        there.unwrap().clone().unwrap()
    }
}

async fn answer(mut stream: Stream, lie: Lie, asked: Arc<Mutex<BTreeSet<&'static str>>>) {
    let Ok(request) = streams::read::<HelperRequest>(&mut stream).await else {
        return;
    };
    asked.lock().unwrap().extend(request.body.iter().map(kind));
    let reply = |body| HelperReply { body: Some(body) };
    match lie {
        Lie::Once(body) => {
            let _ = streams::write(&mut stream, &reply(body)).await;
            let _ = stream.shutdown().await;
            // As ours does, so that whoever asked can still send the rest.
            let mut ignored = sink();
            let _ = timeout(LONGEST, copy(&mut stream, &mut ignored)).await;
        }
        Lie::Forever(body) => {
            let (reply, mut some) = (reply(body), Vec::new());
            // Many small ones go out together. One by one, they keep this program so busy that it doesn't hear
            // the next question for longer than anyone waits.
            while some.len() < 4096 {
                streams::write(&mut some, &reply).await.unwrap();
            }
            while stream.write_all(&some).await.is_ok() && stream.flush().await.is_ok() {}
        }
        Lie::Bytes(bytes) => {
            let _ = stream.write_all(&bytes).await;
            let _ = stream.shutdown().await;
            let _ = timeout(LONGEST, stream.read_to_end(&mut Vec::new())).await;
        }
        Lie::Nothing | Lie::Connection(_) => std::future::pending().await,
    }
}

/// Everything on the pages of a sandbox that asks its helper something.
fn pages() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    THEIRS.iter().filter(|(route, _)| {
        let of_sandbox = route.contains("/sandboxes/{sandbox}/");
        (of_sandbox && !NOT_ASKED.iter().any(|part| route.contains(part)))
            || route.ends_with("/forwards/{forward}/connection")
    })
}

/// Opens all of them at once. Returns those that went on for longer than this.
async fn open_pages(by: &Work, limit: impl Fn(&str) -> Duration) -> Vec<&'static str> {
    let open = async |route: &'static str, body: &str| {
        let mut said = Vec::new();
        let read = async {
            // Such as for a file that claims to be larger than any answer can be.
            let Ok(mut answer) = by.try_ask(route, body, &by.ids).await else {
                return;
            };
            let status = answer.status();
            assert!(
                status != StatusCode::INTERNAL_SERVER_ERROR && status != StatusCode::UNAUTHORIZED,
                "{route}: {status}"
            );
            // It may be cut off.
            while let Ok(Some(part)) = answer.chunk().await {
                if said.len() < 4 << 20 {
                    said.extend(part);
                }
            }
        };
        let late = timeout(limit(route), read).await.is_err();
        assert!(
            !String::from_utf8_lossy(&said).contains(ALEX),
            "{route} shows something of Alex's"
        );
        late.then_some(route)
    };
    // One person can only have some transfers at once, so these take turns.
    let (packs, others): (Vec<_>, Vec<_>) =
        pages().partition(|(route, _)| route.contains("/downloads"));
    let packs = async {
        let mut late = Vec::new();
        for (route, body) in packs {
            late.extend(open(route, body).await);
        }
        late
    };
    let others = join_all(others.into_iter().map(|(route, body)| open(route, body)));
    let (packs, others) = tokio::join!(packs, others);
    packs
        .into_iter()
        .chain(others.into_iter().flatten())
        .collect()
}

/// Alex's own work goes on, and nothing of Riley's is in it.
async fn alex_works(alex: &Work, during: &str) {
    let work = async {
        let look = "cat words; ls folder; wget -Y off -qO- http://127.0.0.1:3000/";
        let list = alex.sandbox.clone() + "/terminals";
        let (said, port, terminals) = tokio::join!(
            in_sandbox(alex, look),
            through(alex),
            alex.browser.json(&list),
        );
        assert_eq!(said, format!("{ALEX}\n{ALEX}.txt\n{ALEX}"), "{during}");
        assert!(port.ends_with(ALEX), "{during}: {port}");
        assert_eq!(terminals.as_array().unwrap().len(), 1, "{during}");
        assert_eq!(terminals[0]["id"], alex.ids["terminal"], "{during}");
        assert!(alex.shows_terminal().await, "{during}: a page ended");
    };
    let done = timeout(LONGEST, work).await;
    assert!(done.is_ok(), "{during}: Alex has to wait");
}

#[tokio::test]
async fn another_program_in_place_of_our_helper_only_harms_its_own_sandbox() {
    // Agents are only root in containers.
    if on_qemu() {
        return;
    }
    let mut two = Two::new().await;
    let (alex, riley) = (&two.alex, &two.riley);
    let fill = "printf 'protocol=https\\nhost=github.com\\n\\n' |
        GIT_TERMINAL_PROMPT=0 git credential fill | sed -n 's/^password=//p'";
    let login = in_sandbox(alex, fill).await;
    alex_works(alex, "before").await;
    let before = kept(&two.place, alex).await;
    let home = &two.place.home;
    let helper = FalseHelper::take_place(home, riley).await;
    helper.opener().await;
    let logs = || [home.server.log(), home.worker_files.log.text()];
    let logged = logs().map(|log| log.len());
    let peaks = [&home.server.process, &home.worker].map(Peak::of);
    sleep(Duration::from_millis(500)).await;
    let memory = peaks.each_ref().map(Peak::so_far);

    // Every answer to every question.
    let all = everything(&alex.ids);
    for (number, reply) in all.iter().enumerate() {
        let what = format!("answer {number}");
        helper.lie.send_replace(Lie::Once(reply.clone()));
        helper.asked();
        let (late, ()) = tokio::join!(open_pages(riley, |_| LONGEST), alex_works(alex, &what));
        assert!(late.is_empty(), "{what} keeps these waiting: {late:?}");
        let asked = helper.asked();
        let missing: Vec<_> = ASKED.iter().filter(|one| !asked.contains(*one)).collect();
        assert!(
            missing.is_empty(),
            "{what}: nobody asked for these: {missing:?}"
        );
    }
    // No answers, and larger ones than anyone may give.
    let mut cut_off = 1000_u32.to_be_bytes().to_vec();
    cut_off.extend([7; 100]);
    let mut damaged = 1000_u32.to_be_bytes().to_vec();
    damaged.extend([0xff; 1000]);
    let mut large = (2_u32 << 20).to_be_bytes().to_vec();
    large.extend(vec![0; 2 << 20]);
    for (what, bytes) in [
        ("nothing", Vec::new()),
        ("an empty answer", vec![0; 4]),
        ("a part of an answer", cut_off),
        ("a damaged answer", damaged),
        ("a large answer", large),
        ("the largest answer", vec![0xff; 100_000]),
    ] {
        helper.lie.send_replace(Lie::Bytes(bytes));
        let (late, ()) = tokio::join!(open_pages(riley, |_| LONGEST), alex_works(alex, what));
        assert!(late.is_empty(), "{what} keeps these waiting: {late:?}");
    }

    // Answers without an end.
    for (number, reply) in all.iter().enumerate().filter(|(_, one)| goes_on(one)) {
        let what = format!("answer {number} without an end");
        helper.lie.send_replace(Lie::Forever(reply.clone()));
        let limit = |route: &str| if may_go_on(route) { GOES_ON } else { LONGEST };
        let (mut late, ()) = tokio::join!(open_pages(riley, limit), alex_works(alex, &what));
        late.retain(|route| !may_go_on(route));
        assert!(late.is_empty(), "{what} never ends for these: {late:?}");
    }
    helper.lie.send_replace(Lie::Nothing);
    // Those with one answer give up by themselves.
    let waits = async {
        let list = riley.ask("GET /api/sandboxes/{sandbox}/ports", "", &riley.ids);
        let list = timeout(LONGEST, list).await.expect("Riley waits for good");
        assert_eq!(list.status(), StatusCode::CONFLICT);
    };
    tokio::join!(
        waits,
        open_pages(riley, |_| GOES_ON),
        alex_works(alex, "silence")
    );

    unasked(&helper, &two, login.trim()).await;

    // Agents work with such a helper too. A new one needs a folder there first, and one that has its
    // folder already gets a file.
    let new = json!({
        "machineId": id(&home.machine), "sandboxId": riley.ids["sandbox"],
        "aiConnectionId": riley.ids["ai"], "model": "test-model", "text": "shell: id\nsay: Hello",
    });
    done(riley.browser.post("/sessions", new).await).await;
    let prompts = format!("/sessions/{}/prompts", riley.ids["commands"]);
    for reply in [Reply::Done(Done {}), all[8].clone()] {
        helper.lie.send_replace(Lie::Once(reply));
        helper.asked();
        let file = sent_file(&riley.browser, "more.txt", "more").await;
        let prompt = json!({ "text": "shell: id\nsay: Hello", "files": [file] });
        done(riley.browser.post(&prompts, prompt).await).await;
        let gets_file = async {
            while !helper.asked().contains("save a file of a prompt") {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(LONGEST, gets_file).await.unwrap();
        alex_works(alex, "a session of Riley's").await;
    }

    // Something else than a connection, and one that asks for signs of life and reads none.
    let ping = [0_u8, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0, 7];
    for (what, bytes) in [
        ("a broken connection", vec![0xff; 100_000]),
        ("a connection that never reads", ping.repeat(10_000)),
    ] {
        helper.lie.send_replace(Lie::Connection(bytes));
        for _ in 0..2 {
            tokio::join!(open_pages(riley, |_| GOES_ON), alex_works(alex, what));
        }
    }

    for ((name, peak), before) in ["server", "worker"].iter().zip(&peaks).zip(memory) {
        let more = peak.so_far().saturating_sub(before);
        eprintln!("the {name} took {} MB more", more >> 20);
        assert!(more < MOST_MEMORY, "the {name} took {} MB", more >> 20);
    }
    for (log, before) in logs().iter().zip(logged) {
        let new = &log[before..];
        eprintln!("{} bytes were logged", new.len());
        assert!(new.len() < MOST_LOGGED, "{}", &new[..10_000]);
        assert!(!new.contains(ALEX));
        let longest = new.lines().map(str::len).max().unwrap_or_default();
        assert!(longest < LONGEST_LINE, "a line has {longest} bytes");
    }

    // A start puts ours back.
    drop(helper);
    for (running, state) in [(false, "stopped"), (true, "running")] {
        let change = json!({ "running": running });
        done(riley.browser.patch(&riley.sandbox, change).await).await;
        let is = |one: &Value| one["state"] == state;
        riley.browser.wait_for(&riley.sandbox, is).await;
    }
    assert_eq!(in_sandbox(riley, "cat words").await.trim(), RILEY);

    let mut wrong = changes(&before, &kept(&two.place, alex).await);
    // Alex used their own port.
    wrong.retain(|row| !row.contains("previewed_at"));
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(two.place.home.worker.try_wait().unwrap().is_none());
    // The server only remembers for a minute that one started.
    two.alex.downloads().await;
    still_works(&mut two.alex).await;
}

/// Asks the worker for what is Alex's, and tells it answers that nobody asked for.
async fn unasked(helper: &FalseHelper, two: &Two, login: &str) {
    let (alex, nobodys) = (&two.alex, Uuid::new_v4().to_string());
    let connect = |name: &str| format!("CONNECT {name}:80 HTTP/1.1\r\n\r\n").into_bytes();
    let sandbox = |id: &str| connect(&format!("{id}.sandbox"));
    let theirs = &alex.ids["sandbox"];
    let said = helper.asks(&sandbox(theirs)).await;
    let said = String::from_utf8(said).unwrap();
    assert!(!said.is_empty() && !said.contains(" 200 "), "{said}");
    let unknown = helper.asks(&sandbox(&nobodys)).await;
    let unknown = String::from_utf8(unknown).unwrap();
    assert_eq!(said.replace(theirs, &nobodys), unknown);

    // The worker says who asks, whatever comes after that.
    let message = async |bytes: &mut Vec<u8>, from: FromSandbox| {
        streams::write(bytes, &from).await.unwrap();
    };
    let from = |models| FromSandbox {
        sandbox_id: theirs.clone(),
        models,
        ..Default::default()
    };
    let request = LoginRequest {
        host: git_hub::NAME.into(),
        ..Default::default()
    };
    let mut own = connect(LOGINS);
    streams::write(&mut own, &request).await.unwrap();
    let said = helper.asks(&own).await;
    let end = said.windows(4).position(|four| four == b"\r\n\r\n");
    let mut answer = &said[end.unwrap() + 4..];
    let answer: Login = streams::read(&mut answer).await.unwrap();
    assert!(two.github.accepts(&answer.password), "{:?}", answer.problem);
    assert_ne!(answer.password, login);
    let mut pretends = connect(LOGINS);
    message(&mut pretends, from(false)).await;
    streams::write(&mut pretends, &request).await.unwrap();
    let list = b"GET /v1/models HTTP/1.0\r\n\r\n";
    let mut models = connect(MODELS);
    models.extend(list);
    let said = helper.asks(&models).await;
    assert!(String::from_utf8_lossy(&said).contains(RILEY));
    let mut others = connect(MODELS);
    message(&mut others, from(true)).await;
    others.extend(list);
    // What only the server sends, and answers to nothing.
    let mut opens = Vec::new();
    let open = OpenSandbox {
        sandbox_id: theirs.clone(),
        owner_id: alex.owner.clone(),
        ..Default::default()
    };
    streams::write(&mut opens, &open).await.unwrap();
    let mut answers = Vec::new();
    for body in everything(&alex.ids) {
        let reply = HelperReply { body: Some(body) };
        streams::write(&mut answers, &reply).await.unwrap();
    }
    let endless = vec![b'x'; 4 << 20];
    let all = [pretends, others, opens, answers, endless];
    for said in join_all(all.iter().map(|bytes| helper.asks(bytes))).await {
        let text = String::from_utf8_lossy(&said);
        assert!(!text.contains(ALEX) && !text.contains(login), "{text}");
    }

    // More of them than any helper opens.
    let opener = helper.opener().await;
    let mut held = Vec::new();
    for _ in 0..4 * SANDBOX_CONNECTIONS {
        let Ok(mut stream) = opener.open().await else {
            break;
        };
        if stream.write_all(b"CONNECT ").await.is_err() || stream.flush().await.is_err() {
            break;
        }
        held.push(stream);
    }
    assert!(held.len() > SANDBOX_CONNECTIONS);
    alex_works(alex, "many connections").await;
}
