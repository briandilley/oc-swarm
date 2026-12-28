//! The helper inside a real sandbox.

mod support;

use std::{panic::AssertUnwindSafe, path::Path, time::Duration};

use futures_util::{FutureExt, future::join_all};
use support::{
    Elsewhere, Helper, TestDocker, TestQemu, TestSandboxes, on_qemu, on_the_host, prepare, reply,
    spec, user_in,
};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        self, AskFolders, Connect, Done, End, FilePart, ListTerminals, ReadFile, Remove, Resolve,
        Resolved, Run, StartTerminal, WriteFile, helper_reply::Body,
        helper_request::Body as Request,
    },
};
use swarm_worker::backend::{Backend, Folders, Spec};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{Instant, sleep},
};

struct Sandbox {
    sandboxes: TestSandboxes,
    id: String,
    helper: Helper,
}

impl Sandbox {
    async fn new() -> Self {
        let sandboxes = TestSandboxes::new();
        let sandbox = sandboxes.spec();
        Self::with(sandboxes, sandbox).await
    }

    async fn with(sandboxes: TestSandboxes, sandbox: Spec) -> Self {
        sandboxes.backend.create(&sandbox).await.unwrap();
        let helper = Helper::connect(&*sandboxes.backend, &sandbox.id).await;
        Self {
            sandboxes,
            id: sandbox.id,
            helper,
        }
    }

    fn folders(&self) -> Folders {
        self.sandboxes.backend.folders(&self.id)
    }

    async fn inside(&self, script: &str) -> String {
        self.sandboxes.inside(&self.id, script).await
    }

    async fn crash_helpers(&self) {
        self.sandboxes.crash_helpers(&self.id).await;
    }

    /// Waits until nothing runs except the helper itself.
    async fn wait_until_quiet(&self) {
        let started = Instant::now();
        loop {
            // Linux lists parts of itself in brackets if it only runs this sandbox.
            let list = "ps -o pid,args | grep -vE \
                        'PID|helper (init|virtual-machine|serve)|ps -o|grep|[0-9] \\['";
            let running = self.inside(list).await;
            if running.is_empty() {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(8), "{running}");
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn problem(&self, request: Request) -> String {
        match reply(&mut self.helper.ask(request).await).await {
            Some(Body::Problem(problem)) => problem,
            other => panic!("{other:?}"),
        }
    }

    async fn write(&self, path: &str, parts: &[&[u8]]) -> Option<Body> {
        let mut stream = self.helper.ask(write(path)).await;
        for (index, contents) in parts.iter().enumerate() {
            let last = index + 1 == parts.len();
            send_part(&mut stream, contents, last).await;
        }
        reply(&mut stream).await
    }

    async fn read(&self, path: &str) -> Vec<u8> {
        let request = Request::ReadFile(ReadFile { path: path.into() });
        let mut stream = self.helper.ask(request).await;
        let mut contents = Vec::new();
        loop {
            match reply(&mut stream).await {
                Some(Body::Found(_)) => {}
                Some(Body::Contents(bytes)) => contents.extend(bytes),
                Some(Body::Done(_)) => return contents,
                other => panic!("{other:?}"),
            }
        }
    }
}

async fn send_part(stream: &mut Stream, contents: &[u8], last: bool) {
    let contents = contents.into();
    let part = FilePart { contents, last };
    streams::write(stream, &part).await.unwrap();
}

fn write(path: &str) -> Request {
    Request::WriteFile(WriteFile { path: path.into() })
}

fn remove(path: &str, recursive: bool) -> Request {
    let path = path.into();
    Request::Remove(Remove {
        path,
        recursive,
        may_be_missing: false,
    })
}

#[tokio::test]
async fn commands_run_side_by_side() {
    let sandbox = Sandbox::new().await;
    let helper = &sandbox.helper;

    // Nobody reads this one, so it has to wait without holding up the rest.
    let ignored = helper.start("yes").await;
    let mut slow = helper.start("echo first; sleep 1; echo second").await;
    assert_eq!(reply(&mut slow).await, Some(Body::Stdout("first\n".into())));

    let (large, _, code) = helper.shell("seq 1 1000000; exit 7").await;
    assert_eq!((large.len(), code), (6_888_896, 7));
    assert!(large.ends_with("999999\n1000000\n"));
    let (_, errors, _) = helper.shell("seq 1 100000 >&2").await;
    assert!(errors.ends_with("100000\n"));

    assert_eq!(
        reply(&mut slow).await,
        Some(Body::Stdout("second\n".into()))
    );
    assert_eq!(reply(&mut slow).await, Some(Body::Exit(0)));
    drop(ignored);
    sandbox.wait_until_quiet().await;

    let folders = sandbox.folders();
    let (workspace, user) = (&folders.workspace, user_in(&folders));
    assert_eq!(
        helper.shell("pwd; id -u; echo $HOME").await.0,
        format!("{workspace}\n{user}\n{}\n", folders.home)
    );
    assert_eq!(helper.shell("kill -9 $$").await.2, 137);
    // What it leaves in the background keeps running and doesn't delay the end.
    let started = Instant::now();
    assert_eq!(helper.shell("sleep 30 & echo started").await.0, "started\n");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(sandbox.inside("pgrep -x sleep | wc -l").await, "1");

    let run = |command: &[&str], folder: &str| {
        Request::Run(Run {
            command: command.iter().map(|&part| part.into()).collect(),
            folder: folder.into(),
            environment: [("GREETING".to_owned(), "hello there".to_owned())].into(),
            ..Default::default()
        })
    };
    let greeting = helper.ask(run(&["printenv", "GREETING"], "/tmp")).await;
    assert_eq!(Helper::rest(greeting).await.0, "hello there\n");
    let missing = helper.ask(run(&["no-such-program"], "")).await;
    let (_, errors, code) = Helper::rest(missing).await;
    assert_eq!(
        (errors.as_str(), code),
        ("no-such-program: not found\n", 127)
    );
    let problem = sandbox.problem(run(&["ls"], "missing")).await;
    assert_eq!(problem, format!("{workspace}/missing doesn't exist."));
}

#[tokio::test]
async fn canceling_ends_everything_a_command_started() {
    let sandbox = Sandbox::new().await;
    // These leave their parents, their group and their session, and ignore requests
    // to stop. The last one keeps starting more.
    let script = "
        sleep 1001 &
        setsid sh -c 'trap \"\" TERM; (sleep 1002 &) ; sleep 1003' &
        (setsid setsid sleep 1004 &)
        setsid sh -c 'trap \"\" TERM; while true; do sleep 0.01 & done' &
        echo ready; sleep 1005";
    let mut command = sandbox.helper.start(script).await;
    assert_eq!(
        reply(&mut command).await,
        Some(Body::Stdout("ready\n".into()))
    );
    let mut other = sandbox.helper.start("sleep 4; echo unharmed").await;
    sleep(Duration::from_millis(300)).await;
    assert_eq!(
        sandbox.inside("ps -o args | grep -c '^sleep 100'").await,
        "5"
    );
    drop(command);
    assert_eq!(
        reply(&mut other).await,
        Some(Body::Stdout("unharmed\n".into()))
    );
    assert_eq!(reply(&mut other).await, Some(Body::Exit(0)));
    sandbox.wait_until_quiet().await;

    // One that cleans up gets the chance.
    let script = "trap 'echo cleaned > /tmp/result; exit' TERM; echo ready; sleep 100 & wait";
    let mut command = sandbox.helper.start(script).await;
    reply(&mut command).await;
    drop(command);
    sandbox.wait_until_quiet().await;
    assert_eq!(sandbox.inside("cat /tmp/result").await, "cleaned");
}

#[tokio::test]
async fn running_out_of_memory_ends_the_command_and_not_the_helper() {
    if on_qemu() {
        // Files like those below get at most half of the memory there.
        return;
    }
    let sandboxes = TestSandboxes::new();
    // No more than fits into the files below.
    let small = Spec {
        memory_mb: 64,
        ..sandboxes.spec()
    };
    let sandbox = Sandbox::with(sandboxes, small).await;
    for _ in 0..3 {
        // The helper goes on with this. Another command may be the one that Linux ends.
        let mut other = sandbox.helper.ask(write("other")).await;
        send_part(&mut other, b"un", false).await;
        // This file takes memory that belongs to no process, and is gone once `cat` is. That is
        // smaller than the helper.
        let fill = "exec 3>/dev/shm/full; rm /dev/shm/full; exec cat /dev/zero >&3";
        let (_, errors, code) = sandbox.helper.shell(fill).await;
        let reason = "The sandbox ran out of memory, so Linux ended this command.\n";
        assert_eq!((errors.as_str(), code), (reason, 137));
        send_part(&mut other, b"harmed", true).await;
        assert!(matches!(reply(&mut other).await, Some(Body::Done(_))));
        assert_eq!(sandbox.read("other").await, b"unharmed");
    }
}

#[tokio::test]
async fn a_command_that_lost_a_part_to_a_lack_of_memory_says_so() {
    let sandbox = Sandbox::new().await;
    // `tail` keeps a line without an end in its memory. The shell goes on without it, as `make`
    // does without a compiler.
    let run = async |script: &str| sandbox.helper.use_up_memory(script).await;
    let reason = "The sandbox ran out of memory while this command ran, so Linux ended a \
                  program. That may be why it failed.\n";
    let (output, errors, code) = run("tail /dev/zero; echo $?; exit 3").await;
    assert_eq!((output.as_str(), code), ("137\n", 3));
    assert!(errors.ends_with(reason), "{errors}");
    // Nothing is wrong if it succeeds anyway.
    let (output, errors, code) = run("tail /dev/zero; echo $?").await;
    assert_eq!((output.as_str(), code), ("137\n", 0));
    assert!(!errors.contains("memory"), "{errors}");
    // What happened before doesn't count.
    let failed = sandbox.helper.shell("echo wrong >&2; exit 3").await;
    assert_eq!(failed, (String::new(), "wrong\n".into(), 3));
}

#[tokio::test]
async fn every_command_reports_its_own_exit_code() {
    let sandbox = Sandbox::new().await;
    // Many at once, because each has a supervisor of its own that says it.
    for _ in 0..40 {
        let runs = (0..16).map(async |_| {
            let run = Run {
                command: ["sh", "-c", "exit 3"].map(String::from).into(),
                ..Default::default()
            };
            Helper::rest(sandbox.helper.ask(Request::Run(run)).await)
                .await
                .2
        });
        assert_eq!(join_all(runs).await, [3; 16]);
    }
}

#[tokio::test]
async fn ending_a_group_ends_what_its_commands_left_running() {
    let sandbox = Sandbox::new().await;
    let start = async |group: &str, script: &str| {
        let run = Run {
            command: ["sh", "-c", script].map(String::from).into(),
            group: group.into(),
            ..Default::default()
        };
        Helper::rest(sandbox.helper.ask(Request::Run(run)).await).await
    };
    // Nothing in these leads back to the command, except who adopted them.
    let script = "env -i setsid sh -c '(sleep 1001 &) ; trap \"\" TERM; sleep 1002; sleep 1003' \
        >/dev/null 2>&1 & exit 5";
    assert_eq!(start("mine", script).await.2, 5);
    start("other", "sleep 1004 &").await;
    start("", "sleep 1005 &").await;
    let sleeping = async || {
        sandbox
            .inside("ps -o args | grep '^sleep 100' | sort | tr '\n' ' '")
            .await
    };
    sleep(Duration::from_millis(300)).await;
    let all = "sleep 1001 sleep 1002 sleep 1004 sleep 1005";
    assert_eq!(sleeping().await, all);

    if on_the_host() {
        // There is only one helper, and everything ends with it.
        let groups = ["mine", "missing", ""].map(String::from).into();
        let mut stream = sandbox.helper.ask(Request::End(End { groups })).await;
        assert!(matches!(reply(&mut stream).await, Some(Body::Done(_))));
        assert_eq!(sleeping().await, "sleep 1004 sleep 1005");
        return;
    }
    // Also by another helper, such as after the worker restarted.
    sandbox.crash_helpers().await;
    assert!(sandbox.helper.has_ended().await);
    assert_eq!(sleeping().await, all);
    let helper = Helper::connect(&*sandbox.sandboxes.backend, &sandbox.id).await;
    let groups = ["mine", "missing", ""].map(String::from).into();
    let mut stream = helper.ask(Request::End(End { groups })).await;
    assert!(matches!(reply(&mut stream).await, Some(Body::Done(_))));
    assert_eq!(sleeping().await, "sleep 1004 sleep 1005");
}

#[tokio::test]
async fn losing_the_helper_ends_its_commands_only() {
    let sandbox = Sandbox::new().await;
    if !on_the_host() {
        let mut command = sandbox.helper.start("echo ready; sleep 1000").await;
        reply(&mut command).await;
        sandbox.crash_helpers().await;
        assert_eq!(reply(&mut command).await, None);
        assert!(sandbox.helper.has_ended().await);
        sandbox.wait_until_quiet().await;
    }

    // The same happens if the worker leaves.
    let helper = Helper::connect(&*sandbox.sandboxes.backend, &sandbox.id).await;
    let mut command = helper.start("echo again; sleep 1000").await;
    let again = Some(Body::Stdout("again\n".into()));
    assert_eq!(reply(&mut command).await, again);
    drop((command, helper));
    sandbox.wait_until_quiet().await;
    let left = sandbox.inside("pgrep -f '[h]elper serve' | wc -l").await;
    // The question itself needs one in a virtual machine, and an account always has one.
    let has_one = on_qemu() || on_the_host();
    assert_eq!(left, if has_one { "1" } else { "0" });
}

#[tokio::test]
async fn files_can_be_changed() {
    let sandbox = Sandbox::new().await;
    let done = |reply| matches!(reply, Some(Body::Done(_)));

    let large = vec![b'x'; 300_000];
    let written = sandbox.write("a/b/large", &[&large, &large, b"end"]).await;
    assert!(done(written));
    let back = sandbox
        .read(&format!("{}/a/b/large", sandbox.folders().workspace))
        .await;
    assert!(back == [&large[..], &large, b"end"].concat());
    assert!(done(sandbox.write("empty", &[b""]).await));
    assert_eq!(sandbox.read("empty").await, b"");

    // Replacing keeps permissions and links.
    sandbox
        .inside("echo old > run; chmod 750 run; ln -s run link")
        .await;
    assert!(done(sandbox.write("link", &[b"new\n"]).await));
    let state = sandbox
        .inside("cat run; stat -c %a run; readlink link")
        .await;
    assert_eq!(state, "new\n750\nrun");

    // One that is cut off changes nothing.
    let mut stream = sandbox.helper.ask(write("run")).await;
    send_part(&mut stream, b"half", false).await;
    sleep(Duration::from_millis(200)).await;
    drop(stream);
    sleep(Duration::from_millis(200)).await;
    assert_eq!(sandbox.read("run").await, b"new\n");

    // Nor does one that can't be written. Whoever sends it hears why, however large it is.
    let refused = sandbox.write("a", &[&large, &large, &large, b"end"]).await;
    assert_eq!(refused, Some(Body::Problem("a is a folder.".into())));

    // A sandbox that stopped halfway leaves something, and its next helper may have the
    // same process number.
    let leave = "helper=$(pgrep -f '[h]elper serve'); \
        for number in $(seq 0 20); do echo left > .swarm-$helper-$number; done";
    sandbox.inside(leave).await;
    assert!(done(sandbox.write("run", &[b"new\n"]).await));
    assert_eq!(sandbox.read("run").await, b"new\n");
    sandbox.inside("rm .swarm-*").await;

    let not_allowed = if on_the_host() {
        "/etc/passwd can't be changed."
    } else {
        "You don't have permission to use /etc/passwd."
    };
    for (request, problem) in [
        (write("a"), "a is a folder."),
        (
            write("run/file"),
            "run/file isn't a folder, or is inside a file.",
        ),
        (write("/etc/passwd"), not_allowed),
        (remove("missing", true), "missing doesn't exist."),
        (remove("a", false), "a isn't empty."),
        (remove("/etc/passwd", false), not_allowed),
    ] {
        let seen = sandbox.problem(request).await;
        assert!(seen.starts_with(problem), "{seen}, not {problem}");
    }
    for request in [remove("a", true), remove("link", false)] {
        assert!(done(reply(&mut sandbox.helper.ask(request).await).await));
    }
    assert_eq!(sandbox.inside("ls -A").await, "empty\nrun");
}

#[tokio::test]
async fn removing_a_folder_never_follows_a_link_out_of_it() {
    let sandbox = Sandbox::new().await;
    // Go protects its folders like this.
    let make = "mkdir -p kept/deep one/a/b; echo kept > kept/deep/file;
        echo x > one/a/b/file; ln -s $PWD/kept one/a/link; ln -s ../kept one/other;
        ln -s kept whole; chmod 500 kept/deep one/a/b; chmod 000 one/a";
    sandbox.inside(make).await;
    let mut gone = remove("one", true);
    for request in [gone.clone(), remove("whole", true)] {
        let removed = reply(&mut sandbox.helper.ask(request).await).await;
        assert!(matches!(removed, Some(Body::Done(_))), "{removed:?}");
    }
    let left = "ls -A; cat kept/deep/file; stat -c %a kept/deep";
    assert_eq!(sandbox.inside(left).await, "kept\nkept\n500");

    let problem = sandbox.problem(gone.clone()).await;
    assert_eq!(problem, "one doesn't exist.");
    if let Request::Remove(remove) = &mut gone {
        remove.may_be_missing = true;
    }
    let removed = reply(&mut sandbox.helper.ask(gone).await).await;
    assert!(matches!(removed, Some(Body::Done(_))), "{removed:?}");
}

#[tokio::test]
async fn finds_out_where_a_path_really_leads() {
    let sandbox = Sandbox::new().await;
    let make = "mkdir -p one/a two; echo x > two/file; ln -s ../two one/two;
        ln -s $PWD/two/new one/new; ln -s two/../a one/back; ln -s round one/round;
        ln -s /proc/self/cwd one/self; ln -s missing/../../two/file one/through";
    sandbox.inside(make).await;
    let workspace = sandbox.folders().workspace;
    for (path, real, folder) in [
        ("one", "/workspace/one", true),
        ("one/a/../two/file", "/workspace/two/file", false),
        ("/workspace/one/two", "/workspace/two", true),
        // Nothing is there yet, but writing would make it.
        ("one/new", "/workspace/two/new", false),
        ("one/a/missing/more", "/workspace/one/a/missing/more", false),
        ("one/back", "/workspace/a", false),
        ("one/through", "/workspace/two/file", false),
        ("one/self/one/a", "/proc/self/cwd/one/a", true),
        ("../../../../../..", "/", true),
    ] {
        let here = |path: &str| path.replace("/workspace", &workspace);
        let request = Request::Resolve(Resolve { path: here(path) });
        let found = reply(&mut sandbox.helper.ask(request).await).await;
        let path = here(real);
        assert_eq!(found, Some(Body::Resolved(Resolved { path, folder })));
    }
    let round = Request::Resolve(Resolve {
        path: "one/round".into(),
    });
    let problem = sandbox.problem(round).await;
    assert!(problem.contains("too many links"), "{problem}");
}

#[tokio::test]
async fn works_in_an_image_with_nothing_in_it() {
    // The helper is the only program there.
    if on_qemu() {
        let state = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target"));
        let state = state.unwrap();
        let files = state.path().join("files.tar");
        std::fs::write(&files, [0; 1024]).unwrap();
        let (state, files) = (state.path().to_str().unwrap(), files.to_str().unwrap());
        prepare(&["--state-dir", state, "--name", "empty", "--files", files]);
        let qemu = TestQemu::with("test", Path::new(state).join("qemu"));
        return works_without_programs(&qemu.backend, "empty").await;
    }
    let docker = TestDocker::new();
    let image = format!("swarm-test-empty:{}", docker.host);
    let run = |script: String| {
        let done = std::process::Command::new("sh")
            .args(["-c", &script])
            .output();
        let done = done.unwrap();
        assert!(done.status.success(), "{done:?}");
    };
    run(format!("tar cf - -T /dev/null | docker import - {image}"));
    let works = AssertUnwindSafe(works_without_programs(&docker.backend, &image));
    let works = works.catch_unwind().await;
    run(format!("docker rmi {image}"));
    works.unwrap();
}

async fn works_without_programs(backend: &dyn Backend, image: &str) {
    let sandbox = spec(image);
    backend.create(&sandbox).await.unwrap();
    let helper = Helper::connect(backend, &sandbox.id).await;
    let mut stream = helper.ask(write("notes")).await;
    send_part(&mut stream, b"hello", true).await;
    let written = reply(&mut stream).await;
    let (_, errors, code) = helper.shell("echo").await;
    let start = Request::StartTerminal(StartTerminal::default());
    let terminal = reply(&mut helper.ask(start).await).await;
    backend.delete(&sandbox.id).await.unwrap();
    assert!(matches!(written, Some(Body::Done(_))));
    assert_eq!((errors.as_str(), code), ("sh: not found\n", 127));
    let no_shell = "The image of this sandbox has no shell, so there is no terminal.";
    assert_eq!(terminal, Some(Body::Problem(no_shell.into())));
}

fn with_input(script: &str) -> Request {
    Request::Run(Run {
        command: ["sh", "-c", script].map(String::from).into(),
        input: true,
        ..Default::default()
    })
}

#[tokio::test]
async fn commands_can_read_input() {
    let sandbox = Sandbox::new().await;
    let ask = async |script: &str| sandbox.helper.ask(with_input(script)).await;

    let mut stream = ask("read first; echo \"got $first\"; wc -c; echo end").await;
    send_part(&mut stream, b"one\n", false).await;
    // The command sees each part as it arrives.
    let first = reply(&mut stream).await;
    assert_eq!(first, Some(Body::Stdout("got one\n".into())));
    for _ in 0..50 {
        send_part(&mut stream, &[0; 200_000], false).await;
    }
    send_part(&mut stream, b"", true).await;
    let (output, _, code) = Helper::rest(stream).await;
    assert_eq!((output.trim(), code), ("10000000\nend", 0));

    // It may end without reading everything.
    let mut stream = ask("exit 4").await;
    send_part(&mut stream, &[0; 200_000], false).await;
    assert_eq!(Helper::rest(stream).await.2, 4);

    // Leaving cancels it, whether or not it reads and was sent everything.
    for (script, last) in [("cat", false), ("sleep 1000", false), ("sleep 1000", true)] {
        let mut stream = ask(script).await;
        send_part(&mut stream, &[0; 200_000], last).await;
        drop(stream);
    }
    sandbox.wait_until_quiet().await;
}

/// Its supervisor may only just start when the next command does.
#[tokio::test]
async fn a_canceled_command_never_touches_the_next_one() {
    let sandbox = Sandbox::new().await;
    let helper = &sandbox.helper;
    const TIMES: usize = 200;
    for time in 0..TIMES {
        drop(helper.start("true").await);
        let script = format!("echo {time}; echo {time} >> written; exit 3");
        let (output, errors, code) = helper.shell(&script).await;
        let expected = (format!("{time}\n"), String::new(), 3);
        assert_eq!((output, errors, code), expected);

        drop(helper.ask(with_input("cat")).await);
        let mut stream = helper.ask(with_input("cat; exit 4")).await;
        let input = format!("for {time}");
        send_part(&mut stream, input.as_bytes(), true).await;
        let ended = Helper::rest(stream).await;
        assert_eq!(ended, (input, String::new(), 4));
    }
    // Nor does a command get anything of its supervisor's.
    // Without a pipe, because the shell would briefly have that open too.
    let open = "ls /proc/$$/fd; true";
    assert_eq!(helper.shell(open).await.0, "0\n1\n2\n");
    let mut stream = helper.ask(with_input(open)).await;
    send_part(&mut stream, b"", true).await;
    assert_eq!(Helper::rest(stream).await.0, "0\n1\n2\n");
    let written = sandbox.inside("cat written").await;
    let expected: Vec<_> = (0..TIMES).map(|time| time.to_string()).collect();
    assert_eq!(written, expected.join("\n"));
    sandbox.wait_until_quiet().await;
}

#[tokio::test]
async fn connects_to_programs_in_the_sandbox() {
    let sandbox = Sandbox::new().await;
    let connect = |port: u32| Request::Connect(Connect { port });
    let problem = sandbox.problem(connect(8000)).await;
    assert!(problem.contains("8000"), "{problem}");
    assert!(
        sandbox
            .problem(connect(90_000))
            .await
            .contains("port 90000")
    );

    let listen = "nc -lp 8000 -s 127.0.0.1 -e sh -c 'read line; echo \"hello $line\"'";
    let _program = sandbox.helper.start(listen).await;
    let mut stream = loop {
        let mut stream = sandbox.helper.ask(connect(8000)).await;
        if let Some(Body::Done(_)) = reply(&mut stream).await {
            break stream;
        }
        sleep(Duration::from_millis(50)).await;
    };
    stream.write_all(b"riley\n").await.unwrap();
    stream.flush().await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert_eq!(answer, "hello riley\n");
}

/// What shares the host's folders can't have its own at the usual places.
#[tokio::test]
async fn a_sandbox_can_have_its_folders_elsewhere() {
    let docker = TestDocker::new();
    let elsewhere = Elsewhere::new(&docker);
    let sandbox = spec(support::IMAGE);
    elsewhere.create(&sandbox).await.unwrap();
    let Folders {
        workspace,
        home,
        programs,
    } = elsewhere.folders(&sandbox.id);
    let helper = Helper::connect(&elsewhere, &sandbox.id).await;

    let told = reply(&mut helper.ask(Request::AskFolders(AskFolders {})).await).await;
    let expected = v1::Folders {
        workspace: workspace.clone(),
        home: home.clone(),
        programs: programs.clone(),
    };
    assert_eq!(told, Some(Body::Folders(expected)));

    let script = "pwd; echo ~; which gh; echo $GIT_CONFIG_SYSTEM; echo $GIT_CONFIG_VALUE_0";
    let expected = format!(
        "{workspace}\n{home}\n{programs}/bin/gh\n{programs}/gitconfig\n{programs}/helper git-login\n"
    );
    assert_eq!(helper.shell(script).await, (expected, String::new(), 0));
    // Looks for another one after itself, and would go on with itself if it didn't know its place.
    let (_, problem, code) = helper.shell("gh pr list").await;
    assert!(problem.contains("gh isn't installed"), "{problem}");
    assert_eq!(code, 127);

    let mut stream = helper.ask(write("a/file")).await;
    send_part(&mut stream, b"text", true).await;
    assert_eq!(reply(&mut stream).await, Some(Body::Done(Done {})));
    assert_eq!(helper.shell("cat a/file").await.0, "text");
    let path = "a/file".into();
    let mut stream = helper.ask(Request::Resolve(Resolve { path })).await;
    let path = format!("{workspace}/a/file");
    let folder = false;
    let expected = Body::Resolved(Resolved { path, folder });
    assert_eq!(reply(&mut stream).await, Some(expected));
    let start = StartTerminal {
        id: "one".into(),
        folder: "a".into(),
        ..Default::default()
    };
    let mut stream = helper.ask(Request::StartTerminal(start)).await;
    assert_eq!(reply(&mut stream).await, Some(Body::Done(Done {})));
    let mut stream = helper
        .ask(Request::ListTerminals(ListTerminals::default()))
        .await;
    match reply(&mut stream).await {
        Some(Body::Terminals(all)) => {
            assert_eq!(all.terminals[0].folder, format!("{workspace}/a"));
        }
        other => panic!("{other:?}"),
    }
}
