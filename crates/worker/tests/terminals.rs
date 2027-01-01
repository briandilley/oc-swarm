//! Terminals inside real sandboxes, the way the server uses them.

mod support;

use std::{pin::pin, time::Duration};

use support::{
    Helper, IMAGE, OUT_OF_MEMORY_TIMEOUT, TestAccounts, TestDocker, TestQemu, account_spec, reply,
    reply_within, spec, user_in,
};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        EndTerminals, ListTerminals, NetworkKind, ShowTerminal, StartTerminal, Terminal,
        TerminalInput, TerminalShown, TerminalSize, end_terminals::Which, helper_reply::Body,
        helper_request::Body as Request,
    },
};
use swarm_worker::{
    backend::{Backend, Folders, Spec},
    qemu::image,
};
use tokio::{
    select,
    time::{Instant, sleep, timeout},
};

const MOST_KEPT: u64 = 512 * 1024;
const MOST_AHEAD: u64 = 256 * 1024;
/// What programs have printed and the helper hasn't read yet. Linux 5.15 keeps up to 19,694 bytes of that, measured
/// with a program that nobody reads. Other versions may keep more.
const MOST_IN_TERMINAL: u64 = 64 * 1024;

enum Host {
    Docker(Box<TestDocker>),
    Qemu(Box<TestQemu>),
    Accounts(Box<TestAccounts>),
}

struct Sandbox {
    host: Host,
    id: String,
    helper: Helper,
}

impl Host {
    fn backend(&self) -> &dyn Backend {
        match self {
            Self::Docker(docker) => &docker.backend,
            Self::Qemu(qemu) => &qemu.backend,
            Self::Accounts(accounts) => &accounts.backend,
        }
    }
}

impl Sandbox {
    async fn container() -> Self {
        Self::on(Host::Docker(Box::new(TestDocker::new())), spec(IMAGE)).await
    }

    async fn virtual_machine() -> Self {
        Self::on(Host::Qemu(Box::new(TestQemu::new())), spec(image::NAME)).await
    }

    async fn account() -> Self {
        Self::on(
            Host::Accounts(Box::new(TestAccounts::new())),
            account_spec(),
        )
        .await
    }

    fn folders(&self) -> Folders {
        self.host.backend().folders(&self.id)
    }

    async fn on(host: Host, mut sandbox: Spec) -> Self {
        sandbox.memory_mb = 256;
        host.backend().create(&sandbox).await.unwrap();
        let helper = Helper::connect(host.backend(), &sandbox.id).await;
        Self {
            host,
            id: sandbox.id,
            helper,
        }
    }

    async fn answer(&self, request: Request) -> Body {
        reply(&mut self.helper.ask(request).await).await.unwrap()
    }

    async fn try_start(&self, id: &str, folder: &str) -> Body {
        let start = StartTerminal {
            id: id.into(),
            folder: folder.into(),
            size: size(80, 24),
            sign_in: "laptop".into(),
            ..Default::default()
        };
        self.answer(Request::StartTerminal(start)).await
    }

    /// Starts one and shows it, up to its first prompt.
    async fn start(&self, id: &str) -> Page {
        assert!(matches!(self.try_start(id, "").await, Body::Done(_)));
        let mut page = self.show(show(id, "page")).await.unwrap();
        page.until("$ ").await;
        page
    }

    /// Fails with the answer if the terminal isn't shown.
    async fn show(&self, show: ShowTerminal) -> Result<Page, Body> {
        let mut stream = self.helper.ask(Request::ShowTerminal(show)).await;
        match reply(&mut stream).await.unwrap() {
            Body::TerminalShown(shown) => Ok(Page {
                stream,
                place: shown.from,
                shown,
                text: String::new(),
            }),
            other => Err(other),
        }
    }

    async fn list(&self) -> Vec<Terminal> {
        match self
            .answer(Request::ListTerminals(ListTerminals::default()))
            .await
        {
            Body::Terminals(all) => all.terminals,
            other => panic!("{other:?}"),
        }
    }

    /// The names of all programs in the sandbox.
    async fn programs(&self) -> Vec<String> {
        let list = ListTerminals {
            with_programs: true,
        };
        match self.answer(Request::ListTerminals(list)).await {
            Body::Terminals(all) => all.programs.unwrap().names,
            other => panic!("{other:?}"),
        }
    }

    async fn end(&self, which: Which, unless_busy: bool) -> Body {
        let end = EndTerminals {
            which: Some(which),
            unless_busy,
        };
        self.answer(Request::EndTerminals(end)).await
    }

    /// The numbered `sleep`s that run, to recognize who started them.
    async fn sleeping(&self) -> String {
        let list = "ps -o args | grep '^sleep 1[0-9][0-9][0-9]$' | sort | tr '\n' ' '";
        self.helper.shell(list).await.0.replace("sleep ", "")
    }

    async fn wait_until_sleeping(&self, expected: &str) {
        let wait = async {
            while self.sleeping().await != expected {
                sleep(Duration::from_millis(50)).await;
            }
        };
        if timeout(Duration::from_secs(10), wait).await.is_err() {
            assert_eq!(self.sleeping().await, expected);
        }
    }
}

/// A page that shows a terminal.
struct Page {
    stream: Stream,
    shown: TerminalShown,
    place: u64,
    /// What came since something was last looked for.
    text: String,
}

impl Page {
    async fn tell(&mut self, input: TerminalInput) {
        streams::write(&mut self.stream, &input).await.unwrap();
    }

    async fn type_in(&mut self, text: &str) {
        self.tell(TerminalInput {
            typed: text.into(),
            ..Default::default()
        })
        .await;
    }

    /// Runs a line and returns what was shown up to the next prompt.
    async fn run(&mut self, line: &str) -> String {
        self.type_in(&format!("{line}\r")).await;
        self.until("\r\n").await;
        let shown = self.until("$ ").await;
        shown.replace("\r\n", "\n")
    }

    /// Takes the next output without saying that it is shown.
    async fn next(&mut self) -> Body {
        self.next_within(Duration::from_secs(20)).await
    }

    async fn next_within(&mut self, limit: Duration) -> Body {
        let next = reply_within(&mut self.stream, limit).await;
        let next = next.expect("it was cut off");
        if let Body::Stdout(bytes) = &next {
            self.place += bytes.len() as u64;
            self.text += &String::from_utf8_lossy(bytes);
        }
        next
    }

    /// Everything up to this text, which has to come.
    async fn until(&mut self, text: &str) -> String {
        self.until_within(text, Duration::from_secs(10)).await
    }

    /// With another limit for how long nothing may come.
    async fn until_within(&mut self, text: &str, limit: Duration) -> String {
        loop {
            if let Some(found) = self.text.find(text) {
                let rest = self.text.split_off(found + text.len());
                return std::mem::replace(&mut self.text, rest);
            }
            self.tell(TerminalInput {
                shown: self.place,
                ..Default::default()
            })
            .await;
            // A little longer, so that the message below says what was missing.
            let next = timeout(limit, self.next_within(2 * limit)).await;
            let next = next.unwrap_or_else(|_| panic!("no {text:?} after {:?}", self.text));
            assert!(
                matches!(next, Body::Stdout(_)),
                "{next:?} after {}",
                self.text
            );
        }
    }

    /// Waits for something else. Meanwhile it says like a real page that it showed everything. The helper drops one that
    /// doesn't for 15 seconds.
    async fn while_waiting_for<T>(&mut self, other: impl Future<Output = T>) -> T {
        let mut other = pin!(other);
        loop {
            select! {
                done = &mut other => return done,
                () = sleep(Duration::from_secs(5)) => {}
            }
            self.tell(TerminalInput {
                shown: u64::MAX,
                ..Default::default()
            })
            .await;
        }
    }

    /// What comes after all output.
    async fn end(&mut self) -> Body {
        loop {
            match self.next().await {
                Body::Stdout(_) => {}
                other => return other,
            }
        }
    }
}

fn size(columns: u32, rows: u32) -> Option<TerminalSize> {
    Some(TerminalSize { columns, rows })
}

fn show(id: &str, page: &str) -> ShowTerminal {
    ShowTerminal {
        id: id.into(),
        size: size(80, 24),
        sign_in: "laptop".into(),
        page: page.into(),
        again: false,
        have: None,
    }
}

fn id(id: &str) -> Which {
    Which::Id(id.into())
}

/// Runs the same test in a container, in a virtual machine and in an account of this computer.
macro_rules! everywhere {
    ($($test:ident)*) => {
        mod containers {
            $(#[tokio::test]
            async fn $test() {
                super::$test(super::Sandbox::container().await).await;
            })*
        }
        mod virtual_machines {
            $(#[tokio::test]
            #[ignore = "needs KVM"]
            async fn $test() {
                super::$test(super::Sandbox::virtual_machine().await).await;
            })*
        }
        mod accounts {
            $(#[tokio::test]
            #[ignore = "directly_on_the_host.rs runs it"]
            async fn $test() {
                super::$test(super::Sandbox::account().await).await;
            })*
        }
    };
}

everywhere! {
    programs_find_a_real_terminal
    closing_ends_only_what_was_started_there
    a_terminal_goes_on_while_nobody_looks
    a_page_hears_how_much_it_typed
    endless_output_waits_for_its_page
    only_so_many_and_only_for_their_sign_in
    a_program_can_take_the_place_of_the_shell
    everything_ends_with_the_helper
    running_out_of_memory_ends_only_what_used_it
}

#[tokio::test]
async fn bash_greets_people_by_name() {
    let sandbox = Sandbox::on(
        Host::Docker(Box::new(TestDocker::new())),
        spec("debian:stable-slim"),
    )
    .await;
    assert!(matches!(sandbox.try_start("one", "").await, Body::Done(_)));
    let mut page = sandbox.show(show("one", "page")).await.unwrap();
    let greeting = page.until("$ ").await;
    assert!(
        greeting.contains("agent@sandbox:/workspace$ "),
        "{greeting}"
    );
    let seen = page.run("whoami; getent passwd 1000").await;
    let expected = "agent\nagent:x:1000:1000::/home/agent:/bin/sh\n";
    assert!(seen.contains(expected), "{seen}");
}

async fn programs_find_a_real_terminal(mut sandbox: Sandbox) {
    let folders = sandbox.folders();
    let mut page = sandbox.start("one").await;
    assert_eq!(page.shown.from, 0);
    let seen = page.run("tty; stty size; echo $TERM; id -u; pwd").await;
    let (user, workspace) = (user_in(&folders), &folders.workspace);
    let expected = format!("\n24 80\nxterm-256color\n{user}\n{workspace}\n");
    assert!(seen.contains("/dev/pts/"), "{seen}");
    assert!(seen.contains(&expected), "{seen}");
    // Where the folder has a long name, lines would take more than one row.
    let short = "PS1='$ '";
    page.run(short).await;
    // The same programs as commands and agents find, and `git` gets the same login.
    let find = "echo $PATH; echo $HOME; which git sh; env | grep ^GIT_ | sort";
    let (found, ..) = sandbox.helper.shell_for_people(find).await;
    let login = format!("{}/helper git-login", folders.programs);
    assert!(found.contains(&login), "{found}");
    let seen = page.run(find).await;
    assert!(seen.starts_with(&found), "{seen}, not {found}");
    // The server and the worker never look in the home folder.
    let (ours, ..) = sandbox.helper.shell("echo $PATH").await;
    assert!(
        found.contains("/.local/bin:") && !ours.contains("/.local/"),
        "{ours}"
    );
    // And the same way to the network.
    let proxy = "env | grep -i _proxy= | sort; echo end";
    let (found, ..) = sandbox.helper.shell(proxy).await;
    let has_proxy = !matches!(sandbox.host, Host::Accounts(_));
    let count = found.matches("=http://127.0.0.1:3128\n").count();
    assert_eq!(count, if has_proxy { 4 } else { 0 }, "{found}");
    let seen = page.run(proxy).await;
    assert!(seen.starts_with(&found), "{seen}, not {found}");
    // Nothing of its supervisor's, such as the socket to the helper.
    // Without a pipe, because the shell would briefly have that open too.
    page.run("ls -l /proc/$$/fd > /tmp/open").await;
    let seen = page.run("grep -c 'socket\\|pipe\\|anon' /tmp/open").await;
    assert!(seen.starts_with("0\n"), "{seen}");
    // Ends quietly, as in any shell.
    let seen = page.run("yes | head -n 1").await;
    assert!(seen.starts_with("y\n") && !seen.contains("ipe"), "{seen}");

    // Programs learn of a new size at once.
    let script = "trap 'echo now $(stty size)' WINCH; echo ready; while sleep 0.1; do :; done";
    page.type_in(&format!("sh -c \"{}\"\r", script.replace('$', "\\$")))
        .await;
    page.until("\r\nready").await;
    page.tell(TerminalInput {
        size: size(120, 40),
        ..Default::default()
    })
    .await;
    page.until("now 40 120").await;
    page.type_in("\x03").await;
    page.until("$ ").await;

    // Keys reach the program in front, and the shell stays.
    page.type_in("sleep 1000\r").await;
    page.until("\r\n").await;
    sleep(Duration::from_millis(300)).await;
    page.type_in("\x03").await;
    page.until("$ ").await;
    page.type_in("sleep 1001\r").await;
    page.until("\r\n").await;
    sleep(Duration::from_millis(300)).await;
    page.type_in("\x1a").await;
    page.until("Stopped").await;
    page.until("$ ").await;
    assert!(page.run("jobs").await.contains("Stopped"));

    // What programs hide stays hidden.
    page.type_in(
        "stty -echo; echo Password; read secret; stty echo; echo got $secret | tr a-z A-Z\r",
    )
    .await;
    page.until("Password\r\n").await;
    page.type_in("hunter\r").await;
    let seen = page.until("GOT HUNTER").await;
    assert!(!seen.contains("hunter"), "{seen}");
    page.until("$ ").await;

    // A program with the whole screen, also for a page that comes later.
    page.type_in("vi notes\r").await;
    page.until("\x1b[?1049h").await;
    page.until("notes").await;
    page.type_in("ihello from riley").await;
    page.until("riley").await;
    drop(page);
    let mut page = sandbox.show(show("one", "other")).await.unwrap();
    page.until("hello from riley").await;
    // At once, they would count as one key.
    page.type_in("\x1b").await;
    sleep(Duration::from_millis(300)).await;
    page.type_in(":wq\r").await;
    page.until("\x1b[?1049l").await;
    page.until("$ ").await;
    assert!(
        page.run("cat notes")
            .await
            .starts_with("hello from riley\n")
    );

    // With the normal network, nothing leads to a proxy that isn't there.
    drop(page);
    let host = sandbox.host.backend();
    host.stop(&sandbox.id).await.unwrap();
    let start = host.start(&sandbox.id, NetworkKind::Normal);
    start.await.unwrap();
    sandbox.helper = Helper::connect(host, &sandbox.id).await;
    assert_eq!(sandbox.helper.shell(proxy).await.0, "end\n");
    let mut page = sandbox.start("two").await;
    page.run(short).await;
    let seen = page.run(proxy).await;
    assert!(seen.starts_with("end\n"), "{seen}");
    let seen = page.run(find).await;
    assert!(seen.contains(&login), "{seen}");
}

async fn closing_ends_only_what_was_started_there(sandbox: Sandbox) {
    let mut page = sandbox.start("one").await;
    let mut other = sandbox.start("other").await;
    other.run("sleep 1100 &").await;
    let mut command = sandbox.helper.start("echo ready; sleep 1200").await;
    reply(&mut command).await;
    // Nothing but the shell, whoever asks.
    assert!(matches!(sandbox.end(id("none"), true).await, Body::Done(_)));

    // These leave their group and session, ignore requests to stop, or are paused.
    page.run("sleep 1001 & setsid sh -c 'trap \"\" HUP TERM; (sleep 1002 &) ; sleep 1003' &")
        .await;
    page.run("(setsid setsid nohup sleep 1004 >/dev/null 2>&1 &)")
        .await;
    page.type_in("sleep 1005\r").await;
    page.until("\r\n").await;
    sandbox
        .wait_until_sleeping("1001 1002 1003 1004 1005 1100 1200 ")
        .await;
    // Each once, without arguments, shells and the helper itself.
    assert_eq!(sandbox.programs().await, ["sleep"]);
    page.type_in("\x1a").await;
    page.until("Stopped").await;
    let busy = sandbox.end(id("one"), true).await;
    assert!(matches!(busy, Body::TerminalBusy(_)), "{busy:?}");
    assert_eq!(
        sandbox.sleeping().await,
        "1001 1002 1003 1004 1005 1100 1200 "
    );
    let started = Instant::now();
    assert!(matches!(sandbox.end(id("one"), false).await, Body::Done(_)));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(sandbox.sleeping().await, "1100 1200 ");
    assert!(matches!(page.end().await, Body::Exit(_)));
    match sandbox.show(show("one", "page")).await {
        Err(Body::Problem(problem)) => assert!(problem.contains("isn't running any more")),
        _ => panic!("it is still there"),
    }

    // The same after leaving the shell, which says how it ended.
    let mut page = sandbox.start("two").await;
    page.run("(setsid sleep 1006 &)").await;
    sandbox.wait_until_sleeping("1006 1100 1200 ").await;
    page.type_in("exit 7\r").await;
    assert_eq!(page.end().await, Body::Exit(7));
    assert_eq!(sandbox.sleeping().await, "1100 1200 ");

    // One with only its shell isn't busy.
    let _page = sandbox.start("three").await;
    assert!(matches!(
        sandbox.end(id("three"), true).await,
        Body::Done(_)
    ));
    assert!(
        other
            .run("echo still here")
            .await
            .starts_with("still here\n")
    );
    let numbers: Vec<_> = sandbox.list().await.iter().map(|one| one.number).collect();
    assert_eq!(numbers, [2]);
}

async fn a_terminal_goes_on_while_nobody_looks(sandbox: Sandbox) {
    let mut page = sandbox.start("one").await;
    page.type_in("for i in 1 2 3 4 5; do echo step $i; sleep 0.3; done\r")
        .await;
    page.until("step 1\r\n").await;
    let have = page.place;
    drop(page);
    sleep(Duration::from_secs(2)).await;

    // The same page goes on where it was.
    let again = ShowTerminal {
        again: true,
        have: Some(have),
        ..show("one", "page")
    };
    let mut page = sandbox.show(again.clone()).await.unwrap();
    assert_eq!((page.shown.from, page.shown.fresh), (have, false));
    assert!(page.shown.old_until > have);
    let seen = page.until("$ ").await;
    assert!(
        seen.starts_with("step 2\r\n") && seen.contains("step 5\r\n"),
        "{seen}"
    );

    // A new one gets everything, and takes the terminal over.
    let mut other = sandbox.show(show("one", "other")).await.unwrap();
    assert!(other.shown.fresh && other.shown.from == 0);
    other.until("step 1\r\n").await;
    other.until("step 5\r\n").await;
    other.until("$ ").await;
    assert!(matches!(page.end().await, Body::TerminalMoved(_)));
    // The first one doesn't take it back by itself, only if its person wants to.
    let refused = sandbox.show(again.clone()).await.err();
    assert!(matches!(refused, Some(Body::TerminalMoved(_))));
    assert!(other.run("echo mine").await.starts_with("mine\n"));
    let back = ShowTerminal {
        again: false,
        ..again
    };
    let mut page = sandbox.show(back).await.unwrap();
    page.until("mine").await;
    assert!(matches!(other.end().await, Body::TerminalMoved(_)));

    // Something that the page can't have, such as from before the helper restarted.
    let wrong = ShowTerminal {
        have: Some(1 << 40),
        ..show("one", "page")
    };
    assert!(sandbox.show(wrong).await.unwrap().shown.fresh);
}

async fn a_page_hears_how_much_it_typed(sandbox: Sandbox) {
    let mut page = sandbox.start("one").await;
    assert_eq!(page.shown.taken, 0);
    page.run("echo 12345").await;
    // It leaves while this is on its way, and more comes through the old connection.
    page.type_in("echo 67890").await;
    let again = |page: &str| ShowTerminal {
        again: true,
        have: Some(0),
        ..show("one", page)
    };
    let second = sandbox.show(again("page")).await.unwrap();
    let late = TerminalInput {
        typed: "late".into(),
        ..Default::default()
    };
    let _ = streams::write(&mut page.stream, &late).await;
    let taken = second.shown.taken;
    assert!([11, 21].contains(&taken), "{taken}");
    let third = sandbox.show(again("page")).await.unwrap();
    assert_eq!(third.shown.taken, taken);
    // Another page starts to count for itself, and so does the first when it comes back.
    let mut other = sandbox.show(show("one", "other")).await.unwrap();
    assert_eq!(other.shown.taken, 0);
    other.type_in("x").await;
    other.until("x").await;
    let back = sandbox.show(show("one", "page")).await.unwrap();
    assert_eq!(back.shown.taken, 0);
}

async fn endless_output_waits_for_its_page(sandbox: Sandbox) {
    let mut page = sandbox.start("one").await;
    let mut other = sandbox.start("other").await;
    page.run("printf '\\033[?1h\\033[?2004h'").await;
    let start = page.place;
    page.type_in("yes 0123456789\r").await;
    // It gets this much, and then nothing until it says that it showed something.
    let fill = async { while matches!(page.next().await, Body::Stdout(_)) {} };
    assert!(timeout(Duration::from_secs(3), fill).await.is_err());
    let ahead = page.place - start;
    assert!(ahead > MOST_AHEAD / 2 && ahead <= MOST_AHEAD, "{ahead}");
    // Others don't notice.
    let started = Instant::now();
    for _ in 0..20 {
        other.run("echo quick").await;
        assert_eq!(sandbox.helper.shell("echo quick").await.0, "quick\n");
    }
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    // Stopping it works at once, although much is still on its way.
    page.type_in("\x03").await;
    page.text.clear();
    page.until("$ ").await;
    assert!(page.place - start < 2 * MOST_AHEAD);

    // It goes on without a page, and doesn't take more memory for that.
    page.type_in("yes 0123456789 | head -c 3000000; echo; echo done; touch finished\r")
        .await;
    page.until("0123456789\r\n").await;
    drop(page);
    // How long that takes depends on the computer. The page shouldn't see any of it while it still arrives.
    let finished = async {
        while sandbox.helper.shell("ls finished 2>&1").await.0 != "finished\n" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(60), finished).await.unwrap();
    let mut page = sandbox.show(show("one", "page")).await.unwrap();
    assert!(page.shown.fresh && page.shown.from > 2_000_000);
    assert_eq!(page.shown.before, b"\x1b[?1h\x1b[?2004h");
    let seen = page.until("done\r\n").await;
    assert_eq!(page.shown.old_until - page.shown.from, MOST_KEPT);
    // The last lines can still be in the terminal when the file is there.
    let end = page.shown.from + seen.len() as u64;
    let late = end.saturating_sub(page.shown.old_until);
    assert!(late <= MOST_IN_TERMINAL, "{late}");
    page.until("$ ").await;
    page.run("true").await;
}

async fn only_so_many_and_only_for_their_sign_in(sandbox: Sandbox) {
    let problem = sandbox.try_start("none", "missing").await;
    let workspace = sandbox.folders().workspace;
    let expected = Body::Problem(format!("{workspace}/missing doesn't exist."));
    assert_eq!(problem, expected);
    sandbox.helper.shell("mkdir -p project").await;
    for number in 1..=8 {
        let started = sandbox.try_start(&number.to_string(), "project").await;
        assert!(matches!(started, Body::Done(_)), "{started:?}");
    }
    match sandbox.try_start("9", "").await {
        Body::Problem(problem) => assert!(problem.contains("8 terminals already")),
        other => panic!("{other:?}"),
    }
    let phone = ShowTerminal {
        sign_in: "phone".into(),
        ..show("3", "phone")
    };
    let mut page = sandbox.show(phone).await.unwrap();
    page.until("project $ ").await;
    let laptop = Which::SignIn("laptop".into());
    assert!(matches!(sandbox.end(laptop, false).await, Body::Done(_)));
    let left = sandbox.list().await;
    assert_eq!(left.len(), 1);
    assert_eq!((left[0].id.as_str(), left[0].number), ("3", 3));
    assert_eq!(left[0].folder, format!("{workspace}/project"));
    assert!(left[0].idle_seconds < 60);
    assert!(page.run("echo here").await.starts_with("here\n"));
    // Free numbers are used again.
    assert!(matches!(sandbox.try_start("new", "").await, Body::Done(_)));
    let numbers: Vec<_> = sandbox.list().await.iter().map(|one| one.number).collect();
    assert_eq!(numbers, [1, 3]);
    assert!(matches!(
        sandbox.end(Which::All(true), false).await,
        Body::Done(_)
    ));
    assert!(sandbox.list().await.is_empty());
}

async fn a_program_can_take_the_place_of_the_shell(sandbox: Sandbox) {
    let script = "echo $SHELL.$1; sleep 1001 & read line; echo got $line; exit 5";
    let start = async |id: &str, script: &str, seconds: u32| {
        let start = StartTerminal {
            id: id.into(),
            size: size(80, 24),
            sign_in: "laptop".into(),
            command: ["sh", "-c", script, "sh", "a b; exit"]
                .map(String::from)
                .into(),
            forgotten_after_seconds: seconds,
            ..Default::default()
        };
        let started = sandbox.answer(Request::StartTerminal(start)).await;
        assert!(matches!(started, Body::Done(_)), "{started:?}");
    };
    // Twice, as after an answer that got lost. There is still only one.
    start("one", script, 0).await;
    let mut page = sandbox.show(show("one", "page")).await.unwrap();
    page.until(".a b; exit\r\n").await;
    start("one", script, 0).await;
    assert_eq!(sandbox.list().await.len(), 1);
    sandbox.wait_until_sleeping("1001 ").await;
    // No shell is left once it ends, or anything it started.
    page.type_in("hello\r").await;
    page.until("got hello\r\n").await;
    assert_eq!(page.end().await, Body::Exit(5));
    assert_eq!(sandbox.sleeping().await, "");
    assert!(sandbox.list().await.is_empty());

    // It can't be left alone for long, although a page shows it. Coming back counts as using it.
    start("two", script, 4).await;
    let mut page = sandbox.show(show("two", "page")).await.unwrap();
    page.until("exit\r\n").await;
    sleep(Duration::from_secs(3)).await;
    page.tell(TerminalInput {
        active: true,
        ..Default::default()
    })
    .await;
    let used = Instant::now();
    assert!(matches!(page.end().await, Body::Exit(_)));
    let took = used.elapsed();
    assert!(took > Duration::from_secs(3), "{took:?}");
    assert!(took < Duration::from_secs(9), "{took:?}");
    assert_eq!(sandbox.sleeping().await, "");

    // What it's about to do doesn't happen any more once it has to end. That is also so for what it
    // started, even with a session of its own and after its parent has ended.
    let stubborn = "trap '' HUP TERM; (setsid sh -c 'sleep 1; touch late' &);
        echo ready; sleep 1; touch late";
    start("three", stubborn, 0).await;
    let mut page = sandbox.show(show("three", "page")).await.unwrap();
    page.until("ready\r\n").await;
    let ended = sandbox.end(Which::All(true), false).await;
    assert!(matches!(ended, Body::Done(_)), "{ended:?}");
    assert_eq!(sandbox.helper.shell("ls").await.0, "");
}

async fn everything_ends_with_the_helper(mut sandbox: Sandbox) {
    let mut page = sandbox.start("one").await;
    page.run("setsid sleep 1001 & sleep 1002 &").await;
    sandbox.wait_until_sleeping("1001 1002 ").await;
    // As when the worker restarts.
    drop(page);
    let host = sandbox.host.backend();
    if let Host::Accounts(_) = &sandbox.host {
        // The whole sandbox ends with the worker there, so the next one starts it again.
        host.stop(&sandbox.id).await.unwrap();
        host.start(&sandbox.id, NetworkKind::Normal).await.unwrap();
    }
    sandbox.helper = Helper::connect(host, &sandbox.id).await;
    sandbox.wait_until_sleeping("").await;
    assert!(sandbox.list().await.is_empty());
}

async fn running_out_of_memory_ends_only_what_used_it(sandbox: Sandbox) {
    let mut page = sandbox.start("one").await;
    // Linux ends any of these before the helper and the supervisors.
    let score = "cat /proc/self/oom_score_adj";
    let (command, ..) = sandbox.helper.shell(score).await;
    let shown = page.run(score).await;
    assert!(
        shown.starts_with(&command) && shown.ends_with("workspace $ "),
        "{shown}"
    );
    let supervisor = page.run("cat /proc/$PPID/oom_score_adj").await;
    let own = |score: &str| -> i32 { score.lines().next().unwrap().parse().unwrap() };
    assert_eq!(own(&command) - own(&supervisor), 200);

    // `tail` keeps a line without an end in its memory.
    page.type_in("x=here; sleep 1000 &\r").await;
    page.until("$ ").await;
    let used_up = sandbox.helper.use_up_memory("tail /dev/zero");
    let (_, errors, code) = page.while_waiting_for(used_up).await;
    assert!(errors.contains("ran out of memory"), "{errors}");
    assert_eq!(code, 137);
    assert!(page.run("echo $x").await.starts_with("here\n"));
    // Nor does one in the terminal end its shell, or what else runs there.
    page.type_in("tail /dev/zero; echo code $?\r").await;
    page.until_within("code 137", OUT_OF_MEMORY_TIMEOUT).await;
    page.until("$ ").await;
    assert!(page.run("echo $x").await.starts_with("here\n"));
    assert_eq!(sandbox.sleeping().await, "1000 ");
}
