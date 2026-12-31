//! Where people set up their bots. Someone else's bot isn't there, also for administrators.

use axum::{
    Json, Router,
    extract::{FromRequestParts, Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode, request::Parts},
    response::Redirect,
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{
    App, Problem, ai, chatgpt, claude, git,
    request::{Administrator, Body, Ids, Whose},
};
use crate::{
    agent_models::{NotForBot, Offered},
    ai::{AiConnection, AiConnections},
    bots::{
        Bots, Mine,
        administrators::OfAnyone,
        app::{AskedApp, Link, NoLink},
        code::{Code, Reach},
        guests::{GuestKind, Rights},
        owner::NewCode,
        questions::Commands,
        service::Kind,
        settings::{Change, Listed, Shown, ToChoose},
    },
    git::{GitConnections, Trouble},
    github::Form,
    identity::SignedIn,
    models::Models,
    name::Name,
    plans::Plans,
    providers::Model,
    sessions::Sessions,
    token::Token,
    vault::Secret,
};

/// Longer than any that a service gives.
const LONGEST_SECRET: usize = 500;
const LONGEST_MODEL: usize = 200;
/// Of what a service calls someone or something.
const LONGEST_ID: usize = 100;

pub fn router() -> Router<App> {
    Router::new()
        .route("/bots", get(list).post(add))
        .route("/bots/{bot}", get(show).patch(change).delete(remove))
        .route("/bots/{bot}/secrets", put(set_secrets))
        .route("/all-bots", get(list_all))
        .route("/all-bots/{id}", delete(remove_any))
        .route("/all-bots/{id}/stopped", put(set_stopped))
        .route("/bots/{bot}/code", post(new_code).delete(drop_code))
        .route("/bots/{bot}/account", put(confirm_account))
        .route("/bots/{bot}/people", get(people))
        .route("/bots/{bot}/roles", get(roles))
        .route("/bots/{bot}/channels", get(channels))
        .route("/bots/{bot}/channels/{id}", get(channel))
        .route(
            "/bots/{bot}/guests/{kind}/{id}",
            put(set_guest).delete(remove_guest),
        )
        .route("/bots/{bot}/ai-connections", get(connections).post(connect))
        .route("/bots/{bot}/ai-connections/{id}", delete(disconnect))
        .route("/bots/{bot}/ai-connections/{id}/models", get(models))
        // With the bot's own logins, which only its agent daemon has.
        .nest("/bots/{bot}", claude::router::<Mine>())
        .nest("/bots/{bot}", chatgpt::router::<Mine>())
        .route(
            "/bots/{bot}/github",
            post(begin_github).delete(disconnect_github),
        )
        .route("/bots/{bot}/github/link", post(link_github))
        .route("/bots/{bot}/github/confirm", post(confirm_github))
        .route("/bots/{bot}/github/repositories", get(reach))
        .route("/bots/{bot}/repositories", put(choose_repositories))
        .route(
            "/bots/{bot}/channels/{id}/repositories",
            put(choose_repositories_of),
        )
        // For the owner of an organization, who may have no account here.
        .route("/bot-app/{link}", get(asked_app).post(begin_with_link))
}

/// Where GitHub sends people back to. Like the ways back in `git.rs`.
pub fn returning() -> Router<App> {
    Router::new()
        .route("/bots/created", get(created))
        .route("/bots/allowed", get(allowed))
}

#[derive(Deserialize)]
struct OfBot {
    bot: Uuid,
}

/// Every route about a bot asks for this, so it can only be about one of the person's own.
impl FromRequestParts<App> for Mine {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Problem> {
        let by = SignedIn::from_request_parts(parts, app).await?;
        let path = Path::<OfBot>::from_request_parts(parts, app).await;
        let Path(OfBot { bot }) = path.map_err(|_| Problem::NOT_FOUND)?;
        let mine = app.bots.mine(by, bot).await?;
        mine.ok_or(Problem::NOT_FOUND)
    }
}

impl Whose for Mine {
    fn signed_in(self) -> SignedIn {
        SignedIn {
            id: self.by.id,
            ..self.user
        }
    }
}

/// What a path has after the bot.
#[derive(Deserialize)]
struct Named {
    id: String,
}

impl Named {
    fn id(&self) -> Result<&str, Problem> {
        let is_plain = |one: char| one.is_ascii_alphanumeric() || "-_.".contains(one);
        let is_id = (1..=LONGEST_ID).contains(&self.id.len()) && self.id.chars().all(is_plain);
        is_id.then_some(&*self.id).ok_or(Problem::NOT_FOUND)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct List {
    may_have_bots: bool,
    bots: Vec<Listed>,
}

async fn list(State(bots): State<Bots>, by: SignedIn) -> Result<Json<List>, Problem> {
    Ok(Json(List {
        may_have_bots: bots.may_have_some(&by).await?,
        bots: bots.list(&by).await?,
    }))
}

async fn list_all(
    State(bots): State<Bots>,
    _: Administrator,
) -> Result<Json<Vec<OfAnyone>>, Problem> {
    Ok(Json(bots.all().await?))
}

async fn remove_any(
    State(bots): State<Bots>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    bots.remove_any(&by, id).await?.or_problem("bot", "")
}

#[derive(Deserialize)]
struct Stopped {
    stopped: bool,
}

async fn set_stopped(
    State(bots): State<Bots>,
    Administrator(by): Administrator,
    Ids(id): Ids<Uuid>,
    Body(Stopped { stopped }): Body<Stopped>,
) -> Result<StatusCode, Problem> {
    let saved = bots.set_stopped(&by, id, stopped).await?;
    saved.or_problem("bot", "")
}

#[derive(Deserialize)]
struct NewBot {
    name: String,
    service: Kind,
}

#[derive(Serialize)]
struct Added {
    id: Uuid,
}

async fn add(
    State(bots): State<Bots>,
    by: SignedIn,
    Body(new): Body<NewBot>,
) -> Result<Json<Added>, Problem> {
    let name = Name::parse(&new.name).map_err(Problem::mistake)?;
    let id = bots.add(&by, &name, new.service).await??;
    Ok(Json(Added { id }))
}

async fn show(State(bots): State<Bots>, mine: Mine) -> Result<Json<Shown>, Problem> {
    Ok(Json(bots.show(&mine).await?.ok_or(Problem::NOT_FOUND)?))
}

/// Missing ones stay as they are.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Changed {
    name: Option<String>,
    instructions: Option<String>,
    machine_id: Option<Uuid>,
    model: Option<ChosenModel>,
    commands: Option<Commands>,
    #[serde(default)]
    allowed_commands: Vec<String>,
    code: Option<Code>,
    /// `null` is no limit.
    #[serde(default, deserialize_with = "given")]
    daily_tokens: Option<Option<i64>>,
}

/// Keeps `null` apart from nothing.
fn given<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Option<i64>>, D::Error> {
    Option::deserialize(from).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChosenModel {
    ai_connection_id: Uuid,
    name: String,
}

impl ChosenModel {
    fn checked(&self) -> Result<(Uuid, &str), Problem> {
        let name = self.name.trim();
        if name.is_empty() || name.len() > LONGEST_MODEL {
            return Err(Problem::mistake("Choose a model."));
        }
        Ok((self.ai_connection_id, name))
    }
}

async fn change(
    State(bots): State<Bots>,
    mine: Mine,
    Body(new): Body<Changed>,
) -> Result<StatusCode, Problem> {
    let name = new.name.as_deref().map(Name::parse).transpose();
    let name = name.map_err(Problem::mistake)?;
    let called = name.as_ref().map(|name| name.as_str().to_owned());
    let model = new.model.as_ref().map(ChosenModel::checked).transpose()?;
    let change = Change {
        name,
        instructions: new.instructions.as_deref(),
        machine: new.machine_id,
        model,
        commands: new.commands.map(|one| (one, &*new.allowed_commands)),
        code: new.code,
        daily_tokens: new.daily_tokens,
    };
    let saved = bots.change(&mine, change).await?;
    saved.or_problem("bot", &called.unwrap_or_default())
}

async fn remove(State(bots): State<Bots>, mine: Mine) -> Result<StatusCode, Problem> {
    bots.remove(&mine).await?.or_problem("bot", "")
}

/// By what the service calls each. An empty or missing one stays as it is.
#[derive(Deserialize)]
struct Entered {
    secrets: std::collections::HashMap<String, Secret>,
}

async fn set_secrets(
    State(bots): State<Bots>,
    mine: Mine,
    Body(entered): Body<Entered>,
) -> Result<StatusCode, Problem> {
    let mut new = Vec::new();
    for field in bots.secret_fields(mine.kind) {
        let secret = entered.secrets.get(field.name);
        let text = secret.map_or("", |secret| secret.reveal().trim());
        if text.is_empty() {
            continue;
        }
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.%".contains(&byte);
        let is_one = text.starts_with(field.begins) && text.bytes().all(allowed);
        if !is_one || text.len() > LONGEST_SECRET {
            let begins = match field.begins {
                "" => String::new(),
                begins => format!(" It begins with {begins}."),
            };
            let label = field.label;
            return Err(Problem::mistake(format!(
                "{label}: that isn't one.{begins} Copy it again."
            )));
        }
        new.push((field.name, Secret::new(text)));
    }
    let saved = bots.set_secrets(&mine, new).await?;
    let saved = saved.map_err(|unfit| Problem::mistake(unfit.why).with_link(unfit.link))?;
    saved.or_problem("bot", "")
}

#[derive(Deserialize)]
struct LookFor {
    #[serde(default)]
    name: String,
}

async fn to_choose(bots: Bots, mine: Mine, what: ToChoose<'_>) -> Result<Json<Value>, Problem> {
    let found = bots.to_choose(&mine, what).await?;
    Ok(Json(found.map_err(Problem::conflict)?))
}

async fn new_code(State(bots): State<Bots>, mine: Mine) -> Result<Json<NewCode>, Problem> {
    let code = bots.new_code(&mine).await?;
    code.map(Json)
        .ok_or(Problem::mistake("Connect the bot first."))
}

async fn drop_code(State(bots): State<Bots>, mine: Mine) -> Result<StatusCode, Problem> {
    bots.drop_code(&mine).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Account {
    account: String,
}

async fn confirm_account(
    State(bots): State<Bots>,
    mine: Mine,
    Body(Account { account }): Body<Account>,
) -> Result<StatusCode, Problem> {
    let account = Named { id: account };
    let saved = bots.confirm_account(&mine, account.id()?).await?;
    saved.or_problem("bot", "")
}

async fn people(
    State(bots): State<Bots>,
    mine: Mine,
    look: Result<Query<LookFor>, QueryRejection>,
) -> Result<Json<Value>, Problem> {
    let Query(look) = look.map_err(|_| Problem::NOT_FOUND)?;
    to_choose(bots, mine, ToChoose::People(&look.name)).await
}

async fn roles(State(bots): State<Bots>, mine: Mine) -> Result<Json<Value>, Problem> {
    to_choose(bots, mine, ToChoose::Roles).await
}

async fn channels(State(bots): State<Bots>, mine: Mine) -> Result<Json<Value>, Problem> {
    to_choose(bots, mine, ToChoose::Channels).await
}

async fn channel(
    State(bots): State<Bots>,
    mine: Mine,
    Ids(named): Ids<Named>,
) -> Result<Json<Value>, Problem> {
    to_choose(bots, mine, ToChoose::Channel(named.id()?)).await
}

#[derive(Deserialize)]
struct OfGuest {
    kind: GuestKind,
}

async fn set_guest(
    State(bots): State<Bots>,
    mine: Mine,
    Ids(OfGuest { kind }): Ids<OfGuest>,
    Ids(named): Ids<Named>,
    Body(rights): Body<Rights>,
) -> Result<StatusCode, Problem> {
    let saved = bots.set_guest(&mine, kind, named.id()?, &rights);
    saved.await?.or_problem("guest", "")
}

async fn remove_guest(
    State(bots): State<Bots>,
    mine: Mine,
    Ids(OfGuest { kind }): Ids<OfGuest>,
    Ids(named): Ids<Named>,
) -> Result<StatusCode, Problem> {
    let removed = bots.remove_guest(&mine, kind, named.id()?).await?;
    removed.or_problem("guest", "")
}

#[derive(Deserialize)]
struct NewApp {
    /// Empty for the person's own account.
    #[serde(default)]
    organization: String,
}

/// Returns the form that the page sends to GitHub.
async fn begin_github(
    State(bots): State<Bots>,
    mine: Mine,
    headers: HeaderMap,
    Body(new): Body<NewApp>,
) -> Result<Json<Form>, Problem> {
    let organization = Some(new.organization.trim()).filter(|name| !name.is_empty());
    let form = bots.begin_github(&mine, git::origin(&headers), organization);
    Ok(Json(form.await??))
}

/// Makes a link for the owner of an organization.
async fn link_github(
    State(bots): State<Bots>,
    mine: Mine,
    headers: HeaderMap,
    Body(new): Body<NewApp>,
) -> Result<Json<Link>, Problem> {
    let link = bots.link_github(&mine, git::origin(&headers), new.organization.trim());
    Ok(Json(link.await??))
}

#[derive(Serialize)]
struct GoTo {
    address: String,
}

/// Returns where the owner of a bot shows who they are at GitHub.
async fn confirm_github(
    State(bots): State<Bots>,
    mine: Mine,
    headers: HeaderMap,
) -> Result<Json<GoTo>, Problem> {
    let next = bots.confirm_github(&mine, git::origin(&headers)).await??;
    Ok(Json(GoTo {
        address: next.into(),
    }))
}

impl From<NoLink> for Problem {
    fn from(why: NoLink) -> Self {
        match why {
            NoLink::Wrong => Self::new(
                StatusCode::NOT_FOUND,
                "This link is wrong, already used or too old. Ask for a new one.",
            ),
            NoLink::TooMany => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many wrong links were opened. Wait a minute, then try again.",
            ),
        }
    }
}

async fn asked_app(
    State(bots): State<Bots>,
    Path(link): Path<String>,
) -> Result<Json<AskedApp>, Problem> {
    Ok(Json(bots.asked_app(&Token::received(&link)).await??))
}

async fn begin_with_link(
    State(bots): State<Bots>,
    Path(link): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Form>, Problem> {
    let link = Token::received(&link);
    let form = bots.begin_with_link(&link, git::origin(&headers));
    Ok(Json(form.await???))
}

/// Our page that says what became of it. Whoever had a link may have no account here.
fn back(bot: Option<Uuid>, is_signed_in: bool, trouble: Trouble) -> Redirect {
    let page = match bot {
        Some(bot) => format!("/bots/{bot}"),
        None if is_signed_in && !matches!(trouble, Trouble::Elsewhere) => "/bots".into(),
        None => "/bot-app/failed".into(),
    };
    git::back_to(&page, trouble)
}

fn failed(error: &anyhow::Error) {
    let error = format!("{error:#}");
    tracing::error!(error, "can't connect GitHub for a bot");
}

async fn created(
    State(bots): State<Bots>,
    State(connections): State<GitConnections>,
    by: Result<SignedIn, Problem>,
    returned: Result<Query<git::Returned>, QueryRejection>,
) -> Redirect {
    let by = by.ok();
    let is_signed_in = by.is_some();
    // Has to come before anything uses the code.
    if !matches!(connections.is_closed().await, Ok(false)) {
        return back(None, is_signed_in, Trouble::Unclear);
    }
    let Ok(Query(returned)) = returned else {
        return back(None, is_signed_in, Trouble::Expired);
    };
    let state = Token::received(&returned.state);
    match bots.created_github(by, state, returned.code).await {
        Ok((_, Ok(next))) => Redirect::to(next.as_str()),
        Ok((bot, Err(trouble))) => back(bot, is_signed_in, trouble),
        Err(error) => {
            failed(&error);
            back(None, is_signed_in, Trouble::Unclear)
        }
    }
}

/// The owner of a bot comes back after they showed who they are.
async fn allowed(
    State(bots): State<Bots>,
    State(connections): State<GitConnections>,
    by: Result<SignedIn, Problem>,
    returned: Result<Query<git::Returned>, QueryRejection>,
) -> Redirect {
    if !matches!(connections.is_closed().await, Ok(false)) {
        return back(None, true, Trouble::Unclear);
    }
    let (Ok(by), Ok(Query(returned))) = (by, returned) else {
        return back(None, true, Trouble::Expired);
    };
    let state = Token::received(&returned.state);
    match bots.confirmed_github(by, state, returned.code).await {
        Ok((_, Ok(Some(next)))) => Redirect::to(next.as_str()),
        Ok((Some(bot), Ok(None))) => Redirect::to(&format!("/bots/{bot}")),
        Ok((bot, Err(trouble))) => back(bot, true, trouble),
        Ok((None, Ok(None))) => Redirect::to("/bots"),
        Err(error) => {
            failed(&error);
            back(None, true, Trouble::Unclear)
        }
    }
}

async fn disconnect_github(State(bots): State<Bots>, mine: Mine) -> Result<StatusCode, Problem> {
    bots.disconnect_github(&mine).await?.or_problem("app", "")
}

async fn reach(State(bots): State<Bots>, mine: Mine) -> Result<Json<Reach>, Problem> {
    let reach = bots.reach(&mine).await?;
    Ok(Json(reach.map_err(Problem::conflict)?))
}

#[derive(Deserialize)]
struct ChosenRepositories {
    repositories: Vec<i64>,
}

async fn choose_repositories(
    State(bots): State<Bots>,
    mine: Mine,
    Body(chosen): Body<ChosenRepositories>,
) -> Result<StatusCode, Problem> {
    let saved = bots
        .choose_repositories(&mine, &chosen.repositories)
        .await?;
    saved.or_problem("bot", "")
}

async fn choose_repositories_of(
    State(bots): State<Bots>,
    mine: Mine,
    Ids(named): Ids<Named>,
    Body(chosen): Body<ChosenRepositories>,
) -> Result<StatusCode, Problem> {
    let saved = bots.choose_repositories_of(&mine, named.id()?, &chosen.repositories);
    saved.await?.or_problem("channel", "")
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Connections {
    own: Vec<AiConnection>,
    /// The models that are shared with it, as one more connection.
    shared: Option<Offered>,
    /// Those that only its owner may use.
    not_for_bot: Vec<NotForBot>,
}

async fn connections(
    State(connections): State<AiConnections>,
    State(shared): State<Models>,
    mine: Mine,
) -> Result<Json<Connections>, Problem> {
    Ok(Json(Connections {
        own: connections.list(&mine.user).await?,
        shared: shared.offered(&mine.user).await?,
        not_for_bot: shared.not_for_bot(mine.by.user_id, mine.bot()).await?,
    }))
}

async fn connect(
    State(connections): State<AiConnections>,
    mine: Mine,
    Body(new): Body<ai::NewConnection>,
) -> Result<Json<ai::Added>, Problem> {
    ai::add_for(&connections, &mine.user, &new).await
}

#[derive(Deserialize)]
struct OfConnection {
    id: Uuid,
}

async fn disconnect(
    State(sessions): State<Sessions>,
    mine: Mine,
    Ids(OfConnection { id }): Ids<OfConnection>,
) -> Result<Json<ai::Disconnected>, Problem> {
    ai::disconnect_for(sessions, mine.user.clone(), id).await
}

async fn models(
    connections: State<AiConnections>,
    plans: State<Plans>,
    shared: State<Models>,
    mine: Mine,
    Ids(OfConnection { id }): Ids<OfConnection>,
) -> Result<Json<Vec<Model>>, Problem> {
    ai::models(connections, plans, shared, mine.user, Ids(id)).await
}
