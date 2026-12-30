//! Where people sign in to their own Claude plans, see them and sign out. Devices can do
//! all of that but sign in, because Claude Code's own sign-in needs a person and a browser.

use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::Response,
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use swarm_protocol::v1::ClaudeAccount;
use uuid::Uuid;

use super::{
    App, Problem,
    request::{At, Body, Ids, Listed},
    terminals::{Show, Size, show_until},
};
use crate::{
    claude::Plan,
    claude_sign_in::ClaudeSignIns,
    identity::SignedIn,
    name::Name,
    plans::{CLAUDE, Plans},
};

pub fn router() -> Router<App> {
    Router::new()
        .route("/claude-plans", get(list).post(add))
        .route("/claude-plans/{id}", delete(sign_out))
        .route("/claude-plans/{id}/start", post(start))
        .route("/claude-plans/{id}/own", post(make_own))
        .route(
            "/claude-plans/{id}/sign-in",
            get(is_running).post(sign_in).delete(cancel),
        )
        .route("/claude-plans/{id}/sign-in/show", post(show))
}

pub async fn list(
    State(plans): State<Plans>,
    by: SignedIn,
    Query(listed): Query<Listed>,
) -> Result<Json<Vec<Plan>>, Problem> {
    Ok(Json(listed.of(plans.claude(&by).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct New {
    machine_id: Uuid,
    name: String,
}

#[derive(Serialize)]
pub struct Added {
    id: Uuid,
}

pub async fn add(
    State(plans): State<Plans>,
    by: SignedIn,
    Body(new): Body<New>,
) -> Result<Json<Added>, Problem> {
    let name = Name::parse(&new.name).map_err(Problem::mistake)?;
    match plans.add_claude(&by, new.machine_id, &name).await?? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("connection", name.as_str())),
    }
}

#[derive(Deserialize)]
pub struct Named {
    name: String,
}

/// For a login that is for another account than the others of its plan.
pub async fn make_own(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
    Body(new): Body<Named>,
) -> Result<Json<Added>, Problem> {
    let name = Name::parse(&new.name).map_err(Problem::mistake)?;
    let login = plans.login_of(&by, CLAUDE, id, machine_id).await??;
    match plans.make_own(&by, CLAUDE, login, &name).await?? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("connection", name.as_str())),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    machine_id: Uuid,
}

pub async fn start(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(start): Body<Start>,
) -> Result<StatusCode, Problem> {
    plans.start_claude(&by, id, start.machine_id).await??;
    Ok(StatusCode::NO_CONTENT)
}

/// The login itself is gone once its host is connected.
pub async fn sign_out(
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
) -> Result<StatusCode, Problem> {
    let login = plans.login_of(&by, CLAUDE, id, machine_id).await??;
    // Goes on if the browser leaves.
    let ending = tokio::spawn(async move { plans.sign_out(&by, CLAUDE, login).await });
    if ending.await.map_err(anyhow::Error::from)?? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

/// Says whether Claude Code waits for the person in a terminal, wherever they started that.
async fn is_running(
    State(sign_ins): State<ClaudeSignIns>,
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(plan): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
) -> Result<Json<Value>, Problem> {
    let login = plans.login_of(&by, CLAUDE, plan, machine_id).await??;
    let running = sign_ins.is_running(&by, login).await??;
    Ok(Json(json!({ "running": running })))
}

/// The ways that Claude Code offers. The worker makes the command.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Account {
    Plan,
    Sso,
    Console,
}

impl From<Account> for ClaudeAccount {
    fn from(account: Account) -> Self {
        match account {
            Account::Plan => Self::Plan,
            Account::Sso => Self::Sso,
            Account::Console => Self::Console,
        }
    }
}

#[derive(Deserialize)]
struct SignIn {
    account: Account,
    size: Size,
}

/// Does nothing if it runs already.
async fn sign_in(
    State(sign_ins): State<ClaudeSignIns>,
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(plan): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
    Body(new): Body<SignIn>,
) -> Result<StatusCode, Problem> {
    let (account, size) = (new.account.into(), new.size.into());
    let login = plans.login_of(&by, CLAUDE, plan, machine_id).await??;
    sign_ins.start(&by, login, account, size).await??;
    Ok(StatusCode::NO_CONTENT)
}

/// Answers like any other terminal.
async fn show(
    State(sign_ins): State<ClaudeSignIns>,
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(plan): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
    Body(show): Body<Show>,
) -> Result<Response, Problem> {
    let login = plans.login_of(&by, CLAUDE, plan, machine_id).await??;
    let shown = sign_ins.show(&by, login, show.of(login, &by)).await??;
    Ok(show_until(shown, sign_ins.over(by, login)))
}

async fn cancel(
    State(sign_ins): State<ClaudeSignIns>,
    State(plans): State<Plans>,
    by: SignedIn,
    Ids(plan): Ids<Uuid>,
    Query(At { machine_id }): Query<At>,
) -> Result<StatusCode, Problem> {
    let login = plans.login_of(&by, CLAUDE, plan, machine_id).await??;
    // Goes on if the browser leaves.
    let ending = tokio::spawn(async move { sign_ins.cancel(&by, login).await });
    if ending.await.map_err(anyhow::Error::from)?? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}
