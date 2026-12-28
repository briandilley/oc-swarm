//! Where devices offer tools of their own MCP servers to their person's agents. A device only
//! ever asks, so nothing has to reach it from elsewhere. People can look up what became of it.

use std::collections::HashSet;

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
};
use crate::{
    database::Database,
    devices::Devices,
    identity::{Identity, SignedIn},
    shared_calls::{self, Past},
    sharing::{LARGEST_RESULT_KB, Orders, Refused, Returned, SharedServer, Shares, Sharing},
};

const LARGEST_ANNOUNCEMENT: usize = 1024 * 1024;

pub fn router() -> Router<App> {
    Router::new()
        .route("/shared-tools", get(shares))
        .route("/shared-tools/calls", get(calls))
}

/// What the devices of this person share right now.
async fn shares(State(sharing): State<Sharing>, by: SignedIn) -> Json<Vec<Shares>> {
    Json(sharing.shares(by.user_id))
}

#[derive(Deserialize)]
struct Older {
    before: Option<Uuid>,
}

#[derive(Serialize)]
struct Calls {
    calls: Vec<Past>,
    more: bool,
}

/// What this person's agents did with those tools. Nobody else can ask for it.
async fn calls(
    State(database): State<Database>,
    by: SignedIn,
    Query(older): Query<Older>,
) -> Result<Json<Calls>, Problem> {
    let mut calls = shared_calls::list(&database.pool, by.user_id, older.before).await?;
    let more = calls.len() > shared_calls::PAGE_SIZE;
    calls.truncate(shared_calls::PAGE_SIZE);
    Ok(Json(Calls { calls, more }))
}

pub fn device_router() -> Router<App> {
    Router::new()
        .route("/sharing", post(announce))
        .route("/sharing/next", post(next))
        .route("/sharing/leave", post(leave))
        .route("/sharing/results/{call}", post(returned))
        .layer(DefaultBodyLimit::max(LARGEST_ANNOUNCEMENT))
}

#[derive(Deserialize)]
struct Announcement {
    /// One OpenCode on that device, because only one of them shares at a time.
    window: Uuid,
    /// None to stop sharing.
    servers: Vec<SharedServer>,
}

async fn announce(
    State(devices): State<Devices>,
    State(sharing): State<Sharing>,
    by: SignedIn,
    Body(new): Body<Announcement>,
) -> Result<StatusCode, Problem> {
    let shares = !new.servers.is_empty();
    let name = devices.name(&by).await?.ok_or(Problem::SIGN_IN)?;
    match sharing.announce(by.id, by.user_id, &name, new.window, new.servers) {
        Ok(()) => {
            devices.note_sharing(&by, shares).await?;
            Ok(StatusCode::NO_CONTENT)
        }
        Err(Refused::OtherWindow) => Err(Problem::conflict(
            "Another OpenCode on this device shares its MCP servers.",
        )),
        Err(Refused::Mistake(problem)) => Err(Problem::mistake(problem)),
    }
}

#[derive(Deserialize)]
struct Asking {
    window: Uuid,
    /// The calls that it works on, or whose results the server doesn't have yet.
    running: HashSet<Uuid>,
}

/// Answers once there is something to do, or after a while without.
async fn next(
    State(sharing): State<Sharing>,
    State(identity): State<Identity>,
    by: SignedIn,
    Body(asking): Body<Asking>,
) -> Result<Json<Orders>, Problem> {
    tokio::select! {
        orders = sharing.next(by.id, asking.window, &asking.running) => match orders {
            Ok(orders) => Ok(Json(orders)),
            // It has to say again what it shares.
            Err(_) => Err(Problem::NOT_FOUND),
        },
        () = identity.ended(by.id) => Err(Problem::SIGN_IN),
    }
}

#[derive(Deserialize)]
struct Leaving {
    window: Uuid,
}

async fn leave(
    State(sharing): State<Sharing>,
    by: SignedIn,
    Body(leaving): Body<Leaving>,
) -> StatusCode {
    sharing.leave(by.id, leaving.window);
    StatusCode::NO_CONTENT
}

async fn returned(
    State(sharing): State<Sharing>,
    by: SignedIn,
    Ids(call): Ids<Uuid>,
    request: Request,
) -> Result<StatusCode, Problem> {
    const TOO_LARGE: Problem = Problem::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "This result is too large for an agent.",
    );
    // Before reading it, because results are large.
    if !sharing.expects(by.id, call) {
        return Err(Problem::NOT_FOUND);
    }
    let mut room = sharing
        .room()
        .await
        .ok_or_else(|| Problem::conflict("The server has too many results right now."))?;
    let largest = LARGEST_RESULT_KB as usize * 1024;
    let body = to_bytes(request.into_body(), largest).await;
    let body = body.map_err(|_| TOO_LARGE)?;
    let result: Result<Returned, _> = serde_json::from_slice(&body);
    let mut result =
        result.map_err(|_| Problem::mistake("The server didn't understand that result."))?;
    if !result.is_acceptable() {
        return Err(TOO_LARGE);
    }
    let kilobytes = body.len().div_ceil(1024);
    drop(room.split(room.num_permits() - kilobytes));
    result.keep(room);
    if sharing.returned(by.id, call, result) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}
