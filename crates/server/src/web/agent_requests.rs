//! Where agent daemons use shared models. The worker says which daemon asks, and only the models
//! that its owner chose for sessions there answer.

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
    model_use::{By, Through},
    models::Models,
};

const NOT_HERE: &str = "This agent can't use shared models right now.";

#[derive(Clone)]
struct From {
    models: Models,
    agent: Uuid,
    host: Uuid,
}

/// Answers one request of an agent daemon.
pub async fn serve(models: Models, host: Uuid, agent: Uuid, stream: Stream) {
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
    answer_one(router.with_state(from), stream).await;
}

impl From {
    async fn ask(&self, protocol: Protocol, request: Request) -> Result<Response, Refusal> {
        let owner = self.models.owner_of(self.host, self.agent).await;
        let person = owner
            .map_err(|error| told(&error.into()))?
            .ok_or_else(|| Refusal::new(403, NOT_HERE))?;
        let request = from_opencode(protocol, &self.models, person, request).await;
        let through = Through::Agent {
            id: self.agent,
            host: self.host,
        };
        let by = By { person, through };
        let request = request.map_err(|problem| told(&problem))?;
        Ok(framed(self.models.ask(by, request)))
    }
}
