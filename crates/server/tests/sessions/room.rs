//! Sandboxes that go to sleep early, because another session of their owner needs the place.

use super::{
    bots::Bot,
    sleeping::said,
    support::{
        slack::{GENERAL, RILEY},
        terminals::{self, Page},
    },
    *,
};

const MANY: &str = "You already run as many sandboxes on this machine as you may.";

impl Place {
    /// Waits until a session that waits for its owner's share says this about it.
    async fn waits_because(&self, session: &str, why: &str) {
        let says = |shown: &Value| {
            let problem = shown["problem"].as_str().unwrap_or_default();
            problem.starts_with(MANY) && problem.contains(why)
        };
        self.home.riley.wait_for(session, says).await;
    }

    async fn is_asleep(&self, sandbox: &str) -> Value {
        self.home.wait_until(sandbox, "asleep").await
    }

    /// What a session is called in what others say about it.
    async fn called(&self, session: &str) -> String {
        let has_title = |shown: &Value| !shown["title"].as_str().unwrap().is_empty();
        let shown = self.home.riley.wait_for(session, has_title).await;
        format!("“{}”", shown["title"].as_str().unwrap())
    }

    /// A session in a sandbox of its own, whose agent is done. Returns both, and the last entry.
    async fn done_in_own(&self, prompt: &str) -> (String, String, i64) {
        let session = self.start(prompt).await;
        let after = last_number(&turn(self, &session, 0).await);
        let sandbox = self.sandbox(&session).await;
        (session, sandbox, after)
    }
}

#[tokio::test]
async fn an_unused_sandbox_makes_room_for_another_session_of_its_owner() {
    let place = Place::sleepy().await;
    place.share(4, 1).await;
    let riley = &place.home.riley;
    let (first, own, after) = place.done_in_own("say: One").await;
    let called = place.called(&first).await;
    // Time alone never has a separate one sleep.
    place.an_hour_passes().await;
    place.stays(&own, "running").await;
    let start = json!({ "command": "sleep 98765 >/dev/null 2>&1 &" });
    done(riley.post(&format!("{own}/commands"), start).await).await;

    // It was used just now.
    let second = place.start("say: Two").await;
    let soon = format!("The one of {called} goes to sleep once nobody has used it for 2 minutes");
    place.waits_because(&second, &soon).await;
    place.stays(&own, "running").await;
    place.minutes_pass(3).await;
    assert_eq!(said(&turn(&place, &second, 0).await), ["Two"]);

    // Its session says at once what ended and why, and so does everything else about it.
    let needed = place.called(&second).await;
    let ended = "These ended when it fell asleep: sleep.";
    let shown = place.is_asleep(&own).await;
    let why = format!("It went to sleep because {needed} needed its place.");
    assert_eq!(shown["sleptBecause"], why);
    assert_eq!(shown["endedPrograms"], ended);
    assert!(shown["stoppedBecause"].is_null(), "{shown}");
    let shown = riley.json(&first).await;
    assert_eq!(
        shown["sandboxNote"],
        format!(
            "Your sandbox is asleep because {needed} needed its place. Its files are safe. Your \
             next prompt wakes it up."
        )
    );
    assert_eq!(shown["endedPrograms"], ended);
    assert!(shown["stoppedBecause"].is_null(), "{shown}");
    let answer = riley.get(&format!("{own}/terminals")).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains(&why), "{reason}");

    // Both take turns, and nothing is answered twice. Only a prompt makes room.
    let other = place.sandbox(&second).await;
    place.minutes_pass(3).await;
    place.stays(&other, "running").await;
    place.prompt(&first, "say: Three").await;
    let entries = turn(&place, &first, after).await;
    assert_eq!(said(&entries), ["Three"]);
    let woke = of(&entries, "woke");
    assert_eq!(woke.len(), 1, "{entries:?}");
    assert_eq!(woke[0]["ended"], format!("{why} {ended}"));
    place.is_asleep(&other).await;
    let shown = riley.json(&own).await;
    assert_eq!(shown["state"], "running");
    assert!(shown["sleptBecause"].is_null(), "{shown}");

    // The reason stays without the session that it names.
    done(riley.delete(&first).await).await;
    let gone = |shown: &Value| {
        let note = shown["sandboxNote"].as_str().unwrap_or_default();
        note.contains("because another session of yours needed its place")
    };
    riley.wait_for(&second, gone).await;
}

#[tokio::test]
async fn a_sandbox_that_is_in_use_makes_no_room() {
    let place = Place::sleepy().await;
    place.share(4, 1).await;
    let riley = &place.home.riley;
    let (first, own, after) = place.done_in_own("say: One").await;
    let second = place.start("say: Two").await;
    // Long enough for the server to look a few times.
    let stays = async |why: &str| {
        place.minutes_pass(3).await;
        place.waits_because(&second, why).await;
        place.stays(&own, "running").await;
    };

    done(place.keep(&own, 1).await).await;
    stays("is kept running").await;
    done(place.keep(&own, 0).await).await;

    place.prompt(&first, "shell: echo Hello\nsay: Th|ree").await;
    let question = asks(&place, &first, after).await;
    stays("waits for your answer").await;
    place.asked.hold(true);
    allow(&place, &first, &question).await;
    stays("is at work").await;
    place.asked.hold(false);
    turn(&place, &first, after).await;

    let used = "UPDATE sandboxes SET previewed_at = now()";
    place.home.database.run(used).await;
    stays("has a preview or another port in use").await;
    let unused = "UPDATE sandboxes SET previewed_at = now() - interval '31 minutes'";

    let (terminal, mut page) = Page::new(riley, &own).await;
    page.run(riley, "echo typed").await;
    drop(page);
    place.home.database.run(unused).await;
    stays("can't make room right now, maybe because of a terminal in use").await;
    // Nobody knows about its terminals.
    place.home.pause_sandbox(&own, true).await;
    // Longer than the server waits for an answer.
    for _ in 0..3 {
        place.stays(&own, "running").await;
    }
    place.home.pause_sandbox(&own, false).await;
    terminals::end(riley, &terminal, false).await;

    place.minutes_pass(3).await;
    assert_eq!(said(&turn(&place, &second, 0).await), ["Two"]);
    place.is_asleep(&own).await;
}

/// Its prompt waits for its owner, and no agent is at work.
#[tokio::test]
async fn a_repository_that_couldnt_be_cloned_is_in_the_way_and_says_so() {
    let place = Place::sleepy().await;
    place.share(4, 1).await;
    // Nothing there has such a server.
    let first = place.start_from("missing", "main", "say: One").await;
    place.wait_for_state(&first, "notCloned").await;
    let own = place.sandbox(&first).await;
    let second = place.start("say: Two").await;
    place.minutes_pass(3).await;
    let why = "couldn't clone its repository. Your prompt starts by itself once there is a place. \
               To get one sooner, stop a sandbox on the page of this session.";
    place.waits_because(&second, why).await;
    place.stays(&own, "running").await;
    place.run(&own, false).await;
    assert_eq!(said(&turn(&place, &second, 0).await), ["Two"]);
}

/// A command that the agent left is work, however long ago it began.
#[tokio::test]
async fn a_command_in_the_background_keeps_the_place() {
    let place = Place::sleepy().await;
    place.share(4, 1).await;
    let work = "background: sleep 4246\nsay: Started";
    let first = place.start(work).await;
    allowed_turn(&place, &first, 0).await;
    let own = place.sandbox(&first).await;
    let second = place.start("say: Two").await;
    place.minutes_pass(3).await;
    place
        .waits_because(&second, "has a command running in the background")
        .await;
    place.stays(&own, "running").await;
    done(
        place
            .home
            .riley
            .post(&format!("{first}/stop"), json!({}))
            .await,
    )
    .await;
    place.minutes_pass(3).await;
    assert_eq!(said(&turn(&place, &second, 0).await), ["Two"]);
}

#[tokio::test]
async fn as_many_sleep_as_a_lowered_share_needs_or_none() {
    let place = Place::sleepy().await;
    place.share(6, 3).await;
    let (_, oldest, _) = place.done_in_own("say: One").await;
    place.minutes_pass(1).await;
    let (_, newer, _) = place.done_in_own("say: Two").await;
    place.minutes_pass(1).await;
    let (_, newest, _) = place.done_in_own("say: Three").await;
    done(place.keep(&newest, 1).await).await;
    place.share(6, 1).await;
    let fourth = place.start("say: Four").await;
    place.minutes_pass(3).await;
    place.waits_because(&fourth, "is kept running").await;
    for sandbox in [&oldest, &newer] {
        place.stays(sandbox, "running").await;
    }

    // Two have to go, and the third can stay.
    place.share(6, 2).await;
    assert_eq!(said(&turn(&place, &fourth, 0).await), ["Four"]);
    for sandbox in [&oldest, &newer] {
        let shown = place.is_asleep(sandbox).await;
        assert!(shown["sleptBecause"].is_string(), "{shown}");
    }
    place.stays(&newest, "running").await;
}

/// Otherwise its programs would end for nothing.
#[tokio::test]
async fn nothing_sleeps_if_that_makes_no_room_or_for_someone_else() {
    let place = Place::sleepy().await;
    place.share(4, 1).await;
    let (alex, home) = (&place.home.alex, &place.home);
    set_access(alex, &home.settings, &person(alex, "alex").await, true).await;
    let path = format!("{}/sandboxes", home.machine);
    let added = done(alex.post(&path, json!({ "name": "Own" })).await).await;
    let of_alex = format!("/sandboxes/{}", added["id"].as_str().unwrap());
    let runs = |shown: &Value| shown["state"] == "running";
    alex.wait_for(&of_alex, runs).await;
    let (_, own, _) = place.done_in_own("say: One").await;

    let limit = async |limits: Value| {
        let limits = json!({ "limits": support::home::only(limits) });
        done(alex.patch(&home.host, limits).await).await;
    };
    limit(json!({ "maxRunning": 1 })).await;
    let second = place.start("say: Two").await;
    place.minutes_pass(3).await;
    place.has_to_wait(&second).await;
    place.stays(&own, "running").await;
    limit(json!({})).await;
    turn(&place, &second, 0).await;
    place.is_asleep(&own).await;
    assert_eq!(alex.json(&of_alex).await["state"], "running");
}

#[tokio::test]
async fn prompts_put_no_more_to_sleep_than_they_need() {
    let place = Place::sleepy().await;
    place.share(6, 2).await;
    let (_, oldest, _) = place.done_in_own("say: One").await;
    place.minutes_pass(3).await;
    let (_, newer, _) = place.done_in_own("say: Two").await;
    place.minutes_pass(3).await;
    place.asked.hold(true);
    let third = place.start("say: Th|ree").await;
    place.is_asleep(&oldest).await;
    place.stays(&newer, "running").await;

    // Two at the same moment, and one place.
    let (fourth, fifth) = tokio::join!(place.start("say: Fo|ur"), place.start("say: Fi|ve"));
    place.is_asleep(&newer).await;
    place.wait_for_state(&third, "working").await;
    let working = async || {
        let mut count = 0;
        for session in [&fourth, &fifth] {
            count += usize::from(place.home.riley.json(session).await["state"] == "working");
        }
        count
    };
    let one = async {
        while working().await == 0 {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(60), one).await.unwrap();
    place.minutes_pass(3).await;
    sleep(Duration::from_secs(5)).await;
    assert_eq!(working().await, 1);
    let third_runs = place.sandbox(&third).await;
    assert_eq!(place.home.riley.json(&third_runs).await["state"], "running");

    place.asked.hold(false);
    turn(&place, &third, 0).await;
    place.minutes_pass(3).await;
    assert_eq!(said(&turn(&place, &fourth, 0).await), ["Four"]);
    assert_eq!(said(&turn(&place, &fifth, 0).await), ["Five"]);
}

/// Whichever is first, both prompts are answered exactly once.
#[tokio::test]
async fn a_prompt_can_come_just_when_its_sandbox_makes_room() {
    let place = Place::sleepy().await;
    place.share(4, 1).await;
    let (first, own, after) = place.done_in_own("say: One").await;
    let second = place.start("say: Two").await;
    place.has_to_wait(&second).await;

    // The prompt is first, and the server has seen before that nobody uses the sandbox.
    place.write_down_states().await;
    let prompt = async {
        sleep(Duration::from_secs(1)).await;
        place.prompt(&first, "say: Three").await;
    };
    let unused = async {
        sleep(Duration::from_secs(2)).await;
        place.minutes_pass(3).await;
    };
    tokio::join!(place.hold_host(), prompt, unused);
    let entries = turn(&place, &first, after).await;
    assert_eq!(said(&entries), ["Three"]);
    let after = last_number(&entries);
    assert_eq!(place.states().await, "");
    place.has_to_wait(&second).await;

    // It falls asleep first, and the prompt waits for its turn.
    let unused = async {
        sleep(Duration::from_secs(1)).await;
        place.minutes_pass(3).await;
        sleep(Duration::from_secs(3)).await;
        place.prompt(&first, "say: Four").await;
    };
    tokio::join!(place.hold_host(), unused);
    assert_eq!(said(&turn(&place, &second, 0).await), ["Two"]);
    place.is_asleep(&own).await;
    place.minutes_pass(3).await;
    assert_eq!(said(&turn(&place, &first, after).await), ["Four"]);
}

/// Both take places from the same share.
#[tokio::test]
async fn bots_and_their_owners_leave_each_other_running() {
    let bot = Bot::unconnected(&[("SWARM_TEST_SLEEP_LOOKS", "1")]).await;
    let bot = bot.set_up().await;
    let place = &bot.place;
    place.share(4, 1).await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    // Its agent knows that time alone ends its programs.
    let told = place.home.database.text("SELECT told FROM sessions").await;
    assert!(
        told.contains("end when the sandbox goes to sleep after a while"),
        "{told}"
    );
    let asleep = "SELECT count(*)::text FROM sandboxes WHERE asleep_since IS NOT NULL";
    let nothing_sleeps = async || {
        place.minutes_pass(3).await;
        sleep(Duration::from_secs(6)).await;
        assert_eq!(place.home.database.text(asleep).await, "0");
    };
    let session = place.start("say: Two").await;
    let why = "One of them is your bots', and goes to sleep after 30 minutes without use.";
    place.waits_because(&session, why).await;
    nothing_sleeps().await;
    // It sleeps like always.
    place.an_hour_passes().await;
    turn(place, &session, 0).await;

    let text = "say: Three";
    bot.slack.write(RILEY, GENERAL, Some(&thread), text);
    let waits = async {
        let waits = "sessions WHERE waits_for = 'share'";
        while place.home.database.count(waits).await != "1" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(30), waits).await.unwrap();
    place.minutes_pass(3).await;
    let own = place.sandbox(&session).await;
    place.stays(&own, "running").await;
    place.run(&own, false).await;
    bot.answers(&thread, 2).await;
}
