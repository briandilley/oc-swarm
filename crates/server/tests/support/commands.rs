//! Commands in sandboxes, the way a browser sees them.

use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::browser::Browser;

/// Starts a command and returns its events as they arrive.
pub struct Running(reqwest::Response, Vec<u8>);

impl Running {
    pub async fn start(by: &Browser, sandbox: &str, command: &str) -> Self {
        let path = format!("{sandbox}/commands");
        let response = by.post(&path, json!({ "command": command })).await;
        assert_eq!(response.status(), StatusCode::OK);
        Self(response, Vec::new())
    }

    pub async fn next(&mut self) -> Option<(String, Value)> {
        let end = loop {
            if let Some(end) = self.1.iter().position(|&byte| byte == b'\n') {
                break end;
            }
            let more = timeout(Duration::from_secs(20), self.0.chunk());
            self.1.extend(more.await.unwrap().unwrap()?);
        };
        let line: Vec<_> = self.1.drain(..=end).collect();
        let event: serde_json::Map<String, Value> = serde_json::from_slice(&line).unwrap();
        let (kind, value) = event.into_iter().next().unwrap();
        let value = match (kind.as_str(), &value) {
            ("stdout" | "stderr", Value::String(text)) => {
                json!(String::from_utf8_lossy(&STANDARD.decode(text).unwrap()))
            }
            _ => value,
        };
        Some((kind, value))
    }

    pub async fn expect(&mut self, kind: &str, value: impl Into<Value>) {
        assert_eq!(self.next().await, Some((kind.into(), value.into())));
    }

    /// How many bytes it prints until it ends well.
    pub async fn rest(mut self) -> usize {
        let mut length = 0;
        loop {
            match self.next().await {
                Some((kind, Value::String(text))) if kind == "stdout" => length += text.len(),
                Some((kind, code)) if kind == "exit" && code == 0 => return length,
                other => panic!("{other:?}"),
            }
        }
    }

    /// What it prints, without errors, until it ends.
    pub async fn output(self) -> String {
        self.ended().await.0
    }

    /// What it prints until it ends, its errors, and its exit code.
    pub async fn ended(mut self) -> (String, String, Value) {
        let (mut output, mut errors) = (String::new(), String::new());
        loop {
            match self.next().await {
                Some((kind, Value::String(text))) if kind == "stdout" => output += &text,
                Some((kind, Value::String(text))) if kind == "stderr" => errors += &text,
                // Says that it still goes on, if nothing came for a while.
                Some((kind, _)) if kind == "running" => {}
                Some((kind, code)) if kind == "exit" => return (output, errors, code),
                other => panic!("{other:?}"),
            }
        }
    }
}
