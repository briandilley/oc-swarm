//! Ports of sandboxes on a person's own computer. Only for devices.

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use hyper::upgrade;
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    App, Problem, ports,
    request::{Body, Ids},
};
use crate::{
    devices::{APPROVE_FOR_SANDBOX, Devices},
    forwards::{self, Forwards},
    identity::SignedIn,
    opened::NoConnection,
};

/// What a connection becomes once both sides agree.
const RAW: &str = "swarm-forward";

pub fn device_router() -> Router<App> {
    Router::new()
        .merge(ports::router())
        .route("/sandboxes/{id}/forwards", post(open))
        .route("/forwards/{id}", get(watch).delete(close))
        .route("/forwards/{id}/connection", get(connect))
}

#[derive(Deserialize)]
struct Open {
    port: std::num::NonZeroU16,
}

async fn open(
    State(forwards): State<Forwards>,
    State(devices): State<Devices>,
    by: SignedIn,
    Ids(sandbox): Ids<Uuid>,
    Body(open): Body<Open>,
) -> Result<Json<Value>, Problem> {
    if !devices.may_reach(&by, sandbox).await? {
        return Err(Problem::conflict(APPROVE_FOR_SANDBOX));
    }
    let id = forwards.open(&by, sandbox, open.port.get()).await??;
    Ok(Json(json!({ "id": id })))
}

/// Answers when the port is closed, or after a while.
async fn watch(
    State(forwards): State<Forwards>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Value>, Problem> {
    let state = forwards.watch(&by, id).await.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(match state {
        forwards::State::Open => json!({ "open": true }),
        forwards::State::Closed(because) => json!({ "open": false, "because": because }),
    }))
}

async fn close(
    State(forwards): State<Forwards>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    if forwards.close(&by, id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

/// Becomes a connection to the program, with nothing between its bytes.
async fn connect(
    State(forwards): State<Forwards>,
    State(devices): State<Devices>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    mut request: Request,
) -> Result<Response, Problem> {
    let asked = request.headers().get(header::UPGRADE);
    if asked.is_none_or(|asked| asked != RAW) {
        return Err(Problem::mistake(
            "This address is only for forwarded ports.",
        ));
    }
    // Its sandbox may have got the login since the port was opened.
    let sandbox = forwards.sandbox_of(&by, id).ok_or(Problem::NOT_FOUND)?;
    if !devices.may_reach(&by, sandbox).await? {
        return Err(Problem::conflict(APPROVE_FOR_SANDBOX));
    }
    let program = match forwards.connect(&by, id).await {
        Some(Ok(program)) => program,
        Some(Err(NoConnection::Problem(problem))) => return Err(Problem::unreachable(problem)),
        Some(Err(NoConnection::Closed)) | None => return Err(Problem::NOT_FOUND),
    };
    let device = upgrade::on(&mut request);
    let port = program.port();
    tokio::spawn(async move {
        let passes_on = async {
            if let Ok(device) = device.await {
                forwards::pass_on(TokioIo::new(device), program).await;
            }
        };
        port.while_open(passes_on).await;
    });
    let headers = [
        (header::CONNECTION, HeaderValue::from_static("Upgrade")),
        (header::UPGRADE, HeaderValue::from_static(RAW)),
    ];
    Ok((StatusCode::SWITCHING_PROTOCOLS, headers).into_response())
}
