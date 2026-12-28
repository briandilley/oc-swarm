//! What a phone needs to get notifications, and who can turn them off. `sessions/notifications.rs`
//! has what is sent.

use super::{
    support::notify::{Pair, REAL},
    *,
};

const SWITCH: &str = "/phones/notifications";

async fn saved(swarm: &Swarm) -> String {
    swarm.database.count("phone_notifications").await
}

/// Whether the app would say that this computer has notifications.
async fn offered(phone: &Phone) -> bool {
    let all = phone.json("/api/plugin").await;
    let mut all = all["data"].as_array().unwrap().iter();
    all.any(|one| one["id"] == "opencode-notify-callback" && one["state"]["status"] == "active")
}

async fn turn(swarm: &Swarm, on: bool) {
    done(swarm.alex.patch(SWITCH, json!({ "on": on })).await).await;
}

#[tokio::test]
async fn a_phone_can_only_name_the_real_service() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let pair = Pair::new();
    let long = "a".repeat(1025);
    let mut wrong = vec![json!({}), json!("x"), Value::Null];
    for address in [
        "https://example.com/v2/notify/x",
        "https://opencode-notify-relay.anomalyco.workers.dev.example.com/v2/notify/x",
        "https://opencode-notify-relay.anomalyco.workers.dev:444/v2/notify/x",
        "https://a@opencode-notify-relay.anomalyco.workers.dev/v2/notify/x",
        "http://opencode-notify-relay.anomalyco.workers.dev/v2/notify/x",
        "https://opencode-notify-relay.anomalyco.workers.dev/v1/notify/x",
        REAL,
        &format!("{REAL}../register"),
        &format!("{REAL}a/b"),
        &format!("{REAL}a?b"),
        &format!("{REAL}a%2fb"),
        &format!("{REAL}{long}"),
    ] {
        let mut one = pair.wanted();
        one["callbackURL"] = address.into();
        wrong.push(one);
    }
    let not_on_the_curve = BASE64_STANDARD.encode([4; 65]);
    for (field, value) in [
        ("ref", "x".to_owned()),
        ("ref", pair.id.to_uppercase()),
        ("publicKey", String::new()),
        ("publicKey", BASE64_STANDARD.encode([4; 33])),
        ("publicKey", not_on_the_curve),
    ] {
        let mut one = pair.wanted();
        one[field] = value.into();
        wrong.push(one);
    }
    for one in wrong {
        let status = pair.ask(&phone, &one).await.status();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{one}");
    }
    assert_eq!(saved(&swarm).await, "0");

    let mut nobody = phone.clone();
    nobody.token = "9999999999.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into();
    let status = pair.ask(&nobody, &pair.wanted()).await.status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // The server does all of it, so no OpenCode learns of it.
    Pair::with(&phone).await;
    assert_eq!(saved(&swarm).await, "1");
    assert_eq!(swarm.keeper.heard(), []);
}

#[tokio::test]
async fn an_administrator_can_turn_notifications_off_for_everyone() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let alexs = Phone::added(&swarm.server, &swarm.alex).await;
    assert_eq!(swarm.alex.json(SWITCH).await, json!({ "on": true }));
    assert!(offered(&phone).await);
    let pairs = [Pair::with(&phone).await, Pair::with(&alexs).await];
    let notified = async || {
        let all = swarm.riley.json("/sign-ins").await;
        let all = all.as_array().unwrap().iter();
        let all = all.map(|one| (one["phone"] == true, one["notified"] == true));
        all.collect::<BTreeSet<_>>()
    };
    assert_eq!(notified().await, [(false, false), (true, true)].into());

    let forbidden = StatusCode::FORBIDDEN;
    refused(swarm.riley.get(SWITCH).await, forbidden).await;
    let off = json!({ "on": false });
    refused(swarm.riley.patch(SWITCH, off).await, forbidden).await;
    assert_eq!(saved(&swarm).await, "2");

    // What someone could read in the database or a backup is of no use to them.
    let kept = "SELECT string_agg(encode(secret, 'escape'), ' ') FROM phone_notifications";
    let kept = swarm.database.text(kept).await;
    for pair in &pairs {
        assert!(!kept.contains(&pair.sealed) && !kept.contains(&pair.id));
    }

    turn(&swarm, false).await;
    // Nothing changes, so nothing is noted.
    turn(&swarm, false).await;
    assert_eq!(saved(&swarm).await, "0");
    assert!(!offered(&phone).await);
    assert_eq!(notified().await, [(false, false), (true, false)].into());
    let pair = Pair::new();
    let status = pair.ask(&phone, &pair.wanted()).await.status();
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(saved(&swarm).await, "0");
    turn(&swarm, true).await;
    Pair::with(&phone).await;
    let noted = audit(&swarm.alex).await;
    let noted: Vec<_> = noted.iter().rev().take(2).map(|one| &one[..2]).collect();
    assert_eq!(
        noted,
        [
            ["alex", "Turned on notifications on phones"],
            ["alex", "Turned off notifications on phones"]
        ]
    );
}

#[tokio::test]
async fn what_a_phone_needs_ends_with_its_sign_in() {
    let mut swarm = Swarm::new().await;
    let mut phones = Vec::new();
    for by in [&swarm.riley, &swarm.riley, &swarm.alex] {
        let phone = Phone::added(&swarm.server, by).await;
        let pair = Pair::with(&phone).await;
        // The app shows this as it is here, because its OpenCode doesn't know it.
        pair.always(&phone, "ses_1", true).await;
        phones.push((phone, pair));
    }
    assert_eq!(saved(&swarm).await, "3");
    let one = json!({ "data": { "id": "ses_1", "time": { "updated": 1 } } });
    swarm.keeper.answer("/api/session/ses_1", one);
    let (phone, pair) = &phones[0];
    let always = async || {
        let shown = phone.json("/api/session/ses_1").await;
        shown["data"]["metadata"]["notification"].clone()
    };
    assert_eq!(always().await, json!({ "always": true }));
    pair.always(phone, "ses_1", false).await;
    assert_eq!(always().await, Value::Null);
    let other = phones[1].0.json("/api/session/ses_1").await;
    let other = &other["data"]["metadata"]["notification"]["always"];
    assert_eq!(other, true, "one phone changed what another one hears");

    let sign_ins = swarm.riley.json("/sign-ins").await;
    let mut all = sign_ins.as_array().unwrap().iter();
    let first = all.find(|one| one["phone"] == true).unwrap();
    let first = format!("/sign-ins/{}", first["id"].as_str().unwrap());
    done(swarm.riley.delete(&first).await).await;
    assert_eq!(saved(&swarm).await, "2");
    let riley = person(&swarm.alex, "riley").await;
    done(swarm.alex.delete(&riley).await).await;
    assert_eq!(saved(&swarm).await, "1");
    // Nobody's phone works after a restore, and nothing is sent before someone opens the server.
    swarm.server.process.kill().await.unwrap();
    swarm.database.finish_restore().await;
    assert_eq!(saved(&swarm).await, "0");
    assert_eq!(swarm.database.count("phone_sessions").await, "0");
}

/// The app has one ID for all who use the swarm on it, and can only open what is for the last one.
#[tokio::test]
async fn whoever_uses_a_phone_last_gets_its_notifications() {
    let swarm = Swarm::new().await;
    let alexs = Phone::added(&swarm.server, &swarm.alex).await;
    let other = Phone::added(&swarm.server, &swarm.alex).await;
    let pair = Pair::with(&alexs).await;
    Pair::with(&other).await;
    // The app does this every day.
    let pair = pair.taken_over(&alexs).await;
    assert_eq!(saved(&swarm).await, "2");

    let rileys = Phone::added(&swarm.server, &swarm.riley).await;
    let pair = pair.taken_over(&rileys).await;
    let whose = "SELECT string_agg(username, ' ' ORDER BY username) FROM phone_notifications
         JOIN sign_ins i ON i.id = sign_in_id JOIN users u ON u.id = user_id";
    assert_eq!(swarm.database.text(whose).await, "alex riley");
    // Only that ended. Alex isn't signed out.
    assert_eq!(alexs.status().await, StatusCode::OK);

    // At the same moment, one of them is the last.
    let wanted = pair.wanted();
    let both = tokio::join!(pair.ask(&alexs, &wanted), pair.ask(&rileys, &wanted));
    assert_eq!(
        (both.0.status(), both.1.status()),
        (StatusCode::OK, StatusCode::OK)
    );
    assert_eq!(saved(&swarm).await, "2");
}

/// The app may only agree on a new key a day later, and could open what is for Alex until then.
#[tokio::test]
async fn the_first_wish_of_someone_else_on_a_phone_ends_what_was_before() {
    let swarm = Swarm::new().await;
    let rileys = Phone::added(&swarm.server, &swarm.riley).await;
    let own = Pair::with(&Phone::added(&swarm.server, &swarm.riley).await).await;
    for always in [false, true] {
        let alexs = Phone::added(&swarm.server, &swarm.alex).await;
        let pair = Pair::with(&alexs).await;
        // Alex's own wishes change nothing, and neither does one that names another address.
        pair.prompt(&alexs, "ses_1").await;
        pair.always(&alexs, "ses_1", true).await;
        pair.always(&rileys, "ses_1", false).await;
        Pair::new().prompt(&rileys, "ses_1").await;
        assert_eq!(saved(&swarm).await, "2");
        if always {
            pair.always(&rileys, "ses_1", true).await;
        } else {
            pair.prompt(&rileys, "ses_1").await;
        }
        assert_eq!(saved(&swarm).await, "1", "always: {always}");
        assert_eq!(alexs.status().await, StatusCode::OK);
    }
    // Riley's other phone goes on.
    let left = "SELECT encode(address, 'hex') FROM phone_notifications";
    let expected = format!("SELECT encode(sha256('{}'), 'hex')", own.sealed);
    let expected = swarm.database.text(&expected).await;
    assert_eq!(swarm.database.text(left).await, expected);
}

#[tokio::test]
async fn an_android_phone_says_itself_what_it_wants_to_hear() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let other = Phone::added(&swarm.server, &swarm.riley).await;
    let shown = async |phone: &Phone| {
        let shown = phone.json("/api/experimental/push").await;
        shown["data"]["devices"].clone()
    };
    let mut pair = Pair::new();
    assert_eq!(shown(&phone).await, json!([]));
    assert_eq!(pair.mute(&phone, "ses_1").await, StatusCode::NOT_FOUND);
    for (field, value) in [
        ("callbackURL", json!("https://example.com/v2/notify/x")),
        ("publicKey", json!("x")),
        ("platform", json!("ios")),
        ("settings", json!({ "default": "none" })),
        ("settings", Value::Null),
    ] {
        let mut wanted = pair.wanted_on_android("all");
        wanted[field] = value;
        let status = pair.ask_on_android(&phone, &wanted).await.status();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wanted}");
    }
    assert_eq!(saved(&swarm).await, "0");

    pair.register(&phone, "all").await;
    assert_eq!(pair.mute(&phone, "ses_1").await, StatusCode::OK);
    assert_eq!(pair.mute(&phone, "ses_1").await, StatusCode::OK);
    assert_eq!(pair.mute(&phone, "ses_2").await, StatusCode::OK);
    pair.unmute(&phone, "ses_2").await;
    // What is muted stays so, as the app expects.
    pair.register(&phone, "attention").await;
    let expected = json!([{ "id": pair.id, "platform": "android", "paused": false,
        "settings": { "default": "attention" }, "sessions": { "ses_1": { "level": "none" } } }]);
    assert_eq!(shown(&phone).await, expected);
    // Another phone neither sees nor changes that, not even with the ID.
    assert_eq!(shown(&other).await, json!([]));
    assert_eq!(pair.mute(&other, "ses_3").await, StatusCode::NOT_FOUND);
    pair.unmute(&other, "ses_1").await;
    Pair::new().unregister(&phone).await;
    assert_eq!(shown(&phone).await, expected);

    // Alex uses the swarm on the same phone after Riley.
    let alexs = Phone::added(&swarm.server, &swarm.alex).await;
    pair.register(&alexs, "all").await;
    assert_eq!(shown(&phone).await, json!([]));
    assert_eq!(shown(&alexs).await[0]["sessions"], json!({}));
    // Riley turns them off there. That counts for the phone, whoever used it last.
    pair.unregister(&phone).await;
    assert_eq!(saved(&swarm).await, "0");

    pair.register(&phone, "all").await;
    turn(&swarm, false).await;
    let status = phone.get("/api/experimental/push").await.status();
    assert_eq!(status, StatusCode::NOT_FOUND);
    let wanted = pair.wanted_on_android("all");
    let status = pair.ask_on_android(&phone, &wanted).await.status();
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The server does all of it, so no OpenCode learns of it.
    assert_eq!(swarm.keeper.heard(), []);
    // Nobody was signed out by any of this.
    for phone in [&phone, &other, &alexs] {
        assert_eq!(phone.status().await, StatusCode::OK);
    }
}
