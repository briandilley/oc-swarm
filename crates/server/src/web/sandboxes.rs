//! Where people manage their own sandboxes. Nobody else's exist here.

use std::{convert::Infallible, time::Duration};

use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{Stream, StreamExt, stream::unfold};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
};
use crate::{
    access::Access,
    commands::{Event, LOST},
    identity::SignedIn,
    lasting::Lasting,
    name::Name,
    resets::Affected,
    sandboxes::{Denied, Sandbox, Sandboxes},
    sessions::Sessions,
    without_asking::UNREAD,
};

/// Shorter than proxies usually wait for more of an answer.
const STILL_RUNNING: Duration = Duration::from_secs(15);
/// A sandbox that stops can be quicker than [`while_allowed`], which knows the reason.
pub const FIND_OUT_WHY: Duration = Duration::from_secs(1);

pub fn router() -> Router<App> {
    Router::new()
        .route("/sandboxes", get(list_all))
        .route("/machines/{id}/sandboxes", get(list).post(create))
        .route("/sandboxes/{id}", get(show).patch(change).delete(remove))
        .route("/sandboxes/{id}/commands", post(run))
        .route("/sandboxes/{id}/sessions", get(affected))
        .route("/sandboxes/{id}/reset", post(reset))
}

async fn list(
    State(access): State<Access>,
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(machine): Ids<Uuid>,
) -> Result<Json<Vec<Sandbox>>, Problem> {
    if access.machine(by.user_id, machine).await?.is_none() {
        return Err(Problem::NOT_FOUND);
    }
    Ok(Json(sandboxes.list(&by, Some(machine)).await?))
}

async fn list_all(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
) -> Result<Json<Vec<Sandbox>>, Problem> {
    Ok(Json(sandboxes.list(&by, None).await?))
}

async fn show(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Sandbox>, Problem> {
    let sandbox = sandboxes.get(&by, id).await?;
    Ok(Json(sandbox.ok_or(Problem::NOT_FOUND)?))
}

#[derive(Deserialize)]
struct NewSandbox {
    name: String,
    /// Whether it stays for all of the person's sessions there.
    #[serde(default)]
    personal: bool,
}

#[derive(Serialize)]
struct Added {
    id: Uuid,
}

async fn create(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(machine): Ids<Uuid>,
    Body(sandbox): Body<NewSandbox>,
) -> Result<Json<Added>, Problem> {
    let name = Name::parse(&sandbox.name).map_err(Problem::mistake)?;
    let id = sandboxes
        .create(&by, machine, &name, sandbox.personal)
        .await??;
    Ok(Json(Added { id }))
}

/// Changes only what is present.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Change {
    running: Option<bool>,
    /// For how long it doesn't go to sleep, whether or not someone uses it. 0 ends that.
    keep_running_hours: Option<i32>,
}

async fn change(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(change): Body<Change>,
) -> Result<StatusCode, Problem> {
    if let Some(running) = change.running {
        sandboxes.set_running(&by, id, running).await??;
    }
    if let Some(hours) = change.keep_running_hours {
        sandboxes.keep_running(&by, id, hours).await??;
    }
    Ok(StatusCode::NO_CONTENT)
}

impl From<Denied> for Problem {
    fn from(denied: Denied) -> Self {
        match denied {
            Denied::Missing => Self::NOT_FOUND,
            Denied::Unavailable(reason) => Self::conflict(reason),
            Denied::Full(full) => Self::conflict(full.reason),
            Denied::Unread(_) => Self::conflict(UNREAD),
        }
    }
}

/// The sessions that the person saw before they decided.
#[derive(Deserialize)]
struct Shown {
    sessions: Vec<Uuid>,
}

/// A personal sandbox needs what the person saw. Others have one session at most.
async fn remove(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    shown: Option<Body<Shown>>,
) -> Result<StatusCode, Problem> {
    let shown = shown.map(|Body(shown)| shown.sessions);
    sessions.delete_sandbox(&by, id, shown.as_deref()).await??;
    Ok(StatusCode::NO_CONTENT)
}

/// What can't go on without this sandbox. May take a while, because it looks at their files.
async fn affected(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Vec<Affected>>, Problem> {
    let affected = sessions.affected_by(&by, id).await?;
    Ok(Json(affected.ok_or(Problem::NOT_FOUND)?))
}

async fn reset(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(shown): Body<Shown>,
) -> Result<Json<Added>, Problem> {
    let id = sessions.reset(&by, id, &shown.sessions).await??;
    Ok(Json(Added { id }))
}

#[derive(Deserialize)]
struct NewCommand {
    command: String,
}

/// Answers with one line of JSON for each event, as they happen. The command stops
/// if the browser leaves before the last one, or if its person may not use the sandbox any more.
async fn run(
    State(sandboxes): State<Sandboxes>,
    State(lasting): State<Lasting>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(new): Body<NewCommand>,
) -> Result<Response, Problem> {
    if new.command.trim().is_empty() || new.command.contains('\0') {
        return Err(Problem::mistake("Enter a command."));
    }
    let command = sandboxes.run(&by, id, &new.command).await??;
    let lines = unfold(Some(command), async |command| {
        let mut command = command?;
        let event = command.next().await;
        // Output may not be text, or may be cut inside a character.
        let (line, last) = match event {
            Event::Stdout(bytes) => (json!({ "stdout": STANDARD.encode(bytes) }), false),
            Event::Stderr(bytes) => (json!({ "stderr": STANDARD.encode(bytes) }), false),
            Event::Exit(code) => (json!({ "exit": code }), true),
            Event::Problem(problem) => (json!({ "problem": problem }), true),
            Event::Lost => {
                sleep(FIND_OUT_WHY).await;
                (json!({ "problem": LOST }), true)
            }
        };
        let line = format!("{line}\n");
        Some((line, (!last).then_some(command)))
    });
    let lost = lasting.used_sandbox_lost(by, id);
    Ok(as_they_happen(while_allowed(lines, lost)))
}

/// An answer that grows with each line.
pub fn as_they_happen(lines: impl Stream<Item = String> + Send + 'static) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "application/x-ndjson"),
        // Asks proxies such as nginx to pass each line on at once.
        (header::HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    let lines = while_running(lines, STILL_RUNNING).map(Ok::<_, Infallible>);
    (headers, axum::body::Body::from_stream(lines)).into_response()
}

/// Ends an answer at once when its person may not see the rest, even in the middle of it. The last
/// line then is the problem that `lost` returns, if any.
pub fn while_allowed(
    lines: impl Stream<Item = String> + Send,
    lost: impl Future<Output = Option<String>> + Send,
) -> impl Stream<Item = String> + Send {
    let start = Some((Box::pin(lines), Box::pin(lost)));
    unfold(start, async |state| {
        let (mut lines, mut lost) = state?;
        tokio::select! {
            // Looked at first, because there may always be another line.
            biased;
            why = &mut lost => Some((format!("{}\n", json!({ "problem": why? })), None)),
            line = lines.next() => Some((line?, Some((lines, lost)))),
        }
    })
}

/// Adds a line whenever there was none for this long. That shows whether the browser
/// is still there, and keeps proxies from giving up on a quiet command.
fn while_running(
    lines: impl Stream<Item = String> + Send,
    quiet: Duration,
) -> impl Stream<Item = String> + Send {
    unfold(Box::pin(lines), move |mut lines| async move {
        let line = match timeout(quiet, lines.next()).await {
            Ok(line) => line?,
            Err(_) => format!("{}\n", json!({ "running": true })),
        };
        Some((line, lines))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream::iter;

    #[tokio::test]
    async fn answers_end_in_the_middle_and_say_why() {
        let endless = || futures_util::stream::repeat("more\n".to_owned());
        let short = iter(["one\n".to_owned()]);
        let never = std::future::pending();
        let all: Vec<_> = while_allowed(short, never).collect().await;
        assert_eq!(all, ["one\n"]);
        let lost = async { Some("It is gone.".into()) };
        let all: Vec<_> = while_allowed(endless(), lost).collect().await;
        assert_eq!(all, ["{\"problem\":\"It is gone.\"}\n"]);
        let signed_out = async { None };
        assert_eq!(while_allowed(endless(), signed_out).count().await, 0);
    }

    #[tokio::test]
    async fn quiet_commands_say_that_they_still_run() {
        let lines = iter([1, 250]).then(async |millis| {
            sleep(Duration::from_millis(millis)).await;
            format!("after {millis}")
        });
        let all: Vec<_> = while_running(lines, Duration::from_millis(100))
            .collect()
            .await;
        let running = "{\"running\":true}\n";
        assert_eq!(all, ["after 1", running, running, "after 250"]);
    }
}
