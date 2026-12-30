//! Plans for several agents, which people read and approve here. Nobody else's exist here.

use std::collections::HashSet;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
    sessions::{LONGEST_BODY, Who, model},
};
use crate::{
    delegations::{
        Approval, Delegation, Delegations, MOST_HOURS, MOST_MESSAGES, MOST_TASKS, NewTask,
        Proposal, Proposed, USUAL_HOURS, USUAL_MESSAGES,
    },
    identity::SignedIn,
    repositories::Repository,
    without_asking::Read,
};

const LONGEST_CHAT: usize = 200;
const LONGEST_TITLE: usize = 100;
/// Shorter than a prompt, because someone has to read all of them.
const LONGEST_BRIEF: usize = 20_000;
const MOST_TOOLS: usize = 16;

pub fn router() -> Router<App> {
    Router::new()
        .route("/delegations", get(list))
        .route("/delegations/{id}", get(show))
        .route("/delegations/{id}/approve", post(approve))
        .route("/delegations/{id}/end", post(end))
}

/// Only local agents propose something.
pub fn device_router() -> Router<App> {
    router()
        .route("/delegations", post(propose))
        .layer(DefaultBodyLimit::max(LONGEST_BODY))
}

async fn list(
    State(delegations): State<Delegations>,
    by: SignedIn,
) -> Result<Json<Vec<Delegation>>, Problem> {
    Ok(Json(delegations.list(&by).await?))
}

/// With the most that someone can approve.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    #[serde(flatten)]
    delegation: Delegation,
    most_hours: i32,
    most_messages: i32,
}

async fn show(
    State(delegations): State<Delegations>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Shown>, Problem> {
    let delegation = delegations.get(&by, id).await?;
    Ok(Json(Shown {
        delegation: delegation.ok_or(Problem::NOT_FOUND)?,
        most_hours: MOST_HOURS,
        most_messages: MOST_MESSAGES,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct New {
    id: Uuid,
    /// The plan that this changes, if it isn't a new one.
    delegation_id: Option<Uuid>,
    #[serde(default)]
    chat: String,
    hours: Option<i32>,
    messages: Option<i32>,
    tasks: Vec<Task>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Task {
    title: String,
    brief: String,
    machine_id: Uuid,
    /// A personal sandbox, or nothing for a new one.
    sandbox_id: Option<Uuid>,
    ai_connection_id: Uuid,
    model: String,
    /// Both may be empty.
    #[serde(default)]
    repository: String,
    #[serde(default)]
    branch: String,
    /// The MCP servers on devices that it may use.
    #[serde(default)]
    tools: Vec<Tool>,
}

#[derive(Deserialize)]
struct Tool {
    device: Uuid,
    server: Uuid,
}

async fn propose(
    State(delegations): State<Delegations>,
    by: SignedIn,
    Body(new): Body<New>,
) -> Result<Json<Proposed>, Problem> {
    if new.tasks.is_empty() || new.tasks.len() > MOST_TASKS {
        return Err(Problem::mistake(format!(
            "A plan has 1 to {MOST_TASKS} agents."
        )));
    }
    if new.chat.chars().count() > LONGEST_CHAT || new.chat.contains('\0') {
        return Err(Problem::mistake("That isn't the ID of a conversation."));
    }
    let (hours, messages) = limits(
        new.hours.unwrap_or(USUAL_HOURS),
        new.messages.unwrap_or(USUAL_MESSAGES),
    )?;
    let tasks: Result<Vec<_>, _> = new.tasks.into_iter().map(checked).collect();
    let tasks = tasks?;
    // Agents and their owner tell them apart by these.
    let titles: HashSet<_> = tasks.iter().map(|task| task.title.to_lowercase()).collect();
    if titles.len() < tasks.len() {
        return Err(Problem::mistake("Give each agent another title."));
    }
    let proposal = Proposal {
        id: new.id,
        delegation: new.delegation_id,
        chat: new.chat,
        hours,
        messages,
        tasks,
    };
    Ok(Json(delegations.propose(&by, &proposal).await??))
}

fn limits(hours: i32, messages: i32) -> Result<(i32, i32), Problem> {
    if !(1..=MOST_HOURS).contains(&hours) {
        return Err(Problem::mistake(format!(
            "A plan can run for 1 to {MOST_HOURS} hours."
        )));
    }
    if !(0..=MOST_MESSAGES).contains(&messages) {
        return Err(Problem::mistake(format!(
            "A plan can have up to {MOST_MESSAGES} messages."
        )));
    }
    Ok((hours, messages))
}

fn checked(task: Task) -> Result<NewTask, Problem> {
    let title = task.title.trim();
    if title.is_empty() || title.chars().count() > LONGEST_TITLE || title.contains('\0') {
        return Err(Problem::mistake(format!(
            "Give each agent a title of up to {LONGEST_TITLE} characters."
        )));
    }
    if task.brief.trim().is_empty() || task.brief.contains('\0') {
        return Err(Problem::mistake("Say what each agent should do."));
    }
    if task.brief.chars().count() > LONGEST_BRIEF {
        return Err(Problem::mistake(format!(
            "What each agent should do can have up to {LONGEST_BRIEF} characters."
        )));
    }
    if task.tools.len() > MOST_TOOLS {
        return Err(Problem::mistake("That are too many shared tools."));
    }
    Ok(NewTask {
        title: title.into(),
        machine: task.machine_id,
        sandbox: task.sandbox_id,
        ai_connection: task.ai_connection_id,
        model: model(&task.model)?,
        repository: Repository::parse(&task.repository, &task.branch).map_err(Problem::mistake)?,
        tools: task
            .tools
            .iter()
            .map(|one| (one.device, one.server))
            .collect(),
        brief: task.brief,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewApproval {
    /// The one that the person sees.
    version: i32,
    hours: i32,
    messages: i32,
    /// The tasks whose agents work without asking. Devices that don't know this show that all of them ask.
    #[serde(default)]
    without_asking: Vec<Uuid>,
    /// What the person read about that in the plan.
    #[serde(default)]
    read: Vec<Read>,
}

async fn approve(
    State(delegations): State<Delegations>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(new): Body<NewApproval>,
) -> Result<StatusCode, Problem> {
    let (hours, messages) = limits(new.hours, new.messages)?;
    let approval = Approval {
        version: new.version,
        hours,
        messages,
        without_asking: new.without_asking,
        read: new.read,
    };
    delegations.approve(&by, id, &approval).await??;
    Ok(StatusCode::NO_CONTENT)
}

/// Also refuses one that waits for approval.
async fn end(
    State(delegations): State<Delegations>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    who: Option<Body<Who>>,
) -> Result<StatusCode, Problem> {
    let Who { by_agent } = who.map(|Body(who)| who).unwrap_or_default();
    delegations.end(&by, id, by_agent).await??;
    Ok(StatusCode::NO_CONTENT)
}
