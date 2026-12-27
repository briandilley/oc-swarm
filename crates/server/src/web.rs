//! Turns browser requests into calls to the other modules.

pub mod hosts;
pub mod machines;
mod people;

use axum::{
    Form, Json, Router,
    extract::{DefaultBodyLimit, FromRef, FromRequestParts, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use serde::Deserialize;
use swarm_protocol::{WORKER_PATH, address::is_this_computer};
use url::Url;
use uuid::Uuid;

use crate::{
    access::Access,
    audit,
    database::Database,
    hosts::Hosts,
    identity::{Attempt, Identity, Invited, SetUp, SignedIn, parse_username},
    pages,
    password::Password,
    people::People,
    token::Token,
    worker,
};

const LONGEST_FORM: usize = 16 * 1024;

#[derive(Clone, FromRef)]
struct App {
    database: Database,
    access: Access,
    people: People,
    hosts: Hosts,
    url: Url,
    identity: Identity,
    cookies: Cookies,
}

pub fn router(database: Database, identity: Identity, hosts: Hosts, url: Url) -> Router {
    let app = App {
        access: Access::new(database.pool.clone()),
        people: People::new(database.pool.clone()),
        database,
        identity,
        hosts,
        cookies: Cookies {
            secure: url.scheme() == "https",
        },
        url,
    };
    Router::new()
        .route("/setup/{link}", get(setup_form).post(set_up))
        .route("/sign-in", get(sign_in_form).post(sign_in))
        .route("/sign-out", post(sign_out))
        .route("/sign-ins", get(sign_ins))
        .route("/sign-ins/{id}/end", post(end_sign_in))
        .route("/audit", get(audit_log))
        .merge(hosts::router())
        .merge(machines::router())
        .merge(people::router())
        .route(WORKER_PATH, get(worker::connect))
        .fallback(async || problem(StatusCode::NOT_FOUND))
        .layer(DefaultBodyLimit::max(LONGEST_FORM))
        .layer(middleware::from_fn_with_state(app.clone(), protect))
        .route("/style.css", get(style))
        .route("/live", get(StatusCode::OK))
        .route("/ready", get(ready))
        .with_state(app)
}

async fn ready(State(database): State<Database>) -> (StatusCode, &'static str) {
    if database.is_ready().await {
        (StatusCode::OK, "ready\n")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "database unavailable\n")
    }
}

async fn style() -> impl IntoResponse {
    let headers = [
        (header::CONTENT_TYPE, "text/css"),
        (header::CACHE_CONTROL, "no-cache"),
    ];
    (headers, include_str!("style.css"))
}

/// Refuses changes sent by other sites and restricts what our pages can do.
async fn protect(State(cookies): State<Cookies>, request: Request, next: Next) -> Response {
    let mut response = if !cookies.secure && !to_this_computer(request.headers()) {
        (StatusCode::MISDIRECTED_REQUEST, pages::needs_https()).into_response()
    } else if request.method() == Method::POST && !from_our_page(request.headers()) {
        problem(StatusCode::FORBIDDEN)
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
        ),
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

/// Without HTTPS, only browsers on this computer may use the server.
fn to_this_computer(headers: &HeaderMap) -> bool {
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    host.and_then(|host| Url::parse(&format!("http://{host}")).ok())
        .is_some_and(|url| is_this_computer(&url))
}

/// Browsers always say where a form came from, and pages can't change it.
fn from_our_page(headers: &HeaderMap) -> bool {
    let text = |name: &str| headers.get(name).map(|value| value.to_str().unwrap_or(""));
    if let Some(site) = text("sec-fetch-site") {
        return site == "same-origin";
    }
    // Older browsers.
    let origin = text("origin").and_then(|origin| origin.split_once("://"));
    origin.is_some_and(|(_, host)| Some(host) == text("host"))
}

#[derive(Clone, Copy)]
struct Cookies {
    secure: bool,
}

impl Cookies {
    /// The prefix makes browsers refuse a cookie set by another subdomain.
    fn name(self) -> &'static str {
        if self.secure {
            "__Host-sign-in"
        } else {
            "sign-in"
        }
    }

    fn token(self, jar: &CookieJar) -> Option<Token> {
        jar.get(self.name())
            .map(|cookie| Token::received(cookie.value()))
    }

    fn cookie(self, value: String) -> Cookie<'static> {
        Cookie::build((self.name(), value))
            .path("/")
            .http_only(true)
            .secure(self.secure)
            .same_site(SameSite::Lax)
            .build()
    }

    fn signed_in(self, jar: CookieJar, token: &Token) -> Response {
        let mut cookie = self.cookie(token.reveal().to_owned());
        cookie.set_max_age(time::Duration::days(30));
        (jar.add(cookie), Redirect::to("/")).into_response()
    }

    fn signed_out(self, jar: CookieJar) -> Response {
        let mut cookie = self.cookie(String::new());
        cookie.make_removal();
        (jar.add(cookie), Redirect::to("/sign-in")).into_response()
    }
}

async fn who(parts: &Parts, app: &App) -> sqlx::Result<Option<SignedIn>> {
    let jar = CookieJar::from_headers(&parts.headers);
    match app.cookies.token(&jar) {
        Some(token) => app.identity.signed_in(&token).await,
        None => Ok(None),
    }
}

/// Anyone who isn't signed in is sent to the sign-in page.
impl FromRequestParts<App> for SignedIn {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let signed_in = who(parts, app).await.map_err(failed)?;
        signed_in.ok_or_else(|| Redirect::to("/sign-in").into_response())
    }
}

/// The person behind an API request, which gets a status instead of a page.
struct ApiUser(SignedIn);

impl FromRequestParts<App> for ApiUser {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let signed_in = who(parts, app).await.map_err(api_failed)?;
        signed_in
            .map(Self)
            .ok_or_else(|| api_problem(StatusCode::UNAUTHORIZED))
    }
}

struct Administrator(SignedIn);

impl FromRequestParts<App> for Administrator {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let signed_in = SignedIn::from_request_parts(parts, app).await?;
        if signed_in.administrator {
            Ok(Self(signed_in))
        } else {
            Err(problem(StatusCode::FORBIDDEN))
        }
    }
}

type Reply = Result<Response, Response>;
type ApiReply = Result<Response, Response>;

fn problem(status: StatusCode) -> Response {
    (status, pages::problem(status)).into_response()
}

fn failed(error: impl Into<anyhow::Error>) -> Response {
    tracing::error!(error = format!("{:#}", error.into()), "request failed");
    problem(StatusCode::SERVICE_UNAVAILABLE)
}

fn api_problem(status: StatusCode) -> Response {
    let error = match status {
        StatusCode::UNAUTHORIZED => "sign in first",
        StatusCode::NOT_FOUND => "not found",
        _ => "the server can't do that right now",
    };
    (status, Json(serde_json::json!({ "error": error }))).into_response()
}

fn api_failed(error: impl Into<anyhow::Error>) -> Response {
    tracing::error!(error = format!("{:#}", error.into()), "request failed");
    api_problem(StatusCode::SERVICE_UNAVAILABLE)
}

fn user_agent(headers: &HeaderMap) -> String {
    let text = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    text.chars().take(300).collect()
}

const USERNAME_RULES: &str =
    "Start the username with a letter, and use only letters, numbers and hyphens, up to 32.";

/// The status for a page that may be explaining a mistake.
fn mistake_status(mistake: Option<&str>) -> StatusCode {
    match mistake {
        Some(_) => StatusCode::UNPROCESSABLE_ENTITY,
        None => StatusCode::OK,
    }
}

fn link_invalid() -> Response {
    (StatusCode::NOT_FOUND, pages::setup_link_invalid()).into_response()
}

fn setup_page(invited: &Invited, username: &str, mistake: Option<&str>) -> Response {
    let page = match invited {
        Invited::FirstAdministrator => pages::setup(username, mistake),
        Invited::Person(username) => pages::choose_password(username, mistake),
    };
    (mistake_status(mistake), page).into_response()
}

async fn setup_form(State(identity): State<Identity>, Path(link): Path<String>) -> Reply {
    let invited = identity.invited(&Token::received(&link)).await;
    Ok(match invited.map_err(failed)? {
        Some(invited) => setup_page(&invited, "", None),
        None => link_invalid(),
    })
}

#[derive(Deserialize)]
struct SetUpForm {
    /// Only the first administrator chooses one.
    username: String,
    password: Password,
    repeated: Password,
}

async fn set_up(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    Path(link): Path<String>,
    jar: CookieJar,
    headers: HeaderMap,
    Form(form): Form<SetUpForm>,
) -> Reply {
    let link = Token::received(&link);
    // Checked again later. This keeps strangers from making us hash passwords.
    let Some(invited) = identity.invited(&link).await.map_err(failed)? else {
        return Ok(link_invalid());
    };
    let retry = |mistake: &str| Ok(setup_page(&invited, &form.username, Some(mistake)));
    if let Some(mistake) = form.password.problem() {
        return retry(&mistake);
    }
    if !form.password.is_same(&form.repeated) {
        return retry("The two passwords don't match.");
    }
    let user_agent = user_agent(&headers);
    let token = match invited {
        Invited::Person(_) => identity
            .choose_password(&link, form.password, &user_agent)
            .await
            .map_err(failed)?,
        Invited::FirstAdministrator => {
            let Some(username) = parse_username(&form.username) else {
                return retry(USERNAME_RULES);
            };
            match identity
                .set_up(&link, &username, form.password, &user_agent)
                .await
                .map_err(failed)?
            {
                SetUp::Done(token) => Some(token),
                SetUp::LinkInvalid => None,
                SetUp::UsernameTaken => return retry("That username is taken."),
            }
        }
    };
    Ok(match token {
        Some(token) => cookies.signed_in(jar, &token),
        None => link_invalid(),
    })
}

async fn sign_in_form(State(identity): State<Identity>) -> Reply {
    if identity.is_set_up().await.map_err(failed)? {
        Ok(pages::sign_in("", None).into_response())
    } else {
        Ok(pages::not_set_up().into_response())
    }
}

#[derive(Deserialize)]
struct SignInForm {
    username: String,
    password: Password,
}

async fn sign_in(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    jar: CookieJar,
    headers: HeaderMap,
    Form(form): Form<SignInForm>,
) -> Reply {
    let result = match parse_username(&form.username) {
        Some(username) => identity
            .sign_in(&username, form.password, &user_agent(&headers))
            .await
            .map_err(failed)?,
        None => {
            identity.record_failure("").await.map_err(failed)?;
            Attempt::Wrong
        }
    };
    let (status, problem) = match result {
        Attempt::Done(token) => return Ok(cookies.signed_in(jar, &token)),
        Attempt::Wrong => (
            StatusCode::UNAUTHORIZED,
            "That username and password don't match.",
        ),
        Attempt::TooManyAttempts => (
            StatusCode::TOO_MANY_REQUESTS,
            "Too many attempts. Wait a minute, then try again.",
        ),
    };
    let page = pages::sign_in(&form.username, Some(problem));
    Ok((status, page).into_response())
}

async fn sign_out(
    State(identity): State<Identity>,
    State(cookies): State<Cookies>,
    jar: CookieJar,
    signed_in: SignedIn,
) -> Reply {
    identity
        .end_sign_in(&signed_in, signed_in.id)
        .await
        .map_err(failed)?;
    Ok(cookies.signed_out(jar))
}

async fn sign_ins(State(identity): State<Identity>, signed_in: SignedIn) -> Reply {
    let all = identity.sign_ins(&signed_in).await.map_err(failed)?;
    Ok(pages::sign_ins(&signed_in, &all).into_response())
}

async fn end_sign_in(
    State(identity): State<Identity>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
) -> Reply {
    identity.end_sign_in(&signed_in, id).await.map_err(failed)?;
    Ok(Redirect::to("/sign-ins").into_response())
}

#[derive(Deserialize)]
struct AuditPage {
    before: Option<i64>,
}

async fn audit_log(
    State(database): State<Database>,
    Administrator(signed_in): Administrator,
    Query(page): Query<AuditPage>,
) -> Reply {
    let events = audit::list(&database.pool, page.before)
        .await
        .map_err(failed)?;
    Ok(pages::audit(&signed_in, &events).into_response())
}
