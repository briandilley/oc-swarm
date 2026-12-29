//! What people see, download and upload, inside real sandboxes.

mod support;

use std::time::Duration;

use support::{Helper, IMAGE, TestAccounts, TestDocker, TestQemu, account_spec, reply, spec};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        Entry, FilePart, LeftOut, ListFolder, Listed, PackFolder, Packed, PromptFile, ReadFile,
        Upload, entry::Kind, helper_reply::Body, helper_request::Body as Request, left_out::Reason,
    },
};
use swarm_worker::{
    backend::{Backend, Spec},
    qemu::image,
};
use tokio::time::{sleep, timeout};

struct Sandbox(Helper);

impl Sandbox {
    async fn run(&self, script: &str) -> String {
        let (stdout, stderr, _) = self.0.shell(script).await;
        (stdout + &stderr).trim().to_owned()
    }

    async fn list(&self, request: ListFolder) -> (Vec<Entry>, Listed) {
        let mut stream = self.0.ask(Request::ListFolder(request)).await;
        let mut all = Vec::new();
        loop {
            match reply(&mut stream).await {
                Some(Body::Entries(entries)) => all.extend(entries.entries),
                Some(Body::Listed(listed)) => return (all, listed),
                other => panic!("{other:?}"),
            }
        }
    }

    async fn found(&self, path: &str) -> Entry {
        let path = path.into();
        let request = ListFolder {
            path,
            ..Default::default()
        };
        match reply(&mut self.0.ask(Request::ListFolder(request)).await).await {
            Some(Body::Found(entry)) => entry,
            other => panic!("{other:?}"),
        }
    }

    async fn read(&self, path: &[u8]) -> (Option<Entry>, Vec<u8>, Option<Body>) {
        let path = path.into();
        let mut stream = self.0.ask(Request::ReadFile(ReadFile { path })).await;
        let (mut found, mut contents) = (None, Vec::new());
        loop {
            match reply(&mut stream).await {
                Some(Body::Found(entry)) => found = Some(entry),
                Some(Body::Contents(part)) => contents.extend(part),
                last => return (found, contents, last),
            }
        }
    }

    async fn pack(&self, request: PackFolder) -> Packs {
        let mut stream = self.0.ask(Request::PackFolder(request)).await;
        let mut packs = Packs::default();
        loop {
            match reply(&mut stream).await {
                Some(Body::Found(entry)) => packs.files.push((entry, Vec::new())),
                Some(Body::Contents(part)) => packs.files.last_mut().unwrap().1.extend(part),
                Some(Body::LeftOut(left_out)) => packs.left_out.push(left_out),
                last => {
                    packs.last = last;
                    return packs;
                }
            }
        }
    }

    /// Returns where it is, from the folder of the session.
    async fn prompt_file(&self, folder: &str, prompt: &str, contents: &[u8]) -> String {
        let request = PromptFile {
            folder: folder.into(),
            prompt: prompt.into(),
            name: "a b.log".into(),
        };
        let mut stream = self.0.ask(Request::PromptFile(request)).await;
        send(&mut stream, contents, true).await;
        match reply(&mut stream).await {
            Some(Body::Found(entry)) => text(&entry.name),
            Some(Body::Problem(problem)) => problem,
            other => panic!("{other:?}"),
        }
    }

    async fn upload(&self, request: Upload, contents: &[u8]) -> Option<Body> {
        let mut stream = self.0.ask(Request::Upload(request)).await;
        send(&mut stream, contents, true).await;
        reply(&mut stream).await
    }
}

#[derive(Default)]
struct Packs {
    files: Vec<(Entry, Vec<u8>)>,
    left_out: Vec<LeftOut>,
    last: Option<Body>,
}

impl Packs {
    fn names(&self) -> Vec<String> {
        let names = self.files.iter();
        names.map(|(entry, _)| text(&entry.name)).collect()
    }

    fn reasons(&self) -> Vec<(String, Reason)> {
        let all = self.left_out.iter();
        all.map(|one| (text(&one.path), one.reason())).collect()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn names(entries: &[Entry]) -> Vec<String> {
    entries.iter().map(|entry| text(&entry.name)).collect()
}

fn folder(path: &str) -> ListFolder {
    ListFolder {
        path: path.into(),
        ..Default::default()
    }
}

fn new(path: &str) -> Upload {
    Upload {
        path: path.into(),
        ..Default::default()
    }
}

async fn send(stream: &mut Stream, contents: &[u8], last: bool) {
    let contents = contents.into();
    let part = FilePart { contents, last };
    streams::write(stream, &part).await.unwrap();
}

fn problem(body: Option<Body>) -> String {
    match body {
        Some(Body::Problem(problem)) => problem,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn in_containers() {
    let docker = TestDocker::new();
    everything(&docker.backend, spec(IMAGE)).await;
}

#[tokio::test]
#[ignore = "needs /dev/kvm"]
async fn in_virtual_machines() {
    let qemu = TestQemu::new();
    everything(&qemu.backend, spec(image::NAME)).await;
}

#[tokio::test]
#[ignore = "directly_on_the_host.rs runs it"]
async fn in_accounts() {
    let accounts = TestAccounts::new();
    everything(&accounts.backend, account_spec()).await;
}

async fn everything(backend: &dyn Backend, mut sandbox: Spec) {
    sandbox.memory_mb = 256;
    backend.create(&sandbox).await.unwrap();
    let sandbox = Sandbox(Helper::connect(backend, &sandbox.id).await);
    lists(&sandbox).await;
    reads(&sandbox).await;
    packs(&sandbox).await;
    uploads(&sandbox).await;
    files_of_prompts(&sandbox).await;
}

async fn lists(sandbox: &Sandbox) {
    let make = "mkdir list; cd list; mkdir b .git; printf 1234 > a; touch -d @1700000000 a; \
        chmod +x a; ln -s a to-file; ln -s b to-folder; ln -s nowhere broken; mkfifo pipe; \
        touch .env \"$(printf 'not\\377text')\" .swarm-999999-0 .swarm-notes; sleep 1000 & \
        touch .swarm-$!-0; echo made; wait";
    // Another process can have the number of one that wrote a file before a restart.
    let mut other = sandbox.0.start(make).await;
    assert_eq!(reply(&mut other).await, Some(Body::Stdout("made\n".into())));
    let mut writes = sandbox.0.ask(Request::Upload(new("list/new"))).await;
    send(&mut writes, b"half", false).await;
    let unfinished = "ls -A list | grep -c '^.swarm-[0-9]'";
    let there = async {
        while sandbox.run(unfinished).await != "3" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(10), there).await.unwrap();

    let (entries, listed) = sandbox.list(folder("list")).await;
    let expected = [
        "b",
        "a",
        "broken",
        "not\u{fffd}text",
        "pipe",
        "to-file",
        "to-folder",
    ];
    assert_eq!(names(&entries), expected);
    let (total, hidden, more) = (7, 3, false);
    assert_eq!(
        listed,
        Listed {
            total,
            hidden,
            more
        }
    );
    let file = &entries[1];
    let seen = (file.kind(), file.bytes, file.changed, file.executable);
    assert_eq!(seen, (Kind::File, 4, 1_700_000_000, true));
    assert_eq!(entries[3].name, b"not\xfftext");
    assert_eq!(entries[4].kind(), Kind::Other);
    let link = |entry: &Entry| (entry.kind(), text(&entry.target), entry.target_kind());
    assert_eq!(link(&entries[5]), (Kind::Link, "a".into(), Kind::File));
    assert_eq!((entries[5].bytes, &entries[5].version), (4, &file.version));
    assert_eq!(link(&entries[6]), (Kind::Link, "b".into(), Kind::Folder));
    assert_eq!(
        link(&entries[2]),
        (Kind::Link, "nowhere".into(), Kind::Unspecified)
    );

    // Shows neither kind of unfinished file, and removes only what nobody writes any more.
    let mut all = folder("list");
    all.with_hidden = true;
    let (entries, listed) = sandbox.list(all).await;
    assert_eq!(names(&entries)[..4], [".git", "b", ".env", ".swarm-notes"]);
    assert_eq!((listed.total, listed.hidden), (10, 3));
    assert_eq!(sandbox.run(unfinished).await, "1");
    send(&mut writes, b"done", true).await;
    assert!(matches!(reply(&mut writes).await, Some(Body::Found(_))));
    assert_eq!(
        sandbox.run("pkill sleep; cat list/new; rm list/new").await,
        "halfdone"
    );

    // A file answers for itself.
    assert_eq!(sandbox.found("list/to-file").await.target, b"a");
    let missing = sandbox.0.ask(Request::ListFolder(folder("missing"))).await;
    assert_eq!(
        problem(reply(&mut { missing }).await),
        "missing doesn't exist."
    );

    // Large folders come in parts.
    sandbox
        .run("mkdir many; cd many; seq 10000 11199 | xargs touch; mkdir z")
        .await;
    let mut request = folder("many");
    let mut seen = Vec::new();
    loop {
        let (entries, listed) = sandbox.list(request.clone()).await;
        assert_eq!(listed.total, 1201);
        seen.extend(names(&entries));
        if !listed.more {
            break;
        }
        assert_eq!(entries.len(), 500);
        request.after = entries.last().cloned();
    }
    assert_eq!(
        (seen.len(), seen[0].as_str(), seen[1].as_str()),
        (1201, "z", "10000")
    );
    assert!(seen[1..].is_sorted());
    let mut request = folder("many");
    request.search = "Z".into();
    assert_eq!(names(&sandbox.list(request).await.0), ["z"]);
}

async fn reads(sandbox: &Sandbox) {
    let (found, contents, last) = sandbox.read(b"list/a").await;
    let found = found.unwrap();
    assert_eq!((found.bytes, contents.as_slice()), (4, &b"1234"[..]));
    assert_eq!(found.version, sandbox.found("list/a").await.version);
    assert!(matches!(last, Some(Body::Done(_))), "{last:?}");
    assert_eq!(sandbox.read(b"list/not\xfftext").await.0.unwrap().bytes, 0);
    for (path, expected) in [
        ("list", "list is a folder."),
        ("list/pipe", "list/pipe isn't an ordinary file."),
        ("/dev/zero", "/dev/zero isn't an ordinary file."),
        (
            "/etc/shadow",
            "You don't have permission to use /etc/shadow.",
        ),
    ] {
        assert_eq!(problem(sandbox.read(path.as_bytes()).await.2), expected);
    }

    // Reads no further than the file was long at first, and says if it became shorter.
    sandbox.run("head -c 8000000 /dev/zero > large").await;
    let path = b"large".to_vec();
    for (change, expected) in [("echo more >> large", 8_000_000), ("echo > large", 0)] {
        let request = Request::ReadFile(ReadFile { path: path.clone() });
        let mut stream = sandbox.0.ask(request).await;
        let Some(Body::Found(found)) = reply(&mut stream).await else {
            panic!("nothing found")
        };
        sandbox.run(change).await;
        let mut length = 0;
        let last = loop {
            match reply(&mut stream).await {
                Some(Body::Contents(part)) => length += part.len() as u64,
                last => break last,
            }
        };
        if expected > 0 {
            assert_eq!((found.bytes, length), (expected, expected));
            assert!(matches!(last, Some(Body::Done(_))), "{last:?}");
        } else {
            assert!(length < found.bytes);
            assert_eq!(problem(last), "large became shorter while it was read.");
        }
    }
}

async fn packs(sandbox: &Sandbox) {
    sandbox
        .run(
            "mkdir -p pack/empty pack/sub/.git pack/.config; cd pack; echo one > a; \
            echo two > sub/b; chmod +x sub/b; echo x > sub/.git/x; echo y > .config/y; \
            echo z > .env; ln -s / root; ln -s ../list/a sub/link; mkfifo pipe; \
            echo no > secret; chmod 000 secret; mkdir closed; chmod 000 closed; \
            touch .swarm-999999-1",
        )
        .await;
    let left_out = [
        ("pipe", Reason::Special),
        ("root", Reason::Link),
        ("secret", Reason::Unreadable),
        ("closed", Reason::Unreadable),
        ("sub/link", Reason::Link),
    ];
    let left_out = left_out.map(|(path, reason)| (path.to_owned(), reason));
    let request = PackFolder {
        path: "pack".into(),
        ..Default::default()
    };
    let count = sandbox.pack(request.clone()).await;
    assert!(count.files.is_empty());
    assert_eq!(count.reasons(), left_out);
    assert_eq!(count.left_out[1].target, b"/");
    let (files, bytes, hidden) = (2, 8, 3);
    let packed = Packed {
        files,
        bytes,
        hidden,
        ..Default::default()
    };
    assert_eq!(count.last, Some(Body::Packed(packed)));

    let mut request = PackFolder {
        contents: true,
        ..request
    };
    let all = sandbox.pack(request.clone()).await;
    assert_eq!(all.names(), ["a", "empty", "sub", "sub/b"]);
    assert_eq!(all.reasons(), left_out);
    let (entry, contents) = &all.files[3];
    assert_eq!(
        (entry.executable, contents.as_slice()),
        (true, &b"two\n"[..])
    );
    assert_eq!(all.files[1].0.kind(), Kind::Folder);

    request.with_hidden = true;
    let all = sandbox.pack(request).await;
    let expected = [
        ".env",
        "a",
        ".config",
        ".config/y",
        "empty",
        "sub",
        "sub/b",
        "sub/.git",
        "sub/.git/x",
    ];
    assert_eq!(all.names(), expected);
    let packed = Packed {
        files: 5,
        bytes: 14,
        hidden: 3,
        more_hidden: false,
    };
    assert_eq!(all.last, Some(Body::Packed(packed)));

    // Nothing that only looks like files, wherever it starts.
    for path in [
        "/proc",
        "/sys",
        "/dev/shm",
        "/proc/self/cwd/../../../../../proc/self",
    ] {
        let path = path.into();
        let all = sandbox
            .pack(PackFolder {
                path,
                ..Default::default()
            })
            .await;
        let problem = problem(all.last);
        assert!(
            problem.contains("isn't on the sandbox's own disk"),
            "{problem}"
        );
    }
    let root = sandbox
        .pack(PackFolder {
            path: "/".into(),
            with_hidden: true,
            ..Default::default()
        })
        .await;
    for path in ["proc", "sys", "dev"] {
        let one = (path.to_owned(), Reason::OtherDisk);
        assert!(root.reasons().contains(&one), "{path}: {:?}", root.last);
    }

    // In several steps, because this many files take half a processor up to 30 seconds, and each answer has to come sooner.
    for tens in 0..=10 {
        let make = format!(
            "mkdir -p large-pack; cd large-pack; for n in $(seq {tens}0 {tens}9); do \
            mkdir $n; (cd $n; seq 1 1000 | xargs touch); done"
        );
        sandbox.run(&make).await;
    }
    let all = sandbox
        .pack(PackFolder {
            path: "large-pack".into(),
            ..Default::default()
        })
        .await;
    let too_many = "This folder has too many files for one download.";
    assert!(problem(all.last).starts_with(too_many));
    sandbox.run("rm -r large-pack").await;

    // Fewer files, but each with a path of almost 4,000 bytes.
    let name = "n".repeat(250);
    let deep = format!(
        "mkdir deep; cd deep; for n in $(seq 1 15); do mkdir {name}; cd {name}; done; \\
            seq 1 5000 | xargs touch"
    );
    sandbox.run(&deep).await;
    let all = sandbox
        .pack(PackFolder {
            path: "deep".into(),
            ..Default::default()
        })
        .await;
    assert!(problem(all.last).starts_with(too_many));

    // Doesn't look through all of a large hidden folder, even if it has few files.
    let hidden = "mkdir -p quiet/.h; cd quiet/.h; touch file; for n in $(seq 100 120); do \
        mkdir $n; (cd $n; seq 1 1000 | xargs mkdir); done; touch 100/file";
    sandbox.run(hidden).await;
    let all = sandbox
        .pack(PackFolder {
            path: "quiet".into(),
            ..Default::default()
        })
        .await;
    let packed = Packed {
        hidden: 1,
        more_hidden: true,
        ..Default::default()
    };
    assert_eq!(all.last, Some(Body::Packed(packed)));
}

async fn uploads(sandbox: &Sandbox) {
    sandbox.run("mkdir up").await;
    let first = match sandbox.upload(new("up/report.pdf"), b"first").await {
        Some(Body::Found(entry)) => entry,
        other => panic!("{other:?}"),
    };
    assert_eq!((text(&first.name).as_str(), first.bytes), ("report.pdf", 5));

    // Another one doesn't replace it, unless someone saw this very file.
    let exists = |body: Option<Body>| match body {
        Some(Body::Exists(entry)) => entry,
        other => panic!("{other:?}"),
    };
    let again = exists(sandbox.upload(new("up/report.pdf"), b"second").await);
    assert_eq!(again, first);
    let replace = |version: &str| Upload {
        replace: Some(version.into()),
        ..new("up/report.pdf")
    };
    exists(sandbox.upload(replace("other"), b"second").await);
    assert_eq!(
        sandbox
            .run("cat up/report.pdf; chmod 750 up/report.pdf")
            .await,
        "first"
    );
    let done = sandbox.upload(replace(&first.version), b"second").await;
    assert!(matches!(done, Some(Body::Found(_))), "{done:?}");
    let seen = sandbox
        .run("cd up; cat report.pdf; stat -c %a report.pdf; ls -A")
        .await;
    assert_eq!(seen, "second750\nreport.pdf");

    // Nor does one that began when there was no such file, or when it was the one they saw.
    let version = sandbox.found("up/report.pdf").await.version;
    for (request, name) in [(new("up/late"), "late"), (replace(&version), "report.pdf")] {
        let mut stream = sandbox.0.ask(Request::Upload(request)).await;
        send(&mut stream, b"up", false).await;
        while !sandbox.run("ls -A up").await.contains(".swarm-") {
            sleep(Duration::from_millis(50)).await;
        }
        sandbox.run(&format!("echo theirs > up/{name}")).await;
        send(&mut stream, b"loaded", true).await;
        assert_eq!(text(&exists(reply(&mut stream).await).name), name);
        assert_eq!(sandbox.run(&format!("cat up/{name}")).await, "theirs");
    }
    // It is new again if it was removed since.
    let version = sandbox.found("up/late").await.version;
    sandbox.run("rm up/late").await;
    let late = Upload {
        replace: Some(version),
        ..new("up/late")
    };
    let done = sandbox.upload(late, b"mine").await;
    assert!(matches!(done, Some(Body::Found(_))), "{done:?}");

    sandbox
        .run("mkdir up/folder; ln -s nowhere up/broken; echo old > up/old; ln -s old up/link")
        .await;
    for (path, name) in [
        ("up/report.pdf", "report (1).pdf"),
        ("up/report.pdf", "report (2).pdf"),
        ("up/late", "late (1)"),
        ("up/folder", "folder (1)"),
        ("up/broken", "broken (1)"),
        ("up/.env", ".env"),
        ("up/.env", ".env (1)"),
    ] {
        let both = Upload {
            keep_both: true,
            ..new(path)
        };
        match sandbox.upload(both, b"both").await {
            Some(Body::Found(entry)) => assert_eq!(text(&entry.name), name),
            other => panic!("{other:?}"),
        }
    }
    // Replacing a link changes what it leads to.
    let link = Upload {
        replace: Some(sandbox.found("up/link").await.version),
        ..new("up/link")
    };
    sandbox.upload(link, b"through").await;
    assert_eq!(
        sandbox.run("cat up/old; readlink up/link").await,
        "throughold"
    );

    let missing = sandbox.upload(new("missing/file"), b"").await;
    assert_eq!(problem(missing), "missing/file doesn't exist.");
    let refused = sandbox.upload(new("/etc/new"), b"").await;
    // The second one is where sandboxes can't change the system at all.
    let expected = [
        "You don't have permission to use /etc/new.",
        "/etc/new can't be changed.",
    ];
    let refused = problem(refused);
    assert!(expected.contains(&&*refused), "{refused}");

    // One that is canceled leaves nothing.
    let mut stream = sandbox.0.ask(Request::Upload(new("up/half"))).await;
    send(&mut stream, b"half", false).await;
    drop(stream);
    let gone = async {
        while sandbox.run("ls -A up").await.contains(".swarm-") {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(10), gone).await.unwrap();
    assert!(!sandbox.run("ls up").await.contains("half"));
}

async fn files_of_prompts(sandbox: &Sandbox) {
    sandbox.run("mkdir plain linked taken").await;
    let first = sandbox.prompt_file("plain", "one", b"first").await;
    assert_eq!(first, ".swarm-files/one/a b.log");
    // One that arrives again replaces what was there, and other prompts have their own.
    assert_eq!(sandbox.prompt_file("plain", "one", b"again").await, first);
    let second = sandbox.prompt_file("plain", "two", b"").await;
    assert_eq!(second, ".swarm-files/two/a b.log");
    let seen = "cd plain/.swarm-files; cat .gitignore one/*; find . | sort";
    assert_eq!(
        sandbox.run(seen).await,
        "*\nagain.\n./.gitignore\n./one\n./one/a b.log\n./two\n./two/a b.log"
    );

    // What a project has with these names stays as it is.
    let make = "mkdir linked/src taken/.swarm-files; ln -s src linked/.swarm-files; \
        echo theirs > taken/.swarm-files/file; echo file > taken/.swarm-files-2";
    sandbox.run(make).await;
    let linked = sandbox.prompt_file("linked", "one", b"x").await;
    assert_eq!(linked, ".swarm-files-2/one/a b.log");
    let taken = sandbox.prompt_file("taken", "one", b"x").await;
    assert_eq!(taken, ".swarm-files-3/one/a b.log");
    let kept = "ls -A linked/src taken/.swarm-files; cat taken/.swarm-files-2";
    assert_eq!(
        sandbox.run(kept).await,
        "linked/src:\n\ntaken/.swarm-files:\nfile\nfile"
    );
    // A link that the agent left in place of a file isn't followed.
    let trap =
        "cd plain/.swarm-files; rm two/*; echo mine > ../mine; ln -s ../../mine 'two/a b.log'";
    sandbox.run(trap).await;
    sandbox.prompt_file("plain", "two", b"new").await;
    let after = "cat plain/mine 'plain/.swarm-files/two/a b.log'";
    assert_eq!(sandbox.run(after).await, "mine\nnew");

    sandbox.run("mkdir locked; chmod 555 locked").await;
    let refused = sandbox.prompt_file("locked", "one", b"x").await;
    assert_eq!(refused, "You don't have permission to use a b.log.");
}
