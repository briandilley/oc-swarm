//! What OpenCode Mobile on a phone gets from the server, and where people add their phones.
//!
//! Requests of phones arrive at the same address as everything else. They name themselves with their
//! first header, and from then on nothing else of the server answers them. They never use cookies,
//! and no answer here is a page. See `rules` for what they may ask that person's OpenCode.

mod open_code;
pub mod own_port;

use std::time::Duration;

use axum::{
    Json, Router,
    body::Body as Contents,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use futures_util::StreamExt;
use http_body_util::{BodyExt, Limited};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout};
use url::{Host, Url};
use uuid::Uuid;

use super::{
    App, Problem, host, prompt_files,
    request::{Administrator, Body, Ids},
    to_this_computer,
};
use crate::{
    backup,
    devices::DeviceName,
    files::visible,
    identity::{Kind, SignedIn},
    lasting::until_lost,
    model_server,
    phones::{
        CODE_WORKS_FOR, Phones, Said, Shown, folder_of,
        keeper::NotOpened,
        notifications::{Notifications, Pairing, Pairs, Registration},
        own_port::{Unencrypted, is_private},
        rules::{self, Answer, Refused, Upload, Wish},
    },
    prompt_files::{NotTaken, TOO_LARGE},
    token::Token,
};
pub use open_code::answer_open_codes;
use own_port::Certificate;

/// Where the app takes a code. This and the header are what tells a phone from a browser.
const CONNECT: &str = "/auth/connect/";
/// The app always uses this name, and has its token as the password.
const NAME: &str = "opencode:";
/// Pictures in a prompt, which are a third longer in there. OpenCode itself takes no more either.
const LONGEST_BODY: usize = 32 << 20;
const LONGEST_LIST: usize = 32 << 20;
/// By this, the app knows whether a computer has notifications. Our server has them itself.
const NOTIFIES: &str = "opencode-notify-callback";
const ARRIVES_IN: Duration = Duration::from_secs(60);
/// How long that OpenCode may take to begin an answer, and for a list also to finish it.
const ANSWERS_IN: Duration = Duration::from_secs(60);
/// How soon the app may try again while others use all the room.
const TRY_AGAIN_IN: &str = "30";
/// The same while the person's own files use it. The app waits longer by itself each time.
const NEXT_FILE_IN: &str = "2";

/// For the page where people add phones. Only there if the server knows a container for them.
pub fn router() -> Router<App> {
    Router::new()
        .route("/phones", get(state))
        .route("/phones/code", get(shown).post(offer))
        .route("/phones/code/answer", post(answer))
        .route("/phones/files/{id}", delete(close_note))
        .route(
            "/phones/notifications",
            get(shown_notifications).patch(turn_notifications),
        )
        .route(
            "/phones/unencrypted",
            get(shown_unencrypted).patch(turn_unencrypted),
        )
}

/// The certificate for phones comes a moment after the database.
const STARTING: Problem = Problem::new(
    StatusCode::CONFLICT,
    "The server is still starting. Try again in a few seconds.",
);

fn phones(app: &App) -> Result<&Phones, Problem> {
    app.phones.as_ref().ok_or(Problem::NOT_FOUND)
}

#[derive(Serialize)]
struct PhonesState {
    /// Why the person's own phones have to wait, if they do.
    waits: Option<NotOpened>,
    /// What they have to install first, if the swarm has no domain.
    certificate: Option<Certificate>,
    /// Whether they can also add phones without encryption.
    unencrypted: bool,
}

async fn state(State(app): State<App>, by: SignedIn) -> Result<Json<PhonesState>, Problem> {
    let phones = phones(&app)?;
    let certificate = match &phones.own_port {
        Some(port) => {
            // Without this, the page would say that phones need none.
            let authority = port.ready().await.ok_or(STARTING)?;
            let is_new = phones.used_none_since(by.user_id, authority.made_at);
            Some(Certificate::of(port, authority, is_new.await?))
        }
        None => None,
    };
    Ok(Json(PhonesState {
        waits: phones.waits(by.user_id),
        certificate,
        unencrypted: allows_unencrypted(phones).await?,
    }))
}

/// Also not if the server lost its address in a private network since an administrator allowed them.
async fn allows_unencrypted(phones: &Phones) -> sqlx::Result<bool> {
    let port = phones.own_port.as_ref();
    let is_private = port.is_some_and(|port| !port.unencrypted_urls().is_empty());
    Ok(is_private && phones.unencrypted().await?.is_some_and(|(on, _)| on))
}

/// Where the app finds the server. Nothing while the certificate for phones isn't there yet. The two kinds
/// of addresses are never together, because the app would try all of them with the same token.
fn urls(app: &App, unencrypted: bool) -> Option<Vec<String>> {
    match app.phones.as_ref()?.own_port.as_ref() {
        Some(port) if unencrypted => Some(port.unencrypted_urls()),
        Some(port) => port.urls(),
        None => Some(vec![origin(&app.address.url)]),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wanted {
    /// The page is open on the phone itself, and leads straight to the app.
    on_this_phone: bool,
    #[serde(default)]
    unencrypted: bool,
    /// Which version of what a phone can do the person saw there.
    page: Option<i32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Offered {
    id: Uuid,
    code: String,
    /// Where the app finds the server. It refuses an address with a path.
    urls: Vec<String>,
    /// What the app calls this server from then on, also once someone else uses it on that phone.
    name: String,
    expires_in_seconds: u64,
}

async fn shown(State(app): State<App>, by: SignedIn) -> Result<Json<Option<Shown>>, Problem> {
    Ok(Json(phones(&app)?.shown(&by)))
}

async fn offer(
    State(app): State<App>,
    by: SignedIn,
    Body(wanted): Body<Wanted>,
) -> Result<Json<Offered>, Problem> {
    let phones = phones(&app)?;
    let unencrypted = wanted.unencrypted;
    if unencrypted && !allows_unencrypted(phones).await? {
        return Err(Problem::conflict(
            "Phones without encryption aren't allowed here. An administrator can change that.",
        ));
    }
    let urls = urls(&app, unencrypted).ok_or(STARTING)?;
    let (id, code) = phones.offer(&by, !wanted.on_this_phone, unencrypted, wanted.page);
    Ok(Json(Offered {
        id,
        code: code.reveal().to_owned(),
        urls,
        name: name_at(&app.address.url),
        expires_in_seconds: CODE_WORKS_FOR.as_secs(),
    }))
}

#[derive(Serialize, Deserialize)]
struct Switch {
    on: bool,
}

async fn shown_notifications(
    State(app): State<App>,
    Administrator(_): Administrator,
) -> Result<Json<Switch>, Problem> {
    phones(&app)?;
    let on = app.notifications.are_on().await?;
    Ok(Json(Switch { on }))
}

async fn turn_notifications(
    State(app): State<App>,
    Administrator(by): Administrator,
    Body(wanted): Body<Switch>,
) -> Result<StatusCode, Problem> {
    phones(&app)?;
    app.notifications.turn(wanted.on, &by).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Phones without encryption, for administrators.
#[derive(Serialize)]
struct UnencryptedPhones {
    on: bool,
    /// How many there are, which are signed out if this is turned off.
    phones: i64,
}

/// Nothing if the swarm has a domain.
async fn shown_unencrypted(
    State(app): State<App>,
    Administrator(_): Administrator,
) -> Result<Json<Option<UnencryptedPhones>>, Problem> {
    let found = phones(&app)?.unencrypted().await?;
    Ok(Json(
        found.map(|(on, phones)| UnencryptedPhones { on, phones }),
    ))
}

async fn turn_unencrypted(
    State(app): State<App>,
    Administrator(by): Administrator,
    Body(wanted): Body<Switch>,
) -> Result<StatusCode, Problem> {
    let phones = phones(&app)?;
    let port = phones.own_port.as_ref().ok_or(Problem::NOT_FOUND)?;
    if wanted.on && port.unencrypted_urls().is_empty() {
        return Err(Problem::conflict(
            "This server has no address in a private network, so phones need encryption.",
        ));
    }
    let done = phones.turn_unencrypted(wanted.on, Some(&by), &app.identity);
    done.await?;
    Ok(StatusCode::NO_CONTENT)
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// The app keeps the first name that it gets for an address. So this has nobody's name in it.
fn name_at(url: &Url) -> String {
    match url.domain() {
        Some(domain) if domain != "localhost" => domain.to_owned(),
        _ => "Swarm".to_owned(),
    }
}

fn name_for(by: &SignedIn) -> String {
    format!("Swarm ({})", by.username)
}

#[derive(Deserialize)]
struct Answered {
    id: Uuid,
    yes: bool,
    /// What the person calls this phone.
    #[serde(default)]
    name: String,
}

async fn answer(
    State(app): State<App>,
    by: SignedIn,
    Body(answered): Body<Answered>,
) -> Result<StatusCode, Problem> {
    let named = !answered.name.trim().is_empty();
    let said = if answered.yes {
        Said::Yes(named.then(|| DeviceName::parse(&answered.name)))
    } else {
        Said::No
    };
    if phones(&app)?.answer(&by, answered.id, said) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::conflict(
            "The phone doesn't wait any more. Make a new code, and scan it again.",
        ))
    }
}

/// The person has read why a file from their phone isn't there. It says the same if there is no such
/// note any more, because they may have closed it in another browser.
async fn close_note(
    State(app): State<App>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    phones(&app)?.not_taken.close(by.user_id, id);
    Ok(StatusCode::NO_CONTENT)
}

/// Answers phones, and passes everything else on.
pub async fn split(State(app): State<App>, request: Request, next: Next) -> Response {
    let given = given(request.headers());
    let connects = request.uri().path().starts_with(CONNECT);
    // A browser, or something that shows what is behind a link, asks for a page. That uses no code up.
    if given.is_none() && !(connects && wants_json(request.headers())) {
        return next.run(request).await;
    }
    let mut response = match serve(&app, request, given).await {
        Ok(response) => response,
        Err(refusal) => refusal.into_response(),
    };
    let headers = response.headers_mut();
    // No browser should ever show any of this, but if one does, it can't do anything.
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'; frame-ancestors 'none'",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

/// The token of a phone, if this comes from one.
fn given(headers: &HeaderMap) -> Option<Token> {
    let (scheme, given) = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .split_once(' ')?;
    let given = scheme.eq_ignore_ascii_case("basic").then_some(given)?;
    let given = String::from_utf8(BASE64_STANDARD.decode(given.trim()).ok()?).ok()?;
    given.strip_prefix(NAME).map(Token::received)
}

fn wants_json(headers: &HeaderMap) -> bool {
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|accept| accept.to_str().ok());
    accept.is_some_and(|accept| accept.contains("application/json"))
}

/// In the words and the form of OpenCode, which the app knows.
struct Refusal {
    status: StatusCode,
    tag: &'static str,
    message: &'static str,
    /// In seconds.
    again_in: Option<&'static str>,
}

impl Refusal {
    const fn new(status: StatusCode, tag: &'static str, message: &'static str) -> Self {
        Self {
            status,
            tag,
            message,
            again_in: None,
        }
    }

    const fn for_now(message: &'static str, again_in: &'static str) -> Self {
        Self {
            again_in: Some(again_in),
            ..Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "ServiceUnavailableError",
                message,
            )
        }
    }

    const CODE: Self = Self::new(
        StatusCode::UNAUTHORIZED,
        "UnauthorizedError",
        "This code is too old, already used, or was refused.",
    );
    const SIGNED_OUT: Self = Self::new(
        StatusCode::UNAUTHORIZED,
        "UnauthorizedError",
        "This phone is signed out of the swarm. Add it again on the swarm's web page.",
    );
    const NOT_HERE: Self = Self::new(
        StatusCode::NOT_FOUND,
        "NotFoundError",
        "The swarm doesn't have this.",
    );
    const NOT_ALLOWED: Self = Self::new(
        StatusCode::BAD_REQUEST,
        "InvalidRequestError",
        "The swarm doesn't allow this.",
    );
    const TOO_LARGE: Self = Self::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "InvalidRequestError",
        "This is too large, or took too long. Leave out some pictures.",
    );
    /// The app shows its own words for all that is wrong with a file.
    const FILE_TOO_LARGE: Self = Self::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "InvalidRequestError",
        "This file is too large for a prompt.",
    );
    const FILE_NOT_TAKEN: Self = Self::new(
        StatusCode::CONFLICT,
        "ConflictError",
        "The swarm can't take this file now.",
    );
    const MANY_FILES: Self = Self::for_now("You are sending other files already.", NEXT_FILE_IN);
    /// The phone may have been without a network for a moment.
    const CUT_OFF: Self = Self::for_now("The upload was cut off.", NEXT_FILE_IN);
    const AWAY: Self = Self::for_now(
        "The swarm can't do that right now. Try again shortly.",
        TRY_AGAIN_IN,
    );
    const FULL: Self = Self::for_now(
        "Others use the swarm from their phones, and there is no room for one more. Try again shortly.",
        TRY_AGAIN_IN,
    );
    const CLOSED: Self = Self::for_now(
        "The swarm was restored from a backup, and an administrator has to open it first.",
        TRY_AGAIN_IN,
    );
    const NEEDS_HTTPS: Self = Self::new(
        StatusCode::MISDIRECTED_REQUEST,
        "InvalidRequestError",
        "Without HTTPS, the swarm only works on the computer it runs on.",
    );
    const NOT_PRIVATE: Self = Self::new(
        StatusCode::MISDIRECTED_REQUEST,
        "InvalidRequestError",
        "Without encryption, phones can only use the swarm in a private network.",
    );
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let body = Json(json!({ "_tag": self.tag, "message": self.message }));
        let mut response = (self.status, body).into_response();
        if let Some(wait) = self.again_in {
            let wait = HeaderValue::from_static(wait);
            response.headers_mut().insert(header::RETRY_AFTER, wait);
        }
        response
    }
}

/// Anything unexpected. The details go to the log and not to the phone.
impl<E: Into<anyhow::Error>> From<E> for Refusal {
    fn from(error: E) -> Self {
        tracing::error!(
            error = format!("{:#}", error.into()),
            "a phone's request failed"
        );
        Self::AWAY
    }
}

async fn serve(app: &App, request: Request, given: Option<Token>) -> Result<Response, Refusal> {
    let phones = app.phones.as_ref().ok_or(Refusal::NOT_HERE)?;
    if request.headers().contains_key(model_server::MARK) {
        return Err(Refusal::NOT_HERE);
    }
    if !app.cookies.secure && !to_this_computer(&request) {
        return Err(Refusal::NEEDS_HTTPS);
    }
    let unencrypted = request.extensions().get::<Unencrypted>().copied();
    if let Some(Unencrypted(from)) = unencrypted
        && !(is_private(from) && to_private_address(&request))
    {
        return Err(Refusal::NOT_PRIVATE);
    }
    let unencrypted = unencrypted.is_some();
    if backup::closed_for(&app.database.pool).await?.is_some() {
        return Err(Refusal::CLOSED);
    }
    if let Some(code) = request.uri().path().strip_prefix(CONNECT) {
        if request.method() != Method::GET {
            return Err(Refusal::NOT_HERE);
        }
        let name = DeviceName::parse(kind_of_phone(request.headers()));
        let code = Token::received(code);
        let token = phones.pair(&code, name, unencrypted).await?;
        let token = token.ok_or(Refusal::CODE)?;
        return Ok(Json(json!({ "token": token.reveal() })).into_response());
    }
    let kind = if unencrypted {
        Kind::UnencryptedPhone
    } else {
        Kind::Phone
    };
    let by = match given {
        Some(token) => app.identity.signed_in(&token, kind).await?,
        None => None,
    };
    let by = by.ok_or(Refusal::SIGNED_OUT)?;
    // Whatever goes on ends with the phone's sign-in, also what has begun to answer.
    let ended = app.identity.clone();
    let id = by.id;
    let mut ended = Box::pin(async move { ended.ended(id).await });
    let response = tokio::select! {
        biased;
        () = &mut ended => return Err(Refusal::SIGNED_OUT),
        response = pass_on(app, phones, &by, request) => response?,
    };
    Ok(response.map(|body| until(ended, body)))
}

/// Whether the phone names an address of a private network. In a container, the server doesn't see at which of
/// its addresses a request arrived.
fn to_private_address(request: &Request) -> bool {
    let host = host(request.headers(), request.uri());
    let url = host.and_then(|host| Url::parse(&format!("http://{host}")).ok());
    match url.as_ref().and_then(Url::host) {
        Some(Host::Ipv4(one)) => is_private(one.into()),
        _ => false,
    }
}

/// The app sends no name for the phone. This only tells which app it is.
fn kind_of_phone(headers: &HeaderMap) -> &'static str {
    let agent = headers
        .get(header::USER_AGENT)
        .and_then(|agent| agent.to_str().ok())
        .unwrap_or_default();
    if agent.contains("CFNetwork") || agent.contains("iPhone") {
        "iPhone"
    } else if agent.contains("okhttp") || agent.contains("Android") {
        "Android phone"
    } else {
        "Phone"
    }
}

async fn pass_on(
    app: &App,
    phones: &Phones,
    by: &SignedIn,
    request: Request,
) -> Result<Response, Refusal> {
    let uri = request.uri();
    let query = uri.query().unwrap_or_default();
    if let Some(upload) = rules::upload(request.method(), uri.path(), query) {
        let (upload, folder) = upload.map_err(|_| Refusal::NOT_ALLOWED)?;
        return take_file(app, phones, by, upload, &folder, request).await;
    }
    let unencrypted = request.extensions().get::<Unencrypted>().is_some();
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    // Before reading anything of it.
    if !rules::is_known(&parts.method, path) {
        tracing::debug!(method = %parts.method, path, "refused to a phone");
        return Err(Refusal::NOT_HERE);
    }
    let body = timeout(ARRIVES_IN, Limited::new(body, LONGEST_BODY).collect()).await;
    let body = body.ok().and_then(Result::ok).ok_or(Refusal::TOO_LARGE)?;
    let query = parts.uri.query().unwrap_or_default();
    let allowed = rules::check(&parts.method, path, query, &body.to_bytes());
    let mut allowed = allowed.map_err(|refused| match refused {
        Refused::Route => Refusal::NOT_HERE,
        Refused::Part(part) => {
            tracing::debug!(method = %parts.method, path, part, "refused to a phone");
            Refusal::NOT_ALLOWED
        }
    })?;
    if allowed.answer == Answer::Info {
        let version = phones.version(by.user_id).await.ok_or(Refusal::AWAY)?;
        return Ok(Json(json!({
            "version": version,
            // Nobody's process. The app only shows it.
            "pid": 1,
            "hostname": name_for(by),
            "urls": urls(app, unencrypted),
            "paths": { "tmp": rules::TEMPORARY },
            "capabilities": { "persistentPty": false },
        }))
        .into_response());
    }
    if allowed.answer == Answer::Nothing {
        let wish = allowed.wish.ok_or(Refusal::NOT_ALLOWED)?;
        // Such a phone gets none, and the app then says so.
        if unencrypted && wish == Wish::Shown {
            return Err(Refusal::NOT_HERE);
        }
        return fulfill(app, by, wish).await;
    }
    let opened = phones.open(by.user_id).await;
    let opened = opened.map_err(|why| match why {
        NotOpened::Away => Refusal::AWAY,
        NotOpened::Full => Refusal::FULL,
    })?;
    let mut machines = Vec::new();
    if allowed.answer == Answer::Projects || !allowed.folders.is_empty() {
        let all = phones.machines(by.user_id).await?.into_iter();
        machines.extend(all.map(|name| format!("{}/{}", opened.machines, folder_of(&name))));
    }
    if !allowed.folders.iter().all(|one| machines.contains(one)) {
        tracing::debug!(path, "refused a folder to a phone");
        return Err(Refusal::NOT_ALLOWED);
    }
    let uploads = std::mem::take(&mut allowed.uploads);
    app.prompt_files.keep_longer(by, &uploads).await?;
    // Before the agent can be done with it.
    if let Some(wish) = allowed.wish.take() {
        fulfill(app, by, wish).await?;
    }
    let what = allowed.answer;
    let answer = open_code::send(opened, allowed, &parts.headers);
    let answer = timeout(ANSWERS_IN, answer).await??;
    let is_whole = matches!(what, Answer::AsItIs | Answer::Info) || !answer.status().is_success();
    if is_whole {
        return Ok(for_phone(answer));
    }
    let status = answer.status();
    let body = Limited::new(answer.into_body(), LONGEST_LIST).collect();
    let body = timeout(ANSWERS_IN, body).await?;
    let body = body.map_err(|error| anyhow::anyhow!(error))?;
    // Without the reason, because that could quote someone's session.
    let mut body: Value = serde_json::from_slice(&body.to_bytes())
        .map_err(|_| anyhow::anyhow!("an OpenCode for a phone gave a list that isn't one"))?;
    match what {
        Answer::Projects => {
            let is_machine = |one: &Value| {
                let folder = one["canonical"].as_str().unwrap_or_default();
                machines.iter().any(|machine| machine == folder)
            };
            let all = body.as_array_mut();
            all.ok_or_else(|| anyhow::anyhow!("projects aren't a list"))?
                .retain(is_machine);
        }
        Answer::Sessions => {
            let all = body.get_mut("data").and_then(Value::as_array_mut);
            let all = all.ok_or_else(|| anyhow::anyhow!("sessions aren't a list"))?;
            correct(app, phones, by, all.iter_mut().collect()).await?;
        }
        Answer::Session => {
            let one = body.get_mut("data");
            let one = one.ok_or_else(|| anyhow::anyhow!("a session isn't one"))?;
            correct(app, phones, by, vec![one]).await?;
        }
        Answer::Plugins => {
            let all = body.get_mut("data").and_then(Value::as_array_mut);
            let all = all.ok_or_else(|| anyhow::anyhow!("plugins aren't a list"))?;
            // The key for them would cross the network in the open.
            if !unencrypted && app.notifications.are_on().await? {
                all.push(json!({
                    "id": NOTIFIES, "source": { "type": "builtin" }, "features": { "rpc": true },
                    "state": { "status": "active" },
                }));
            }
        }
        Answer::AsItIs | Answer::Info | Answer::Nothing => {}
    }
    Ok((status, Json(body)).into_response())
}

/// Keeps a file for its prompt, like one from a page. That OpenCode never hears of it. The app must
/// never get "not found", or it sends no more files until someone opens it again.
async fn take_file(
    app: &App,
    phones: &Phones,
    by: &SignedIn,
    upload: Upload,
    folder: &str,
    request: Request,
) -> Result<Response, Refusal> {
    let began = Instant::now();
    let (path, name) = (upload.path(), visible(upload.name.as_bytes()));
    let taken = prompt_files::take(&app.prompt_files, by, upload.id, upload.name, request).await?;
    let why = match &taken {
        Err(NotTaken::TooLarge) => Some(TOO_LARGE),
        Err(NotTaken::NoRoom(reason)) => Some(*reason),
        _ => None,
    };
    if let Some(why) = why {
        let why = format!("{name} from your phone wasn't sent. {why}");
        phones.not_taken.refused(by.user_id, folder, why);
    } else if taken.is_ok() {
        phones.not_taken.arrived(by.user_id, began);
    }
    match taken {
        Ok(()) => Ok(Json(json!({ "data": { "path": path } })).into_response()),
        Err(NotTaken::Mistake(_)) => Err(Refusal::NOT_ALLOWED),
        Err(NotTaken::TooLarge) => Err(Refusal::FILE_TOO_LARGE),
        Err(NotTaken::Busy) => Err(Refusal::MANY_FILES),
        Err(NotTaken::CutOff) => Err(Refusal::CUT_OFF),
        Err(NotTaken::NoRoom(_) | NotTaken::Failed(_)) => Err(Refusal::FILE_NOT_TAKEN),
    }
}

/// Does what a phone wants about notifications.
async fn fulfill(app: &App, by: &SignedIn, wish: Wish) -> Result<Response, Refusal> {
    let all = &app.notifications;
    match wish {
        Wish::Pair(sent) => {
            let wanted = serde_json::from_value(sent).map_err(|_| Refusal::NOT_ALLOWED)?;
            let key = pair(all, by, &wanted).await?;
            return Ok(Json(json!({ "output": { "publicKey": key } })).into_response());
        }
        Wish::Register(id, sent) => {
            let wanted = serde_json::from_value::<Registration>(sent);
            let wanted = wanted.map_err(|_| Refusal::NOT_ALLOWED)?.of(id);
            let key = pair(all, by, &wanted).await?;
            return Ok(Json(json!({ "data": { "publicKey": key } })).into_response());
        }
        // By this, the app knows whether there are notifications, and what it still has to say.
        Wish::Shown => {
            if !all.are_on().await? {
                return Err(Refusal::NOT_HERE);
            }
            let phones: Vec<_> = all.registered(by.id).await?.into_iter().collect();
            let shown = json!({
                "settings": { "paused": false }, "devices": phones, "sessions": {},
            });
            return Ok(Json(json!({ "data": shown })).into_response());
        }
        Wish::Unregister(id) => all.unregister(&id).await?,
        Wish::Mute(id, session, true) => {
            if !all.mute(by.id, &id, &session).await? {
                return Err(Refusal::NOT_HERE);
            }
            return Ok(Json(json!({ "data": { "level": "none" } })).into_response());
        }
        Wish::Mute(_, session, false) => all.unmute(by.id, &session).await?,
        Wish::Prompt(session, address) => {
            all.take_over(by.id, &address).await?;
            all.follow(by.id, &session, false).await?;
        }
        Wish::Always(session, true, address) => {
            if let Some(address) = address {
                all.take_over(by.id, &address).await?;
            }
            all.follow(by.id, &session, true).await?;
        }
        Wish::Always(session, false, _) => all.leave(by.id, &session).await?,
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn pair(all: &Notifications, by: &SignedIn, wanted: &Pairing) -> Result<String, Refusal> {
    match all.pair(by.id, wanted).await? {
        Pairs::Yes(key) => Ok(key),
        Pairs::Off => Err(Refusal::NOT_HERE),
        Pairs::No => Err(Refusal::NOT_ALLOWED),
    }
}

/// That OpenCode copied these sessions at some time, and would say that all of them are from then. It
/// also doesn't know of which ones the phone always wants to hear.
async fn correct(
    app: &App,
    phones: &Phones,
    by: &SignedIn,
    mut sessions: Vec<&mut Value>,
) -> Result<(), Refusal> {
    let remote =
        |one: &Value| -> Option<Uuid> { one["metadata"]["swarm"]["remote"].as_str()?.parse().ok() };
    let ids: Vec<Uuid> = sessions.iter().filter_map(|one| remote(one)).collect();
    let used = phones.last_used(by.user_id, &ids).await?;
    let followed = app.notifications.followed(by.id).await?;
    for session in &mut sessions {
        let at = remote(session).and_then(|id| used.get(&id));
        if let (Some(at), Some(updated)) = (at, session.pointer_mut("/time/updated")) {
            *updated = json!(at);
        }
        let id = session["id"].as_str().unwrap_or_default();
        if followed.contains(id)
            && let Some(session) = session.as_object_mut()
        {
            let notes = session.entry("metadata").or_insert_with(|| json!({}));
            if let Some(notes) = notes.as_object_mut() {
                notes.insert("notification".into(), json!({ "always": true }));
            }
        }
    }
    Ok(())
}

/// Leaves out every header that isn't needed, such as cookies.
fn for_phone(answer: Response) -> Response {
    let (mut parts, body) = answer.into_parts();
    let kind = parts.headers.remove(header::CONTENT_TYPE);
    parts.headers.clear();
    if let Some(kind) = kind {
        parts.headers.insert(header::CONTENT_TYPE, kind);
    }
    // Asks proxies such as nginx to pass each part on at once.
    let at_once = HeaderValue::from_static("no");
    parts.headers.insert("x-accel-buffering", at_once);
    parts.extensions.clear();
    Response::from_parts(parts, body)
}

/// Breaks off once `ended` returns, so that an answer that isn't complete doesn't look like it.
fn until(ended: impl Future<Output = ()> + Send + 'static, body: Contents) -> Contents {
    let parts = body.into_data_stream();
    let parts = parts.map(|part| part.map_err(std::io::Error::other));
    Contents::from_stream(until_lost(parts, async {
        ended.await;
        Some(Err(std::io::Error::other("this phone was signed out")))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_calls_the_swarm_by_its_domain_if_it_has_one() {
        for (url, name) in [
            ("https://swarm.example:8443", "swarm.example"),
            ("https://192.0.2.7", "Swarm"),
            ("https://[2001:db8::7]", "Swarm"),
            ("http://localhost:8080", "Swarm"),
        ] {
            assert_eq!(name_at(&url.parse().unwrap()), name);
        }
    }
}
