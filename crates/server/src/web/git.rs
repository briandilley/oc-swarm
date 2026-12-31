//! Where people manage their own Git connections, and come back from GitHub. Nobody else's
//! exist here.

use axum::{
    Extension, Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode, header},
    response::Redirect,
    routing::{delete, get, patch, post, put},
};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids, NeedsGitHub, NeedsRepositories},
};
use crate::{
    git::{
        Branches, Change, Checked, Choices, Connection, GitConnections, List, Now, Shown, Trouble,
    },
    github::{Form, Reach},
    identity::SignedIn,
    token::Token,
};

/// Our own page about them.
const PAGE: &str = "/git";

pub fn router() -> Router<App> {
    Router::new()
        .route("/git-connections", get(list).post(begin))
        .route("/git-connections/for", get(choices).post(check))
        .route("/git-connections/repositories", get(repositories))
        .route("/git-connections/branches", post(branches))
        .route(
            "/git-connections/new",
            get(connecting).post(connect).delete(stop_connecting),
        )
        .route("/git-connections/{id}", patch(change).delete(disconnect))
        .route("/git-connections/{id}/repositories", get(reach))
        .route("/git-connections/{id}/sign-in", post(sign_in))
        .route(
            "/git-connections/{id}/sandboxes/{sandbox}",
            put(allow).delete(take_away),
        )
}

/// What devices can do: connect accounts, say that they are theirs, and disconnect them. Which sandboxes may use one is only
/// for the web page after that, because every program on a device can use its token. None of this works on a device
/// whose owner hasn't agreed to it, see `PAGE` in `devices.rs`.
pub fn device_router() -> Router<App> {
    // The names of all private repositories, which an older approval said nothing about.
    let names = Router::new()
        .route("/git-connections/repositories", get(repositories))
        .route("/git-connections/branches", post(branches))
        .layer(Extension(NeedsRepositories));
    Router::new()
        .route("/git-connections", get(list_for_device))
        .route("/git-connections/for", get(choices).post(check))
        .route(
            "/git-connections/new",
            get(connecting).post(connect).delete(stop_connecting),
        )
        .route("/git-connections/{id}", delete(disconnect))
        .route("/git-connections/{id}/yes", post(yes))
        .layer(Extension(NeedsGitHub))
        .merge(names)
}

async fn list_for_device(
    State(git): State<GitConnections>,
    by: SignedIn,
) -> Result<Json<Vec<Shown>>, Problem> {
    let all = git.list(&by).await?.into_iter();
    Ok(Json(all.map(Shown::from).collect()))
}

#[derive(Deserialize)]
struct Yes {
    /// Whether all of the person's personal sandboxes get it, also later ones.
    personal: bool,
}

async fn yes(
    git: State<GitConnections>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(yes): Body<Yes>,
) -> Result<Json<Ended>, Problem> {
    change(git, by, Ids(id), Body(Change::yes(yes.personal))).await
}

/// Where GitHub sends people back to. These change something although browsers only `GET`
/// them, so they need what `state` has. Another site can't know that.
pub fn returning() -> Router<App> {
    Router::new()
        .route("/git/created", get(created))
        .route("/git/allowed", get(allowed))
        // Changes nothing. The page asks GitHub again.
        .route("/git/installed", get(async || Redirect::to(PAGE)))
}

async fn list(
    State(git): State<GitConnections>,
    by: SignedIn,
) -> Result<Json<Vec<Connection>>, Problem> {
    Ok(Json(git.list(&by).await?))
}

#[derive(Deserialize)]
struct Wanted {
    repository: String,
    /// A personal one, if the session begins there.
    sandbox: Option<Uuid>,
    machine: Option<Uuid>,
}

/// Which accounts fit a repository, for older plugins. A proxy in front of the server may write addresses into its log,
/// so everything newer sends names of repositories in the body, see [`check`].
async fn choices(
    State(git): State<GitConnections>,
    by: SignedIn,
    Query(wanted): Query<Wanted>,
) -> Result<Json<Choices>, Problem> {
    let choices = git.choices(&by, &wanted.repository, wanted.sandbox);
    Ok(Json(choices.await?.ok_or(Problem::NOT_FOUND)?))
}

/// Which accounts fit a repository, and what is in the way, before a session begins with it.
async fn check(
    State(git): State<GitConnections>,
    by: SignedIn,
    Body(wanted): Body<Wanted>,
) -> Result<Json<Checked>, Problem> {
    let checked = git.check(&by, &wanted.repository, wanted.sandbox, wanted.machine);
    Ok(Json(checked.await?.ok_or(Problem::NOT_FOUND)?))
}

#[derive(Deserialize)]
struct Within {
    /// A personal one, if the session begins there.
    sandbox: Option<Uuid>,
}

/// All that the person can start a session from.
async fn repositories(
    State(git): State<GitConnections>,
    by: SignedIn,
    Query(within): Query<Within>,
) -> Result<Json<List>, Problem> {
    let all = git.repositories(&by, within.sandbox).await?;
    Ok(Json(all.ok_or(Problem::NOT_FOUND)?))
}

#[derive(Deserialize)]
struct Of {
    repository: String,
    account: Option<Uuid>,
}

async fn branches(
    State(git): State<GitConnections>,
    by: SignedIn,
    Body(of): Body<Of>,
) -> Result<Json<Branches>, Problem> {
    let found = git.branches(&by, &of.repository, of.account).await?;
    let found = found.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(found.map_err(Problem::conflict)?))
}

/// How far the person is with connecting an account, or `null`.
async fn connecting(State(git): State<GitConnections>, by: SignedIn) -> Json<Option<Now>> {
    Json(git.connecting(&by))
}

/// Returns the code that the person has to enter at GitHub.
async fn connect(State(git): State<GitConnections>, by: SignedIn) -> Result<Json<Now>, Problem> {
    Ok(Json(git.connect(&by).await??))
}

async fn stop_connecting(State(git): State<GitConnections>, by: SignedIn) -> StatusCode {
    git.stop_connecting(&by);
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct New {
    /// Whether all of the person's personal sandboxes get it, also later ones.
    personal: bool,
    /// Whether it may change files in `.github/workflows`.
    #[serde(default)]
    workflows: bool,
}

/// Returns the form that the page sends to GitHub.
async fn begin(
    State(git): State<GitConnections>,
    by: SignedIn,
    headers: HeaderMap,
    Body(new): Body<New>,
) -> Result<Json<Form>, Problem> {
    let form = git.begin(&by, origin(&headers), new.personal, new.workflows);
    Ok(Json(form.await??))
}

/// Where someone has our page open.
pub fn origin(headers: &HeaderMap) -> Option<&str> {
    let origin = headers.get(header::ORIGIN)?;
    Some(origin.to_str().unwrap_or_default())
}

/// Without a code, the person changed their mind at GitHub.
#[derive(Deserialize)]
pub struct Returned {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub code: String,
}

async fn created(
    State(git): State<GitConnections>,
    by: Result<SignedIn, Problem>,
    returned: Result<Query<Returned>, QueryRejection>,
) -> Redirect {
    if let Some(back) = while_closed(&git).await {
        return back;
    }
    let (Ok(by), Ok(Query(returned))) = (by, returned) else {
        return back(Trouble::Expired);
    };
    let state = Token::received(&returned.state);
    match git.created(by, state, returned.code).await {
        Ok(Ok(next)) => Redirect::to(next.as_str()),
        Ok(Err(trouble)) => back(trouble),
        Err(error) => failed(&error),
    }
}

async fn allowed(
    State(git): State<GitConnections>,
    by: Result<SignedIn, Problem>,
    returned: Result<Query<Returned>, QueryRejection>,
) -> Redirect {
    if let Some(back) = while_closed(&git).await {
        return back;
    }
    let (Ok(by), Ok(Query(returned))) = (by, returned) else {
        return back(Trouble::Expired);
    };
    let state = Token::received(&returned.state);
    match git.allowed(by, state, returned.code).await {
        Ok(Ok(next)) => Redirect::to(next.as_ref().map_or(PAGE, Url::as_str)),
        Ok(Err(trouble)) => back(trouble),
        Err(error) => failed(&error),
    }
}

/// Where they go if the server is closed after a restore. Has to come before anything uses the
/// code.
async fn while_closed(git: &GitConnections) -> Option<Redirect> {
    match git.is_closed().await {
        Ok(false) => None,
        Ok(true) => Some(back(Trouble::Unclear)),
        Err(error) => Some(failed(&error.into())),
    }
}

/// Never shows an error where GitHub leads. That address has a code in it, and people copy the
/// whole address when they ask someone for help.
fn failed(error: &anyhow::Error) -> Redirect {
    let error = format!("{error:#}");
    tracing::error!(error, "can't connect GitHub");
    back(Trouble::Unclear)
}

/// The page explains it.
fn back(trouble: Trouble) -> Redirect {
    back_to(PAGE, trouble)
}

pub fn back_to(page: &str, trouble: Trouble) -> Redirect {
    let trouble = match trouble {
        Trouble::Expired => "expired",
        Trouble::Refused => "refused",
        Trouble::Unclear => "unclear",
        Trouble::AlreadyConnected => "connected",
        Trouble::Elsewhere => "elsewhere",
    };
    Redirect::to(&format!("{page}?problem={trouble}"))
}

#[derive(Serialize)]
struct SignInAt {
    address: String,
}

async fn sign_in(
    State(git): State<GitConnections>,
    by: SignedIn,
    headers: HeaderMap,
    Ids(id): Ids<Uuid>,
) -> Result<Json<SignInAt>, Problem> {
    let address = git.sign_in(&by, origin(&headers), id).await??;
    Ok(Json(SignInAt {
        address: address.into(),
    }))
}

async fn reach(
    State(git): State<GitConnections>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Reach>, Problem> {
    let reach = git.reach(&by, id).await?.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(reach.map_err(Problem::conflict)?))
}

async fn change(
    State(git): State<GitConnections>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(change): Body<Change>,
) -> Result<Json<Ended>, Problem> {
    let ended = git.change(&by, id, &change).await?;
    let ended = ended.map_err(Problem::mistake)?;
    Ok(Json(Ended {
        ended: ended.ok_or(Problem::NOT_FOUND)?,
    }))
}

#[derive(Serialize)]
struct Ended {
    /// Whether the logins that were there don't work any more. Otherwise the server goes on
    /// trying to end them.
    ended: bool,
}

async fn allow(
    State(git): State<GitConnections>,
    by: SignedIn,
    Ids((id, sandbox)): Ids<(Uuid, Uuid)>,
) -> Result<Json<Ended>, Problem> {
    let ended = git.choose(&by, id, sandbox, true).await?;
    Ok(Json(Ended {
        ended: ended.ok_or(Problem::NOT_FOUND)?,
    }))
}

async fn take_away(
    State(git): State<GitConnections>,
    by: SignedIn,
    Ids((id, sandbox)): Ids<(Uuid, Uuid)>,
) -> Result<Json<Ended>, Problem> {
    let ended = git.choose(&by, id, sandbox, false).await?;
    Ok(Json(Ended {
        ended: ended.ok_or(Problem::NOT_FOUND)?,
    }))
}

async fn disconnect(
    State(git): State<GitConnections>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Ended>, Problem> {
    let ended = git.disconnect(&by, id).await?;
    Ok(Json(Ended {
        ended: ended.ok_or(Problem::NOT_FOUND)?,
    }))
}
