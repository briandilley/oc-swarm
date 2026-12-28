//! Previews: a development server in a sandbox, as if it ran on the person's own computer.
//!
//! Whatever comes from there is hostile. It gets a host of its own, never learns the cookie that
//! opened it, and leaves nothing in the browser that works for the next sandbox.

use std::sync::Arc;

use axum::{
    Json, Router,
    body::Body as Contents,
    extract::{
        Path, Request, State,
        ws::{Message, WebSocketUpgrade},
    },
    http::{
        HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, Version, header,
        uri::PathAndQuery,
    },
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use hyper::{client::conn::http1, service::Service, upgrade};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::copy_bidirectional;
use url::Url;
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Cookies, Ids},
};
use crate::{
    identity::SignedIn,
    opened::NoConnection,
    previews::{Now, OPEN, Previews, Second, Target, address_of_preview},
};

const ENTER: &str = "/.swarm-preview/enter/";
/// Only for one connection, so a proxy never passes them on.
const FOR_ONE_CONNECTION: [HeaderName; 8] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    HeaderName::from_static("proxy-connection"),
    header::PROXY_AUTHORIZATION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

/// What a proxy in front of the server adds. A program would believe it instead of the address that
/// we tell it, and learn where the person is.
const FROM_A_PROXY: [&str; 4] = ["forwarded", "via", "x-client-ip", "x-real-ip"];

/// Not for devices, because a browser has to keep the cookie.
pub fn router() -> Router<App> {
    Router::new()
        .route("/sandboxes/{id}/previews", post(open))
        .route("/previews", get(now))
        .route("/previews/web-socket", get(web_socket))
        .route("/previews/{id}", delete(close))
}

async fn now(State(previews): State<Previews>, by: SignedIn) -> Json<Now> {
    Json(previews.now(&by))
}

/// Lets a page find out whether its browser allows these. Our own pages need none.
async fn web_socket(_: SignedIn, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(async |mut socket| {
        let _ = socket.send(Message::Close(None)).await;
    })
}

#[derive(Deserialize)]
struct Open {
    port: std::num::NonZeroU16,
}

async fn open(
    State(previews): State<Previews>,
    by: SignedIn,
    Ids(sandbox): Ids<Uuid>,
    headers: HeaderMap,
    uri: Uri,
    Body(open): Body<Open>,
) -> Result<Json<Value>, Problem> {
    let host = super::host(&headers, &uri).unwrap_or_default();
    let port = open.port.get();
    let preview = previews.open(&by, sandbox, port, host).await??;
    Ok(Json(
        json!({ "id": preview.id, "url": preview.url.as_str() }),
    ))
}

async fn close(
    State(previews): State<Previews>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    if previews.close(&by, id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

/// One of the server's ports for previews.
#[derive(Clone)]
struct Place {
    previews: Previews,
    n: usize,
}

/// Behind a proxy, the swarm and all previews arrive at one port, and only the host says for which of
/// them a request is. Pages can't choose that, and browsers keep cookies by it.
///
/// Anything else can ask for any host. That only decides who answers, and each still asks for its own
/// cookie or link. So nobody gets further than through the proxy.
pub fn by_host(swarm: Router, previews: &Previews, second: &Second) -> Router {
    let ports = previews.addresses.ports.iter().enumerate();
    let places = ports.map(|(n, port)| {
        let place = place(previews.clone(), n);
        (*port, TowerToHyperService::new(place))
    });
    let places: Arc<[_]> = places.collect();
    let name: Arc<str> = second.name.as_str().into();
    let swarm = TowerToHyperService::new(swarm.route("/.swarm-preview/{*rest}", get(lost)));
    Router::new().fallback(async move |request: Request| {
        let host = super::host(request.headers(), request.uri());
        let url = host.and_then(|host| Url::parse(&format!("https://{host}/")).ok());
        let goes_to = match url {
            Some(url) if url.host_str() == Some(&name) => {
                // Browsers leave out 443.
                let port = url.port_or_known_default();
                let Some((_, place)) = places.iter().find(|(own, _)| Some(*own) == port) else {
                    return lost().await;
                };
                place
            }
            _ => &swarm,
        };
        let Ok(answer) = goes_to.call(request).await;
        answer
    })
}

/// What answers at one of the server's ports for previews.
pub fn place(previews: Previews, n: usize) -> Router {
    Router::new()
        .route(&format!("{OPEN}{{link}}"), get(prepare))
        .route(&format!("{ENTER}{{link}}"), get(enter))
        .fallback(pass_on)
        .with_state(Place { previews, n })
}

impl Place {
    fn cookie_name(&self) -> &'static str {
        if self.previews.addresses.secure {
            "__Host-preview"
        } else {
            "preview"
        }
    }

    /// The preview's own address, if a browser asked for that. Nothing else leads here, such as a
    /// name that another site made point to this server.
    fn origin(&self, request: &Request) -> Option<String> {
        let host = super::host(request.headers(), request.uri())?;
        let secure = self.previews.addresses.secure;
        let scheme = if secure { "https" } else { "http" };
        let origin = format!("{scheme}://{host}");
        let url = Url::parse(&origin).ok()?;
        let is_theirs = match &self.previews.addresses.second {
            Some(second) => url.host_str() == Some(&second.name),
            None => address_of_preview(&url).is_some(),
        };
        let own = self.previews.addresses.ports[self.n];
        (is_theirs && url.port_or_known_default() == Some(own)).then_some(origin)
    }
}

/// Makes the browser forget what another sandbox left there. Browsers may do that after they keep
/// a new cookie from the same answer, so that comes with the next one.
async fn prepare(
    State(place): State<Place>,
    Path(link): Path<String>,
    cookies: CookieJar,
    request: Request,
) -> Response {
    if place.origin(&request).is_none() {
        return elsewhere();
    }
    place.previews.arrived(place.n, &link);
    if let Some(second) = &place.previews.addresses.second
        && let Err(why) = is_kept_apart(request.headers(), second)
    {
        return say(StatusCode::FORBIDDEN, &why, None);
    }
    let cookie = cookies.get(place.cookie_name()).map(Cookie::value);
    let Some(forget) = place.previews.look_at_link(place.n, &link, cookie) else {
        return say(StatusCode::GONE, LINK_USED, None);
    };
    let mut answer = say(StatusCode::OK, "Opening the preview…", Some(&link));
    let forget = match (forget.cookies, forget.data) {
        (true, _) => r#""cookies", "storage", "cache""#,
        (false, true) => r#""storage", "cache""#,
        (false, false) => return answer,
    };
    let headers = answer.headers_mut();
    headers.insert("clear-site-data", HeaderValue::from_static(forget));
    answer
}

/// Whether this browser takes previews for another site than the swarm. Our page led here, so the
/// browser says so itself. Its list of sites may be newer than ours.
fn is_kept_apart(headers: &HeaderMap, second: &Second) -> Result<(), String> {
    let name = &second.name;
    Err(match text(headers, "sec-fetch-site") {
        "cross-site" => return Ok(()),
        "none" => {
            "Open the preview with the button on the sandbox's page, not by its address.".into()
        }
        "" => format!(
            "This preview stays closed, because your browser didn't say whether it keeps {name} \
             apart from the swarm. Update your browser. If it is new, a proxy in front of the \
             server may leave out the header Sec-Fetch-Site."
        ),
        _ => format!(
            "This preview stays closed, because your browser takes {name} and the swarm for the \
             same site. A hostile page here could sign you out. An administrator has to choose a \
             name under another domain for previews."
        ),
    })
}

async fn enter(State(place): State<Place>, Path(link): Path<String>, request: Request) -> Response {
    if place.origin(&request).is_none() {
        return elsewhere();
    }
    let Some(token) = place.previews.follow_link(place.n, &link) else {
        return say(StatusCode::GONE, LINK_USED, None);
    };
    // It ends with the browser. Links and sites that sign people in lead back to a preview, so
    // it also has to come along from other sites, but only when a person goes there.
    let cookie = Cookie::build((place.cookie_name(), token))
        .path("/")
        .http_only(true)
        .secure(place.previews.addresses.secure)
        .same_site(SameSite::Lax);
    let headers = [
        (header::LOCATION, "/"),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
    ];
    let jar = CookieJar::new().add(cookie);
    (StatusCode::SEE_OTHER, headers, jar).into_response()
}

async fn pass_on(State(place): State<Place>, mut request: Request) -> Response {
    let Some(origin) = place.origin(&request) else {
        return elsewhere();
    };
    let cookies = CookieJar::from_headers(request.headers());
    let cookie = cookies.get(place.cookie_name());
    let target = cookie.and_then(|cookie| place.previews.find(place.n, cookie.value()));
    let Some(target) = target else {
        return say(StatusCode::FORBIDDEN, CLOSED, None);
    };
    let headers = request.headers();
    if headers.contains_key("service-worker") || text(headers, "sec-fetch-dest") == "serviceworker"
    {
        // It would stay in the browser and see the pages of the next sandbox.
        return refuse("Previews can't have service workers.");
    }
    let web_socket = is_web_socket(headers);
    if !from_the_preview(&request, &origin, web_socket) {
        return refuse("This request came from another site.");
    }
    let is_page = text(request.headers(), "sec-fetch-mode") == "navigate";

    let browser = web_socket.then(|| upgrade::on(&mut request));
    let to_program = for_program(request, &place, target, &origin, web_socket);
    let connection = match place.previews.connect(target).await {
        Ok(connection) => connection,
        Err(NoConnection::Closed) => return say(StatusCode::FORBIDDEN, CLOSED, None),
        Err(NoConnection::Problem(problem)) => return trouble(&problem, is_page),
    };
    let sent = async {
        let (mut program, connection) = http1::handshake(TokioIo::new(connection)).await?;
        // Ends with the answer, or once the preview is closed.
        tokio::spawn(connection.with_upgrades());
        program.send_request(to_program).await
    };
    let Ok(mut answer) = sent.await else {
        let port = target.port;
        return trouble(
            &format!("The program on port {port} gave no answer."),
            is_page,
        );
    };
    if answer.status() == StatusCode::SWITCHING_PROTOCOLS {
        let Some(browser) = browser else {
            return trouble("The program gave an answer that makes no sense.", is_page);
        };
        let program = upgrade::on(&mut answer);
        tokio::spawn(async move {
            let (Ok(browser), Ok(program)) = tokio::join!(browser, program) else {
                return;
            };
            let (mut browser, mut program) = (TokioIo::new(browser), TokioIo::new(program));
            let _ = copy_bidirectional(&mut browser, &mut program).await;
        });
    }
    for_browser(answer.map(Contents::new), &place, target, web_socket)
}

/// What the program gets. It believes that someone on its own computer asks, or many development
/// servers would refuse.
fn for_program(
    request: Request,
    place: &Place,
    target: Target,
    origin: &str,
    web_socket: bool,
) -> Request {
    let (mut parts, body) = request.into_parts();
    let path = parts.uri.path_and_query().cloned();
    parts.uri = path.unwrap_or(PathAndQuery::from_static("/")).into();
    parts.version = Version::HTTP_11;
    // They may have what the server's own connection to the browser needs.
    parts.extensions.clear();
    let headers = &mut parts.headers;
    remove_for_one_connection(headers);
    if web_socket {
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
    let host = format!("localhost:{}", target.port);
    let own = format!("http://{host}");
    for name in [header::ORIGIN, header::REFERER] {
        let Some(value) = headers.get(&name) else {
            continue;
        };
        let value = value.to_str().ok().and_then(|value| {
            let rest = value.strip_prefix(origin)?;
            (rest.is_empty() || rest.starts_with('/')).then(|| format!("{own}{rest}"))
        });
        if let Some(value) = value.and_then(|value| value.parse().ok()) {
            headers.insert(name, value);
        }
    }
    if let Ok(host) = host.parse() {
        headers.insert(header::HOST, host);
    }
    let from_a_proxy = |name: &HeaderName| {
        FROM_A_PROXY.contains(&name.as_str()) || name.as_str().starts_with("x-forwarded-")
    };
    let added: Vec<_> = headers
        .keys()
        .filter(|name| from_a_proxy(name))
        .cloned()
        .collect();
    for name in added {
        headers.remove(name);
    }
    // Whoever has our cookie could open the preview, also from elsewhere. Those of the swarm itself
    // never belong here. But a proxy with wrong settings could show the swarm at this host.
    let others: Vec<_> = headers
        .get_all(header::COOKIE)
        .iter()
        .flat_map(|cookies| cookies.as_bytes().split(|byte| *byte == b';'))
        .map(<[u8]>::trim_ascii)
        .filter(|cookie| !cookie.is_empty() && !is_ours(cookie, place) && !is_the_swarms(cookie))
        .collect();
    let others = HeaderValue::from_bytes(&others.join(&b"; "[..]));
    headers.remove(header::COOKIE);
    if let Ok(others) = others
        && !others.is_empty()
    {
        headers.insert(header::COOKIE, others);
    }
    Request::from_parts(parts, body)
}

fn for_browser(mut answer: Response, place: &Place, target: Target, web_socket: bool) -> Response {
    let switches = answer.status() == StatusCode::SWITCHING_PROTOCOLS;
    *answer.version_mut() = Version::HTTP_11;
    let headers = answer.headers_mut();
    remove_for_one_connection(headers);
    if web_socket && switches {
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
    // These would work beyond this preview.
    for name in [
        "alt-svc",
        "service-worker-allowed",
        "strict-transport-security",
    ] {
        headers.remove(name);
    }
    // The next sandbox may get this address, so the browser has to ask again each time. It can
    // still hear that nothing changed.
    let keeps_nothing = text(headers, "cache-control").contains("no-store");
    if !keeps_nothing {
        let ask = HeaderValue::from_static("private, no-cache");
        headers.insert(header::CACHE_CONTROL, ask);
        headers.remove(header::EXPIRES);
    }
    let cookies: Vec<_> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .cloned()
        .collect();
    headers.remove(header::SET_COOKIE);
    for cookie in cookies {
        if !is_ours(cookie.as_bytes().trim_ascii(), place) {
            headers.append(header::SET_COOKIE, cookie);
        }
    }
    // Programs that know their whole address say it here.
    let location = headers.get(header::LOCATION);
    let location = location.and_then(|location| Url::parse(location.to_str().ok()?).ok());
    if let Some(to) = location
        && is_program(&to, target)
        && let Ok(to) = to[url::Position::BeforePath..].parse()
    {
        headers.insert(header::LOCATION, to);
    }
    answer
}

fn is_program(url: &Url, target: Target) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        && url.port_or_known_default() == Some(target.port)
        // Browsers would take such a path for another host.
        && !url.path().starts_with("//")
}

fn is_ours(cookie: &[u8], place: &Place) -> bool {
    is_called(cookie, place.cookie_name())
}

fn is_the_swarms(cookie: &[u8]) -> bool {
    Cookies::SECURE.iter().any(|name| is_called(cookie, name))
}

fn is_called(cookie: &[u8], expected: &str) -> bool {
    let name = cookie.split(|byte| *byte == b'=').next();
    let name = name.unwrap_or_default().trim_ascii();
    // Names with this prefix are the same for browsers, however they are written.
    name.eq_ignore_ascii_case(expected.as_bytes())
}

fn remove_for_one_connection(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|names| names.to_str().ok())
        .flat_map(|names| names.split(','))
        .filter_map(|name| name.trim().parse().ok())
        .collect();
    for name in named.into_iter().chain(FOR_ONE_CONNECTION) {
        headers.remove(name);
    }
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    let value = headers.get(name);
    value.and_then(|value| value.to_str().ok()).unwrap_or("")
}

fn is_web_socket(headers: &HeaderMap) -> bool {
    text(headers, "upgrade").eq_ignore_ascii_case("websocket")
}

/// Whether the preview itself asks, or a person who goes there. Browsers send our cookie along
/// from other ports too, where an old page of another sandbox may still be open.
fn from_the_preview(request: &Request, origin: &str, web_socket: bool) -> bool {
    let headers = request.headers();
    let reads = [Method::GET, Method::HEAD].contains(request.method());
    if web_socket {
        return text(headers, "origin") == origin;
    }
    match text(headers, "sec-fetch-site") {
        "same-origin" | "none" => true,
        // Older browsers.
        "" => match headers.get(header::ORIGIN) {
            Some(from) => from == origin,
            None => reads,
        },
        _ => {
            reads
                && text(headers, "sec-fetch-mode") == "navigate"
                && text(headers, "sec-fetch-dest") == "document"
        }
    }
}

const LINK_USED: &str = "This link doesn't work any more. Open the preview again on the sandbox's \
    page.";
const CLOSED: &str = "This preview is closed. Open it again on the sandbox's page.";

fn elsewhere() -> Response {
    let text = "There is nothing at this address.";
    say(StatusCode::MISDIRECTED_REQUEST, text, None)
}

/// For a preview, but nobody knows which one.
async fn lost() -> Response {
    let text = "There is no preview here. If you opened one on a sandbox's page, the proxy in front \
        of the server hides which one. It has to pass on the Host header unchanged, with the port. \
        With nginx, that is: proxy_set_header Host $http_host;";
    say(StatusCode::MISDIRECTED_REQUEST, text, None)
}

fn refuse(why: &'static str) -> Response {
    (
        StatusCode::FORBIDDEN,
        [(header::CACHE_CONTROL, "no-store")],
        why,
    )
        .into_response()
}

/// Pages try again by themselves, because development servers take a while to start.
fn trouble(problem: &str, is_page: bool) -> Response {
    let mut answer = say(StatusCode::BAD_GATEWAY, problem, None);
    if is_page {
        let headers = answer.headers_mut();
        headers.insert(header::REFRESH, HeaderValue::from_static("2"));
    }
    answer
}

/// A small page of our own. It may go on to where a link is followed.
fn say(status: StatusCode, text: &str, link: Option<&str>) -> Response {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Preview</title>\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <p style=\"font:16px/1.5 system-ui,sans-serif;margin:2rem\">{text}</p>\n"
    );
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
        ),
    ];
    let mut answer = (status, headers, page).into_response();
    let next = link.and_then(|link| format!("0; url={ENTER}{link}").parse().ok());
    if let Some(next) = next {
        answer.headers_mut().insert(header::REFRESH, next);
    }
    answer
}
