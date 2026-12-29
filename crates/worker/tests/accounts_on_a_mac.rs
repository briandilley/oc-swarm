//! The worker of a Mac with the real program that makes accounts. It uses up an account there, and
//! that stays. So only a person starts these, one after the other, as the user who may ask:
//!
//! ```sh
//! cargo test -p swarm-worker --test accounts_on_a_mac -- --ignored --test-threads=1 --nocapture
//! ```
#![cfg(target_os = "macos")]

mod support;

use std::{
    env, fs,
    path::Path,
    time::{Duration, Instant},
};

use support::{Helper, helpers, reply, spec};
use swarm_protocol::v1::{NetworkKind, helper_reply::Body};
use swarm_worker::{
    accounts::{Accounts, SOCKET},
    backend::{Activity, Backend, Condition, Spec},
};
use tokio::time::sleep;

/// Somebody who has nothing else on that Mac.
const OWNER: &str = "0b1c2d3e-4f50-4a6b-8c7d-000000000102";
const NORMAL: NetworkKind = NetworkKind::Normal;
const PATIENCE: Duration = Duration::from_secs(30);

fn worker(notes: &Path) -> Accounts {
    let socket = env::var("SWARM_TEST_SOCKET").unwrap_or(SOCKET.into());
    let programs = env::var("SWARM_TEST_PROGRAMS").map(|folder| vec![folder.into()]);
    let programs = programs.unwrap_or_else(|_| helpers());
    Accounts::new(notes.into(), "test", Path::new(&socket), programs)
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

/// Only root can end the program that waits for the end of a sandbox. So whoever runs this does that
/// once the file `ready` is there, and then deletes the file. Without that, there is nothing to see.
#[tokio::test]
#[ignore = "needs the real program for accounts, and somebody with root rights"]
async fn sees_what_nobody_watches_any_more() {
    let ready = env::temp_dir().join("ready");
    let notes = tempfile::tempdir().unwrap();
    let first = worker(notes.path());
    let sandbox = sandbox();
    let id = &*sandbox.id;
    first.create(&sandbox).await.unwrap();
    let helper = Helper::connect(&first, id).await;
    helper.shell(ESCAPE).await;
    fs::write(&ready, "").unwrap();
    let began = Instant::now();
    while ready.exists() {
        assert!(began.elapsed() < PATIENCE, "nobody has ended it");
        sleep(Duration::from_millis(100)).await;
    }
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
