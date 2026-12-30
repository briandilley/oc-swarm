//! The container `github` as an installation runs it, with the real `gh` and a made-up GitHub. Needs Docker
//! and `./crates/github/build`.
#![cfg(target_os = "linux")]

mod support;

use std::time::Duration;

use swarm_github::{Answer, Ask, Secret, Why};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use support::{Container, login};

async fn eventually(what: &str, mut is_so: impl AsyncFnMut() -> bool) {
    let late = Instant::now() + Duration::from_secs(30);
    while !is_so().await {
        assert!(Instant::now() < late, "this never happened: {what}");
        sleep(Duration::from_millis(50)).await;
    }
}

fn refused(why: Why) -> Answer {
    Answer::Refused { why }
}

#[tokio::test]
async fn someone_signs_in_and_out() {
    let container = Container::start().await;
    let alex = Uuid::new_v4();
    let code = container.begin(alex).await;
    assert_eq!(container.held().await, []);
    container.github.now().approved = true;
    let first = login(code.end().await);
    assert_eq!(first.name, "alex");
    assert!(container.github.accepts(first.token.reveal()));
    assert!(first.ends.as_ref().unwrap().ends_with('Z'), "{first:?}");
    // Without `workflow`, GitHub refuses some pushes.
    let scopes = container.github.now().scopes.clone();
    for scope in ["repo", "read:org", "gist", "workflow", "offline_access"] {
        assert!(scopes.split(' ').any(|one| one == scope), "{scopes}");
    }

    // It stays until the server has it.
    let held = container.held().await;
    assert_eq!(held.len(), 1);
    assert_eq!((held[0].connection, &held[0].login), (alex, &first));
    container.saved(alex).await;
    assert_eq!(container.held().await, []);

    let second = login(container.renew(alex, &first.file).await);
    assert_ne!(second.token, first.token);
    assert!(!container.github.accepts(first.token.reveal()));
    assert!(container.github.accepts(second.token.reveal()));
    container.saved(alex).await;

    assert_eq!(container.end(alex, &second.file).await, Answer::Ended);
    assert!(container.github.now().works.is_empty());
    assert_eq!(container.held().await, []);

    // Nothing is left of it, and no log has any of it.
    assert_eq!(container.left().await, "");
    assert_eq!(container.programs().await, ["/github/keeper"]);
    let logs = container.logs().await;
    for secret in ["gho_", "ghr_", "ABCD", "alex"] {
        assert!(!logs.contains(secret), "{logs}");
    }
}

/// The answer to a renewal can get lost, and the old login is worth nothing by then.
#[tokio::test]
async fn a_new_login_waits_for_a_server_that_was_away() {
    let mut container = Container::start().await;
    let alex = Uuid::new_v4();
    let first = container.sign_in(alex).await;
    container.github.now().slow = Duration::from_secs(2);
    {
        let file = first.file.clone();
        let renewing = container.ask(Ask::Renew {
            connection: alex,
            file,
        });
        let is_under_way = eventually("GitHub ends the old login", async || {
            !container.github.accepts(first.token.reveal())
        });
        tokio::select! {
            answer = renewing => panic!("{answer:?}"),
            // Then the server ends, and with it its connection.
            () = is_under_way => {}
        }
    }
    // Another one can't come in between.
    let busy = container.renew(alex, &first.file).await;
    assert_eq!(busy, refused(Why::Busy));
    eventually("it is there", async || !container.held().await.is_empty()).await;
    let held = container.held().await.remove(0);
    assert_eq!(held.connection, alex);
    assert!(container.github.accepts(held.login.token.reveal()));

    // The next server may not ask what is held, and try again with the old one.
    let given = container.github.now().given;
    let again = login(container.renew(alex, &first.file).await);
    assert_eq!(again, held.login);
    assert_eq!(container.github.now().given, given);
    // With that one, it has it and wants another.
    container.github.now().slow = Duration::ZERO;
    let third = login(container.renew(alex, &again.file).await);
    assert_ne!(third.token, again.token);

    // Whoever ends an old one gets the one that is held ended.
    assert_eq!(container.end(alex, &first.file).await, Answer::Ended);
    assert!(container.github.now().works.is_empty());
    assert_eq!(container.held().await, []);
    container.stop_serving();
}

#[tokio::test]
async fn trouble_changes_nothing() {
    let mut container = Container::start().await;
    let alex = Uuid::new_v4();
    let first = container.sign_in(alex).await;
    let nothing_works = async |container: &Container| {
        for answer in [
            container.renew(alex, &first.file).await,
            container.end(alex, &first.file).await,
            container
                .ask(Ask::SignIn {
                    connection: Uuid::new_v4(),
                })
                .await,
        ] {
            assert_eq!(answer, refused(Why::Trouble));
        }
        assert_eq!(container.held().await, []);
        assert!(container.github.accepts(first.token.reveal()));
    };
    container.github.now().trouble = true;
    nothing_works(&container).await;
    container.github.now().trouble = false;
    container.stop_serving();
    nothing_works(&container).await;
    container.serve();
    let second = login(container.renew(alex, &first.file).await);
    assert!(container.github.accepts(second.token.reveal()));
}

/// The person can end it on GitHub's page, and an old backup can have one from before.
#[tokio::test]
async fn a_login_that_has_ended_before() {
    let container = Container::start().await;
    let alex = Uuid::new_v4();
    let first = container.sign_in(alex).await;
    let second = login(container.renew(alex, &first.file).await);
    container.saved(alex).await;
    assert_eq!(container.renew(alex, &first.file).await, Answer::Ended);
    assert_eq!(container.end(alex, &first.file).await, Answer::Ended);
    // That was only about the old one.
    assert!(container.github.accepts(second.token.reveal()));

    // The token has run out, but what renews it still works. So both have to go.
    container.github.now().works.clear();
    assert_eq!(container.end(alex, &second.file).await, Answer::Ended);
    let answer = container.renew(alex, &second.file).await;
    assert_eq!(answer, Answer::Ended);
    assert!(container.github.now().works.is_empty());
}

#[tokio::test]
async fn nobody_says_yes() {
    let container = Container::start().await;
    container.github.now().denied = true;
    let no = container.begin(Uuid::new_v4()).await.end().await;
    assert_eq!(no, refused(Why::Denied));

    container.github.now().denied = false;
    container.github.now().code_lasts = Some(3);
    let late = container.begin(Uuid::new_v4()).await.end().await;
    assert_eq!(late, refused(Why::Expired));

    // The person closes the page.
    container.github.now().code_lasts = None;
    let alex = Uuid::new_v4();
    let code = container.begin(alex).await;
    assert_eq!(container.programs().await.len(), 2);
    drop(code);
    eventually("gh ends", async || container.programs().await.len() == 1).await;
    container.sign_in(alex).await;
    assert_eq!(container.github.now().given, 1);
}

/// GitHub counts a login from the moment when it gives one, and `gh` asks whose it is only after that.
#[tokio::test]
async fn whoever_gives_up_at_the_last_moment_leaves_no_login() {
    let container = Container::start().await;
    container.github.now().slow_name = Duration::from_secs(2);
    container.github.now().approved = true;
    let code = container.begin(Uuid::new_v4()).await;
    eventually("gh asks whose it is", async || {
        let now = container.github.now();
        now.asked.iter().any(|one| one.contains("api.github.com"))
    })
    .await;
    assert_eq!(container.github.now().works.len(), 1);
    drop(code);
    eventually("it ends", async || container.github.now().works.is_empty()).await;
    eventually("nothing goes on", async || {
        container.programs().await == ["/github/keeper"]
    })
    .await;
    assert_eq!(container.held().await, []);
}

#[tokio::test]
async fn a_login_that_never_ends_is_ended_at_once() {
    let container = Container::start().await;
    container.github.now().never_ends = true;
    container.github.now().approved = true;
    let answer = container.begin(Uuid::new_v4()).await.end().await;
    assert_eq!(answer, refused(Why::NeverEnds));
    assert_eq!(container.github.now().given, 1);
    assert!(container.github.now().works.is_empty());
    assert_eq!(container.held().await, []);
}

#[tokio::test]
async fn ten_people_sign_in_and_nobody_else_has_to_wait() {
    let container = Container::start().await;
    let alex = Uuid::new_v4();
    let first = container.sign_in(alex).await;
    container.github.now().approved = false;
    let mut codes = Vec::new();
    for _ in 0..10 {
        codes.push(container.begin(Uuid::new_v4()).await);
    }
    let connection = Uuid::new_v4();
    let another = container.ask(Ask::SignIn { connection }).await;
    assert_eq!(another, refused(Why::Full));
    let second = login(container.renew(alex, &first.file).await);
    assert!(container.github.accepts(second.token.reveal()));
    let memory = container.memory().await;
    assert!(memory < 384.0, "{memory} MB");
    drop(codes.pop());
    eventually("there is a place", async || {
        container.programs().await.len() == 10
    })
    .await;
    container.begin(connection).await;
}

/// An update stops this container. The server can be from the next version by then.
#[tokio::test]
async fn it_ends_after_the_server_has_everything() {
    let container = Container::start().await;
    let (alex, riley) = (Uuid::new_v4(), Uuid::new_v4());
    let first = container.sign_in(alex).await;
    container.github.now().approved = false;
    let code = container.begin(riley).await;
    container.github.now().slow = Duration::from_secs(3);
    let renewing = container.renew(alex, &first.file);
    let stop = async {
        eventually("GitHub ends the old login", async || {
            !container.github.accepts(first.token.reveal())
        })
        .await;
        container.stop().await
    };
    let saves = async {
        let new = login(renewing.await);
        assert!(container.github.accepts(new.token.reveal()));
        // Nobody else can begin something.
        let answer = container.renew(Uuid::new_v4(), &first.file).await;
        assert_eq!(answer, refused(Why::Stopping));
        sleep(Duration::from_secs(1)).await;
        assert_eq!(container.held().await.len(), 1);
        container.saved(alex).await;
    };
    let (took, (), answer) = tokio::join!(stop, saves, code.end());
    assert_eq!(answer, refused(Why::Stopping));
    assert!(took > Duration::from_secs(3), "{took:?}");
    assert!(took < Duration::from_secs(15), "{took:?}");
    assert_eq!(container.exit_code().await, "0");
}

#[tokio::test]
async fn it_ends_at_once_if_nothing_can_get_lost() {
    let container = Container::start().await;
    container.sign_in(Uuid::new_v4()).await;
    let took = container.stop().await;
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(container.exit_code().await, "0");
}

#[tokio::test]
async fn only_files_of_gh_are_taken() {
    let container = Container::start().await;
    let first = container.sign_in(Uuid::new_v4()).await;
    let elsewhere = first.file.reveal().replace("github.com", "github.example");
    for file in [elsewhere, String::new(), "gho_fake1".into()] {
        let file = Secret::new(file);
        for answer in [
            container.renew(Uuid::new_v4(), &file).await,
            container.end(Uuid::new_v4(), &file).await,
        ] {
            assert_eq!(answer, refused(Why::Unclear));
        }
    }
    assert!(!container.logs().await.contains("gho_"));
    let asked = container.github.now().asked.clone();
    assert!(
        asked.iter().all(|one| !one.contains("example")),
        "{asked:?}"
    );
}
