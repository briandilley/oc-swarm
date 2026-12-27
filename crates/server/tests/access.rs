mod support;

use reqwest::StatusCode;
use support::{
    Server, TestDatabase,
    browser::{
        Browser, PASSWORD, WRONG, audit, create_link, find_link, invite, redirect, set_up,
        setup_form,
    },
    worker::add_host,
};

/// Alex's server with Riley signed in, and a host offering two machines.
struct Home {
    database: TestDatabase,
    server: Server,
    alex: Browser,
    riley: Browser,
    linux: Machine,
    windows: Machine,
}

struct Machine {
    settings: String,
    page: String,
    api: String,
}

impl Home {
    async fn new() -> Self {
        let (database, server, alex) = set_up().await;
        let riley = invite(&server, &alex, "riley").await;
        let host = add_host(&alex, "Home server").await;
        let linux = Machine::add(&alex, &host, "Linux containers", "linux").await;
        let windows = Machine::add(&alex, &host, "Windows VMs", "windows").await;
        Self {
            database,
            server,
            alex,
            riley,
            linux,
            windows,
        }
    }

    async fn id(&self, table: &str, column: &str, name: &str) -> String {
        let query = format!("SELECT id::text FROM {table} WHERE {column} = '{name}'");
        self.database.text(&query).await
    }

    async fn set_grant(&self, machine: &Machine, holder: &str, granted: bool) {
        let granted = granted.to_string();
        let form = [("holder", holder), ("granted", &granted)];
        let path = format!("{}/access", machine.settings);
        assert_eq!(
            redirect(&self.alex.post(&path, &form).await),
            machine.settings
        );
    }
}

impl Machine {
    async fn add(alex: &Browser, host: &str, name: &str, system: &str) -> Self {
        let form = [("name", name), ("system", system)];
        alex.post(&format!("{host}/machines"), &form).await;
        let settings = find_link(alex, host, name).await;
        let id = settings.rsplit('/').next().unwrap();
        Self {
            page: format!("/machines/{id}"),
            api: format!("/api/machines/{id}"),
            settings,
        }
    }
}

async fn sees(browser: &Browser, machine: &Machine) -> bool {
    let id = machine.page.rsplit('/').next().unwrap();
    let listed = browser.text("/").await.contains(id);
    let page = browser.get(&machine.page).await.status();
    let api = browser.get(&machine.api).await.status();
    let api_listed = browser.text("/api/machines").await.contains(id);
    let expected = if listed {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    assert_eq!((page, api, api_listed), (expected, expected, listed));
    listed
}

#[tokio::test]
async fn direct_and_group_access_combine() {
    let home = Home::new().await;
    let (alex, riley) = (&home.alex, &home.riley);
    let group = redirect(&alex.post("/groups", &[("name", "Family")]).await).to_owned();
    let member = async |member: &str| {
        let form = [("username", "riley"), ("member", member)];
        alex.post(&format!("{group}/members"), &form).await;
    };
    member("true").await;
    let person = format!("person-{}", home.id("users", "username", "riley").await);
    let family = format!("group-{}", home.id("groups", "name", "Family").await);

    assert!(!sees(riley, &home.linux).await);
    // Alex manages the machine but wasn't given access to it.
    assert!(!sees(alex, &home.linux).await);

    home.set_grant(&home.linux, &person, true).await;
    home.set_grant(&home.linux, &family, true).await;
    assert!(sees(riley, &home.linux).await);
    assert!(!sees(riley, &home.windows).await);
    assert!(!sees(alex, &home.linux).await);

    // Either one is enough. Neither needs a new sign-in to take effect.
    home.set_grant(&home.linux, &person, false).await;
    assert!(sees(riley, &home.linux).await);
    member("false").await;
    assert!(!sees(riley, &home.linux).await);
    home.set_grant(&home.linux, &person, true).await;
    assert!(sees(riley, &home.linux).await);
    member("true").await;
    home.set_grant(&home.linux, &person, false).await;
    assert!(sees(riley, &home.linux).await);
    alex.post(&format!("{group}/remove"), &[]).await;
    assert!(!sees(riley, &home.linux).await);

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
        ["alex", "Removed a group", "Family", ""],
    ];
    assert_eq!(events[added..], expected);
}

#[tokio::test]
async fn hidden_machines_look_like_missing_ones() {
    let home = Home::new().await;
    let missing = "00000000-0000-4000-8000-000000000000";
    for (real, kind) in [
        (&home.linux.page, "/machines/"),
        (&home.linux.api, "/api/machines/"),
    ] {
        let mut answers = Vec::new();
        for path in [real.clone(), format!("{kind}{missing}")] {
            let response = home.riley.get(&path).await;
            let mut headers = response.headers().clone();
            headers.remove("date");
            answers.push((response.status(), headers, response.text().await.unwrap()));
        }
        assert_eq!(answers[0].0, StatusCode::NOT_FOUND);
        assert_eq!(answers[0], answers[1]);
    }
    let stranger = Browser::new(&home.server, "");
    let response = stranger.get(&home.linux.api).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn sign_in_links_work_once_and_can_be_replaced_or_canceled() {
    let (database, server, alex) = set_up().await;
    let person = redirect(&alex.post("/people", &[("username", "Riley")]).await).to_owned();
    let riley = Browser::new(&server, "");
    // Nobody can sign in before choosing a password.
    let early = riley.sign_in("riley", "").await;
    assert_eq!(early.status(), StatusCode::UNAUTHORIZED);

    let works = async |link: &str| riley.get(link).await.status() == StatusCode::OK;
    let replaced = create_link(&alex, &person).await;
    let canceled = create_link(&alex, &person).await;
    assert!(!works(&replaced).await && works(&canceled).await);
    alex.post(&format!("{person}/link/cancel"), &[]).await;
    assert!(!works(&canceled).await);
    let expired = create_link(&alex, &person).await;
    database
        .run("UPDATE setup_links SET expires_at = now()")
        .await;
    assert!(!works(&expired).await);

    let link = create_link(&alex, &person).await;
    // The username in the form can't redirect the link to someone else.
    let done = riley.post(&link, &setup_form("alex", PASSWORD)).await;
    assert_eq!(redirect(&done), "/");
    assert!(riley.text("/").await.contains("riley"));
    assert!(!works(&link).await);
    let again = riley.post(&link, &setup_form("riley", WRONG)).await;
    assert_eq!(again.status(), StatusCode::NOT_FOUND);

    // A new link replaces a forgotten password and ends earlier sign-ins.
    let link = create_link(&alex, &person).await;
    assert!(riley.is_signed_in().await);
    let phone = Browser::new(&server, "");
    let done = phone.post(&link, &setup_form("riley", WRONG)).await;
    assert_eq!(redirect(&done), "/");
    assert!(!riley.is_signed_in().await);
    let old = riley.sign_in("riley", PASSWORD).await;
    assert_eq!(old.status(), StatusCode::UNAUTHORIZED);

    let events = audit(&alex).await;
    let about_links = events.iter().filter(|event| event[1].contains("link"));
    assert_eq!(about_links.count(), 6);
    assert!(!server.output().contains(link.rsplit('/').next().unwrap()));
}

#[tokio::test]
async fn links_survive_a_server_restart() {
    let (database, server, alex) = set_up().await;
    let person = redirect(&alex.post("/people", &[("username", "riley")]).await).to_owned();
    let link = create_link(&alex, &person).await;
    server.stop().await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let riley = Browser::new(&server, "");
    let done = riley.post(&link, &setup_form("riley", PASSWORD)).await;
    assert_eq!(redirect(&done), "/");
}

#[tokio::test]
async fn last_administrator_stays() {
    let (database, server, alex) = set_up().await;
    let page = find_link(&alex, "/people", "alex").await;
    let role = format!("{page}/administrator");
    let remove = format!("{page}/remove");
    let refused = async |response: reqwest::Response| {
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            response
                .text()
                .await
                .unwrap()
                .contains("only administrator")
        );
    };
    refused(alex.post(&role, &[("administrator", "false")]).await).await;
    refused(alex.post(&remove, &[]).await).await;

    // An administrator who can't sign in yet doesn't count.
    let invited = redirect(&alex.post("/people", &[("username", "sam")]).await).to_owned();
    let promote = [("administrator", "true")];
    alex.post(&format!("{invited}/administrator"), &promote)
        .await;
    refused(alex.post(&remove, &[]).await).await;

    // Two administrators leaving at once can't both succeed.
    let riley = invite(&server, &alex, "riley").await;
    let riley_page = find_link(&alex, "/people", "riley").await;
    let riley_role = format!("{riley_page}/administrator");
    alex.post(&riley_role, &promote).await;
    let demote = [("administrator", "false")];
    let (one, two) = tokio::join!(alex.post(&role, &demote), riley.post(&riley_role, &demote));
    let mut statuses = [one.status().as_u16(), two.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [303, 422]);
    assert_eq!(
        database
            .count("users WHERE administrator AND password_hash IS NOT NULL")
            .await,
        "1"
    );
}

#[tokio::test]
async fn removing_someone_ends_their_sign_ins_and_access() {
    let home = Home::new().await;
    let person = format!("person-{}", home.id("users", "username", "riley").await);
    home.set_grant(&home.linux, &person, true).await;
    let page = find_link(&home.alex, "/people", "riley").await;
    assert!(home.riley.is_signed_in().await);
    home.alex.post(&format!("{page}/remove"), &[]).await;
    assert!(!home.riley.is_signed_in().await);
    let back = home.riley.sign_in("riley", PASSWORD).await;
    assert_eq!(back.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(home.database.count("runner_grants").await, "0");
    // Giving access to someone who no longer exists does nothing.
    home.set_grant(&home.linux, &person, true).await;
    assert_eq!(home.database.count("runner_grants").await, "0");
}

#[tokio::test]
async fn ordinary_users_cannot_manage_anything() {
    let home = Home::new().await;
    let host = home.linux.settings.split("/machines").next().unwrap();
    let alex = find_link(&home.alex, "/people", "alex").await;
    let riley = find_link(&home.alex, "/people", "riley").await;
    let group = redirect(&home.alex.post("/groups", &[("name", "Family")]).await).to_owned();
    let before = home.database.count("audit_events").await;
    for path in [
        "/audit",
        "/hosts",
        host,
        &home.linux.settings,
        "/people",
        &alex,
        &group,
    ] {
        let status = home.riley.get(path).await.status();
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let form = [
        ("name", "Mine"),
        ("system", "linux"),
        ("username", "riley"),
        ("member", "true"),
        ("administrator", "true"),
        ("holder", &riley.replace("/people/", "person-")),
        ("granted", "true"),
    ];
    for path in [
        "/people".into(),
        format!("{alex}/remove"),
        format!("{alex}/link"),
        format!("{alex}/link/cancel"),
        format!("{riley}/administrator"),
        "/groups".into(),
        group.clone(),
        format!("{group}/members"),
        format!("{group}/remove"),
        format!("{host}/code"),
        home.linux.settings.clone(),
        format!("{}/access", home.linux.settings),
        format!("{}/remove", home.linux.settings),
    ] {
        let status = home.riley.post(&path, &form).await.status();
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(home.database.count("audit_events").await, before);
    let page = home.riley.text("/sign-ins").await;
    assert!(!page.contains("/hosts") && !page.contains("/people") && !page.contains("Mac OS"));
}
