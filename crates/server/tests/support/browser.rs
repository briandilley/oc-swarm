//! A person using the server's pages.

use std::time::Duration;

use reqwest::{Client, Response, StatusCode, header, redirect::Policy};

use tokio::time::{sleep, timeout};

use super::{Server, TestDatabase};

pub const PASSWORD: &str = "correct horse battery";
pub const WRONG: &str = "wrong horse battery";

/// One person's browser, which keeps its cookies and shows redirects.
pub struct Browser {
    pub client: Client,
    pub url: String,
}

impl Browser {
    pub fn new(server: &Server, name: &str) -> Self {
        let client = Client::builder()
            .cookie_store(true)
            .redirect(Policy::none())
            .user_agent(name)
            .build()
            .unwrap();
        Self {
            client,
            url: server.url.clone(),
        }
    }

    pub async fn get(&self, path: &str) -> Response {
        let request = self.client.get(format!("{}{path}", self.url));
        request.send().await.unwrap()
    }

    pub async fn text(&self, path: &str) -> String {
        let response = self.get(path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        response.text().await.unwrap()
    }

    /// Reloads a page until it contains the text.
    pub async fn wait_for(&self, path: &str, text: &str) -> String {
        timeout(Duration::from_secs(30), async {
            loop {
                let page = self.text(path).await;
                if page.contains(text) {
                    return page;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{path} never showed {text:?}"))
    }

    pub async fn post(&self, path: &str, form: &[(&str, &str)]) -> Response {
        let request = self
            .client
            .post(format!("{}{path}", self.url))
            .header("sec-fetch-site", "same-origin")
            .form(form);
        request.send().await.unwrap()
    }

    pub async fn sign_in(&self, username: &str, password: &str) -> Response {
        let form = [("username", username), ("password", password)];
        self.post("/sign-in", &form).await
    }

    pub async fn is_signed_in(&self) -> bool {
        self.get("/").await.status() == StatusCode::OK
    }
}

pub fn setup_form<'a>(username: &'a str, password: &'a str) -> [(&'a str, &'a str); 3] {
    [
        ("username", username),
        ("password", password),
        ("repeated", password),
    ]
}

/// Has `administrator` invite someone and returns that person's own browser.
pub async fn invite(server: &Server, administrator: &Browser, username: &str) -> Browser {
    let page = redirect(
        &administrator
            .post("/people", &[("username", username)])
            .await,
    )
    .to_owned();
    let link = create_link(administrator, &page).await;
    let browser = Browser::new(server, "");
    let done = browser.post(&link, &setup_form(username, PASSWORD)).await;
    assert_eq!(redirect(&done), "/");
    browser
}

/// Adds a machine to a host and returns its settings page's path.
pub async fn add_machine(administrator: &Browser, host: &str, name: &str, system: &str) -> String {
    let form = [("name", name), ("system", system)];
    administrator.post(&format!("{host}/machines"), &form).await;
    find_link(administrator, host, name).await
}

/// Gives a person access to a machine, or takes it away.
pub async fn set_access(administrator: &Browser, machine: &str, username: &str, granted: bool) {
    let person = find_link(administrator, "/people", username).await;
    let holder = person.replace("/people/", "person-");
    let granted = granted.to_string();
    let form = [("holder", holder.as_str()), ("granted", &granted)];
    let done = administrator
        .post(&format!("{machine}/access"), &form)
        .await;
    assert_eq!(redirect(&done), machine);
}

/// Creates a sign-in link and returns its path.
pub async fn create_link(administrator: &Browser, person: &str) -> String {
    let page = administrator.post(&format!("{person}/link"), &[]).await;
    let page = page.text().await.unwrap();
    let link = &page[page.find("/setup/").expect("no link shown")..];
    link.split('<').next().unwrap().to_owned()
}

/// The address of an item listed on a page, found by its name.
pub async fn find_link(browser: &Browser, page: &str, name: &str) -> String {
    let text = browser.text(page).await;
    let (_, text) = text.split_once("<main").unwrap();
    let before = text.split(&format!("\">{name}</a>")).next().unwrap();
    assert_ne!(before.len(), text.len(), "{page} doesn't list {name}");
    before.rsplit("href=\"").next().unwrap().to_owned()
}

pub fn redirect(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers()[header::LOCATION].to_str().unwrap()
}

pub async fn setup_path(server: &Server) -> String {
    let line = server.wait_for_line("/setup/").await;
    line[line.find("/setup/").unwrap()..].to_owned()
}

/// A server where Alex is the administrator and `browser` is signed in.
pub async fn set_up() -> (TestDatabase, Server, Browser) {
    let database = TestDatabase::new().await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let browser = Browser::new(&server, "Firefox/1 (Mac OS X)");
    let path = setup_path(&server).await;
    let done = browser.post(&path, &setup_form("Alex", PASSWORD)).await;
    assert_eq!(redirect(&done), "/");
    (database, server, browser)
}

/// The parts of each audit entry that a person reads, oldest first.
pub async fn audit(browser: &Browser) -> Vec<[String; 4]> {
    let page = browser.text("/audit").await;
    let (_, body) = page.split_once("<tbody>").unwrap();
    let mut entries: Vec<_> = body
        .split("<tr>")
        .skip(1)
        .map(|row| {
            let cells: Vec<_> = row
                .split("<td>")
                .skip(2)
                .map(|cell| cell.split("</td>").next().unwrap().to_owned())
                .collect();
            cells.try_into().unwrap()
        })
        .collect();
    entries.reverse();
    entries
}
