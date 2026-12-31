//! Where people sign in to their own Claude plans, see them and sign out. Devices can do
//! all of that but sign in, because Claude Code's own sign-in needs a person and a browser.

use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use swarm_protocol::v1::ClaudeAccount;
use uuid::Uuid;

use super::{
    App, Problem,
    plans::{self, Added, OfPlan},
    request::{At, Body, Ids, Listed, Whose},
    terminals::{Show, Size, show_until},
};
use crate::{
    claude::Plan,
    claude_sign_in::ClaudeSignIns,
    name::Name,
    plans::{CLAUDE, Plans},
};

/// Also for those of a bot, below its own path.
pub fn router<W: Whose>() -> Router<App> {
    plans::page_router::<W>("/claude-plans/{id}", CLAUDE)
        .route("/claude-plans", get(list::<W>).post(add::<W>))
        .route("/claude-plans/{id}/start", post(start::<W>))
        .route(
            "/claude-plans/{id}/sign-in",
            get(is_running::<W>).post(sign_in::<W>).delete(cancel::<W>),
        )
        .route("/claude-plans/{id}/sign-in/show", post(show::<W>))
}

pub async fn list<W: Whose>(
    State(plans): State<Plans>,
    by: W,
    Query(listed): Query<Listed>,
) -> Result<Json<Vec<Plan>>, Problem> {
    let by = by.signed_in();
    Ok(Json(listed.of(plans.claude(&by).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct New {
    machine_id: Uuid,
    name: String,
}

pub async fn add<W: Whose>(
    State(plans): State<Plans>,
    by: W,
    Body(new): Body<New>,
) -> Result<Json<Added>, Problem> {
    let by = by.signed_in();
    let name = Name::parse(&new.name).map_err(Problem::mistake)?;
    match plans.add_claude(&by, new.machine_id, &name).await?? {
        Some(id) => Ok(Json(Added { id })),
        None => Err(Problem::name_taken("connection", name.as_str())),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    machine_id: Uuid,
}

pub async fn start<W: Whose>(
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id }): Ids<OfPlan>,
    Body(start): Body<Start>,
) -> Result<StatusCode, Problem> {
    let by = by.signed_in();
    plans.start_claude(&by, id, start.machine_id).await??;
    Ok(StatusCode::NO_CONTENT)
}

/// Says whether Claude Code waits for the person in a terminal, wherever they started that.
async fn is_running<W: Whose>(
    State(sign_ins): State<ClaudeSignIns>,
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id: plan }): Ids<OfPlan>,
    Query(At { machine_id }): Query<At>,
) -> Result<Json<Value>, Problem> {
    let by = by.signed_in();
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
async fn sign_in<W: Whose>(
    State(sign_ins): State<ClaudeSignIns>,
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id: plan }): Ids<OfPlan>,
    Query(At { machine_id }): Query<At>,
    Body(new): Body<SignIn>,
) -> Result<StatusCode, Problem> {
    let by = by.signed_in();
    let (account, size) = (new.account.into(), new.size.into());
    let login = plans.login_of(&by, CLAUDE, plan, machine_id).await??;
    sign_ins.start(&by, login, account, size).await??;
    Ok(StatusCode::NO_CONTENT)
}

/// Answers like any other terminal.
async fn show<W: Whose>(
    State(sign_ins): State<ClaudeSignIns>,
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id: plan }): Ids<OfPlan>,
    Query(At { machine_id }): Query<At>,
    Body(show): Body<Show>,
) -> Result<Response, Problem> {
    let by = by.signed_in();
    let login = plans.login_of(&by, CLAUDE, plan, machine_id).await??;
    let shown = sign_ins.show(&by, login, show.of(login, &by)).await??;
    Ok(show_until(shown, sign_ins.over(by, login)))
}

async fn cancel<W: Whose>(
    State(sign_ins): State<ClaudeSignIns>,
    State(plans): State<Plans>,
    by: W,
    Ids(OfPlan { id: plan }): Ids<OfPlan>,
    Query(At { machine_id }): Query<At>,
) -> Result<StatusCode, Problem> {
    let by = by.signed_in();
    let login = plans.login_of(&by, CLAUDE, plan, machine_id).await??;
    // Goes on if the browser leaves.
    let ending = tokio::spawn(async move { sign_ins.cancel(&by, login).await });
    if ending.await.map_err(anyhow::Error::from)?? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}
