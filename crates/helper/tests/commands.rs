//! Commands directly on a computer, and above all that nothing of them stays.

mod support;

use std::time::Duration;

use rustix::process::Pid;
use support::{Sandbox, leave_behind, left_of, numbers_in, reply, rest, runs};
use swarm_protocol::v1::{End, helper_reply::Body, helper_request::Body as Request};
use tokio::time::sleep;

#[tokio::test]
async fn says_what_a_command_prints_and_how_it_ends() {
    let sandbox = Sandbox::new();
    let (all, code) = sandbox
        .shell("echo out; echo err >&2; pwd -P; exit 7")
        .await;
    let folder = sandbox.workspace().canonicalize().unwrap();
    assert!(all.contains("out\n") && all.contains("err\n"), "{all}");
    assert!(all.contains(&format!("{}\n", folder.display())), "{all}");
    assert_eq!(code, 7);
    let (large, _) = sandbox.shell("seq 1 100000").await;
    assert!(large.len() == 588_895 && large.ends_with("\n100000\n"));
    assert_eq!(sandbox.shell("kill -9 $$").await.1, 137);
}

#[tokio::test]
async fn nothing_stays_when_nobody_wants_a_command_any_more() {
    let sandbox = Sandbox::new();
    let numbers = sandbox.home().join("numbers");
    let script = leave_behind(&numbers) + "; trap '' TERM; while :; do sleep 1; done";
    let mut command = sandbox.start("", &script).await;
    let all = numbers_in(&numbers, 4).await;
    // Its first process has to have ended, so that they have really lost their parents.
    sleep(Duration::from_secs(1)).await;
    assert!(all.iter().all(|one| runs(*one)), "{all:?}");
    // Something else that this must not end.
    let _other = sandbox.start("", "sleep 600 & echo $!; wait").await;
    let mut other = sandbox.start("", "sleep 600 & echo $!; wait").await;
    let Some(Body::Stdout(number)) = reply(&mut other).await else {
        panic!("no number");
    };
    let number = String::from_utf8(number).unwrap();
    let number = Pid::from_raw(number.trim().parse().unwrap()).unwrap();

    assert!(!matches!(
        tokio::time::timeout(Duration::from_millis(1), reply(&mut command)).await,
        Ok(Some(Body::Exit(_)))
    ));
    drop(command);
    assert_eq!(left_of(&all).await, []);
    assert!(runs(number));
}

#[tokio::test]
async fn what_a_command_left_ends_with_its_group() {
    let sandbox = Sandbox::new();
    let numbers = sandbox.home().join("numbers");
    let command = sandbox.start("alex", &leave_behind(&numbers)).await;
    let all = numbers_in(&numbers, 4).await;
    // The command itself has ended, and what it left goes on, as in a normal shell.
    assert_eq!(rest(command).await, (String::new(), 0));
    // Longer than its supervisor takes to look again.
    sleep(Duration::from_secs(3)).await;
    assert!(all.iter().all(|one| runs(*one)), "{all:?}");

    let end = |group: &str| {
        Request::End(End {
            groups: vec![group.into()],
        })
    };
    let ended = sandbox.answer(end("riley")).await;
    assert!(matches!(ended, Some(Body::Done(_))), "{ended:?}");
    assert!(all.iter().all(|one| runs(*one)), "{all:?}");
    let ended = sandbox.answer(end("alex")).await;
    assert!(matches!(ended, Some(Body::Done(_))), "{ended:?}");
    // The answer comes once nothing is left.
    assert!(all.iter().all(|one| !runs(*one)), "{all:?}");
}

/// Something in a sandbox can end the one that watches it. That must not free it.
#[tokio::test]
async fn a_command_ends_with_its_supervisor() {
    let sandbox = Sandbox::new();
    // Several times, because it may do that before its supervisor gets to do anything else.
    for round in 0..20 {
        let numbers = sandbox.home().join(format!("numbers-{round}"));
        let end = format!(
            "echo $$. >> {0}; sleep 600 & echo $!. >> {0}; kill -9 $PPID; sleep 600",
            numbers.display()
        );
        let (_, code) = sandbox.shell(&end).await;
        assert_eq!(code, 137);
        let all = numbers_in(&numbers, 2).await;
        assert!(all.iter().all(|one| !runs(*one)), "{all:?}");
    }
}

/// What the helper starts ends with it, also if it can't do anything any more.
#[tokio::test]
async fn nothing_outlives_the_helper() {
    let sandbox = Sandbox::new();
    let numbers = sandbox.home().join("numbers");
    let script = leave_behind(&numbers) + "; sleep 600";
    let _command = sandbox.start("", &script).await;
    let all = numbers_in(&numbers, 4).await;
    let folder = sandbox.end_at_once().await;
    assert_eq!(left_of(&all).await, []);
    drop(folder);
}
