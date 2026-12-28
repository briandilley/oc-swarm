//! Where the files of a prompt arrive, before the prompt itself.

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
    prompt_files::{LARGEST, NewFile, PromptFiles, TOO_LARGE},
};

/// As long as Linux allows, in bytes.
const LONGEST_NAME: usize = 255;
const LET_FINISH: Duration = Duration::from_secs(5);

pub fn router() -> Router<App> {
    Router::new().route("/prompt-files/{id}", put(receive))
}

#[derive(Deserialize)]
pub struct Named {
    name: String,
}

/// The body is the file itself.
pub async fn receive(
    State(files): State<PromptFiles>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(Named { name }): Query<Named>,
    request: Request,
) -> Result<StatusCode, Problem> {
    if name.is_empty() || name.len() > LONGEST_NAME || name.contains('\0') {
        return Err(Problem::mistake("A file can't have this name."));
    }
    // Needed before it arrives, to know that there is room for all of it.
    let bytes = request.body().size_hint().exact();
    let bytes = bytes.ok_or(Problem::mistake("Say how large this file is."))?;
    let mut parts = request.into_body().into_data_stream();
    let new = NewFile {
        id,
        name,
        bytes: bytes as i64,
    };
    let received = if bytes > LARGEST as u64 {
        Err(Problem::new(StatusCode::PAYLOAD_TOO_LARGE, TOO_LARGE))
    } else {
        files
            .receive(&by, new, &mut parts)
            .await?
            .map_err(Problem::from)
    };
    if received.is_err() {
        let_finish(&mut parts).await;
    }
    received.map(|()| StatusCode::NO_CONTENT)
}

/// Before a refusal. Many browsers only look at an answer once they have sent everything.
pub async fn let_finish(parts: &mut BodyDataStream) {
    let rest = async { while let Some(Ok(_)) = parts.next().await {} };
    let _ = timeout(LET_FINISH, rest).await;
}
