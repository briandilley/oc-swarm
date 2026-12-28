//! Stand-ins for self-hosted model servers. Each says what the real one says, as far as we read
//! it, and writes down who asked for what.

use std::{
    io,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinSet, time::sleep};

pub const KEY: &str = "model-SECRET-0123456789";
/// What it answers when asked to "answer", in the parts in which vLLM sends it.
pub const ANSWER: &str = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hi\"}}]}\n\n\
    data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
/// The same in the other protocols, as far as it matters here.
pub const MESSAGES_ANSWER: &str = "event: content_block_delta\n\
    data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n\
    event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
pub const RESPONSES_ANSWER: &str = "event: response.output_text.delta\n\
    data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n\
    event: response.completed\ndata: {\"type\":\"response.completed\"}\n\n";
pub const OLLAMA_ANSWER: &str = "{\"message\":{\"content\":\"Hi\"},\"done\":false}\n\
    {\"done\":true,\"done_reason\":\"stop\"}\n";

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Vllm,
    LlamaCpp,
    Ollama,
    /// Sends everyone to another address.
    Moved,
    /// Something else, such as a printer.
    Other,
}

pub struct ModelServer {
    /// With its port. The swarm's server only connects here if [`SETTING`] has it.
    pub at: String,
    asked: Arc<Mutex<Vec<String>>>,
    sent: Arc<Mutex<Vec<String>>>,
    running: Arc<()>,
    service: Mutex<JoinSet<()>>,
}

pub const SETTING: &str = "SWARM_TEST_MODEL_SERVERS";

#[derive(Clone)]
struct Shared {
    kind: Kind,
    needs_key: bool,
    at: String,
    asked: Arc<Mutex<Vec<String>>>,
    sent: Arc<Mutex<Vec<String>>>,
    /// Each request to a model holds it.
    running: Weak<()>,
}

impl ModelServer {
    pub async fn start(kind: Kind, needs_key: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap().to_string();
        let (asked, sent, running) = (Arc::default(), Arc::default(), Arc::new(()));
        let shared = Shared {
            kind,
            needs_key,
            at: at.clone(),
            asked: Arc::clone(&asked),
            sent: Arc::clone(&sent),
            running: Arc::downgrade(&running),
        };
        let app = Router::new().fallback(answer).with_state(shared);
        let mut service = JoinSet::new();
        service.spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            at,
            asked,
            sent,
            running,
            service: Mutex::new(service),
        }
    }

    /// Nothing answers at this address any more.
    pub async fn stop(&self) {
        let mut service = std::mem::take(&mut *self.service.lock().unwrap());
        service.shutdown().await;
    }

    /// The requests to its models since the last time, as they arrived.
    pub fn sent(&self) -> Vec<String> {
        std::mem::take(&mut self.sent.lock().unwrap())
    }

    /// How many requests its models work on right now.
    pub fn running(&self) -> usize {
        Arc::strong_count(&self.running) - 1
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.at)
    }

    /// What it was asked since the last time.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

async fn answer(
    State(shared): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let asked = format!("{method} {uri}");
    shared.asked.lock().unwrap().push(asked.clone());
    assert!(headers.contains_key("x-swarm-to-model-server"), "{asked}");
    let open = asked == "GET /api/version";
    let key = headers.get(header::AUTHORIZATION);
    if shared.needs_key && !open && key.is_none_or(|key| key != &format!("Bearer {KEY}")) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let answer = match (shared.kind, &*asked) {
        (Kind::Vllm, "POST /v1/chat/completions") => return chat(&shared, ANSWER, &body),
        (Kind::Vllm, "POST /v1/messages") => {
            assert_eq!(headers["anthropic-version"], "2023-06-01");
            return chat(&shared, MESSAGES_ANSWER, &body);
        }
        (Kind::Vllm, "POST /v1/responses") => return chat(&shared, RESPONSES_ANSWER, &body),
        (Kind::Ollama, "POST /api/chat") => return chat(&shared, OLLAMA_ANSWER, &body),
        (Kind::Vllm, "GET /v1/models") => json!({ "object": "list", "data": [
            { "id": "small", "object": "model", "owned_by": "vllm", "max_model_len": 8192 },
        ]}),
        (Kind::LlamaCpp, "GET /v1/models") => json!({ "object": "list", "data": [
            { "id": "tiny.gguf", "object": "model", "owned_by": "llamacpp",
              "architecture": { "input_modalities": ["text", "image"] },
              "meta": { "n_ctx": 4096, "n_ctx_train": 32768 } },
            { "id": "bad\nname", "object": "model" },
        ]}),
        // Also copied from Ollama.
        (Kind::LlamaCpp, "GET /api/tags") => json!({ "models": [{ "name": "tiny.gguf" }] }),
        (Kind::Ollama, "GET /api/version") => json!({ "version": "0.40.26" }),
        (Kind::Ollama, "GET /api/tags") => json!({ "models": [
            { "name": "qwen3:1.7b", "model": "qwen3:1.7b" },
            { "name": "big:cloud", "model": "big:cloud", "remote_host": "https://ollama.com:443" },
        ]}),
        (Kind::Ollama, "POST /api/show") => {
            let body: Value = serde_json::from_slice(&body).unwrap();
            if body["model"] != "qwen3:1.7b" {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            json!({
                "capabilities": ["completion", "tools", "thinking"],
                "model_info": { "general.architecture": "qwen3", "qwen3.context_length": 40960 },
                "serving_context_length": 16384,
            })
        }
        (Kind::Moved, _) => {
            let to = [(header::LOCATION, "http://169.254.169.254/latest/meta-data")];
            return (StatusCode::FOUND, to).into_response();
        }
        (Kind::Other, _) => return "<html>Printer</html>".into_response(),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let json = [(header::CONTENT_TYPE, "application/json")];
    (json, answer.to_string()).into_response()
}

/// Does what the last message says. Gives `whole` if that is to answer.
fn chat(shared: &Shared, whole: &'static str, body: &[u8]) -> Response {
    let text = str::from_utf8(body).unwrap().to_owned();
    let request: Value = serde_json::from_str(&text).unwrap();
    shared.sent.lock().unwrap().push(text);
    let messages = request.get("messages").or(request.get("input"));
    let messages = messages.unwrap().as_array().unwrap();
    let wish = messages.last().unwrap()["content"].as_str().unwrap();
    let json = [(header::CONTENT_TYPE, "application/json")];
    let stream = match shared.kind {
        Kind::Ollama => "application/x-ndjson",
        _ => "text/event-stream",
    };
    let events = [(header::CONTENT_TYPE, stream)];
    let hold = shared.running.upgrade();
    let word = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"word \"}}]}\n\n";
    match wish {
        "answer" => (events, whole).into_response(),
        "go on" => {
            let words = stream::unfold((hold, word), async |(hold, word)| {
                sleep(Duration::from_millis(50)).await;
                Some((Ok::<_, io::Error>(word), (hold, word)))
            });
            (events, Body::from_stream(words)).into_response()
        }
        "stop in the middle" => {
            let end = async {
                // Otherwise not even the first part arrives.
                sleep(Duration::from_millis(100)).await;
                Err(io::Error::other("stopped"))
            };
            let start = stream::iter([Ok(word)]);
            let parts = Body::from_stream(start.chain(stream::once(end)));
            if request["stream"] == true {
                (events, parts).into_response()
            } else {
                (json, parts).into_response()
            }
        }
        "too long" => {
            let text = format!(
                "This model's maximum context length is 8192 tokens. Asked http://{} with {KEY}.",
                shared.at
            );
            let error = json!({ "error": { "message": text, "code": 400 } });
            (StatusCode::BAD_REQUEST, json, error.to_string()).into_response()
        }
        "wrong key" => (
            StatusCode::UNAUTHORIZED,
            json,
            format!("{{\"error\":\"{KEY}\"}}"),
        )
            .into_response(),
        "a page" => (
            StatusCode::BAD_GATEWAY,
            format!("<html>{}</html>", shared.at),
        )
            .into_response(),
        elsewhere => {
            let to = elsewhere.strip_prefix("go to ").unwrap();
            (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, to)]).into_response()
        }
    }
}
