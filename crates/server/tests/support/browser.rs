//! A person using the server the way its web pages do.

use std::{io, time::Duration};

use axum::body::Bytes;
use futures_util::stream;
use http_body_util::StreamBody;
use hyper::body::Frame;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{Body, Client, Method, Response, StatusCode, header, redirect::Policy};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use super::{Server, TestDatabase, command};

pub const PASSWORD: &str = "correct horse battery";
pub const WRONG: &str = "wrong horse battery";

/// One person's browser, which keeps its cookies.
#[derive(Clone)]
pub struct Browser {
    pub client: Client,
    pub url: String,
}

impl Browser {
    pub fn new(server: &Server, name: &str) -> Self {
        Self::at(&server.url, name)
    }

    pub fn at(url: &str, name: &str) -> Self {
        let client = Client::builder()
            .cookie_store(true)
            .redirect(Policy::none())
            .user_agent(name)
            .build()
            .unwrap();
        Self {
            client,
            url: url.to_owned(),
        }
    }

    pub async fn send(&self, method: Method, path: &str, body: Value) -> Response {
        let request = self
            .client
            .request(method, format!("{}/api{path}", self.url))
            .header("sec-fetch-site", "same-origin")
            .json(&body);
        request.send().await.unwrap()
    }

    /// Asks like the plugin does, from a new device that this person approves first, on the page from before it had
    /// a number.
    pub async fn by_device(&self, path: &str, body: Value) -> Response {
        let client = Client::new();
        let post = |path: &str, body: Value| {
            let url = format!("{}/api/device{path}", self.url);
            client.post(url).json(&body)
        };
        let started = post("/start", json!({ "name": "Laptop" })).send().await;
        let started = done(started.unwrap()).await;
        let answer = json!({ "code": started["code"], "approve": true });
        done(self.post("/device-requests/answer", answer).await).await;
        let secret = json!({ "secret": started["secret"] });
        let told = done(post("/token", secret).send().await.unwrap()).await;
        let request = post(path, body).bearer_auth(told["token"].as_str().unwrap());
        request.send().await.unwrap()
    }

    pub async fn get(&self, path: &str) -> Response {
        let request = self.client.get(format!("{}/api{path}", self.url));
        request.send().await.unwrap()
    }

    /// Opens an address outside of the API, as another site can make a browser do. Returns
    /// where that leads.
    pub async fn open(&self, path: &str) -> String {
        let request = self.client.get(format!("{}{path}", self.url));
        let response = request.header("sec-fetch-site", "cross-site").send();
        let response = response.await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        response.headers()["location"].to_str().unwrap().to_owned()
    }

    pub async fn json(&self, path: &str) -> Value {
        let response = self.get(path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        response.json().await.unwrap()
    }

    pub async fn post(&self, path: &str, body: Value) -> Response {
        self.send(Method::POST, path, body).await
    }

    pub async fn patch(&self, path: &str, body: Value) -> Response {
        self.send(Method::PATCH, path, body).await
    }

    pub async fn put(&self, path: &str) -> Response {
        self.send(Method::PUT, path, Value::Null).await
    }

    pub async fn delete(&self, path: &str) -> Response {
        let request = self
            .client
            .delete(format!("{}/api{path}", self.url))
            .header("sec-fetch-site", "same-origin");
        request.send().await.unwrap()
    }

    /// Chooses whether a session works without asking, after reading all that this means.
    pub async fn lets_it_work(&self, session: &str, without_asking: bool) {
        let path = format!("{session}/without-asking");
        let choose = async |read: &[Value]| {
            let body = json!({ "withoutAsking": without_asking, "read": read });
            let told = done(self.post(&path, body).await).await;
            let unread = told["unread"].as_array().unwrap().iter();
            unread
                .map(|one| json!({ "part": one["part"], "version": one["version"] }))
                .collect::<Vec<_>>()
        };
        let unread = choose(&[]).await;
        if !unread.is_empty() {
            assert_eq!(choose(&unread).await, [] as [Value; 0]);
        }
        let shown = self.json(session).await;
        assert_eq!(shown["withoutAsking"], without_asking, "{shown}");
    }

    /// Reloads something until it is as expected.
    pub async fn wait_for(&self, path: &str, expected: impl Fn(&Value) -> bool) -> Value {
        self.wait_within(30, path, expected).await
    }

    pub async fn wait_within(
        &self,
        seconds: u64,
        path: &str,
        expected: impl Fn(&Value) -> bool,
    ) -> Value {
        let mut last = Value::Null;
        let wait = async {
            loop {
                last = self.json(path).await;
                if expected(&last) {
                    return;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        let waited = timeout(Duration::from_secs(seconds), wait).await;
        assert!(waited.is_ok(), "{path} stayed {last}");
        last
    }

    pub async fn wait_until_online(&self, host: &str, online: bool) -> Value {
        self.wait_for(host, |host| host["online"] == online).await
    }

    pub async fn sign_in(&self, username: &str, password: &str) -> Response {
        let body = json!({ "username": username, "password": password });
        self.post("/sign-in", body).await
    }

    /// On the page where people change how they sign in themselves.
    pub async fn choose_password(&self, password: &str) -> Response {
        let body = json!({ "password": password });
        self.send(Method::PUT, "/password", body).await
    }

    pub async fn is_signed_in(&self) -> bool {
        !self.json("/status").await["user"].is_null()
    }
}

/// So many zeros, which are never in memory together.
pub fn zeros(bytes: usize) -> Body {
    const PART: usize = 1 << 20;
    let part = Bytes::from(vec![0; PART]);
    let parts = (0..bytes.div_ceil(PART)).map(move |number| {
        let left = bytes - number * PART;
        io::Result::Ok(Frame::data(part.slice(..left.min(PART))))
    });
    Body::wrap(StreamBody::new(stream::iter(parts)))
}

/// Sends a file of a prompt, which comes later, the way a page does.
pub async fn send_file(
    by: &Browser,
    file: Uuid,
    name: &str,
    contents: impl Into<Body>,
) -> Response {
    let name = utf8_percent_encode(name, NON_ALPHANUMERIC);
    let url = format!("{}/api/prompt-files/{file}?name={name}", by.url);
    let request = by.client.put(url);
    let request = request.header("sec-fetch-site", "same-origin");
    request.body(contents).send().await.unwrap()
}

pub async fn sent_file(by: &Browser, name: &str, contents: impl Into<Body>) -> Uuid {
    let file = Uuid::new_v4();
    done(send_file(by, file, name, contents).await).await;
    file
}

/// Checks that a change worked and returns the answer, if any.
pub async fn done(response: Response) -> Value {
    let status = response.status();
    let text = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {text}");
    serde_json::from_str(&text).unwrap_or_default()
}

/// Checks that a change was refused and returns the reason.
pub async fn refused(response: Response, status: StatusCode) -> String {
    assert_eq!(response.status(), status);
    let answer: Value = response.json().await.unwrap();
    answer["error"].as_str().unwrap().to_owned()
}

pub fn choice(username: &str, password: &str) -> Value {
    json!({ "username": username, "password": password })
}

pub async fn setup_path(server: &Server) -> String {
    let line = server.wait_for_line("/setup/").await;
    line[line.find("/setup/").unwrap()..].to_owned()
}

/// A server where Alex is the administrator and `browser` is signed in.
pub async fn set_up() -> (TestDatabase, Server, Browser) {
    set_up_with(&[]).await
}

/// With more settings for the server.
pub async fn set_up_with(settings: &[(&str, &str)]) -> (TestDatabase, Server, Browser) {
    let database = TestDatabase::new().await;
    let mut command = command(&database.url());
    command.envs(settings.iter().copied());
    let (server, browser) = set_up_in(Server::run(command).await).await;
    (database, server, browser)
}

/// On a database that the test reaches in its own way.
pub async fn set_up_on(url: &str) -> (Server, Browser) {
    set_up_in(Server::start(url).await).await
}

async fn set_up_in(server: Server) -> (Server, Browser) {
    server.wait_for_ready(200).await;
    let browser = Browser::new(&server, "Alex's laptop");
    let path = setup_path(&server).await;
    done(browser.post(&path, choice("Alex", PASSWORD)).await).await;
    (server, browser)
}

/// Adds something and returns its path.
pub async fn add(administrator: &Browser, to: &str, body: Value) -> String {
    let added = done(administrator.post(to, body).await).await;
    format!("{to}/{}", added["id"].as_str().unwrap())
}

/// Invites someone. Returns that person's path and their own browser.
pub async fn invite(server: &Server, administrator: &Browser, username: &str) -> (String, Browser) {
    let person = add(administrator, "/people", json!({ "username": username })).await;
    let link = create_link(administrator, &person).await;
    let browser = Browser::new(server, username);
    done(browser.post(&link, choice("", PASSWORD)).await).await;
    (person, browser)
}

/// Creates a sign-in link and returns its path.
pub async fn create_link(administrator: &Browser, person: &str) -> String {
    let answer = done(
        administrator
            .post(&format!("{person}/link"), Value::Null)
            .await,
    )
    .await;
    let link = answer["link"].as_str().unwrap();
    link[link.find("/setup/").unwrap()..].to_owned()
}

/// Adds a machine to a host and returns its settings path.
pub async fn add_machine(administrator: &Browser, host: &str, name: &str, system: &str) -> String {
    let body = json!({ "name": name, "system": system });
    done(administrator.post(&format!("{host}/machines"), body).await).await;
    let host_now = administrator.json(host).await;
    let machines = host_now["machines"].as_array().unwrap();
    let machine = machines.iter().find(|machine| machine["name"] == name);
    format!(
        "{host}/machines/{}",
        machine.unwrap()["id"].as_str().unwrap()
    )
}

/// Gives a person or group access to a machine, or takes it away.
pub async fn set_access(administrator: &Browser, machine: &str, holder: &str, granted: bool) {
    let holder = holder
        .replace("/people/", "person-")
        .replace("/groups/", "group-");
    let path = format!("{machine}/access/{holder}");
    let method = if granted { Method::PUT } else { Method::DELETE };
    done(administrator.send(method, &path, Value::Null).await).await;
}

/// The path of someone in the list of people.
pub async fn person(administrator: &Browser, username: &str) -> String {
    let people = administrator.json("/people").await;
    let mut people = people.as_array().unwrap().iter();
    let person = people.find(|person| person["username"] == username);
    format!("/people/{}", person.unwrap()["id"].as_str().unwrap())
}

/// The parts of each audit entry that a person reads, oldest first.
pub async fn audit(browser: &Browser) -> Vec<[String; 4]> {
    let page = browser.json("/audit").await;
    let mut events: Vec<_> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| {
            ["actor", "label", "subject", "detail"]
                .map(|field| event[field].as_str().unwrap_or_default().to_owned())
        })
        .collect();
    events.reverse();
    events
}

pub fn cookie(response: &Response) -> String {
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    cookie.to_owned()
}

/// Signs in a device with that name for someone, and returns its token.
pub async fn sign_in_device(owner: &Browser, name: &str) -> String {
    // It would compare the fingerprint, which other tests do.
    let client = Client::builder().tls_danger_accept_invalid_certs(true);
    let client = client.build().unwrap();
    let ask = async |path: &str, body: Value| {
        let request = client.post(format!("{}/api/device{path}", owner.url));
        done(request.json(&body).send().await.unwrap()).await
    };
    let start = ask("/start", json!({ "name": name })).await;
    // The newest version of the page allows everything that a device can do.
    let approve = json!({ "code": start["code"], "approve": true, "page": 999 });
    done(owner.post("/device-requests/answer", approve).await).await;
    let told = ask("/token", json!({ "secret": start["secret"] })).await;
    told["token"].as_str().unwrap().to_owned()
}
