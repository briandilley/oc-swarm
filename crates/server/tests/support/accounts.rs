//! Accounts at GitHub that people connect with a code. The container with the real `gh` gets its logins from
//! a made-up GitHub, and the other stand-in accepts them. Needs `./crates/github/build`.

#[path = "../../../github/tests/support/mod.rs"]
pub mod gh;

use gh::Container;
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    time::{Duration, Instant, sleep},
};

use super::{
    browser::{Browser, done},
    github::GitHub,
};

const NEW: &str = "/git-connections/new";

pub struct Accounts {
    pub gh: Container,
    /// Where the server brings `gh`, instead of to the real GitHub.
    address: String,
}

impl Accounts {
    pub async fn new(github: &GitHub) -> Self {
        let gh = Container::alone().await;
        let one = gh.github.clone();
        github.also_accept(move |token| one.now().works.get(token).cloned());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let one = gh.github.clone();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let one = one.clone();
                tokio::spawn(async move { one.answer(stream).await });
            }
        });
        Self { gh, address }
    }

    /// What the server needs to know.
    pub fn settings(&self) -> [(&'static str, String); 2] {
        let socket = self.gh.socket().to_str().unwrap().to_owned();
        [
            ("SWARM_TEST_GITHUB_FOR_GH", self.address.clone()),
            ("SWARM_GITHUB_SOCKET", socket),
        ]
    }

    /// Someone enters a code as this account. Returns what the server says then.
    pub async fn connect(&self, browser: &Browser, who: &str) -> Value {
        self.gh.github.now().who = Some(who.into());
        self.gh.github.now().approved = true;
        let now = done(browser.post(NEW, json!({})).await).await;
        assert_eq!(now["state"], "waiting");
        let now = until(browser, |now| now["state"] != "waiting").await;
        assert_eq!(now["state"], "connected", "{now}");
        now
    }

    /// The same, and it is theirs. Returns the connection's path.
    pub async fn have(&self, browser: &Browser, who: &str, personal: bool) -> String {
        let new = self.connect(browser, who).await;
        let path = format!("/git-connections/{}", new["id"].as_str().unwrap());
        let change = json!({ "personal": personal, "confirmed": true });
        done(browser.patch(&path, change).await).await;
        path
    }

    pub fn whose(&self, login: &str) -> Option<String> {
        self.gh.github.now().works.get(login).cloned()
    }
}

/// Waits until connecting has come this far.
pub async fn until(who: &Browser, is_so: impl Fn(&Value) -> bool) -> Value {
    let late = Instant::now() + Duration::from_secs(40);
    loop {
        let now = who.json(NEW).await;
        if is_so(&now) {
            return now;
        }
        assert!(Instant::now() < late, "still {now}");
        sleep(Duration::from_millis(100)).await;
    }
}
