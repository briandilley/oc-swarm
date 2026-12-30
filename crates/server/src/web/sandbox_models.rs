//! Where programs in sandboxes use shared models, with the plain protocol of each. For the bot in Slack,
//! `git` uses the same address. They need no
//! key: the worker says which sandbox asks, and its owner's models are the ones that count.

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodRouter, any, get, post},
};
use futures_util::StreamExt;
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use serde_json::{Value, json};
use std::time::Duration;
use swarm_protocol::streams::Stream;
use tokio::{sync::mpsc, task::JoinSet, time::sleep};
use url::Url;
use uuid::Uuid;

use super::{
    Problem,
    model_requests::{body, receive},
};
use crate::{
    model_request::Refusal,
    model_server::{MARK, Protocol},
    model_use::{self, By, NOT_RUNNING, Part, Through},
    models::{Models, UsableModel},
    sandboxes::Sandboxes,
    slack::SlackBot,
};

/// How long a program may take to say what it wants.
const SAYS_NOTHING: Duration = Duration::from_secs(30);
/// How often the database hears that a model works for a sandbox, so that it stays awake.
const NOTE_EVERY: Duration = Duration::from_secs(10);
const PATHS: &str = "There are only shared models at this address, with requests to \
    /v1/chat/completions, /v1/messages, /v1/responses and /api/chat. The lists are at /v1/models \
    and /api/tags.";
const OTHER_SITE: &str = "This request came from a web page of another site.";
const OTHER_NAME: &str =
    "Shared models have no other name in here than localhost, 127.0.0.1 or [::1].";

#[derive(Clone)]
struct From {
    models: Models,
    sandboxes: Sandboxes,
    slack: SlackBot,
    sandbox: Uuid,
    host: Uuid,
}

/// Answers one request that a program in a sandbox sent through its worker.
pub async fn serve(
    models: Models,
    sandboxes: Sandboxes,
    slack: SlackBot,
    host: Uuid,
    sandbox: Uuid,
    stream: Stream,
) {
    let from = From {
        models,
        sandboxes,
        slack,
        sandbox,
        host,
    };
    let lists = Router::new()
        .route("/v1/models", get(list))
        .route("/api/tags", get(list_for_ollama))
        .route("/git/{owner}/{name}/{*action}", any(git));
    let router = Protocol::ALL.into_iter().fold(lists, |router, protocol| {
        router.route(protocol.path(), asks(protocol))
    });
    let nothing = async || refusal(&Refusal::new(404, PATHS), Protocol::Messages);
    let router = router
        .fallback(nothing)
        .method_not_allowed_fallback(nothing)
        .layer(middleware::from_fn(guard))
        .with_state(from);
    answer_one(router, stream).await;
}

/// Answers a single request that came through a worker.
pub async fn answer_one(router: Router, stream: Stream) {
    // Only one, so that each is checked anew and nothing stays open afterwards. This also ends once
    // the program or the sandbox is gone, and the request to the model with it.
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(SAYS_NOTHING)
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router))
        .await;
}

/// A browser in the sandbox may show pages of anyone, and they could ask here too.
async fn guard(request: Request, next: Next) -> Response {
    if request.headers().contains_key(MARK) {
        return Problem::IS_THE_SWARM.into_response();
    }
    match from_elsewhere(request.headers()) {
        Some(why) => refusal(&Refusal::new(403, why), Protocol::Messages),
        None => next.run(request).await,
    }
}

/// Why this comes from a web page, if so.
fn from_elsewhere(headers: &HeaderMap) -> Option<&'static str> {
    let is_here = |host: &str| {
        let names = ["localhost", "127.0.0.1", "[::1]"];
        names.iter().any(|name| name.eq_ignore_ascii_case(host))
    };
    let from_here = |origin: &str| Some(is_here(Url::parse(origin).ok()?.host_str()?));
    let to_here = |host: &str| Some(is_here(host.parse::<Authority>().ok()?.host()));
    let all = |name, is: &dyn Fn(&str) -> Option<bool>| {
        let mut all = headers.get_all(name).iter();
        all.all(|value| value.to_str().ok().and_then(is) == Some(true))
    };
    if !all(header::ORIGIN, &from_here) {
        return Some(OTHER_SITE);
    }
    // A site can also give its own name this address. For the browser, its page then asks its own
    // site, and only this header still has the name.
    (!all(header::HOST, &to_here)).then_some(OTHER_NAME)
}

/// For repositories that a thread in Slack has opened.
async fn git(
    State(from): State<From>,
    Path((owner, name, action)): Path<(String, String, String)>,
    request: Request,
) -> Response {
    let repository = format!("{owner}/{name}");
    let answer = from
        .slack
        .answer_git(from.host, from.sandbox, &repository, &action, request);
    answer.await
}

fn asks(protocol: Protocol) -> MethodRouter<From> {
    post(move |State(from): State<From>, request| async move {
        let answer = from.ask(protocol, request).await;
        answer.unwrap_or_else(|why| refusal(&why, protocol))
    })
}

impl From {
    async fn owner(&self) -> Result<Uuid, Refusal> {
        let owner = self.models.owner_in(self.host, self.sandbox).await;
        let owner = owner.map_err(|error| told(&error.into()))?;
        owner.ok_or_else(|| Refusal::new(403, NOT_RUNNING))
    }

    async fn usable(&self) -> Result<Vec<UsableModel>, Refusal> {
        let usable = self.models.usable(self.owner().await?).await;
        usable.map_err(|error| told(&error.into()))
    }

    async fn ask(&self, protocol: Protocol, request: Request) -> Result<Response, Refusal> {
        let person = self.owner().await?;
        let body = receive(&self.models, person, request).await;
        let request = model_use::Request {
            protocol,
            body: body.map_err(|problem| told(&problem))?,
            // Only OpenCode has these, and a program here could say anything.
            session: None,
            title: false,
        };
        let through = Through::Sandbox {
            id: self.sandbox,
            host: self.host,
        };
        let answer = self.models.ask(By { person, through }, request);
        Ok(self.plain(answer).await)
    }

    /// As the model server gave it. Programs expect nothing before that, so they just wait.
    async fn plain(&self, mut from: mpsc::Receiver<Part>) -> Response {
        let mut using = None;
        let (status, kind) = loop {
            match from.recv().await {
                Some(Part::Waiting(_)) => {
                    using.get_or_insert_with(|| self.uses());
                }
                Some(Part::Start { status, kind }) => break (status, kind),
                _ => return Body::empty().into_response(),
            }
        };
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
        // A program that asks again and again for what it can't have doesn't use anything.
        if status.is_success() {
            using.get_or_insert_with(|| self.uses());
        }
        let parts = body(from).into_data_stream().inspect(move |_| {
            // Goes on until the whole answer is there or nobody takes it any more.
            let _ = &using;
        });
        let body = Body::from_stream(parts);
        (status, [(header::CONTENT_TYPE, kind)], body).into_response()
    }

    /// Counts as use of the sandbox until this is dropped.
    fn uses(&self) -> JoinSet<()> {
        let (sandboxes, sandbox) = (self.sandboxes.clone(), self.sandbox);
        let mut using = JoinSet::new();
        using.spawn(async move {
            loop {
                if let Err(error) = sandboxes.note_use(sandbox).await {
                    tracing::warn!(%error, "can't note that a sandbox uses a shared model");
                }
                sleep(NOTE_EVERY).await;
            }
        });
        using
    }
}

pub fn told(problem: &Problem) -> Refusal {
    Refusal::new(problem.status().as_u16(), problem.text())
}

pub fn refusal(why: &Refusal, protocol: Protocol) -> Response {
    let status = StatusCode::from_u16(why.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
    (status, Json(why.body(protocol))).into_response()
}

/// Programs that ask for this list speak one of the protocols from OpenAI or Anthropic. This has
/// what both expect.
async fn list(State(from): State<From>) -> Response {
    lists(from, |all| {
        let model = |one: &UsableModel| {
            json!({
                "id": one.name, "object": "model", "type": "model", "display_name": one.name,
                "created": 0, "created_at": "1970-01-01T00:00:00Z", "owned_by": "swarm",
                "max_model_len": one.context,
            })
        };
        let all = all.iter().filter(|one| one.protocol != Protocol::Ollama);
        let all: Vec<_> = all.map(model).collect();
        json!({ "object": "list", "data": all, "has_more": false })
    })
    .await
}

async fn list_for_ollama(State(from): State<From>) -> Response {
    lists(from, |all| {
        let model = |one: &UsableModel| {
            json!({
                "name": one.name, "model": one.name, "modified_at": "1970-01-01T00:00:00Z",
                "size": 0, "digest": "", "details": { "context_length": one.context },
            })
        };
        let all = all.iter().filter(|one| one.protocol == Protocol::Ollama);
        json!({ "models": all.map(model).collect::<Vec<_>>() })
    })
    .await
}

async fn lists(from: From, show: impl Fn(&[UsableModel]) -> Value) -> Response {
    match from.usable().await {
        Ok(all) => Json(show(&all)).into_response(),
        Err(why) => refusal(&why, Protocol::Messages),
    }
}
