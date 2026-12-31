//! Where agent daemons use shared models. The worker says which daemon asks, and the daemon for
//! which session. Only the model answers that its owner chose for that one.

use axum::{
    Router,
    extract::{Request, State},
    response::Response,
    routing::post,
};
use swarm_protocol::streams::Stream;
use uuid::Uuid;

use super::{
    model_requests::{framed, from_opencode},
    sandbox_models::{answer_one, refusal, told},
};
use crate::{
    model_request::Refusal,
    model_server::Protocol,
    model_use::{By, NOT_CHOSEN, Through},
    models::Models,
};

/// There if a daemon names the session that its owner started, also for subagents. Older ones name
/// the subagent's own, which nobody here knows.
const IS_ROOT: &str = "swarm-session-is-root";
const NOT_HERE: &str = "This agent can't use shared models right now.";

#[derive(Clone)]
struct From {
    models: Models,
    agent: Uuid,
    host: Uuid,
}

/// Answers one request of an agent daemon.
pub async fn serve(models: Models, host: Uuid, agent: Uuid, stream: Stream, says_what_moves: bool) {
    let from = From {
        models,
        agent,
        host,
    };
    let router = Protocol::ALL
        .into_iter()
        .fold(Router::new(), |router, protocol| {
            let asks = post(move |State(from): State<From>, request| async move {
                let answer = from.ask(protocol, request).await;
                answer.unwrap_or_else(|why| refusal(&why, protocol))
            });
            router.route(protocol.path(), asks)
        });
    answer_one(router.with_state(from), stream, says_what_moves).await;
}

impl From {
    async fn ask(&self, protocol: Protocol, request: Request) -> Result<Response, Refusal> {
        let owner = self.models.owner_of(self.host, self.agent).await;
        let person = owner
            .map_err(|error| told(&error.into()))?
            .ok_or_else(|| Refusal::new(403, NOT_HERE))?;
        let is_root = request.headers().contains_key(IS_ROOT);
        let request = from_opencode(protocol, &self.models, person, request).await;
        let request = request.map_err(|problem| told(&problem))?;
        let session = if is_root {
            let session = request.session.as_deref();
            let session = session.and_then(|id| Uuid::parse_str(id.strip_prefix("ses_")?).ok());
            Some(session.ok_or_else(|| Refusal::new(403, NOT_CHOSEN))?)
        } else {
            None
        };
        let through = Through::Agent {
            id: self.agent,
            host: self.host,
            session,
        };
        let by = By { person, through };
        Ok(framed(self.models.ask(by, request)))
    }
}
