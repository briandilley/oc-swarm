//! Where administrators connect the bot in Slack, and choose what it works with and where.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    response::Redirect,
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    App, Problem, ai, git,
    request::{Administrator, Body, Ids},
};
use crate::{
    agent_models::Offered,
    ai::{AiConnection, AiConnections},
    git::{GitConnections, Trouble},
    github::Form,
    identity::SignedIn,
    models::Models,
    plans::Plans,
    providers::Model,
    sessions::Sessions,
    slack::{
        ChannelToChoose, MachineToChoose, Shown, SlackBot, Tokens,
        code::{Code, Reach},
        limits::Settings,
        questions::{Commands, PersonToChoose},
    },
    token::Token,
    vault::Secret,
};

/// Longer than any of Slack's.
const LONGEST_TOKEN: usize = 500;
const LONGEST_MODEL: usize = 200;

pub fn router() -> Router<App> {
    Router::new()
        .route(
            "/slack-bot",
            get(show).post(connect).patch(connect).delete(remove),
        )
        .route("/slack-bot/machine", put(choose_machine))
        .route("/slack-bot/model", put(choose_model))
        .route("/slack-bot/commands", put(choose_commands))
        .route("/slack-bot/people", get(people).put(choose_people))
        .route("/slack-bot/code", put(choose_code))
        .route("/slack-bot/limit", put(choose_limit))
        .route(
            "/slack-bot/channels/{channel}/settings",
            put(choose_settings),
        )
        .route(
            "/slack-bot/github",
            post(begin_github).delete(disconnect_github),
        )
        .route("/slack-bot/github/repositories", get(repositories))
        .route(
            "/slack-bot/channels/{channel}/repositories",
            put(choose_repositories),
        )
        .route("/slack-bot/ai-connections", get(connections).post(add))
        .route("/slack-bot/ai-connections/{id}", delete(disconnect))
        .route("/slack-bot/ai-connections/{id}/models", get(models))
        .route("/slack-bot/channels", get(channels))
        .route(
            "/slack-bot/channels/{channel}",
            put(turn_on).delete(turn_off),
        )
}

/// Where GitHub sends administrators back to. Like the ways back in `git.rs`.
pub fn returning() -> Router<App> {
    Router::new().route("/slack-bot/created", get(created))
}

/// What to give Slack to create the app. The bot only hears channels that it is invited to.
fn manifest() -> Value {
    json!({
        "display_information": {
            "name": "Swarm",
            "description": "Gives work to an agent of your OpenCode Swarm",
        },
        "features": { "bot_user": { "display_name": "swarm", "always_online": true } },
        "oauth_config": { "scopes": { "bot": [
            "channels:history", "channels:read", "chat:write", "groups:history", "groups:read",
            "files:read", "users:read",
        ] } },
        "settings": {
            "event_subscriptions": { "bot_events": [
                "channel_shared", "member_joined_channel", "message.channels", "message.groups",
            ] },
            "interactivity": { "is_enabled": true },
            "org_deploy_enabled": false,
            "socket_mode_enabled": true,
            "token_rotation_enabled": false,
        },
    })
}

#[derive(Serialize)]
struct Page {
    manifest: Value,
    machines: Vec<MachineToChoose>,
    bot: Option<Shown>,
}

async fn show(
    State(slack): State<SlackBot>,
    Administrator(_): Administrator,
) -> Result<Json<Page>, Problem> {
    Ok(Json(Page {
        manifest: manifest(),
        machines: slack.machines().await?,
        bot: slack.show().await?,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entered {
    /// Empty or missing to keep the saved one, like the other.
    app_token: Option<Secret>,
    bot_token: Option<Secret>,
}

fn token(entered: Option<&Secret>, begins: &str, what: &str) -> Result<Option<Secret>, Problem> {
    let text = entered.map_or("", |token| token.reveal().trim());
    if text.is_empty() {
        return Ok(None);
    }
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.%".contains(&byte);
    if !text.starts_with(begins) || text.len() > LONGEST_TOKEN || !text.bytes().all(allowed) {
        return Err(Problem::mistake(format!(
            "That isn't the {what}. It begins with {begins}. Copy it again."
        )));
    }
    Ok(Some(Secret::new(text)))
}

async fn connect(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Body(entered): Body<Entered>,
) -> Result<StatusCode, Problem> {
    let tokens = Tokens {
        app: token(entered.app_token.as_ref(), "xapp-", "app-level token")?,
        bot: token(entered.bot_token.as_ref(), "xoxb-", "bot token")?,
    };
    let saved = slack.connect(&by, &tokens).await?;
    saved.or_problem("bot", "")
}

async fn remove(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
) -> Result<StatusCode, Problem> {
    slack.remove(&by).await?.or_problem("bot", "")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChosenMachine {
    machine_id: Uuid,
}

async fn choose_machine(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Body(chosen): Body<ChosenMachine>,
) -> Result<StatusCode, Problem> {
    let saved = slack.choose_machine(&by, chosen.machine_id).await?;
    saved.or_problem("machine", "")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChosenModel {
    ai_connection_id: Uuid,
    model: String,
}

impl ChosenModel {
    fn name(&self) -> Result<&str, Problem> {
        let model = self.model.trim();
        if model.is_empty() || model.len() > LONGEST_MODEL {
            return Err(Problem::mistake("Choose a model."));
        }
        Ok(model)
    }
}

async fn choose_model(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Body(chosen): Body<ChosenModel>,
) -> Result<StatusCode, Problem> {
    let model = chosen.name()?;
    let connection = chosen.ai_connection_id;
    let saved = slack.choose_model(&by, connection, model).await?;
    saved.or_problem("model", "")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChosenCommands {
    commands: Commands,
    allowed_commands: Vec<String>,
}

async fn choose_commands(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Body(chosen): Body<ChosenCommands>,
) -> Result<StatusCode, Problem> {
    let list = &chosen.allowed_commands;
    let saved = slack.choose_commands(&by, chosen.commands, list).await?;
    saved.or_problem("bot", "")
}

async fn people(
    State(slack): State<SlackBot>,
    Administrator(_): Administrator,
) -> Result<Json<Vec<PersonToChoose>>, Problem> {
    let found = slack.people().await?;
    Ok(Json(found.map_err(Problem::conflict)?))
}

/// Everyone in the channel, unless there is a list.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChosenPeople {
    work_for: Option<Vec<String>>,
    allow_for: Option<Vec<String>>,
}

async fn choose_people(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Body(chosen): Body<ChosenPeople>,
) -> Result<StatusCode, Problem> {
    let saved = slack.choose_people(&by, chosen.work_for, chosen.allow_for);
    saved.await?.or_problem("bot", "")
}

#[derive(Deserialize)]
struct NewApp {
    /// Empty for the administrator's own account.
    #[serde(default)]
    organization: String,
}

/// Returns the form that the page sends to GitHub.
async fn begin_github(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    headers: HeaderMap,
    Body(new): Body<NewApp>,
) -> Result<Json<Form>, Problem> {
    let organization = Some(new.organization.trim()).filter(|name| !name.is_empty());
    let form = slack.begin_github(&by, git::origin(&headers), organization);
    Ok(Json(form.await??))
}

async fn created(
    State(slack): State<SlackBot>,
    State(connections): State<GitConnections>,
    by: Result<Administrator, Problem>,
    returned: Result<Query<git::Returned>, QueryRejection>,
) -> Redirect {
    let back = |trouble| git::back_to("/slack-bot", trouble);
    // Has to come before anything uses the code.
    if !matches!(connections.is_closed().await, Ok(false)) {
        return back(Trouble::Unclear);
    }
    let (Ok(Administrator(by)), Ok(Query(returned))) = (by, returned) else {
        return back(Trouble::Expired);
    };
    let state = Token::received(&returned.state);
    match slack.created_github(by, state, returned.code).await {
        Ok(Ok(next)) => Redirect::to(next.as_str()),
        Ok(Err(trouble)) => back(trouble),
        Err(error) => {
            let error = format!("{error:#}");
            tracing::error!(error, "can't connect GitHub for the bot in Slack");
            back(Trouble::Unclear)
        }
    }
}

async fn disconnect_github(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
) -> Result<StatusCode, Problem> {
    slack.disconnect_github(&by).await?.or_problem("app", "")
}

async fn repositories(
    State(slack): State<SlackBot>,
    Administrator(_): Administrator,
) -> Result<Json<Reach>, Problem> {
    let reach = slack.reach().await?;
    Ok(Json(reach.map_err(Problem::conflict)?))
}

#[derive(Deserialize)]
struct ChosenRepositories {
    repositories: Vec<i64>,
}

async fn choose_repositories(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Path(channel): Path<String>,
    Body(chosen): Body<ChosenRepositories>,
) -> Result<StatusCode, Problem> {
    let saved = slack.choose_repositories(&by, &channel, &chosen.repositories);
    saved.await?.or_problem("channel", "")
}

#[derive(Deserialize)]
struct ChosenCode {
    code: Code,
}

async fn choose_code(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Body(chosen): Body<ChosenCode>,
) -> Result<StatusCode, Problem> {
    let saved = slack.choose_code(&by, chosen.code).await?;
    saved.or_problem("bot", "")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChosenLimit {
    /// Missing for no limit.
    daily_tokens: Option<i64>,
}

async fn choose_limit(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Body(chosen): Body<ChosenLimit>,
) -> Result<StatusCode, Problem> {
    let saved = slack.choose_limit(&by, chosen.daily_tokens).await?;
    saved.or_problem("bot", "")
}

/// What counts only in a channel. Without them, the bot's do.
#[derive(Deserialize)]
struct ChosenInChannel {
    settings: Option<Settings>,
    model: Option<ChosenModel>,
}

async fn choose_settings(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Path(channel): Path<String>,
    Body(chosen): Body<ChosenInChannel>,
) -> Result<StatusCode, Problem> {
    let model = match &chosen.model {
        Some(model) => Some((model.ai_connection_id, model.name()?)),
        None => None,
    };
    let saved = slack.choose_settings(&by, &channel, chosen.settings, model);
    saved.await?.or_problem("channel", "")
}

/// Its AI connections are its own, and administrators look after them.
async fn bot(slack: &SlackBot) -> Result<SignedIn, Problem> {
    slack.user().await?.ok_or(Problem::NOT_FOUND)
}

#[derive(Serialize)]
struct Connections {
    own: Vec<AiConnection>,
    /// The models that are shared with it, as one more connection.
    shared: Option<Offered>,
}

async fn connections(
    State(slack): State<SlackBot>,
    State(connections): State<AiConnections>,
    State(shared): State<Models>,
    Administrator(_): Administrator,
) -> Result<Json<Connections>, Problem> {
    let bot = bot(&slack).await?;
    Ok(Json(Connections {
        own: connections.list(&bot).await?,
        shared: shared.offered(&bot).await?,
    }))
}

async fn add(
    State(slack): State<SlackBot>,
    State(connections): State<AiConnections>,
    Administrator(by): Administrator,
    Body(new): Body<ai::NewConnection>,
) -> Result<Json<ai::Added>, Problem> {
    let bot = bot(&slack).await?;
    let added = ai::add_for(&connections, &bot, &new).await?;
    slack.note(&by, "Added an AI connection").await?;
    Ok(added)
}

async fn disconnect(
    State(slack): State<SlackBot>,
    State(sessions): State<Sessions>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<Json<ai::Disconnected>, Problem> {
    let bot = bot(&slack).await?;
    let done = ai::disconnect_for(sessions, bot, id).await?;
    slack.note(&by, "Disconnected an AI connection").await?;
    Ok(done)
}

async fn models(
    State(slack): State<SlackBot>,
    connections: State<AiConnections>,
    plans: State<Plans>,
    shared: State<Models>,
    Administrator(_): Administrator,
    id: Ids<Uuid>,
) -> Result<Json<Vec<Model>>, Problem> {
    let bot = bot(&slack).await?;
    ai::models(connections, plans, shared, bot, id).await
}

async fn channels(
    State(slack): State<SlackBot>,
    Administrator(_): Administrator,
) -> Result<Json<Vec<ChannelToChoose>>, Problem> {
    let found = slack.channels().await?;
    Ok(Json(found.map_err(Problem::conflict)?))
}

async fn turn_on(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Path(channel): Path<String>,
) -> Result<StatusCode, Problem> {
    slack
        .turn_on(&by, &channel)
        .await?
        .or_problem("channel", "")
}

async fn turn_off(
    State(slack): State<SlackBot>,
    Administrator(by): Administrator,
    Path(channel): Path<String>,
) -> Result<StatusCode, Problem> {
    slack
        .turn_off(&by, &channel)
        .await?
        .or_problem("channel", "")
}
