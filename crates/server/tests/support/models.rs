//! Stand-ins for self-hosted model servers. Each says what the real one says, as far as we read
//! it, and writes down who asked for what.

use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinSet};

pub const KEY: &str = "model-SECRET-0123456789";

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
    _service: JoinSet<()>,
}

pub const SETTING: &str = "SWARM_TEST_MODEL_SERVERS";

#[derive(Clone)]
struct Shared {
    kind: Kind,
    needs_key: bool,
    asked: Arc<Mutex<Vec<String>>>,
}

impl ModelServer {
    pub async fn start(kind: Kind, needs_key: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap().to_string();
        let asked = Arc::default();
        let shared = Shared {
            kind,
            needs_key,
            asked: Arc::clone(&asked),
        };
        let app = Router::new().fallback(answer).with_state(shared);
        let mut service = JoinSet::new();
        service.spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            at,
            asked,
            _service: service,
        }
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
