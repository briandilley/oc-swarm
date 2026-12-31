//! The HTTP side of the server: the JSON API, the web pages that use it, and
//! where host workers connect.

mod account;
pub mod agent_requests;
mod agent_text;
mod ai;
mod app;
mod bots;
mod chatgpt;
mod claude;
mod clones;
mod delegations;
mod devices;
mod files;
mod forwards;
mod git;
mod hosts;
mod long_work;
mod machines;
mod model_requests;
mod models;
mod new_sessions;
mod passkeys;
mod people;
mod phones;
mod plans;
mod ports;
mod previews;
mod problem;
mod programs;
mod prompt_files;
mod request;
pub mod sandbox_models;
mod sandboxes;
mod sessions;
mod sharing;
mod sign_in_provider;
mod terminals;
mod usage;

use std::sync::Arc;

use axum::{
    Router,
    extract::{DefaultBodyLimit, FromRef, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use futures_util::{
    FutureExt,
    future::{self, BoxFuture},
};
use swarm_protocol::{WORKER_PATH, address::is_this_computer};
use tokio::sync::mpsc;
use url::Url;

use crate::{
    access::Access,
    agents::Agents,
    ai::AiConnections,
    backup,
    bots::{Bots, Presence},
    claude_sign_in::ClaudeSignIns,
    database::Database,
    delegations::Delegations,
    devices::Devices,
    files::Files,
    forwards::Forwards,
    git::GitConnections,
    hosts::Hosts,
    identity::{Identity, SignedIn},
    lasting::Lasting,
    long_work::LongWork,
    model_server,
    models::Models,
    opened::OpenedPorts,
    people::People,
    phones::{Phones, keeper::Keeper, notifications::Notifications, own_port::OwnPort},
    plans::Plans,
    ports::Ports,
    previews::{Addresses, Previews},
    programs::Programs,
    prompt_files::PromptFiles,
    repositories::Clones,
    sandboxes::Sandboxes,
    sessions::Sessions,
    shared_previews::SharedPreviews,
    sharing::Sharing,
    sign_in_provider::SignInProvider,
    team,
    terminals::{Terminals, Views},
    vault::Vault,
    versions::Versions,
    worker,
};
use problem::Problem;
use request::Cookies;

const LONGEST_BODY: usize = 64 * 1024;
/// Where devices send their requests.
const DEVICE_PATH: &str = "/api/device/";

/// How to reach this server from elsewhere.
#[derive(Clone)]
pub struct Address {
    pub url: Url,
    /// What to recognize it by, if it made its certificate itself.
    pub fingerprint: Option<String>,
    pub previews: Addresses,
    /// The container that serves phones, if there is one.
    pub phones: Option<Keeper>,
    /// Where they connect, if they don't trust the certificate at `url`.
    pub phones_port: Option<OwnPort>,
}

#[derive(Clone, FromRef)]
struct App {
    access: Access,
    agents: Agents,
    ai: AiConnections,
    claude_sign_ins: ClaudeSignIns,
    plans: Plans,
    clones: Clones,
    cookies: Cookies,
    database: Database,
    delegations: Delegations,
    devices: Devices,
    files: Files,
    forwards: Forwards,
    git: GitConnections,
    hosts: Hosts,
    identity: Identity,
    lasting: Lasting,
    long_work: LongWork,
    models: Models,
    notifications: Notifications,
    people: People,
    /// Nothing without a container for them. People then see nothing about phones either.
    phones: Option<Phones>,
    ports: Ports,
    previews: Previews,
    programs: Programs,
    prompt_files: PromptFiles,
    sandboxes: Sandboxes,
    sessions: Sessions,
    sharing: Sharing,
    sign_in_provider: SignInProvider,
    bots: Bots,
    terminals: Terminals,
    versions: Versions,
    address: Address,
}

/// What answers at the server's ports.
pub struct Apps {
    pub swarm: Router,
    /// Needs someone to look after them.
    pub delegations: Delegations,
    pub long_work: LongWork,
    pub asked_by_agents: mpsc::Receiver<team::Request>,
    pub asked_by_bots: mpsc::Receiver<team::Request>,
    /// Needs to listen, answer and show what happens.
    pub bots: Bots,
    pub previews: Vec<Router>,
    /// Answers the OpenCodes that serve phones and looks after them, if there are any.
    pub phones: Option<BoxFuture<'static, ()>>,
    /// What phones get at a port of their own.
    pub phones_port: Router,
    /// The same without encryption, if they have one.
    pub phones_plain: Option<Router>,
}

/// What the server also needs before it answers anyone.
pub struct Parts {
    pub ai: AiConnections,
    pub git: GitConnections,
    pub versions: Versions,
    pub prompt_files: PromptFiles,
}

pub fn router(
    database: Database,
    identity: Identity,
    hosts: Hosts,
    parts: Parts,
    vault: Arc<Vault>,
    address: Address,
) -> anyhow::Result<Apps> {
    let Parts {
        ai,
        git,
        versions,
        prompt_files,
    } = parts;
    let access = Access::new(database.pool.clone(), hosts.clone());
    let sandboxes = Sandboxes::new(database.pool.clone(), access.clone(), hosts.clone());
    let (team, asked_by_agents) = team::requests();
    let (code, asked_by_bots) = team::requests();
    let presence = Presence::default();
    let agents = Agents::new(
        database.pool.clone(),
        hosts.clone(),
        ai.clone(),
        prompt_files.clone(),
        team,
        code,
        presence.clone(),
    );
    let clones = Clones::new(
        database.pool.clone(),
        hosts.clone(),
        agents.clone(),
        git.clone(),
    );
    let lasting = Lasting::new(identity.clone(), sandboxes.clone());
    let plans = Plans::new(
        database.pool.clone(),
        hosts.clone(),
        agents.clone(),
        clones.clone(),
    );
    let views = Views::default();
    let claude_sign_ins =
        ClaudeSignIns::new(hosts.clone(), plans.clone(), lasting.clone(), views.clone());
    let opened = OpenedPorts::new(sandboxes.clone(), lasting.clone());
    let forwards = Forwards::new(opened.clone());
    let previews = Previews::new(
        opened.clone(),
        SharedPreviews::new(
            database.pool.clone(),
            sandboxes.clone(),
            lasting.clone(),
            opened,
        ),
        address.previews.clone(),
    );
    let sessions = Sessions::new(
        database.pool.clone(),
        sandboxes.clone(),
        agents.clone(),
        clones.clone(),
    );
    let delegations = Delegations::new(database.pool.clone(), sessions.clone());
    let notifications = Notifications::new(database.pool.clone(), vault.clone())?;
    let long_work = LongWork::new(
        database.pool.clone(),
        hosts.clone(),
        agents.live().clone(),
        notifications.clone(),
    );
    let models = Models::new(
        database.pool.clone(),
        vault.clone(),
        hosts.clone(),
        agents.live().clone(),
    )?;
    let bots = Bots::new(
        database.pool.clone(),
        vault.clone(),
        access.clone(),
        sessions.clone(),
        git.clone(),
        prompt_files.clone(),
        presence,
    )?;
    let app = App {
        long_work: long_work.clone(),
        bots: bots.clone(),
        notifications,
        previews: previews.clone(),
        forwards,
        sessions,
        delegations: delegations.clone(),
        plans,
        clones,
        files: Files::new(sandboxes.clone(), lasting.clone()),
        terminals: Terminals::new(
            sandboxes.clone(),
            lasting.clone(),
            claude_sign_ins.clone(),
            views,
        ),
        claude_sign_ins,
        versions,
        ports: Ports::new(sandboxes.clone(), lasting.clone()),
        lasting,
        programs: sandboxes.programs.clone(),
        sandboxes,
        sharing: agents.sharing().clone(),
        models,
        agents,
        access,
        ai,
        sign_in_provider: SignInProvider::new(
            database.pool.clone(),
            vault,
            identity.clone(),
            &address.url,
        ),
        devices: Devices::new(database.pool.clone()),
        people: People::new(database.pool.clone(), hosts.clone(), identity.clone()),
        phones: address.phones.clone().map(|keeper| {
            let own_port = address.phones_port.clone();
            Phones::new(database.pool.clone(), keeper, own_port)
        }),
        cookies: Cookies {
            secure: address.url.scheme() == "https",
        },
        database,
        git,
        hosts,
        identity,
        prompt_files,
        address,
    };
    let keeper = app.address.phones.clone().zip(app.phones.clone());
    let open_codes = keeper.map(|(keeper, phones)| {
        let answers = phones::answer_open_codes(app.clone(), keeper);
        let looks_after = phones.look_after(app.identity.clone());
        let live = app.agents.live().clone();
        let notifies = app.notifications.clone();
        let notifies = notifies.look_after(live, app.identity.clone());
        future::join3(answers, looks_after, notifies)
            .map(drop)
            .boxed()
    });
    let phones_port = phones::own_port::for_phones(app.clone());
    let phones_plain = app.address.phones_port.clone();
    let phones_plain = phones_plain.map(|port| phones::own_port::plain(app.clone(), port));
    let phones_api = open_codes.as_ref().map(|_| phones::router());
    let api = Router::new()
        .merge(phones_api.unwrap_or_default())
        .merge(account::router())
        .merge(ai::router())
        .merge(chatgpt::router::<SignedIn>())
        .merge(claude::router::<SignedIn>())
        .merge(delegations::router())
        .merge(devices::router())
        .nest("/device", devices::device_router())
        .merge(files::router())
        .merge(git::router())
        .merge(hosts::router())
        .merge(long_work::router())
        .merge(machines::router())
        .merge(models::router())
        .merge(new_sessions::router())
        .merge(passkeys::router())
        .merge(people::router())
        .merge(ports::router())
        .merge(previews::router())
        .merge(agent_text::router())
        .merge(programs::router())
        .merge(prompt_files::router())
        .merge(sandboxes::router())
        .merge(sessions::router())
        .merge(sharing::router())
        .merge(sign_in_provider::router())
        .merge(bots::router())
        .merge(terminals::router())
        .merge(usage::router())
        .layer(middleware::from_fn_with_state(app.clone(), while_closed))
        .fallback(async || Problem::NOT_FOUND)
        .method_not_allowed_fallback(async || Problem::NOT_FOUND);
    let swarm = Router::new()
        .nest("/api", api)
        .merge(git::returning())
        .merge(bots::returning())
        .merge(sign_in_provider::returning())
        .route(WORKER_PATH, get(worker::connect))
        .fallback(app::serve)
        .layer(DefaultBodyLimit::max(LONGEST_BODY))
        .layer(middleware::from_fn_with_state(app.clone(), protect));
    let swarm = if app.phones.is_some() {
        swarm.layer(middleware::from_fn_with_state(app.clone(), phones::split))
    } else {
        swarm
    };
    let swarm = swarm
        .route("/live", get(StatusCode::OK))
        .route("/ready", get(ready))
        .with_state(app);
    if let Some(second) = &previews.addresses.second
        && second.behind_proxy
    {
        return Ok(Apps {
            swarm: previews::by_host(swarm, &previews, second),
            delegations,
            long_work,
            asked_by_agents,
            asked_by_bots,
            bots,
            previews: Vec::new(),
            phones: open_codes,
            phones_port,
            phones_plain,
        });
    }
    let places = 0..previews.addresses.ports.len();
    let apps = Apps {
        swarm,
        delegations,
        long_work,
        asked_by_agents,
        asked_by_bots,
        bots,
        previews: places
            .map(|n| previews::place(previews.clone(), n))
            .collect(),
        phones: open_codes,
        phones_port,
        phones_plain,
    };
    #[cfg(debug_assertions)]
    apps.tell_routes()?;
    Ok(apps)
}

#[cfg(debug_assertions)]
impl Apps {
    /// Tests try every route with IDs of someone else, so they need to know all of them. Nothing
    /// else lists what was merged, nested and computed.
    fn tell_routes(&self) -> std::io::Result<()> {
        let Some(file) = std::env::var_os("SWARM_TEST_ROUTES") else {
            return Ok(());
        };
        let all = [&self.swarm].into_iter().chain(self.previews.first());
        let all: Vec<_> = all.map(|router| format!("{router:?}")).collect();
        std::fs::write(file, all.join("\n"))
    }
}

async fn ready(State(database): State<Database>) -> (StatusCode, &'static str) {
    if database.is_ready().await {
        (StatusCode::OK, "ready\n")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "database unavailable\n")
    }
}

/// Refuses nearly all changes while the server is closed after a restore. What is outside of
/// `/api` has to look by itself, such as the way back from GitHub.
async fn while_closed(State(database): State<Database>, request: Request, next: Next) -> Response {
    if !works_while_closed(request.method(), request.uri().path()) {
        match backup::closed_for(&database.pool).await {
            Ok(None) => {}
            Ok(Some(_)) => return Problem::conflict(backup::CLOSED).into_response(),
            Err(error) => return Problem::from(error).into_response(),
        }
    }
    next.run(request).await
}

/// What administrators need to correct what a backup brought back, and to have newer hosts join
/// again. Nothing here starts work or deletes anything on a host, because another backup may
/// still know it.
fn works_while_closed(method: &Method, path: &str) -> bool {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    if [Method::GET, Method::HEAD].contains(method) {
        return !matches!(
            parts[..],
            // May need a new login from GitHub.
            ["git-connections", _, "repositories"]
            | ["git-connections", "for"]
            | ["device", "git-connections", "for"]
            | ["git-connections", "repositories"]
            | ["device", "git-connections", "repositories"]
            // Asks a host.
            | ["sandboxes", _, "ports"]
            | ["device", "sandboxes", _, "ports"]
            // Asks a model server.
            | ["model-servers", _, "found"]
            // Asks the service of a bot.
            | ["bots", _, "channels" | "people" | "roles"]
            | ["bots", _, "channels", _]
            // Asks GitHub.
            | ["bots", _, "github", "repositories"]
        );
    }
    match parts[..] {
        ["open" | "sign-in" | "sign-out" | "people" | "groups" | "hosts"]
        // One that was removed since the backup is back, and could let people in.
        | ["sign-in-provider"]
        // For whoever uses a new sign-in link.
        | ["setup-account"]
        | [
            "setup" | "sign-in" | "sign-ins" | "people" | "groups" | "model-servers",
            ..,
        ]
        // A lost device may have its passkey again.
        | ["confirm" | "passkeys" | "password", ..]
        // Changes nothing, and is a POST only because a text is long.
        | ["agent-text", "preview"]
        | ["hosts", _, "code" | "revoke" | "machines"]
        | ["hosts", _, "machines", _, "access", _]
        // One that was removed since the backup is back.
        | ["hosts", _, "model-addresses", ..] => true,
        ["hosts", _] | ["hosts", _, "machines", _] => method != Method::DELETE,
        // One that was unlinked since the backup is linked again.
        ["linked-account"] | ["bots", _, "github"] => method == Method::DELETE,
        // The agents of a bot may ask less often again than since the backup, or do more in repositories.
        ["bots", _] => method == Method::PATCH,
        // One that was stopped since may work again.
        ["all-bots", _, "stopped"] => true,
        // Whoever was removed since is back. Nobody new can be added until then.
        ["bots", _, "guests", ..]
        // Until then, these can only be taken away.
        | ["bots", _, "repositories"]
        | ["bots", _, "channels", _, "repositories"] => true,
        _ => false,
    }
}

/// Refuses changes sent by other sites and restricts what our pages can do.
async fn protect(
    State(cookies): State<Cookies>,
    State(git): State<GitConnections>,
    State(previews): State<Previews>,
    request: Request,
    next: Next,
) -> Response {
    // Devices never send where a request came from. They don't use cookies either, which
    // are what another site could misuse.
    let from_device = request.uri().path().starts_with(DEVICE_PATH);
    let mut response = if request.headers().contains_key(model_server::MARK) {
        Problem::IS_THE_SWARM.into_response()
    } else if !cookies.secure && !to_this_computer(&request) {
        Problem::NEEDS_HTTPS.into_response()
    } else if let Some(swarm) = where_previews_are(&request, &previews.addresses) {
        swarm
    } else if !from_device && from_elsewhere(&request) {
        Problem::OTHER_SITE.into_response()
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    // An answer may only add rules of its own.
    let own = headers.remove(header::CONTENT_SECURITY_POLICY);
    // Mantine adds styles inside the page. The form that makes an app goes to GitHub. Only previews may be
    // shown inside, next to a session.
    let frames = previews.addresses.frame_sources();
    let frames = frames.unwrap_or_else(|| "'none'".into());
    let policy = format!(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data:; font-src 'self'; connect-src 'self'; form-action 'self' {}; \
         frame-src {frames}; base-uri 'none'; frame-ancestors 'none'",
        git.origin()
    );
    if let Ok(policy) = policy.parse() {
        headers.insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    for (name, value) in [
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        // A preview or another site can't keep a hold on a window of ours.
        (
            HeaderName::from_static("cross-origin-opener-policy"),
            "same-origin",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if let Some(own) = own {
        headers.append(header::CONTENT_SECURITY_POLICY, own);
    }
    // The app's own files say how long they may be kept. Nothing else may be.
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

/// The name or address that this server was asked for, with its port.
fn host<'a>(headers: &'a HeaderMap, uri: &'a Uri) -> Option<&'a str> {
    match headers.get(header::HOST) {
        Some(host) => host.to_str().ok(),
        // HTTP/2 has it here instead.
        None => uri.authority().map(|host| host.as_str()),
    }
}

/// Browsers share cookies between all ports of a host. So no browser may use the swarm where
/// previews are, and people who go there are sent on. Hosts and scripts have no cookies.
///
/// If previews have a name, nobody needs the swarm there, not even a script. A proxy may hide the
/// name that a browser went to. So this also looks where a page says that it is, which browsers do
/// for everything that signs someone in. They also say it for our scripts and styles, which are no
/// secret. Without those, people would see an empty page instead of the reason.
fn where_previews_are(request: &Request, previews: &Addresses) -> Option<Response> {
    let headers = request.headers();
    let mode = headers.get("sec-fetch-mode");
    if let Some(second) = &previews.second {
        let page = headers
            .get(header::ORIGIN)
            .and_then(|page| page.to_str().ok());
        let page = page.and_then(|page| page.split_once("://"));
        let is_public = request.uri().path().starts_with("/assets/");
        if !is_public && page.is_some_and(|(_, host)| previews.swarm_instead_of(host).is_some()) {
            return Some(Problem::only_at(&second.swarm).into_response());
        }
    } else if mode.is_none() && !headers.contains_key(header::COOKIE) {
        return None;
    }
    let mut swarm = previews.swarm_instead_of(host(headers, request.uri())?)?;
    Some(if mode.is_some_and(|mode| mode == "navigate") {
        swarm.set_path(request.uri().path());
        swarm.set_query(request.uri().query());
        Redirect::to(swarm.as_str()).into_response()
    } else {
        Problem::OTHER_SITE.into_response()
    })
}

/// Whether another site makes this request, although only our pages may. Other sites can't see
/// what they read anyway, but previews are other sites on the same computer, so this doesn't rely
/// on that alone.
fn from_elsewhere(request: &Request) -> bool {
    if ![Method::GET, Method::HEAD].contains(request.method()) {
        return !from_our_page(request);
    }
    if request.uri().path() == WORKER_PATH {
        // Browsers always say this for a WebSocket. Hosts don't.
        return request.headers().contains_key(header::ORIGIN);
    }
    let site = request.headers().get("sec-fetch-site");
    request.uri().path().starts_with("/api/")
        && site.is_some_and(|site| site == "cross-site" || site == "same-site")
}

/// Without HTTPS, only browsers on this computer may use the server.
fn to_this_computer(request: &Request) -> bool {
    host(request.headers(), request.uri())
        .and_then(|host| Url::parse(&format!("http://{host}")).ok())
        .is_some_and(|url| is_this_computer(&url))
}

/// Browsers always say where a change came from, and pages can't alter that.
fn from_our_page(request: &Request) -> bool {
    let text = |name: &str| {
        request
            .headers()
            .get(name)
            .map(|value| value.to_str().unwrap_or(""))
    };
    if let Some(site) = text("sec-fetch-site") {
        return site == "same-origin";
    }
    // Older browsers.
    let origin = text("origin").and_then(|origin| origin.split_once("://"));
    origin.is_some_and(|(_, host)| Some(host) == self::host(request.headers(), request.uri()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_server_only_lets_administrators_correct_things() {
        for (method, path, works) in [
            (Method::POST, "/open", true),
            (Method::POST, "/sign-in/passkey", true),
            (Method::POST, "/confirm/passkey/start", true),
            (Method::DELETE, "/passkeys/1", true),
            (Method::PUT, "/password", true),
            (Method::POST, "/sign-in/provider/start", true),
            (Method::POST, "/confirm/provider/start", true),
            (Method::POST, "/setup/link/provider/start", true),
            (Method::POST, "/setup-account", true),
            (Method::DELETE, "/linked-account", true),
            (Method::POST, "/linked-account", false),
            (Method::POST, "/linked-account/start", false),
            (Method::DELETE, "/people/1", true),
            (Method::PUT, "/groups/1/members/2", true),
            (Method::POST, "/hosts/1/code", true),
            (Method::PATCH, "/hosts/1/machines/2", true),
            (Method::DELETE, "/hosts/1/machines/2/access/person-3", true),
            (Method::DELETE, "/hosts/1/model-addresses/2", true),
            (Method::DELETE, "/model-servers/1", true),
            (
                Method::DELETE,
                "/model-servers/1/models/2/access/everyone",
                true,
            ),
            // Final on the host.
            (Method::DELETE, "/hosts/1", false),
            (Method::DELETE, "/hosts/1/", false),
            (Method::DELETE, "/hosts/1/machines/2", false),
            (Method::POST, "/hosts/1/delete-unowned", false),
            (Method::DELETE, "/claude-plans/1", false),
            (Method::DELETE, "/sessions/1", false),
            // Work.
            (Method::POST, "/sessions", false),
            (Method::PATCH, "/sandboxes/1", false),
            (Method::POST, "/sandboxes/1/terminals", false),
            (Method::POST, "/sandboxes/1/terminals/2/show", false),
            (Method::POST, "/terminal-input/1", false),
            (Method::POST, "/device/sessions", false),
            (Method::POST, "/device/delegations", false),
            (Method::POST, "/device/delegations/1/approve", false),
            (Method::POST, "/delegations/1/approve", false),
            (Method::GET, "/delegations/1", true),
            (Method::PUT, "/prompt-files/1", false),
            (Method::PUT, "/device/prompt-files/1", false),
            // Would pass calls on to devices.
            (Method::POST, "/device/sharing", false),
            (Method::POST, "/device/sharing/next", false),
            (Method::POST, "/device/sharing/results/1", false),
            // Reaches others outside.
            (Method::POST, "/device/ai-connections", false),
            (
                Method::POST,
                "/device/shared-models/v1/chat/completions",
                false,
            ),
            (Method::POST, "/git-connections", false),
            (Method::GET, "/git-connections/1/repositories", false),
            (Method::GET, "/git-connections/for", false),
            (Method::GET, "/device/git-connections/for", false),
            (Method::GET, "/git-connections/repositories", false),
            (Method::GET, "/device/git-connections/repositories", false),
            (Method::GET, "/device/git-connections", true),
            (Method::POST, "/git-connections/new", false),
            (Method::POST, "/device/git-connections/new", false),
            (Method::POST, "/device/git-connections/1/yes", false),
            (Method::GET, "/sandboxes/1/ports", false),
            (Method::POST, "/sandboxes/1/previews", false),
            (Method::GET, "/device/sandboxes/1/ports", false),
            (Method::POST, "/device/sandboxes/1/forwards", false),
            (Method::GET, "/sandboxes/1", true),
            (Method::GET, "/model-servers/1/found", false),
            (Method::GET, "/git-connections", true),
            (Method::GET, "/sessions/1/entries", true),
            (Method::POST, "/agent-text/preview", true),
            (Method::PUT, "/agent-text", false),
            (Method::PATCH, "/bots/1", true),
            (Method::DELETE, "/bots/1", false),
            (Method::PUT, "/all-bots/1/stopped", true),
            (Method::DELETE, "/all-bots/1", false),
            (Method::PUT, "/bots/1/guests/channel/1", true),
            (Method::PUT, "/bots/1/secrets", false),
            (Method::GET, "/bots/1/channels/1", false),
            // Whatever comes later has to be allowed first.
            (Method::POST, "/something-new", false),
        ] {
            assert_eq!(works_while_closed(&method, path), works, "{method} {path}");
        }
    }
}
