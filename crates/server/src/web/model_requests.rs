//! Where devices use shared models. Nothing else of a model server can be reached from here.

use std::{io, time::Duration};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get, post},
};
use futures_util::{StreamExt, stream};
use hyper::body::Body as _;
use serde_json::json;
use tokio::{
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;

use super::{App, Problem, models, prompt_files::let_finish};
use crate::{
    identity::{Identity, SignedIn},
    model_server::Protocol,
    model_use::{self, By, LARGEST, Part, Text, Through},
    models::Models,
};

/// The session in OpenCode that a request belongs to.
const SESSION: &str = "swarm-session";
/// There if it's only about the title of that session.
const TITLE: &str = "swarm-title";
const LONGEST_SESSION: usize = 100;
/// How long a request may take to arrive, and how long nothing of it may come.
const ARRIVES_IN: Duration = Duration::from_secs(5 * 60);
const NOTHING_CAME: Duration = Duration::from_secs(30);

pub fn device_router() -> Router<App> {
    let router = Router::new().route("/shared-models", get(models::usable));
    Protocol::ALL.into_iter().fold(router, |router, protocol| {
        router.route(
            &format!("/shared-models{}", protocol.path()),
            asks(protocol),
        )
    })
}

fn asks(protocol: Protocol) -> MethodRouter<App> {
    post(
        move |State(models), State(identity), by, request| async move {
            ask(protocol, models, identity, by, request).await
        },
    )
}

async fn ask(
    protocol: Protocol,
    models: Models,
    identity: Identity,
    by: SignedIn,
    request: Request,
) -> Result<Response, Problem> {
    let request = from_opencode(protocol, &models, by.user_id, request).await?;
    let by = By {
        person: by.user_id,
        through: Through::Device(identity, by.id),
    };
    Ok(framed(models.ask(by, request)))
}

/// Takes a request that says which session in OpenCode it belongs to.
pub async fn from_opencode(
    protocol: Protocol,
    models: &Models,
    person: Uuid,
    request: Request,
) -> Result<model_use::Request, Problem> {
    let headers = request.headers();
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let session = text(SESSION).filter(|session| session.len() <= LONGEST_SESSION);
    Ok(model_use::Request {
        protocol,
        session: session.map(Into::into),
        title: text(TITLE).is_some(),
        body: receive(models, person, request).await?,
    })
}

/// Takes a whole request, if there is room for it.
pub async fn receive(models: &Models, person: Uuid, request: Request) -> Result<Text, Problem> {
    let bytes = request.body().size_hint().exact();
    let bytes = bytes.map_or(LARGEST, |bytes| {
        usize::try_from(bytes).unwrap_or(usize::MAX)
    });
    let mut parts = request.into_body().into_data_stream();
    let room = if bytes > LARGEST {
        Err(Problem::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "This request is too large. Start a new session, or leave out some pictures.",
        ))
    } else {
        models.room.take(person, bytes).ok_or(Problem::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many large requests are waiting. Try again shortly.",
        ))
    };
    let room = match room {
        Ok(room) => room,
        Err(problem) => {
            let_finish(&mut parts).await;
            return Err(problem);
        }
    };
    let mut text = Vec::new();
    let until = Instant::now() + ARRIVES_IN;
    let incomplete = || Problem::mistake("This request didn't arrive completely. Try again.");
    loop {
        let next = timeout_at(until, timeout(NOTHING_CAME, parts.next())).await;
        match next.ok().and_then(Result::ok).ok_or_else(incomplete)? {
            None => break,
            Some(part) => text.extend(part.map_err(|_| incomplete())?),
        }
        // Without a size, there is only room for this much.
        if text.len() > bytes {
            return Err(incomplete());
        }
    }
    let text = String::from_utf8(text).map_err(|_| incomplete())?;
    Ok(Text { text, room })
}

/// Begins at once, so that nothing on the way gives up while someone waits for their turn: with a
/// line of JSON for each change and now and then, then one with the status, then the answer itself
/// as it is.
pub fn framed(from: mpsc::Receiver<Part>) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream"),
        // Asks proxies such as nginx to pass each part on at once.
        (header::HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    (headers, body(from)).into_response()
}

/// Breaks off if the answer does.
pub fn body(from: mpsc::Receiver<Part>) -> Body {
    let parts = stream::unfold(Some(from), async |from| {
        let mut from = from?;
        let part = match from.recv().await {
            Some(Part::Waiting(at)) => line(at.add_to(json!({}), "waiting")),
            Some(Part::Start { status, kind }) => line(json!({ "status": status, "type": kind })),
            Some(Part::Text(text)) => text,
            Some(Part::End) => return None,
            Some(Part::Broken) | None => {
                let error = io::Error::other("the answer ends in the middle");
                return Some((Err(error), None));
            }
        };
        Some((Ok::<_, io::Error>(part), Some(from)))
    });
    Body::from_stream(parts)
}

fn line(of: serde_json::Value) -> Bytes {
    format!("{of}\n").into()
}
