//! Terminals, the way a page shows them.

use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout};

use super::{
    backend::on_qemu,
    browser::{Browser, done},
};

const PATIENCE: Duration = Duration::from_secs(20);

/// How a shell's prompt ends. In containers, everyone is root.
pub fn prompt() -> &'static str {
    if on_qemu() { "$ " } else { "# " }
}

pub struct Page {
    response: Response,
    waiting: Vec<u8>,
    /// Where to send what is typed.
    pub input: String,
    /// The first event.
    pub start: Value,
    /// How much was typed here.
    pub at: u64,
    /// How much of the output arrived.
    pub place: u64,
    /// What came since something was last looked for.
    pub text: String,
}

pub async fn start(by: &Browser, sandbox: &str, folder: &str) -> String {
    let new = json!({ "folder": folder, "size": size() });
    let started = done(by.post(&format!("{sandbox}/terminals"), new).await).await;
    let id = started["id"].as_str().unwrap();
    format!("{sandbox}/terminals/{id}")
}

pub fn size() -> Value {
    json!({ "columns": 80, "rows": 24 })
}

pub fn show(page: &str) -> Value {
    json!({ "size": size(), "page": page, "again": false })
}

pub async fn end(by: &Browser, terminal: &str, unless_busy: bool) -> Value {
    let body = json!({ "unlessBusy": unless_busy });
    done(by.post(&format!("{terminal}/end"), body).await).await["ended"].clone()
}

impl Page {
    /// Starts a terminal and shows it, up to its first prompt.
    pub async fn new(by: &Browser, sandbox: &str) -> (String, Self) {
        let terminal = start(by, sandbox, "").await;
        let mut page = Self::open(by, &terminal, show("page")).await;
        page.until(by, prompt()).await;
        (terminal, page)
    }

    pub async fn open(by: &Browser, terminal: &str, show: Value) -> Self {
        Self::open_at(by, &format!("{terminal}/show"), show).await
    }

    pub async fn open_at(by: &Browser, path: &str, show: Value) -> Self {
        let response = by.post(path, show).await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut page = Self {
            response,
            waiting: Vec::new(),
            input: String::new(),
            start: Value::Null,
            at: 0,
            place: 0,
            text: String::new(),
        };
        let first = page.next().await.unwrap();
        page.start = first["start"].clone();
        if let Some(view) = page.start["view"].as_str() {
            page.input = format!("/terminal-input/{view}");
            page.place = page.start["from"].as_u64().unwrap();
            page.at = page.start["taken"].as_u64().unwrap();
        } else {
            page.start = first;
        }
        page
    }

    /// The next event, or nothing if the answer was cut off.
    pub async fn next(&mut self) -> Option<Value> {
        let end = loop {
            if let Some(end) = self.waiting.iter().position(|&byte| byte == b'\n') {
                break end;
            }
            let more = timeout(PATIENCE, self.response.chunk()).await;
            self.waiting.extend(more.unwrap().ok()??);
        };
        let line: Vec<_> = self.waiting.drain(..=end).collect();
        let event: Value = serde_json::from_slice(&line).unwrap();
        if let Some(output) = event["output"].as_str() {
            let output = STANDARD.decode(output).unwrap();
            self.place += output.len() as u64;
            self.text += &String::from_utf8_lossy(&output);
        }
        Some(event)
    }

    pub fn typed(&self, at: u64, text: &str) -> Value {
        json!({
            "at": at, "typed": STANDARD.encode(text), "size": size(), "shown": self.place,
            "active": !text.is_empty()
        })
    }

    pub async fn send(&self, by: &Browser, at: u64, text: &str) -> Value {
        done(by.post(&self.input, self.typed(at, text)).await).await["taken"].clone()
    }

    pub async fn type_in(&mut self, by: &Browser, text: &str) {
        let taken = self.send(by, self.at, text).await;
        self.at += text.len() as u64;
        assert_eq!(taken, self.at);
    }

    /// Everything up to this text, which has to come.
    pub async fn until(&mut self, by: &Browser, text: &str) -> String {
        let since = Instant::now();
        loop {
            let late = since.elapsed() > PATIENCE;
            assert!(!late, "no {text:?} after {:?}", self.text);
            if let Some(found) = self.text.find(text) {
                let rest = self.text.split_off(found + text.len());
                return std::mem::replace(&mut self.text, rest);
            }
            // Like the page, this still reads what is on its way when the terminal has ended.
            let said = by.post(&self.input, self.typed(self.at, "")).await;
            if said.status() != StatusCode::GONE {
                done(said).await;
            }
            let next = self.next().await;
            let output = next
                .as_ref()
                .is_some_and(|event| event["output"].is_string() || event["running"] == true);
            assert!(output, "{next:?} and no {text:?} after {:?}", self.text);
        }
    }

    /// Runs a line and returns what was shown up to the next prompt.
    pub async fn run(&mut self, by: &Browser, line: &str) -> String {
        self.type_in(by, &format!("{line}\r")).await;
        self.until(by, "\r\n").await;
        self.until(by, prompt()).await.replace("\r\n", "\n")
    }

    /// Shows what still comes after that, such as the end of a prompt. A page that leaves something
    /// out for a while counts as gone.
    pub async fn rest(&mut self, by: &Browser) {
        while let Ok(next) = timeout(Duration::from_millis(500), self.next()).await {
            assert!(next.is_some(), "the answer was cut off");
        }
        self.send(by, self.at, "").await;
    }

    /// What comes after all output, or nothing if the answer was cut off.
    pub async fn end(&mut self) -> Option<Value> {
        loop {
            let next = self.next().await;
            if !next
                .as_ref()
                .is_some_and(|next| next["output"].is_string() || next["running"] == true)
            {
                return next;
            }
        }
    }
}
