mod support;

use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{
        Browser, PASSWORD, WRONG, add, add_machine, audit, choice, create_link, done, invite,
        person, refused, set_access, set_up,
    },
    worker::add_host,
};

/// Alex's server with Riley signed in, and a host offering two machines.
struct Home {
    database: TestDatabase,
    server: Server,
    alex: Browser,
    riley: Browser,
    riley_path: String,
    host: String,
    linux: String,
    windows: String,
}

impl Home {
    async fn new() -> Self {
        let (database, server, alex) = set_up().await;
        let (riley_path, riley) = invite(&server, &alex, "riley").await;
        let host = add_host(&alex, "Home server").await;
        let linux = add_machine(&alex, &host, "Linux containers", "linux").await;
        let windows = add_machine(&alex, &host, "Windows VMs", "windows").await;
        Self {
            database,
            server,
            alex,
            riley,
            riley_path,
            host,
            linux,
            windows,
        }
    }
}

fn id(path: &str) -> &str {
    path.rsplit('/').next().unwrap()
}

/// Whether someone can find and open a machine, given its settings path.
async fn sees(browser: &Browser, machine: &str) -> bool {
    let listed = browser
        .json("/machines")
        .await
        .to_string()
        .contains(id(machine));
    let opened = browser.get(&format!("/machines/{}", id(machine))).await;
    let expected = if listed {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    assert_eq!(opened.status(), expected);
    listed
}

#[tokio::test]
async fn direct_and_group_access_combine() {
    let home = Home::new().await;
    let (alex, riley, linux) = (&home.alex, &home.riley, &home.linux);
    let family = add(alex, "/groups", json!({ "name": "Family" })).await;
    let membership = format!("{family}/members/{}", id(&home.riley_path));
    done(alex.put(&membership).await).await;

    assert!(!sees(riley, linux).await);
    // Alex manages the machine but wasn't given access to it.
    assert!(!sees(alex, linux).await);

    set_access(alex, linux, &home.riley_path, true).await;
    set_access(alex, linux, &family, true).await;
    assert!(sees(riley, linux).await);
    assert!(!sees(alex, linux).await);
    // Each of them has a machine the other can't see.
    let me = person(alex, "alex").await;
    set_access(alex, &home.windows, &me, true).await;
    assert!(sees(alex, &home.windows).await && !sees(riley, &home.windows).await);
    assert!(!sees(alex, linux).await && sees(riley, linux).await);
    set_access(alex, &home.windows, &me, false).await;

    // Either one is enough. Neither needs a new sign-in to take effect.
    set_access(alex, linux, &home.riley_path, false).await;
    assert!(sees(riley, linux).await);
    done(alex.delete(&membership).await).await;
    assert!(!sees(riley, linux).await);
    set_access(alex, linux, &home.riley_path, true).await;
    assert!(sees(riley, linux).await);
    done(alex.put(&membership).await).await;
    set_access(alex, linux, &home.riley_path, false).await;
    assert!(sees(riley, linux).await);
    done(alex.delete(&family).await).await;
    assert!(!sees(riley, linux).await);

    let events = audit(alex).await;
    let added = events
        .iter()
        .position(|event| event[1] == "Added a group")
        .unwrap();
    let machine = "Machine Linux containers";
    let expected = [
        ["alex", "Added a group", "Family", ""],
        ["alex", "Added someone to a group", "riley", "Group Family"],
        ["alex", "Gave access to a machine", "riley", machine],
        ["alex", "Gave access to a machine", "Group Family", machine],
        [
            "alex",
            "Gave access to a machine",
            "alex",
            "Machine Windows VMs",
        ],
        [
            "alex",
            "Removed access to a machine",
            "alex",
            "Machine Windows VMs",
        ],
        ["alex", "Removed access to a machine", "riley", machine],
        [
            "alex",
            "Removed someone from a group",
            "riley",
            "Group Family",
        ],
        ["alex", "Gave access to a machine", "riley", machine],
        ["alex", "Added someone to a group", "riley", "Group Family"],
        ["alex", "Removed access to a machine", "riley", machine],
        [
            "alex",
            "Removed a group",
            "Family",
            "Members: riley. Machines: Linux containers",
        ],
    ];
    assert_eq!(events[added..], expected);
}

#[tokio::test]
async fn hidden_machines_look_like_missing_ones() {
    let home = Home::new().await;
    let mut answers = Vec::new();
    for id in [
        id(&home.linux),
        "00000000-0000-4000-8000-000000000000",
        "nonsense",
    ] {
        let response = home.riley.get(&format!("/machines/{id}")).await;
        let mut headers = response.headers().clone();
        headers.remove("date");
        answers.push((response.status(), headers, response.text().await.unwrap()));
    }
    assert_eq!(answers[0].0, StatusCode::NOT_FOUND);
    assert!(answers.iter().all(|answer| *answer == answers[0]));

    let stranger = Browser::new(&home.server, "");
    let path = format!("/machines/{}", id(&home.linux));
    refused(stranger.get(&path).await, StatusCode::UNAUTHORIZED).await;
}

#[tokio::test]
async fn sign_in_links_work_once_and_can_be_replaced_or_canceled() {
    let (database, server, alex) = set_up().await;
    let person = add(&alex, "/people", json!({ "username": "Riley" })).await;
    let riley = Browser::new(&server, "");
    // Nobody can sign in before choosing a password.
    refused(riley.sign_in("riley", "").await, StatusCode::UNAUTHORIZED).await;

    let works = async |link: &str| riley.get(link).await.status() == StatusCode::OK;
    let replaced = create_link(&alex, &person).await;
    let canceled = create_link(&alex, &person).await;
    assert!(!works(&replaced).await && works(&canceled).await);
    done(alex.delete(&format!("{person}/link")).await).await;
    assert!(!works(&canceled).await);
    let expired = create_link(&alex, &person).await;
    database
        .run("UPDATE setup_links SET expires_at = now()")
        .await;
    assert!(!works(&expired).await);

    let link = create_link(&alex, &person).await;
    assert_eq!(riley.json(&link).await["username"], "riley");
    let short = riley.post(&link, choice("", "too short")).await;
    refused(short, StatusCode::UNPROCESSABLE_ENTITY).await;
    // The username that is sent can't redirect the link to someone else.
    done(riley.post(&link, choice("alex", PASSWORD)).await).await;
    assert_eq!(riley.json("/status").await["user"]["username"], "riley");
    assert!(!works(&link).await);
    refused(
        riley.post(&link, choice("", WRONG)).await,
        StatusCode::NOT_FOUND,
    )
    .await;

    // A new link replaces a forgotten password and ends earlier sign-ins.
    let link = create_link(&alex, &person).await;
    assert!(riley.is_signed_in().await);
    let phone = Browser::new(&server, "");
    done(phone.post(&link, choice("", WRONG)).await).await;
    assert!(!riley.is_signed_in().await);
    refused(
        riley.sign_in("riley", PASSWORD).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;

    let events = audit(&alex).await;
    let about_links = events.iter().filter(|event| event[1].contains("link"));
    assert_eq!(about_links.count(), 6);
    assert!(!server.output().contains(id(&link)));
}

#[tokio::test]
async fn old_password_cannot_slip_in_during_a_reset() {
    let (_database, server, alex) = set_up().await;
    let (riley_path, _riley) = invite(&server, &alex, "riley").await;
    for (old, new) in [(PASSWORD, WRONG), (WRONG, PASSWORD), (PASSWORD, WRONG)] {
        let link = create_link(&alex, &riley_path).await;
        let mut thieves = tokio::task::JoinSet::new();
        for delay in 0..4 {
            let thief = Browser::new(&server, "");
            thieves.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay * 15)).await;
                thief.sign_in("riley", old).await;
                thief
            });
        }
        let phone = Browser::new(&server, "");
        done(phone.post(&link, choice("", new)).await).await;
        for thief in thieves.join_all().await {
            assert!(!thief.is_signed_in().await);
        }
    }
}

#[tokio::test]
async fn links_survive_a_server_restart() {
    let (database, server, alex) = set_up().await;
    let person = add(&alex, "/people", json!({ "username": "riley" })).await;
    let link = create_link(&alex, &person).await;
    server.stop().await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let riley = Browser::new(&server, "");
    done(riley.post(&link, choice("", PASSWORD)).await).await;
}

#[tokio::test]
async fn last_administrator_stays() {
    let (database, server, alex) = set_up().await;
    let me = person(&alex, "alex").await;
    let role = |administrator: bool| json!({ "administrator": administrator });
    let kept = async |response| {
        let reason = refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(reason.contains("only administrator"));
    };
    kept(alex.patch(&me, role(false)).await).await;
    kept(alex.delete(&me).await).await;

    // An administrator who can't sign in yet doesn't count.
    let sam = add(&alex, "/people", json!({ "username": "sam" })).await;
    done(alex.patch(&sam, role(true)).await).await;
    kept(alex.delete(&me).await).await;

    // Two administrators leaving at once can't both succeed.
    let (riley_path, riley) = invite(&server, &alex, "riley").await;
    done(alex.patch(&riley_path, role(true)).await).await;
    let (one, two) = tokio::join!(
        alex.patch(&me, role(false)),
        riley.patch(&riley_path, role(false))
    );
    let mut statuses = [one.status().as_u16(), two.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [204, 422]);
    let left = "users WHERE administrator AND password_hash IS NOT NULL";
    assert_eq!(database.count(left).await, "1");
}

#[tokio::test]
async fn removing_someone_ends_their_sign_ins_and_access() {
    let home = Home::new().await;
    set_access(&home.alex, &home.linux, &home.riley_path, true).await;
    assert!(home.riley.is_signed_in().await);
    done(home.alex.delete(&home.riley_path).await).await;
    let removed = audit(&home.alex).await.pop().unwrap();
    assert_eq!(
        removed,
        [
            "alex",
            "Removed a person",
            "riley",
            "Machines: Linux containers"
        ]
    );
    assert!(!home.riley.is_signed_in().await);
    let back = home.riley.sign_in("riley", PASSWORD).await;
    refused(back, StatusCode::UNAUTHORIZED).await;
    assert_eq!(home.database.count("runner_grants").await, "0");
    // Giving access to someone who no longer exists does nothing.
    set_access(&home.alex, &home.linux, &home.riley_path, true).await;
    assert_eq!(home.database.count("runner_grants").await, "0");
}

#[tokio::test]
async fn ordinary_users_cannot_manage_anyone() {
    let home = Home::new().await;
    let me = person(&home.alex, "alex").await;
    let group = add(&home.alex, "/groups", json!({ "name": "Family" })).await;
    let riley = id(&home.riley_path);
    let before = home.database.count("audit_events").await;
    for (method, path) in [
        (Method::GET, "/audit".to_owned()),
        (Method::GET, "/people".into()),
        (Method::POST, "/people".into()),
        (Method::GET, me.clone()),
        (Method::DELETE, me.clone()),
        (Method::POST, format!("{me}/link")),
        (Method::DELETE, format!("{me}/link")),
        (Method::PATCH, home.riley_path.clone()),
        (Method::GET, "/groups".into()),
        (Method::POST, "/groups".into()),
        (Method::GET, group.clone()),
        (Method::PATCH, group.clone()),
        (Method::DELETE, group.clone()),
        (Method::PUT, format!("{group}/members/{riley}")),
        (Method::DELETE, format!("{group}/members/{riley}")),
        (Method::PUT, format!("{}/access/person-{riley}", home.linux)),
        (
            Method::DELETE,
            format!("{}/access/person-{riley}", home.linux),
        ),
    ] {
        let body = json!({ "name": "Mine", "username": "mine", "administrator": true });
        let response = home.riley.send(method, &path, body).await;
        refused(response, StatusCode::FORBIDDEN).await;
    }
    assert_eq!(home.database.count("audit_events").await, before);
    let sign_ins = home.riley.json("/sign-ins").await;
    assert_eq!(sign_ins.as_array().unwrap().len(), 1);
    assert!(!sign_ins.to_string().contains("Alex's laptop"));
    let _: Value = home.riley.json("/status").await;
}

/// People sign in to an AI plan once for each host, so they hear which of their machines share one,
/// but nothing about the host or about machines of others.
#[tokio::test]
async fn people_hear_which_of_their_machines_share_a_computer() {
    let home = Home::new().await;
    let (alex, riley) = (&home.alex, &home.riley);
    let other = add_host(alex, "Rack in the cellar").await;
    let garage = add_machine(alex, &other, "Garage server", "linux").await;
    // Riley has these, and Alex also the one that comes first by its name.
    let me = person(alex, "alex").await;
    for machine in [&home.windows, &garage] {
        set_access(alex, machine, &home.riley_path, true).await;
        set_access(alex, machine, &me, true).await;
    }
    set_access(alex, &home.linux, &me, true).await;

    let computers = async |of: &Browser| {
        let machines = of.json("/machines").await;
        let text = machines.to_string();
        for host in [&home.host, &other] {
            assert!(!text.contains(id(host)), "{text}");
        }
        assert!(!text.contains("cellar"), "{text}");
        let all: Vec<_> = machines.as_array().unwrap().clone();
        for one in &all {
            let path = format!("/machines/{}", one["id"].as_str().unwrap());
            assert_eq!(of.json(&path).await["computer"], one["computer"]);
        }
        let computer = |one: &Value| one["computer"].as_str().unwrap().to_owned();
        all.iter().map(computer).collect::<Vec<_>>()
    };
    let [garage, linux, windows] = [&garage, &home.linux, &home.windows].map(|path| id(path));
    assert_eq!(computers(alex).await, [garage, linux, linux]);
    assert_eq!(computers(riley).await, [garage, windows]);
}
