//! Where Git in a sandbox reads a private repository that the sandbox itself gets no login for. It is
//! at the address of the shared models, because each sandbox reaches the server there.

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use uuid::Uuid;

use crate::{git::GitConnections, github::Reading};

/// What Git asks for when it clones. It names some branches and tags, and no commits that it has.
const LONGEST_ASK: usize = 1024 * 1024;

type From = (GitConnections, Uuid);

/// Everything else that Git could want, such as pushing, has no route.
pub fn router(git: GitConnections, sandbox: Uuid) -> Router {
    Router::new()
        .route("/git/{attempt}/info/refs", get(list))
        .route("/git/{attempt}/git-upload-pack", post(files))
        .layer(DefaultBodyLimit::max(LONGEST_ASK))
        .with_state((git, sandbox))
}

/// Which branches there are.
async fn list(
    State(from): State<From>,
    Path(attempt): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    // The same address with another service would be the start of a push.
    if query.as_deref() != Some("service=git-upload-pack") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let version = version(&headers);
    let kind = "application/x-git-upload-pack-advertisement";
    pass(from, &attempt, Reading::List { version }, kind).await
}

/// The files themselves.
async fn files(
    State(from): State<From>,
    Path(attempt): Path<String>,
    headers: HeaderMap,
    ask: Bytes,
) -> Response {
    let encoding = headers.get(header::CONTENT_ENCODING);
    let reading = Reading::Files {
        version: version(&headers),
        packed: encoding.is_some_and(|one| one == "gzip"),
        ask,
    };
    pass(
        from,
        &attempt,
        reading,
        "application/x-git-upload-pack-result",
    )
    .await
}

fn version(headers: &HeaderMap) -> Option<&'static str> {
    let asked = headers.get("git-protocol")?.to_str().ok()?;
    let known = ["version=1", "version=2"];
    known.into_iter().find(|one| *one == asked)
}

async fn pass((git, sandbox): From, attempt: &str, reading: Reading, kind: &str) -> Response {
    match git.read_for_clone(sandbox, attempt, reading).await {
        Ok(Some(parts)) => {
            let headers = [
                (header::CONTENT_TYPE, kind),
                (header::CACHE_CONTROL, "no-cache"),
            ];
            (headers, Body::from_stream(parts)).into_response()
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            let error = format!("{error:#}");
            tracing::error!(%sandbox, error, "can't pass on a repository");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}
