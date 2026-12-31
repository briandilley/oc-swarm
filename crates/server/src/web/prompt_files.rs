//! Where the files of a prompt arrive, before the prompt itself. See `phones` for those from phones.

use std::time::Duration;

use axum::{
    Router,
    body::BodyDataStream,
    extract::{Query, Request, State},
    http::StatusCode,
    routing::put,
};
use futures_util::StreamExt;
use hyper::body::Body;
use serde::Deserialize;
use tokio::time::timeout;
use uuid::Uuid;

use super::{App, Problem, request::Ids};
use crate::{
    identity::SignedIn,
    prompt_files::{MOST_AT_ONCE, NewFile, NotTaken, PromptFiles, TOO_LARGE},
};

/// As long as Linux allows, in bytes.
const LONGEST_NAME: usize = 255;
const LET_FINISH: Duration = Duration::from_secs(5);

pub fn router() -> Router<App> {
    Router::new().route("/prompt-files/{id}", put(receive))
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

/// The body is the file itself.
async fn receive(
    State(files): State<PromptFiles>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(Named { name }): Query<Named>,
    request: Request,
) -> Result<StatusCode, Problem> {
    take(&files, &by, id, name, request).await??;
    Ok(StatusCode::NO_CONTENT)
}

/// Has the same rules for everything that sends files.
pub async fn take(
    files: &PromptFiles,
    by: &SignedIn,
    id: Uuid,
    name: String,
    request: Request,
) -> anyhow::Result<Result<(), NotTaken>> {
    if name.is_empty() || name.len() > LONGEST_NAME || name.contains('\0') {
        return Ok(Err(NotTaken::Mistake("A file can't have this name.")));
    }
    // Needed before it arrives, to know that there is room for all of it.
    let Some(bytes) = request.body().size_hint().exact() else {
        return Ok(Err(NotTaken::Mistake("Say how large this file is.")));
    };
    let bytes = i64::try_from(bytes).unwrap_or(i64::MAX);
    let mut parts = request.into_body().into_data_stream();
    let new = NewFile { id, name, bytes };
    let received = files.receive(by, new, &mut parts).await?;
    if received.is_err() {
        let_finish(&mut parts).await;
    }
    Ok(received)
}

impl From<NotTaken> for Problem {
    fn from(why: NotTaken) -> Self {
        match why {
            NotTaken::Mistake(reason) => Self::mistake(reason),
            NotTaken::TooLarge => Self::new(StatusCode::PAYLOAD_TOO_LARGE, TOO_LARGE),
            NotTaken::Busy => Self::conflict(format!(
                "You are sending {MOST_AT_ONCE} files already. Wait until one is done."
            )),
            NotTaken::NoRoom(reason) | NotTaken::Failed(reason) => Self::conflict(reason),
            NotTaken::CutOff => Self::conflict("The upload was cut off."),
        }
    }
}

/// Before a refusal. Many browsers only look at an answer once they have sent everything.
pub async fn let_finish(parts: &mut BodyDataStream) {
    let rest = async { while let Some(Ok(_)) = parts.next().await {} };
    let _ = timeout(LET_FINISH, rest).await;
}
