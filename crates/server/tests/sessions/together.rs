//! Updates from start to end: hosts change to another program and back, while people have work
//! there. What the server and the worker do by themselves is in their own tests of programs.

use std::io::ErrorKind;

use super::{personal::latest_in, sleeping::said, usage::daemon, *};
use crate::support::{
    programs::{
        Program, SETTING, STUMBLED, STUMBLES, all_run, go_back, is_back, is_ready, is_updated,
        shows, update,
    },
    second::Second,
};

/// Longer than the server takes to look again whether a daemon can change.
const LOOKS_AGAIN: Duration = Duration::from_secs(12);

impl Place {
    async fn with_program(program: &Program) -> Self {
        Self::with_both("", &[], &[(SETTING, program.file())]).await
    }

    /// Everyone there still has this program.
    async fn stays_with(&self, program: &Program) {
        sleep(LOOKS_AGAIN).await;
        all_run(&self.home.database, &self.home.host, program).await;
    }

    /// Has the agent say one word more than these. It still knows them, and nobody sees any twice.
    async fn goes_on(&self, session: &str, before: &[&str]) {
        let after = latest_in(self, session).await;
        self.prompt(session, "say: Next").await;
        turn(self, session, after).await;
        let question = self.last_question();
        for text in before {
            assert!(question.contains(text), "{text} is missing in {question}");
        }
        let ready = |all: &[Value]| !of(all, "ready").is_empty();
        let all = until(self, session, 0, ready).await;
        assert_eq!(said(&all), [before, &["Next"]].concat());
    }
}

#[tokio::test]
async fn all_hosts_change_and_one_that_was_offline_follows() {
    let (own, newer) = (Program::own(), Program::newer());
    let place = Place::with_program(&newer).await;
    let mut attic = Second::new(&place.home, IMAGE).await;
    let (alex, database) = (&place.home.alex, &place.home.database);
    let hosts = [place.home.host.clone(), attic.host.clone()];
    let mut there = place.new_session("say: Penguins");
    there["machineId"] = id(&attic.machine).into();
    let there = done(place.home.riley.post("/sessions", there).await).await;
    let there = format!("/sessions/{}", there["id"].as_str().unwrap());
    let sessions = [place.start("say: Penguins").await, there];
    for (host, session) in hosts.iter().zip(&sessions) {
        turn(&place, session, 0).await;
        is_ready(alex, host).await;
    }

    update(alex).await;
    for (host, session) in hosts.iter().zip(&sessions) {
        is_updated(alex, host).await;
        place.goes_on(session, &["Penguins"]).await;
        all_run(database, host, &newer).await;
    }

    // Back, also with what was said since.
    attic.go_offline(&place.home).await;
    go_back(alex).await;
    is_back(alex, &hosts[0]).await;
    place.goes_on(&sessions[0], &["Penguins", "Next"]).await;
    all_run(database, &hosts[0], &own).await;
    let waits = |host: &Value| host["online"] == false && host["change"]["state"] == "changing";
    shows(alex, &hosts[1], waits).await;
    attic.come_back(&place.home).await;
    is_back(alex, &hosts[1]).await;
    place.goes_on(&sessions[1], &["Penguins", "Next"]).await;
    all_run(database, &hosts[1], &own).await;
}

#[tokio::test]
async fn no_work_is_lost_when_a_daemon_changes() {
    let (own, newer) = (Program::own(), Program::newer());
    let place = Place::with_program(&newer).await;
    let (alex, host) = (&place.home.alex, &place.home.host);
    let database = &place.home.database;
    let idle = place.start("say: Idle").await;
    turn(&place, &idle, 0).await;
    let busy = place.start("say: Busy").await;
    turn(&place, &busy, 0).await;
    is_ready(alex, host).await;

    // An agent finishes what it says, and the prompts of others wait for the update.
    let after = latest_in(&place, &busy).await;
    place.asked.hold(true);
    place.prompt(&busy, "say: One half| and another").await;
    place.wait_for_state(&busy, "working").await;
    update(alex).await;
    let held = "SELECT (held_since IS NOT NULL)::text FROM agents";
    let is_held = async {
        while database.text(held).await != "true" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(LOOKS_AGAIN, is_held).await.unwrap();
    let before = latest_in(&place, &idle).await;
    place.prompt(&idle, "say: After the others").await;
    place.waits_for_update(&idle).await;
    place.stays_with(&own).await;
    place.asked.hold(false);
    let entries = turn(&place, &busy, after).await;
    assert_eq!(said(&entries), ["One half and another"]);
    let entries = turn(&place, &idle, before).await;
    assert_eq!(said(&entries), ["After the others"]);
    is_updated(alex, host).await;
    all_run(database, host, &newer).await;

    // A question stays until someone answers it, and the agent gets the answer.
    let after = latest_in(&place, &busy).await;
    let work = "shell: echo penguins > kept.txt\nsay: Allowed";
    place.prompt(&busy, work).await;
    let question = asks(&place, &busy, after).await;
    go_back(alex).await;
    place.stays_with(&newer).await;
    allow(&place, &busy, &question).await;
    let entries = turn(&place, &busy, after).await;
    assert_eq!(said(&entries), ["Allowed"]);
    is_back(alex, host).await;
    let texts = ["Busy", "One half and another", "Allowed"];
    place.goes_on(&busy, &texts).await;
    all_run(database, host, &own).await;

    // So does a command in the background, and the agent hears how it ended.
    let after = latest_in(&place, &idle).await;
    let command = "until [ -e go ]; do sleep 0.1; done; rm go";
    let work = format!("slow: {command}\nsay: Waiting");
    place.prompt(&idle, &work).await;
    let after = last_number(&allowed_turn(&place, &idle, after).await);
    place.wait_for_commands(1).await;
    update(alex).await;
    place.stays_with(&own).await;
    let sandbox = place.sandbox(&idle).await;
    place.home.inside(&sandbox, "touch /workspace/go").await;
    let entries = turn(&place, &idle, after).await;
    assert_eq!(of(&entries, "started")[0]["after"], json!([command]));
    is_updated(alex, host).await;
    let all = until(&place, &idle, 0, |all| !of(all, "ready").is_empty()).await;
    place.goes_on(&idle, &said(&all)).await;
    all_run(database, host, &newer).await;
    // What agents did in their sandboxes is there too.
    let sandbox = place.sandbox(&busy).await;
    let kept = place.home.inside(&sandbox, "cat /workspace/kept.txt");
    assert_eq!(kept.await, "penguins");
}

#[tokio::test]
async fn a_daemon_that_failed_changes_once_someone_tries_again() {
    let (own, stumbling) = (Program::own(), Program::stumbling());
    let place = Place::with_program(&stumbling).await;
    let (alex, host) = (&place.home.alex, &place.home.host);
    let session = place.start("say: Penguins").await;
    turn(&place, &session, 0).await;
    is_ready(alex, host).await;
    let daemon = place.daemon().await;
    docker(&["exec", &daemon, "touch", STUMBLES]).await;

    update(alex).await;
    let shown = shows(alex, host, |host| host["state"] == "failedForSome").await;
    assert_eq!(shown["problem"], STUMBLED);
    assert_eq!(shown["canRetry"], true);
    place.goes_on(&session, &["Penguins"]).await;
    // Not by itself.
    place.stays_with(&own).await;

    let daemon = place.daemon().await;
    docker(&["exec", &daemon, "rm", STUMBLES]).await;
    let retry = format!("{host}/program/retry");
    done(alex.post(&retry, Value::Null).await).await;
    is_updated(alex, host).await;
    place.goes_on(&session, &["Penguins", "Next"]).await;
    all_run(&place.home.database, host, &stumbling).await;
}

/// Between the two real versions, while nothing here has a way to the internet. The host begins with
/// the older one, as if its worker was from before.
#[tokio::test]
#[ignore = "needs the older OpenCode and a network without a way out. ./check-update has both"]
async fn a_real_update_and_the_way_back_work_without_the_internet() {
    // Not only slow or refused: this network has no way there.
    let outside = tokio::net::TcpStream::connect("1.1.1.1:443").await;
    assert_eq!(outside.unwrap_err().kind(), ErrorKind::NetworkUnreachable);
    let ((older, program), newer) = (Program::older(), Program::own());
    assert_ne!(older.open_code, newer.open_code);
    let folder = daemon(|_| program);
    let folder = [("SWARM_HELPER_DIR", folder.path().to_str().unwrap())];
    let place = Place::with_both("", &folder, &[(SETTING, newer.file())]).await;
    let (alex, host) = (&place.home.alex, &place.home.host);
    let runs = async |program: &Program| {
        all_run(&place.home.database, host, program).await;
        let is = |host: &Value| host["openCode"] == program.open_code;
        shows(alex, host, is).await;
    };

    let first = place.start("say: Before").await;
    turn(&place, &first, 0).await;
    runs(&older).await;
    is_ready(alex, host).await;

    update(alex).await;
    is_updated(alex, host).await;
    place.goes_on(&first, &["Before"]).await;
    let second = place.start("say: Between").await;
    turn(&place, &second, 0).await;
    runs(&newer).await;

    go_back(alex).await;
    is_back(alex, host).await;
    place.goes_on(&first, &["Before", "Next"]).await;
    place.goes_on(&second, &["Between"]).await;
    runs(&older).await;

    // Docker still has the internet, but none of the containers that agents use.
    let all = format!("label=swarm.host={}", id(host));
    let all = docker(&["ps", "-q", "--filter", &all]).await;
    let format = ["inspect", "--format", "{{.HostConfig.NetworkMode}}"];
    let networks = docker(&[format.as_slice(), &all.lines().collect::<Vec<_>>()].concat()).await;
    assert!(
        networks.lines().all(|network| network == "none"),
        "{networks}"
    );
}
