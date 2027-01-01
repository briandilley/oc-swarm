//! What devices such as OpenCode with our plugin can do, and where people approve them.

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    Address, App, Problem, ai, chatgpt, claude, delegations, forwards, git, long_work,
    machines::{self, MachineView},
    model_requests, new_sessions, plans, prompt_files,
    request::{Body, FromDevice},
    sessions, sharing,
};
use crate::{
    access::Access,
    agent_models::{self, Outdated},
    ai::{Added, AiConnections},
    devices::{CODE_WORKS_FOR_SECONDS, Code, DeviceName, Devices, Entered, Progress, Waiting},
    hosts::Hosts,
    identity::{Identity, SignedIn},
    models::Models,
    plans::{CHATGPT, CLAUDE, OnComputer, Plans},
    providers::{Provider, Service},
    sandboxes::Sandboxes,
    settings,
    sharing::Sharing,
    token::Token,
    vault::Secret,
};

/// How often a device should ask whether it was approved.
const ASK_EVERY_SECONDS: u32 = 3;

/// What this server and its devices say to each other, as a number that both send with
/// everything in the header below. `VERSION` in `plugin/src/server.ts` is always the same.
/// It has nothing to do with `PROTOCOL_VERSION`, which hosts use.
///
/// Raise it when the other side, as it was until now, would get something wrong. That is
/// when something it uses goes away or means something else, or when one side starts to
/// need something new. Don't raise it for new addresses, fields or types of entries that
/// the other side can ignore. A question that needs more than allowing or refusing exactly
/// what it shows has to get a `kind`, because devices never allow a kind they don't know.
///
/// 1 is what devices spoke before they sent a number. 2 added IDs for prompts. 3 added personal
/// sandboxes. A device that doesn't name one still gets a new sandbox for each session. 4 lets
/// devices add AI connections. 5 added files of prompts, which a device doesn't send to an
/// older server. 6 lets devices sign in to ChatGPT accounts. 7 lets them open ports of sandboxes.
/// 8 added addresses of shared MCP servers. An older server would ask people without naming it.
/// 9 lets them have agents work without asking, and see Claude plans, add them and sign out of them.
/// 10 lets them connect accounts at GitHub. 12 has the list of repositories and their branches, and takes the
/// address of a repository in the body. No device speaks 11, which is only a version of the page where people approve them.
/// 13 lets them repeat a stop that got lost. An older server would also stop what someone sent after it.
/// It says nothing about what people approved a device for.
const VERSION: u16 = 13;
/// Older devices are refused. Raise it only when they can't work any more. The plugin says
/// in the same way which servers are too old for it.
const OLDEST_DEVICE: u16 = 1;
const VERSION_HEADER: &str = "swarm-device-version";

/// Refuses devices that are too old, in words that every version of them shows.
async fn check_version(request: Request, next: Next) -> Response {
    let speaks = request.headers().get(VERSION_HEADER);
    let speaks = speaks.map_or(Some(1), |version| version.to_str().ok()?.parse().ok());
    let mut response = if speaks.is_some_and(|version: u16| version >= OLDEST_DEVICE) {
        next.run(request).await
    } else {
        Problem::new(
            StatusCode::UPGRADE_REQUIRED,
            "The swarm's plugin in OpenCode is too old for this server. Update the plugin, \
             then restart OpenCode.",
        )
        .into_response()
    };
    let headers = response.headers_mut();
    headers.insert(VERSION_HEADER, HeaderValue::from(VERSION));
    response
}

/// Everything a device can use. A device keeps its token in a file, where other
/// programs of the same person can read it, so leave out anything that manages the
/// swarm, sign-ins, passwords or other devices, or that shows, changes or removes AI
/// keys. A device can only add one, and sign its person in to or out of AI plans and GitHub, whose
/// logins it never gets. These requests never use cookies. When a device can do
/// more, the page where people approve it has to say so, and those from before must be
/// approved again.
pub fn device_router() -> Router<App> {
    let sessions = Router::new()
        .route("/sessions", get(sessions::list).post(sessions::create))
        .route("/bots/sessions", get(sessions::of_bots))
        .route("/sessions/{id}", get(sessions::show))
        .route("/sessions/{id}/prompts", post(sessions::prompt))
        .route("/prompts/{id}", get(sessions::arrived))
        .route("/prompts/{id}/stop", post(sessions::stop_first))
        .route("/sessions/{id}/entries", get(sessions::follow))
        .route("/questions", get(sessions::asking))
        .route(
            "/sessions/{id}/questions/{question}",
            post(sessions::answer),
        )
        .route(
            "/sessions/{id}/ai-connection",
            post(sessions::choose_connection),
        )
        .route("/sessions/{id}/stop", post(sessions::stop))
        // Only repeats what the person asked for when they started the session.
        .route("/sessions/{id}/clone", post(sessions::clone_again))
        .route("/sessions/{id}/changes", post(sessions::changes))
        // A device can already allow each command by itself.
        .route(
            "/sessions/{id}/without-asking",
            post(sessions::work_without_asking),
        )
        .layer(DefaultBodyLimit::max(sessions::LONGEST_BODY));
    Router::new()
        .route("/start", post(start))
        .route("/token", post(token))
        .route("/machines", get(list_machines))
        .route("/ai-connections", get(ai_connections).post(add_connection))
        .route("/ai-connections/{id}/models", get(ai::models))
        .route("/version", get(version))
        .route("/long-work", get(long_work::going_on))
        .route(
            "/new-sessions",
            get(new_sessions::show).post(new_sessions::change),
        )
        .route(
            "/chatgpt-plans",
            get(chatgpt::list::<SignedIn>).post(chatgpt::add::<SignedIn>),
        )
        .route(
            "/chatgpt-plans/{id}/start",
            post(chatgpt::start::<SignedIn>),
        )
        .route("/chatgpt-plans/{id}/link", post(chatgpt::link::<SignedIn>))
        .route(
            "/chatgpt-plans/{id}/finish",
            post(chatgpt::finish::<SignedIn>),
        )
        // Signing in itself needs a browser, so the terminal for that isn't here. See ADR 0037.
        .route(
            "/claude-plans",
            get(claude::list::<SignedIn>).post(claude::add::<SignedIn>),
        )
        .route("/claude-plans/{id}/start", post(claude::start::<SignedIn>))
        .merge(plans::router::<SignedIn>("/chatgpt-plans/{id}", CHATGPT))
        .merge(plans::router::<SignedIn>("/claude-plans/{id}", CLAUDE))
        .merge(git::device_router())
        .merge(sessions)
        // Approving a plan only starts sessions, which a device can do anyway.
        .merge(delegations::device_router())
        // Only takes files, which nobody can get back from here.
        .merge(prompt_files::router())
        .merge(sharing::device_router())
        .merge(forwards::device_router())
        .merge(model_requests::device_router())
        .layer(middleware::from_fn(check_version))
        // Everyone can leave, however old their device is.
        .route("/sign-out", post(sign_out))
        .layer(Extension(FromDevice))
}

/// What the OpenCode that serves a person's phones can use of that: only what sessions need. It has no
/// way to share tools, open ports, add keys, sign in to plans or start several agents at once.
pub fn phones_router() -> Router<App> {
    Router::new()
        .route("/machines", get(list_machines))
        .route("/ai-connections", get(ai_connections))
        .route("/ai-connections/{id}/models", get(ai::models))
        .route("/sessions", get(sessions::list).post(sessions::create))
        .route("/sessions/{id}", get(sessions::show))
        .route("/sessions/{id}/prompts", post(sessions::prompt))
        .route("/prompts/{id}", get(sessions::arrived))
        .route("/sessions/{id}/entries", get(sessions::follow))
        .route("/questions", get(sessions::asking))
        .route(
            "/sessions/{id}/questions/{question}",
            post(sessions::answer),
        )
        .route(
            "/sessions/{id}/ai-connection",
            post(sessions::choose_connection),
        )
        .route("/sessions/{id}/stop", post(sessions::stop))
        .route("/address", get(address))
        .layer(DefaultBodyLimit::max(sessions::LONGEST_BODY))
        .merge(prompt_files::router())
        .fallback(async || Problem::NOT_FOUND)
        .method_not_allowed_fallback(async || Problem::NOT_FOUND)
        .layer(middleware::from_fn(check_version))
        .layer(Extension(FromDevice))
}

#[derive(Serialize)]
struct Version {
    version: &'static str,
}

/// Which version of the swarm runs here, which has nothing to do with the number above. The plugin
/// says how to get the same one.
async fn version(_: SignedIn) -> Json<Version> {
    let version = settings::VERSION;
    Json(Version { version })
}

#[derive(Serialize)]
struct InBrowser {
    address: String,
}

/// Where people open the swarm in a browser. That OpenCode only has a socket, and says what the app can't do.
async fn address(_: SignedIn, State(address): State<Address>) -> Json<InBrowser> {
    let address = address.url.origin().ascii_serialization();
    Json(InBrowser { address })
}

async fn list_machines(
    access: State<Access>,
    hosts: State<Hosts>,
    sandboxes: State<Sandboxes>,
    by: SignedIn,
) -> Result<Json<Vec<MachineView>>, Problem> {
    let Json(machines) = machines::list(access, hosts, sandboxes, by).await?;
    let machines = machines.into_iter().map(MachineView::for_agents);
    Ok(Json(machines.collect()))
}

/// For the page where people approve devices.
pub fn router() -> Router<App> {
    Router::new()
        .route("/device-requests/find", post(find))
        .route("/device-requests/answer", post(answer))
}

#[derive(Deserialize)]
struct New {
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    /// For the person to enter at `/device`.
    code: String,
    /// Only for the device itself.
    secret: String,
    expires_in_seconds: u32,
    ask_every_seconds: u32,
}

/// A device that is signed in sends its token along, and then only asks to do more than before.
async fn start(
    State(devices): State<Devices>,
    device: Result<SignedIn, Problem>,
    Body(new): Body<New>,
) -> Result<Json<Started>, Problem> {
    let name = DeviceName::parse(&new.name);
    let (code, secret) = devices.start(&name, device.ok().as_ref()).await?;
    Ok(Json(Started {
        code: code.shown(),
        secret: secret.reveal().to_owned(),
        expires_in_seconds: CODE_WORKS_FOR_SECONDS,
        ask_every_seconds: ASK_EVERY_SECONDS,
    }))
}

#[derive(Deserialize)]
struct Asking {
    secret: String,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase", tag = "state")]
enum Told {
    Waiting,
    Approved {
        token: String,
        username: String,
    },
    /// Only for a device that sent its token before, which it keeps.
    Renewed,
    Refused,
    Gone,
}

async fn token(
    State(devices): State<Devices>,
    Body(asking): Body<Asking>,
) -> Result<Json<Told>, Problem> {
    let progress = devices.progress(&Token::received(&asking.secret)).await?;
    Ok(Json(match progress {
        Progress::Waiting => Told::Waiting,
        Progress::Approved { token, username } => Told::Approved {
            token: token.reveal().to_owned(),
            username,
        },
        Progress::Renewed => Told::Renewed,
        Progress::Refused => Told::Refused,
        Progress::Gone => Told::Gone,
    }))
}

async fn sign_out(
    State(identity): State<Identity>,
    State(sharing): State<Sharing>,
    by: SignedIn,
) -> Result<StatusCode, Problem> {
    identity.end_sign_in(&by, by.id).await?;
    sharing.forget(by.user_id, by.id);
    Ok(StatusCode::NO_CONTENT)
}

/// An AI connection to choose from. Leaves out where it leads and what it uses.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Choice {
    id: Uuid,
    name: String,
    /// The only machines where it works. Missing if that is everywhere.
    #[serde(skip_serializing_if = "Option::is_none")]
    machines: Option<Vec<Uuid>>,
    /// The page where its person has to sign in first. No session can start with it until then.
    #[serde(skip_serializing_if = "Option::is_none")]
    sign_in_at: Option<String>,
    /// Machines where it doesn't work before their host has an update.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    outdated: Vec<Outdated>,
    /// What the device chose that added it, so that one whose answer got lost finds it.
    #[serde(skip_serializing_if = "Option::is_none")]
    chosen_id: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wanted {
    /// Also lists Claude plans that need a sign-in. Older devices would offer them like any other.
    #[serde(default)]
    with_sign_ins: bool,
    /// The same for ChatGPT accounts. Devices that only know the one above would open the page for
    /// Claude.
    #[serde(default)]
    with_chatgpt_sign_ins: bool,
}

/// The person's plans of a service: each where it can be used, and again for all other machines of
/// theirs, where they have to sign in to it first. Nobody can do that while it is still being
/// signed out there.
fn offered<T: OnComputer>(logins: &[T], mine: &[Uuid], sign_in_at: Option<&str>) -> Vec<Choice> {
    let mut choices = Vec::new();
    // Those of one plan come right after each other.
    for logins in logins.chunk_by(|one, other| one.plan() == other.plan()) {
        let (id, name) = (logins[0].plan(), logins[0].name());
        let on = |which: &dyn Fn(&T) -> bool| -> Vec<Uuid> {
            let logins = logins.iter().filter(|login| which(login));
            let machines = logins.flat_map(|login| login.machines());
            machines.map(|machine| machine.id).collect()
        };
        let choice = |machines: Vec<Uuid>, sign_in_at| Choice {
            id,
            name: name.to_owned(),
            machines: Some(machines),
            sign_in_at,
            outdated: Vec::new(),
            chosen_id: None,
        };
        let usable = on(&T::is_usable);
        let taken = on(&|login| login.is_usable() || !login.needs_sign_in());
        if !usable.is_empty() {
            choices.push(choice(usable, None));
        }
        let others = mine.iter().filter(|machine| !taken.contains(machine));
        let others: Vec<Uuid> = others.copied().collect();
        if let Some(page) = sign_in_at.filter(|_| !others.is_empty()) {
            choices.push(choice(others, Some(format!("{page}/{id}"))));
        }
    }
    choices
}

async fn ai_connections(
    State(connections): State<AiConnections>,
    State(plans): State<Plans>,
    State(models): State<Models>,
    State(access): State<Access>,
    by: SignedIn,
    Query(wanted): Query<Wanted>,
) -> Result<Json<Vec<Choice>>, Problem> {
    let mine = access.machines(by.user_id).await?;
    let mine: Vec<Uuid> = mine.iter().map(|machine| machine.id).collect();
    let page = wanted.with_sign_ins.then_some("/ai/claude");
    let claude = offered(&plans.claude(&by).await?, &mine, page);
    let page = wanted.with_chatgpt_sign_ins.then_some("/ai/chatgpt");
    let chatgpt = offered(&plans.chatgpt(&by).await?, &mine, page);
    let all = connections.list(&by).await?.into_iter();
    let choices = all.map(|one| Choice {
        id: one.id,
        name: one.name,
        machines: None,
        sign_in_at: None,
        outdated: Vec::new(),
        chosen_id: one.chosen_id,
    });
    let shared = models.offered(&by).await?.map(|one| Choice {
        id: one.id,
        name: agent_models::NAME.into(),
        machines: Some(one.machines),
        sign_in_at: None,
        outdated: one.outdated,
        chosen_id: None,
    });
    let all = choices.chain(claude).chain(chatgpt).chain(shared);
    Ok(Json(all.collect()))
}

#[derive(Deserialize)]
struct NewConnection {
    /// Chosen by the device, so that sending it again adds nothing else. The connection gets
    /// another one.
    id: Uuid,
    name: String,
    provider: String,
    key: Secret,
}

#[derive(Serialize)]
struct AddedConnection {
    id: Uuid,
}

/// Only for services whose address the server knows itself. Whoever has the device's token
/// could otherwise have a person's agents send their work to an address of their own.
async fn add_connection(
    State(connections): State<AiConnections>,
    by: SignedIn,
    Body(new): Body<NewConnection>,
) -> Result<Json<AddedConnection>, Problem> {
    let provider = Provider::try_from(new.provider).ok();
    let provider = provider.filter(|provider| *provider != Provider::Compatible);
    let provider = provider.ok_or(Problem::mistake(
        "Devices can't add a key for this service. Add it on the web page, under AI connections.",
    ))?;
    let service = Service::parse(provider, "").map_err(Problem::mistake)?;
    let (name, key) = ai::check_new(&new.name, &new.key)?;
    match connections
        .add_once(&by, new.id, &name, &service, &key)
        .await?
    {
        Added::Done(id) => Ok(Json(AddedConnection { id })),
        Added::NameTaken => Err(Problem::name_taken("connection", name.as_str())),
        Added::Known(name) => Err(Problem::mistake(format!(
            "You already added this key. Its connection is called {name}."
        ))),
    }
}

#[derive(Deserialize)]
struct Typed {
    code: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    /// What the device calls itself, which may not be true.
    name: String,
    /// Whether it is signed in as them already, and asks to do what is new.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    again: bool,
    /// Which version of the page they agreed to then, to show what is new since.
    #[serde(skip_serializing_if = "Option::is_none")]
    agreed_to: Option<i32>,
}

async fn find(
    State(devices): State<Devices>,
    by: SignedIn,
    Body(typed): Body<Typed>,
) -> Result<Json<Found>, Problem> {
    let found = devices.find(&by, &Code::typed(&typed.code)).await?;
    let Waiting {
        name,
        again,
        agreed_to,
    } = found.or_problem()?;
    Ok(Json(Found {
        name,
        again,
        agreed_to,
    }))
}

#[derive(Deserialize)]
struct Answer {
    code: String,
    approve: bool,
    /// The version of the page that the person read.
    #[serde(default)]
    page: i32,
}

async fn answer(
    State(devices): State<Devices>,
    by: SignedIn,
    Body(answer): Body<Answer>,
) -> Result<StatusCode, Problem> {
    let code = Code::typed(&answer.code);
    let approve = answer.approve.then_some(answer.page);
    let answered = devices.answer(&by, &code, approve).await?;
    answered.or_problem()?;
    Ok(StatusCode::NO_CONTENT)
}

impl<T> Entered<T> {
    fn or_problem(self) -> Result<T, Problem> {
        match self {
            Self::Found(found) => Ok(found),
            Self::Others => Err(Problem::conflict(
                "OpenCode is signed in as someone else there. Sign in here as that person, or run \
                 /swarm-sign-out on the device and start again.",
            )),
            Self::Wrong => Err(Problem::new(
                StatusCode::NOT_FOUND,
                "That code is wrong, already used or too old. Check it, or start again on the \
                 device to get a new one.",
            )),
            Self::TooManyWrong => Err(Problem::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many wrong codes. Wait ten minutes, then try again.",
            )),
        }
    }
}
