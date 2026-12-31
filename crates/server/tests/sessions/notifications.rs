//! Notifications on phones, from real agents to a stand-in for the service that passes them on.

use sha2::{Digest, Sha256};

use super::{
    support::{
        keeper::Keeper,
        notify::{self, Pair, Says, Service},
    },
    *,
};

const ASKS: &str = "The agent has a question";
const DONE: &str = "The agent is done";
const FAILED: &str = "The agent stopped with an error";

struct Notified {
    place: Place,
    keeper: Keeper,
    service: Service,
}

impl Notified {
    async fn new() -> Self {
        Self::with(&[]).await
    }

    async fn with(more: &[(&str, &str)]) -> Self {
        let (keeper, service) = (Keeper::start(), Service::start().await);
        let (socket, address) = (keeper.socket(), service.address.clone());
        let mut server = vec![
            ("SWARM_PHONES", &*socket),
            (notify::SETTING, &*address),
            (long_work::SETTING, "1"),
        ];
        server.extend(more);
        Self {
            place: Place::with_both("", &[], &server).await,
            keeper,
            service,
        }
    }

    async fn phone(&self, by: &Browser) -> (Phone, Pair) {
        let phone = Phone::added(&self.place.home.server, by).await;
        let pair = Pair::with(&phone).await;
        (phone, pair)
    }

    /// As the plugin does it for a prompt that begins a session on Riley's phone.
    async fn begin(&self, app_session: &str, prompt: &str) -> String {
        let mut new = self.place.new_session(prompt);
        new["appSession"] = app_session.into();
        let riley = person(&self.place.home.alex, "riley").await;
        let riley = id(&riley).parse().unwrap();
        let (status, answer) = self
            .keeper
            .send_server(riley, "POST", "/sessions", &new)
            .await;
        assert_eq!(status, 200, "{answer}");
        let (_, made) = answer.split_once("\r\n\r\n").unwrap();
        let made: Value = serde_json::from_str(made).unwrap();
        format!("/sessions/{}", made["id"].as_str().unwrap())
    }

    async fn answer(&self, session: &str, question: &Value) {
        let path = path(session, question);
        let once = json!({ "answer": "once" });
        done(self.place.home.riley.post(&path, once).await).await;
    }

    /// Sends one from the web page, and waits until the agent is done with it.
    async fn work(&self, session: &str, prompt: &str) {
        let last = format!(
            "SELECT coalesce(max(number), 0)::text FROM session_entries WHERE session_id = '{}'",
            id(session)
        );
        let last = self.place.home.database.text(&last).await.parse().unwrap();
        self.place.prompt(session, prompt).await;
        turn(&self.place, session, last).await;
    }
}

/// What the app calls a session that the plugin copied, as `plugin/src/phones.ts` has it.
fn copied(session: &str) -> String {
    let hash = Sha256::digest(id(session));
    let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("ses_{}", &hash[..26])
}

#[tokio::test]
async fn a_phone_hears_of_its_own_prompts_and_of_sessions_it_follows() {
    let all = Notified::new().await;
    let (place, service) = (&all.place, &all.service);
    let riley = &place.home.riley;
    let (first, one) = all.phone(riley).await;
    let (second, two) = all.phone(riley).await;
    let (alexs, other) = all.phone(&place.home.alex).await;

    // Alex knows the ID, and wants to hear of it too.
    other.always(&alexs, "ses_first", true).await;
    one.prompt(&first, "ses_first").await;
    let prompt = "shell: echo secret-words\nsay: Done";
    let session = all.begin("ses_first", prompt).await;
    let question = asks(place, &session, 0).await;
    let asked = service.wait_for(1).await.remove(0);
    assert!(one.is_for(&asked), "{asked}");
    let (head, _) = asked.split_once("\r\n\r\n").unwrap();
    let mut head: Vec<_> = head.lines().skip(1).collect();
    head.retain(|line| !line.starts_with("content-length: "));
    head.sort_unstable();
    let host = format!("host: {}", service.address.replace("http://", ""));
    let expected = ["accept: */*", "content-type: application/json", &host];
    assert_eq!(head, expected);
    let title = riley.json(&session).await["title"].clone();
    let shown = |body: &str, title: &Value, session: &str, status: &str| json!({ "title": title, "body": body, "sessionID": session, "status": status });
    assert_eq!(
        one.open(&asked).unwrap(),
        shown(ASKS, &title, "ses_first", "succeeded")
    );
    for pair in [&two, &other] {
        assert_eq!(pair.open(&asked), None, "another phone can read it");
    }

    all.answer(&session, &question).await;
    let ended = service.wait_for(1).await.remove(0);
    assert_eq!(one.open(&ended).unwrap()["body"], DONE);
    assert_eq!(asked.len(), ended.len(), "the size tells what it is about");
    for secret in [title.as_str().unwrap(), "ses_first", id(&session), "riley"] {
        assert!(!format!("{asked}{ended}").contains(secret), "{secret}");
    }

    // The next prompt isn't from that phone, so only the one that follows the session hears of it. The
    // answers of the service lead nowhere.
    place.asked.hold(true);
    let web = place.start("say: Hel|lo").await;
    two.always(&second, &copied(&web), true).await;
    place.asked.hold(false);
    assert!(two.is_for(&service.wait_for(1).await[0]));
    turn(place, &web, 0).await;
    two.always(&second, "ses_first", true).await;
    service.say(Says::Elsewhere);
    all.work(&session, "reject: No").await;
    let failed = service.wait_for(1).await.remove(0);
    let title = riley.json(&session).await["title"].clone();
    assert_eq!(
        two.open(&failed).unwrap(),
        shown(FAILED, &title, "ses_first", "failed")
    );
    assert_eq!(failed.len(), ended.len());
    service.say(Says::NoEnd);
    all.work(&web, "say: Again").await;
    let ended = service.wait_for(1).await.remove(0);
    let title = riley.json(&web).await["title"].clone();
    assert_eq!(
        two.open(&ended).unwrap(),
        shown(DONE, &title, &copied(&web), "succeeded")
    );
    service.say(Says::Status(202));

    // Someone who stops the agent, or answers at once, is there already.
    place.asked.hold(true);
    one.prompt(&first, &copied(&web)).await;
    place.prompt(&web, "say: Half|way").await;
    place.wait_for_state(&web, "working").await;
    done(riley.post(&format!("{web}/stop"), json!({})).await).await;
    place.wait_for_state(&web, "idle").await;
    place.asked.hold(false);
    two.always(&second, "ses_first", false).await;
    let quick = all.begin("ses_quick", prompt).await;
    two.always(&second, "ses_quick", true).await;
    let question = asks(place, &quick, 0).await;
    all.answer(&quick, &question).await;
    turn(place, &quick, 0).await;
    let ended = service.wait_for(1).await.remove(0);
    assert_eq!(two.open(&ended).unwrap()["body"], DONE);
    all.work(&session, "say: Unheard").await;
    service.stays_quiet(7).await;

    // What was for a stopped prompt isn't left for the next one. Its address is over by then.
    service.say(Says::Status(410));
    all.work(&web, "say: Last").await;
    let gone = service.wait_for(1).await.remove(0);
    assert!(two.is_for(&gone));
    let left = || place.home.database.count("phone_notifications");
    let deleted = async {
        while left().await != "2" {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(10), deleted).await.unwrap();
    service.say(Says::Status(202));
    all.work(&web, "say: Nobody hears").await;
    service.stays_quiet(3).await;
    // Until the app brings a new one.
    let two = Pair::with(&second).await;
    all.work(&web, "say: Heard").await;
    assert!(two.is_for(&service.wait_for(1).await[0]));
    let log = place.home.server.log();
    for pair in [&one, &two, &other] {
        assert!(!log.contains(&pair.sealed) && !log.contains(&pair.id));
    }
}

/// The service is away, so each of these is being tried again when it becomes of no use.
#[tokio::test]
async fn nothing_is_tried_again_once_it_is_of_no_use() {
    let all = Notified::new().await;
    let (place, service) = (&all.place, &all.service);
    let riley = &place.home.riley;
    let mut phones = Vec::new();
    for n in 0..4 {
        let (phone, pair) = all.phone(riley).await;
        pair.always(&phone, &format!("ses_{n}"), true).await;
        phones.push((phone, pair));
    }
    service.say(Says::Status(503));
    let answered = all.begin("ses_0", "shell: true\nsay: Done").await;
    let question = asks(place, &answered, 0).await;
    let mut sessions = Vec::new();
    for n in 1..4 {
        let session = all.begin(&format!("ses_{n}"), "say: Done").await;
        turn(place, &session, 0).await;
        sessions.push(session);
    }
    // All of them came once.
    let late = Instant::now() + Duration::from_secs(20);
    let mut heard = Vec::new();
    while !phones
        .iter()
        .all(|(_, pair)| heard.iter().any(|one: &String| pair.is_for(one)))
    {
        assert!(Instant::now() < late, "{heard:?}");
        sleep(Duration::from_millis(50)).await;
        heard.extend(service.heard());
    }

    // The phone of the question doesn't want to hear of anything else.
    phones[0].1.always(&phones[0].0, "ses_0", false).await;
    all.answer(&answered, &question).await;
    done(riley.delete(&sessions[0]).await).await;
    let sign_ins = riley.json("/sign-ins").await;
    let mut of_phones: Vec<_> = sign_ins.as_array().unwrap().iter().collect();
    of_phones.retain(|one| one["phone"] == true);
    of_phones.sort_by_key(|one| one["createdAt"].as_str().unwrap());
    let third = format!("/sign-ins/{}", of_phones[2]["id"].as_str().unwrap());
    done(riley.delete(&third).await).await;
    service.heard();
    // Longer than between any two of these tries.
    sleep(Duration::from_secs(25)).await;
    let heard = service.heard();
    assert!(!heard.is_empty(), "the last one isn't tried again");
    assert!(heard.iter().all(|one| phones[3].1.is_for(one)), "{heard:?}");

    // Then it arrives, once.
    service.say(Says::Status(202));
    let arrived = async {
        while service.heard().is_empty() {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(65), arrived).await.unwrap();
    service.say(Says::Status(503));
    all.work(&sessions[2], "say: More").await;
    service.wait_for(1).await;
    let off = json!({ "on": false });
    done(place.home.alex.patch("/phones/notifications", off).await).await;
    service.say(Says::Status(202));
    service.stays_quiet(12).await;
}

#[tokio::test]
async fn someone_who_used_a_phone_before_is_not_heard_there() {
    // With a new key, the app can't open what is for them.
    not_heard_after(async |old, phone| drop(old.taken_over(phone).await)).await;
}

/// The app still has the old key then, and would show the titles of someone else's sessions.
#[tokio::test]
async fn a_prompt_of_someone_else_is_enough_for_that() {
    not_heard_after(async |old, phone| old.prompt(phone, "ses_2").await).await;
}

async fn not_heard_after(taken_over: impl AsyncFn(&Pair, &Phone)) {
    let all = Notified::new().await;
    let (place, service) = (&all.place, &all.service);
    let riley = &place.home.riley;
    // Here, Riley is the one from before.
    let (before, old) = all.phone(riley).await;
    old.always(&before, "ses_1", true).await;
    service.say(Says::Status(503));
    let session = all.begin("ses_1", "say: Done").await;
    turn(place, &session, 0).await;
    assert!(old.open(&service.wait_for(1).await[0]).is_some());

    // This one is still being tried when Alex takes the phone.
    let phone = Phone::added(&place.home.server, &place.home.alex).await;
    taken_over(&old, &phone).await;
    service.heard();
    service.say(Says::Status(202));
    service.stays_quiet(12).await;
    all.work(&session, "say: Again").await;
    service.stays_quiet(3).await;
    assert_eq!(before.status().await, StatusCode::OK);
}

#[tokio::test]
async fn an_android_phone_hears_of_all_sessions_of_its_person() {
    let all = Notified::new().await;
    let (place, service) = (&all.place, &all.service);
    let server = &place.home.server;
    let [first, second] = [
        Phone::added(server, &place.home.riley).await,
        Phone::added(server, &place.home.riley).await,
    ];
    let alexs = Phone::added(server, &place.home.alex).await;
    let one = Pair::on_android(&first, "all").await;
    let two = Pair::on_android(&second, "attention").await;
    Pair::on_android(&alexs, "all").await;

    // Nobody named this session, and the prompt isn't from a phone.
    let session = place.start("shell: echo secret-words\nsay: Done").await;
    let question = asks(place, &session, 0).await;
    let asked = service.wait_for(2).await;
    let title = place.home.riley.json(&session).await["title"].clone();
    let mut last = 0;
    let mut check = |pair: &Pair, request: &str, body: &str| {
        let mut shown = pair.open(request).unwrap();
        // The app leaves out what is older than the last one that it showed for the session.
        let time = shown["time"].take().as_u64().unwrap();
        assert!(time > last, "{time} after {last}");
        last = time;
        let expected = json!({ "v": 1, "type": "swarm", "time": null, "title": title,
            "body": body, "sessionID": copied(&session) });
        assert_eq!(shown, expected);
    };
    for pair in [&one, &two] {
        assert!(asked.iter().any(|request| pair.is_for(request)));
    }
    let first_asked = asked.iter().find(|request| one.is_for(request)).unwrap();
    check(&one, first_asked, ASKS);
    all.answer(&session, &question).await;
    let ended = service.wait_for(1).await.remove(0);
    check(&one, &ended, DONE);
    assert_eq!(first_asked.len(), ended.len());

    // Neither hears of a session that it muted, also not of a question there.
    for (phone, pair) in [(&first, &one), (&second, &two)] {
        assert_eq!(pair.mute(phone, &copied(&session)).await, StatusCode::OK);
    }
    place.prompt(&session, "shell: true\nsay: Unheard").await;
    service.stays_quiet(8).await;
    let web = place.start("reject: No").await;
    turn(place, &web, 0).await;
    let failed = service.wait_for(1).await.remove(0);
    assert_eq!(one.open(&failed).unwrap()["body"], FAILED);

    // It is off while this one is being tried again.
    service.say(Says::Status(503));
    all.work(&web, "say: Again").await;
    service.wait_for(1).await;
    one.unregister(&first).await;
    service.heard();
    service.say(Says::Status(202));
    service.stays_quiet(12).await;
}

/// Otherwise a test that forgets the stand-in could reach the real service.
#[tokio::test]
async fn a_build_for_tests_ends_before_it_sends_anything_real() {
    let keeper = Keeper::start();
    let socket = keeper.socket();
    let mut place = Place::with_both("", &[], &[("SWARM_PHONES", &socket)]).await;
    let session = place.start("say: Hello").await;
    turn(&place, &session, 0).await;
    let phone = Phone::added(&place.home.server, &place.home.riley).await;
    let pair = Pair::with(&phone).await;
    pair.always(&phone, &copied(&session), true).await;
    place.prompt(&session, "say: Again").await;
    let ended = timeout(Duration::from_secs(60), place.home.server.process.wait());
    assert_eq!(ended.await.unwrap().unwrap().code(), Some(101));
    let line = "about to send a real notification";
    place.home.server.wait_for_line(line).await;
}

impl Notified {
    /// Starts a session whose agent writes until replies aren't held any more.
    async fn long(&self) -> String {
        let session = self.place.start("say: Half |way").await;
        being_written(&self.place, &session, "Half ").await;
        session
    }

    /// Has agents reach this at the same moment.
    async fn work_for(&self, sessions: &[&String], hours: i64) {
        let ids: Vec<_> = sessions
            .iter()
            .map(|one| format!("'{}'", id(one)))
            .collect();
        let set = format!(
            "UPDATE session_work SET seconds = {hours} * 3600 WHERE session_id IN ({})",
            ids.join(", ")
        );
        self.place.home.database.run(&set).await;
    }

    async fn left(&self) -> String {
        self.place.home.database.count("phones_to_tell").await
    }

    async fn wait_until_none_is_left(&self) {
        let none = async {
            while self.left().await != "0" {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(Duration::from_secs(10), none).await.unwrap();
    }
}

#[tokio::test]
async fn phones_hear_of_agents_that_work_for_hours() {
    let mut all = Notified::new().await;
    let server = &all.place.home.server;
    let (first, iphone) = all.phone(&all.place.home.riley).await;
    let [second, third] = [
        Phone::added(server, &all.place.home.riley).await,
        Phone::added(server, &all.place.home.riley).await,
    ];
    let android = Pair::on_android(&second, "all").await;
    // This one only wants to hear of questions, and Alex has no such session.
    Pair::on_android(&third, "attention").await;
    let alexs = Phone::added(server, &all.place.home.alex).await;
    Pair::on_android(&alexs, "all").await;
    all.place.asked.hold(true);
    let session = all.long().await;
    iphone.always(&first, &copied(&session), true).await;
    let named = |one: &Value| one["title"] != "";
    let title = all.place.home.riley.wait_for(&session, named).await["title"].clone();

    all.work_for(&[&session], 4).await;
    let told = all.service.wait_for(2).await;
    for pair in [&iphone, &android] {
        let own = told.iter().find(|one| pair.is_for(one)).unwrap();
        let shown = pair.open(own).unwrap();
        assert_eq!(shown["body"], "The agent has worked for 4 hours");
        assert_eq!(shown["title"], title);
        assert_eq!(shown["sessionID"], copied(&session));
        assert_eq!(own.len(), told[0].len());
    }
    // Once.
    all.service.stays_quiet(4).await;
    assert_eq!(all.left().await, "0");

    // A restart loses none that is still on its way, and repeats none.
    all.service.say(Says::Status(503));
    all.work_for(&[&session], 8).await;
    all.service.wait_for(2).await;
    assert_eq!(all.left().await, "2");
    all.place.home.server.process.kill().await.unwrap();
    all.service.say(Says::Status(202));
    all.service.heard();
    all.place.home.start_server_again().await;
    let told = all.service.wait_for(2).await;
    let own = told.iter().find(|one| iphone.is_for(one)).unwrap();
    let body = iphone.open(own).unwrap()["body"].clone();
    assert_eq!(body, "The agent has worked for 8 hours");
    all.wait_until_none_is_left().await;
    all.service.stays_quiet(4).await;

    // Neither does an agent that is done, and works again after its daemon ended.
    all.place.asked.hold(false);
    let ended = all.service.wait_for(2).await;
    let own = ended.iter().find(|one| iphone.is_for(one)).unwrap();
    assert_eq!(iphone.open(own).unwrap()["body"], DONE);
    docker(&["kill", &all.place.daemon().await]).await;
    all.place.asked.hold(true);
    let laptop = shared::Laptop::new(&all.place, &all.place.home.riley, "Laptop").await;
    all.place.wake(&laptop, &session, "say: Half |way").await;
    all.service.stays_quiet(4).await;
    assert_eq!(all.left().await, "0");

    // Several agents at once are one notification for each phone.
    let other = all.long().await;
    all.place.prompt(&session, "say: More").await;
    // The other one has worked longer, so it comes first. In one change, because the server looks every second.
    let both = format!(
        "UPDATE session_work SET told = 0, seconds = CASE session_id WHEN '{}' THEN 18000 ELSE 14400 END",
        id(&other)
    );
    all.place.home.database.run(&both).await;
    let told = all.service.wait_for(2).await;
    let shown = |pair: &Pair| {
        let own = told.iter().find(|one| pair.is_for(one)).unwrap();
        pair.open(own).unwrap()
    };
    // That phone only follows one of them.
    assert_eq!(shown(&iphone)["body"], "The agent has worked for 4 hours");
    assert_eq!(shown(&iphone)["sessionID"], copied(&session));
    assert_eq!(shown(&android)["body"], "2 agents have worked for 4 hours");
    assert_eq!(shown(&android)["sessionID"], copied(&other));
    all.service.stays_quiet(4).await;

    // Nobody hears of a session that they muted there.
    let muted = android.mute(&second, &copied(&session)).await;
    assert_eq!(muted, StatusCode::OK);
    all.service.say(Says::Status(503));
    all.work_for(&[&session, &other], 10).await;
    let told = all.service.wait_for(2).await;
    let own = told.iter().find(|one| android.is_for(one)).unwrap();
    let shown = android.open(own).unwrap();
    assert_eq!(shown["body"], "The agent has worked for 10 hours");
    assert_eq!(shown["sessionID"], copied(&other));

    // An administrator turns them off, also those that are still on their way.
    assert_eq!(all.left().await, "2");
    let off = json!({ "on": false });
    let turned = all.place.home.alex.patch("/phones/notifications", off);
    done(turned.await).await;
    assert_eq!(all.left().await, "0");
    all.service.say(Says::Status(202));
    all.service.heard();
    all.work_for(&[&session, &other], 15).await;
    let is_told = |one: &Value| one["workedHours"] == 15;
    all.place.home.riley.wait_for(&session, is_told).await;
    assert_eq!(all.left().await, "0");
    all.service.stays_quiet(12).await;
}

#[tokio::test]
async fn nothing_stays_of_what_a_phone_never_heard() {
    let all = Notified::new().await;
    let (place, service) = (&all.place, &all.service);
    let riley = &place.home.riley;
    let (phone, pair) = all.phone(riley).await;
    place.asked.hold(true);
    service.say(Says::Status(503));
    let session = all.long().await;
    pair.always(&phone, &copied(&session), true).await;
    let is_late = async |hours: i64| {
        service.heard();
        all.work_for(&[&session], hours).await;
        service.wait_for(1).await;
        assert_eq!(all.left().await, "1");
    };

    // Whoever writes to it is there already.
    is_late(4).await;
    place.prompt(&session, "say: More").await;
    assert_eq!(all.left().await, "0");
    service.say(Says::Status(202));
    service.heard();
    service.stays_quiet(12).await;

    service.say(Says::Status(503));
    is_late(4).await;
    let sign_ins = riley.json("/sign-ins").await;
    let mut sign_ins = sign_ins.as_array().unwrap().iter();
    let own = sign_ins.find(|one| one["phone"] == true).unwrap();
    let own = format!("/sign-ins/{}", own["id"].as_str().unwrap());
    done(riley.delete(&own).await).await;
    assert_eq!(all.left().await, "0");

    let (phone, pair) = all.phone(riley).await;
    pair.always(&phone, &copied(&session), true).await;
    is_late(8).await;
    done(riley.delete(&session).await).await;
    assert_eq!(all.left().await, "0");
}

#[tokio::test]
async fn a_phone_hears_of_long_work_once_the_service_is_back() {
    // It gives up after the first try, and the next look begins again.
    let all = Notified::with(&[("SWARM_TEST_NOTIFY_FOR", "1")]).await;
    let (phone, pair) = all.phone(&all.place.home.riley).await;
    all.place.asked.hold(true);
    all.service.say(Says::Status(503));
    let session = all.long().await;
    pair.always(&phone, &copied(&session), true).await;
    all.work_for(&[&session], 4).await;
    all.service.wait_for(3).await;
    assert_eq!(all.left().await, "1");
    all.service.say(Says::Status(202));
    all.wait_until_none_is_left().await;
    all.service.heard();
    all.service.stays_quiet(4).await;

    // After an hour, it's no news any more.
    all.service.say(Says::Status(503));
    all.work_for(&[&session], 8).await;
    all.service.wait_for(2).await;
    let old = "UPDATE phones_to_tell SET since = since - interval '61 minutes'";
    all.place.home.database.run(old).await;
    all.wait_until_none_is_left().await;
    all.service.heard();
    all.service.stays_quiet(4).await;
}
