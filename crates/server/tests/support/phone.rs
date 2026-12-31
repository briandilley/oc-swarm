//! Plays OpenCode Mobile, whose requests are known from its source.

use std::time::Duration;

use reqwest::{Client, Method, Response, StatusCode};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};

use super::{
    Server,
    browser::{Browser, done},
};

/// The app on one phone.
#[derive(Clone)]
pub struct Phone {
    pub client: Client,
    pub url: String,
    pub token: String,
}

impl Phone {
    pub fn new(server: &Server) -> Self {
        // As the app on an iPhone calls itself.
        let agent = "OpenCode/1 CFNetwork/3860 Darwin/25.6.0";
        Self {
            client: Client::builder().user_agent(agent).build().unwrap(),
            url: server.url.clone(),
            token: String::new(),
        }
    }

    /// One that this person has added, with the button on the phone itself.
    pub async fn added(server: &Server, by: &Browser) -> Self {
        let mut phone = Self::new(server);
        let code = code(by, true).await;
        let given = done(phone.connect(&code).await).await;
        phone.token = given["token"].as_str().unwrap().to_owned();
        phone
    }

    pub async fn connect(&self, code: &Value) -> Response {
        let code = code["code"].as_str().unwrap();
        let request = self.client.get(format!("{}/auth/connect/{code}", self.url));
        let request = request.header("accept", "application/json");
        request.send().await.unwrap()
    }

    pub fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let request = self.client.request(method, format!("{}{path}", self.url));
        let request = request.header("accept", "application/json");
        request.basic_auth("opencode", Some(&self.token))
    }

    pub async fn get(&self, path: &str) -> Response {
        self.request(Method::GET, path).send().await.unwrap()
    }

    pub async fn json(&self, path: &str) -> Value {
        done(self.get(path).await).await
    }

    pub async fn send(&self, method: Method, path: &str, body: &Value) -> Response {
        let request = self.request(method, path).json(body);
        request.send().await.unwrap()
    }

    pub async fn status(&self) -> StatusCode {
        self.get("/api/session").await.status()
    }

    /// Asks again until the answer is right, also while the server or the container is away.
    pub async fn wait_for(&self, path: &str, expected: impl Fn(&Value) -> bool) -> Value {
        let late = Instant::now() + Duration::from_secs(60);
        loop {
            let said = match self.request(Method::GET, path).send().await {
                Ok(answer) => (answer.status(), answer.text().await.unwrap_or_default()),
                Err(error) => (StatusCode::BAD_GATEWAY, error.to_string()),
            };
            let found = serde_json::from_str(&said.1).unwrap_or_default();
            if said.0.is_success() && expected(&found) {
                return found;
            }
            assert!(Instant::now() < late, "{path} stayed {said:?}");
            sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn titles(&self) -> Vec<String> {
        let list = "/api/session?parentID=null&archived=false&order=desc&limit=50";
        let all = self.json(list).await;
        let all = all["data"].as_array().unwrap().iter();
        all.map(|one| one["title"].as_str().unwrap().to_owned())
            .collect()
    }
}

pub async fn code(by: &Browser, on_this_phone: bool) -> Value {
    // As the page sends it, with the number of what it says.
    let wanted = json!({ "onThisPhone": on_this_phone, "page": 10 });
    done(by.post("/phones/code", wanted).await).await
}
