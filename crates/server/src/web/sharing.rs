//! Where devices offer tools of their own MCP servers to their person's agents. A device only
//! ever asks, so nothing has to reach it from elsewhere. People can look up what became of it.

use std::{collections::HashSet, time::Duration};

use axum::{
    Json, Router,
    body::Body as Arriving,
    extract::{DefaultBodyLimit, Query, State},
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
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
    sharing::{LARGEST_RESULT_KB, Named, Orders, Refused, Returned, SharedServer, Shares, Sharing},
};

const LARGEST_ANNOUNCEMENT: usize = 1024 * 1024;
/// How long nothing of a result may arrive.
const LONGEST_SILENCE: Duration = Duration::from_secs(30);

const TOO_LARGE: Problem = Problem::new(
    StatusCode::PAYLOAD_TOO_LARGE,
    "This result is too large for an agent.",
);
/// Devices try again after these.
const TOO_MANY: Problem = Problem::new(
    StatusCode::SERVICE_UNAVAILABLE,
    "The server has too many results right now.",
);
const TOO_SLOW: Problem = Problem::new(
    StatusCode::SERVICE_UNAVAILABLE,
    "The rest of this result didn't arrive.",
);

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
        // Agents that a device starts get all of these with their descriptions, and it reads what
        // they write. So this tells it nothing that it couldn't find out.
        .route("/shared-tools", get(named))
        .route("/sharing", post(announce))
        .route("/sharing/next", post(next))
        .route("/sharing/leave", post(leave))
        .route("/sharing/results/{call}", post(returned))
        .layer(DefaultBodyLimit::max(LARGEST_ANNOUNCEMENT))
}

/// What a plan can give to an agent, from all devices of this person.
async fn named(State(sharing): State<Sharing>, by: SignedIn) -> Json<Vec<Named>> {
    Json(sharing.named(by.user_id))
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
    headers: HeaderMap,
    arriving: Arriving,
) -> Result<StatusCode, Problem> {
    // Before reading it, because results are large.
    if !sharing.expects(by.id, call) {
        return Err(Problem::NOT_FOUND);
    }
    // Most say how large they are, and are small.
    let size = headers.get(header::CONTENT_LENGTH);
    let size = size.and_then(|size| size.to_str().ok()?.parse::<u64>().ok());
    let kilobytes = match size.map(|size| u32::try_from(size.div_ceil(1024))) {
        Some(Ok(size @ 0..=LARGEST_RESULT_KB)) => size.max(1),
        Some(_) => return Err(TOO_LARGE),
        None => LARGEST_RESULT_KB,
    };
    let room = sharing.room(by.user_id, kilobytes).await;
    let mut room = room.ok_or(TOO_MANY)?;
    let body = tokio::select! {
        body = read(arriving, kilobytes as usize * 1024) => body?,
        () = sharing.unexpected(by.id, call) => return Err(Problem::NOT_FOUND),
    };
    let result: Result<Returned, _> = serde_json::from_slice(&body);
    let mut result =
        result.map_err(|_| Problem::mistake("The server didn't understand that result."))?;
    if !result.is_acceptable() {
        return Err(TOO_LARGE);
    }
    room.shrink(body.len().div_ceil(1024));
    result.keep(room);
    if sharing.returned(by.id, call, result) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

/// Reads a result, unless it is too large or nothing more of it arrives.
async fn read(arriving: Arriving, largest: usize) -> Result<Vec<u8>, Problem> {
    let mut parts = arriving.into_data_stream();
    let mut body = Vec::new();
    loop {
        let part = timeout(LONGEST_SILENCE, parts.next()).await;
        match part.map_err(|_| TOO_SLOW)? {
            None => return Ok(body),
            Some(Err(_)) => return Err(TOO_SLOW),
            Some(Ok(part)) if body.len() + part.len() > largest => return Err(TOO_LARGE),
            Some(Ok(part)) => body.extend_from_slice(&part),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use axum::response::IntoResponse;
    use futures_util::stream::{iter, pending};
    use tokio::time::{Instant, sleep};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn slow_results_arrive_and_those_that_stand_still_end() {
        let slow = || {
            iter(["a", "b", "c"]).then(async |part| {
                sleep(Duration::from_secs(29)).await;
                Ok::<_, Infallible>(part)
            })
        };
        let refused = |read: Result<_, Problem>| read.err().unwrap().into_response().status();
        let all = read(Arriving::from_stream(slow()), 3).await;
        assert_eq!(all.ok().unwrap(), b"abc");
        let large = read(Arriving::from_stream(slow()), 2).await;
        assert_eq!(refused(large), StatusCode::PAYLOAD_TOO_LARGE);

        let began = Instant::now();
        let stuck = Arriving::from_stream(slow().chain(pending()));
        let stuck = read(stuck, 10).await;
        assert_eq!(refused(stuck), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(began.elapsed(), Duration::from_secs(3 * 29 + 30));
    }
}
