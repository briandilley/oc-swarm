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
    Address, App, Problem,
    request::{Body, Cookies, Ids},
};
use crate::{
    identity::SignedIn,
    opened::NoConnection,
    previews::{Asked, Now, OPEN, Previews, Second, Target, Wanted, Within, address_of_preview},
    sandboxes::Denied,
    shared_previews::{Invitation, Shared},
    token::Token,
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
        .route("/previews/{id}/inside", delete(close_inside))
        .route("/sandboxes/{id}/shared-previews", post(share))
        .route("/shared-previews", get(shared))
        .route("/shared-previews/{id}", delete(stop_sharing))
        .route("/preview-links/{link}", get(look).post(open_shared))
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
    /// Inside the page that asks, instead of in a tab.
    #[serde(default)]
    embedded: bool,
}

async fn open(
    State(previews): State<Previews>,
    by: SignedIn,
    Ids(sandbox): Ids<Uuid>,
    headers: HeaderMap,
    uri: Uri,
    Body(open): Body<Open>,
) -> Result<Json<Value>, Problem> {
    let within = if open.embedded {
        Within::Swarm
    } else {
        Within::Tab
    };
    let port = open.port.get();
    let wanted = Wanted::Own { sandbox, port };
    show(&previews, &by, wanted, within, (&headers, &uri)).await
}

/// Only in a tab, because the swarm's page shows nothing of someone else inside it.
async fn open_shared(
    State(previews): State<Previews>,
    by: SignedIn,
    Path(link): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<Value>, Problem> {
    let link = Token::received(&link);
    let wanted = Wanted::Shared(&link);
    show(&previews, &by, wanted, Within::Tab, (&headers, &uri)).await
}

/// What a link of someone else leads to. It opens nothing, because only a person should do that.
async fn look(
    State(previews): State<Previews>,
    by: SignedIn,
    Path(link): Path<String>,
) -> Result<Json<Invitation>, Problem> {
    let found = previews.shared.look(&by, &Token::received(&link)).await?;
    found.map(Json).ok_or(Problem::NOT_FOUND)
}

#[derive(Deserialize)]
struct Share {
    port: std::num::NonZeroU16,
}

async fn share(
    State(previews): State<Previews>,
    State(address): State<Address>,
    by: SignedIn,
    Ids(sandbox): Ids<Uuid>,
    Body(share): Body<Share>,
) -> Result<Json<Value>, Problem> {
    if previews.addresses.ports.is_empty() {
        let none = Denied::Unavailable("This server can't show previews.".into());
        return Err(none.into());
    }
    let link = previews.shared.share(&by, sandbox, share.port.get());
    let link = link.await??;
    let link = format!("{}shared-previews/{}", address.url, link.reveal());
    Ok(Json(json!({ "link": link })))
}

async fn shared(
    State(previews): State<Previews>,
    by: SignedIn,
) -> Result<Json<Vec<Shared>>, Problem> {
    Ok(Json(previews.shared.of(&by).await?))
}

async fn stop_sharing(
    State(previews): State<Previews>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    if previews.shared.stop(&by, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

async fn show(
    previews: &Previews,
    by: &SignedIn,
    wanted: Wanted<'_>,
    within: Within,
    (headers, uri): (&HeaderMap, &Uri),
) -> Result<Json<Value>, Problem> {
    let host = super::host(headers, uri).unwrap_or_default();
    let asked = Asked {
        host,
        origin: page_that_asks(headers, host, previews.addresses.secure),
        within,
    };
    let preview = previews.open(by, wanted, asked).await??;
    Ok(Json(
        json!({ "id": preview.id, "url": preview.url.as_str() }),
    ))
}

/// Where the page is that asks, as its browser calls it. A proxy may hide that in the host. Only our own
/// pages get this far.
///
/// It goes into a content security policy, so nothing may be in there that means something else.
fn page_that_asks(headers: &HeaderMap, host: &str, secure: bool) -> Option<Arc<str>> {
    let scheme = if secure { "https" } else { "http" };
    let origin = match text(headers, "origin") {
        "" => format!("{scheme}://{host}"),
        origin => origin.to_owned(),
    };
    let (_, host) = origin.split_once("://")?;
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b".-_:".contains(&byte);
    let url = Url::parse(&origin).ok()?;
    let is_whole = url.origin().ascii_serialization() == origin;
    (is_whole && host.bytes().all(is_plain)).then(|| origin.into())
}

async fn close_inside(
    State(previews): State<Previews>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    if previews.close_inside(&by, id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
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
    fn cookie_name(&self, within: Within) -> &'static str {
        match (within, self.previews.addresses.secure) {
            (Within::Tab, true) => "__Host-preview",
            (Within::Tab, false) => "preview",
            (Within::Swarm, true) => "__Host-preview-inside",
            (Within::Swarm, false) => "preview-inside",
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
    let cookie = |within| cookies.get(place.cookie_name(within)).map(Cookie::value);
    let Some(looked) = place.previews.look_at_link(place.n, &link, cookie) else {
        return say(StatusCode::GONE, LINK_USED, None);
    };
    let ancestors = ancestors(looked.within, looked.swarm.as_deref());
    let refuse = |why: &str| embeddable(say(StatusCode::FORBIDDEN, why, None), &ancestors);
    if let Some(second) = &place.previews.addresses.second
        && let Err(why) = is_kept_apart(request.headers(), second)
    {
        return refuse(&why);
    }
    // Else the browser would forget and keep things in the wrong place.
    if looked.within != shown_within(request.headers()) {
        return refuse(match looked.within {
            Within::Tab => "This link only works in a tab.",
            Within::Swarm => ONLY_IN_A_TAB,
        });
    }
    let mut answer = say(StatusCode::OK, "Opening the preview…", Some(&link));
    let forget = match (looked.forget_cookies, looked.forget_data) {
        (true, _) => Some(r#""cookies", "storage", "cache""#),
        (false, true) => Some(r#""storage", "cache""#),
        (false, false) => None,
    };
    if let Some(forget) = forget {
        let headers = answer.headers_mut();
        headers.insert("clear-site-data", HeaderValue::from_static(forget));
    }
    embeddable(answer, &ancestors)
}

/// Where the browser says that it shows what it asks for. Older ones say nothing, and only get tabs.
fn shown_within(headers: &HeaderMap) -> Within {
    match text(headers, "sec-fetch-dest") {
        "" | "document" => Within::Tab,
        _ => Within::Swarm,
    }
}

/// Which pages may show a preview inside them: its own, and the swarm's if that asked for it. The browser
/// makes sure of that.
fn ancestors(within: Within, swarm: Option<&str>) -> String {
    match (within, swarm) {
        (Within::Swarm, Some(swarm)) => format!("'self' {swarm}"),
        _ => "'self'".into(),
    }
}

/// Lets these pages show one of our own small pages.
fn embeddable(mut answer: Response, ancestors: &str) -> Response {
    let policy = format!("{OWN_POLICY}; frame-ancestors {ancestors}");
    if let Ok(policy) = policy.parse() {
        let headers = answer.headers_mut();
        headers.insert(header::CONTENT_SECURITY_POLICY, policy);
    }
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
    let within = shown_within(request.headers());
    let Some(token) = place.previews.follow_link(place.n, &link, within) else {
        return say(StatusCode::GONE, LINK_USED, None);
    };
    // It ends with the browser.
    let cookie = Cookie::build((place.cookie_name(within), token))
        .path("/")
        .http_only(true);
    let cookie = match within {
        // Links and sites that sign people in lead back to a preview, so it also has to come along
        // from other sites, but only when a person goes there.
        Within::Tab => cookie
            .secure(place.previews.addresses.secure)
            .same_site(SameSite::Lax),
        // Browsers send no other kind from a page inside another one. This one only comes along inside
        // the swarm's page. Browsers that don't know `Partitioned` send it from everywhere, so
        // `from_the_preview` doesn't rely on that.
        Within::Swarm => cookie
            .secure(true)
            .same_site(SameSite::None)
            .partitioned(true),
    };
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
    let target = [Within::Tab, Within::Swarm].into_iter().find_map(|within| {
        let cookie = cookies.get(place.cookie_name(within))?;
        place.previews.find(place.n, cookie.value(), within)
    });
    let Some(target) = target else {
        return say(StatusCode::FORBIDDEN, CLOSED, None);
    };
    let ancestors = ancestors(target.within, target.swarm.as_deref());
    let headers = request.headers();
    if headers.contains_key("service-worker") || text(headers, "sec-fetch-dest") == "serviceworker"
    {
        // It would stay in the browser and see the pages of the next sandbox.
        return refuse("Previews can't have service workers.");
    }
    let web_socket = is_web_socket(headers);
    if !from_the_preview(&request, &origin, web_socket, target.within) {
        return refuse("This request came from another site.");
    }
    let is_page = text(request.headers(), "sec-fetch-mode") == "navigate";
    if is_page && target.within == Within::Swarm {
        place.previews.is_embedded(&target);
    }
    let trouble = |problem: &str| embeddable(trouble(problem, is_page), &ancestors);

    let browser = web_socket.then(|| upgrade::on(&mut request));
    let to_program = for_program(request, &place, &target, &origin, web_socket);
    let connection = match place.previews.connect(&target).await {
        Ok(connection) => connection,
        Err(NoConnection::Closed) => {
            return embeddable(say(StatusCode::FORBIDDEN, CLOSED, None), &ancestors);
        }
        Err(NoConnection::Problem(problem)) => return trouble(&problem),
    };
    let port = connection.port();
    let sent = async {
        let (mut program, connection) = http1::handshake(TokioIo::new(connection)).await?;
        // Ends with the answer, or once the preview is closed.
        let port = port.clone();
        tokio::spawn(async move { port.while_open(connection.with_upgrades()).await });
        program.send_request(to_program).await
    };
    let Ok(mut answer) = sent.await else {
        let port = target.port;
        return trouble(&format!("The program on port {port} gave no answer."));
    };
    if answer.status() == StatusCode::SWITCHING_PROTOCOLS {
        let Some(browser) = browser else {
            return trouble("The program gave an answer that makes no sense.");
        };
        let program = upgrade::on(&mut answer);
        let port = port.clone();
        tokio::spawn(async move {
            let passes_on = async {
                let (Ok(browser), Ok(program)) = tokio::join!(browser, program) else {
                    return;
                };
                let (mut browser, mut program) = (TokioIo::new(browser), TokioIo::new(program));
                let _ = copy_bidirectional(&mut browser, &mut program).await;
            };
            port.while_open(passes_on).await;
        });
    }
    for_browser(
        answer.map(|body| Contents::new(port.answer(body))),
        &place,
        &target,
        &ancestors,
        web_socket,
    )
}

/// What the program gets. It believes that someone on its own computer asks, or many development
/// servers would refuse.
fn for_program(
    request: Request,
    place: &Place,
    target: &Target,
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

fn for_browser(
    mut answer: Response,
    place: &Place,
    target: &Target,
    ancestors: &str,
    web_socket: bool,
) -> Response {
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
    // Who may show it is up to us. What a program says about that is meant for where it runs later,
    // and would keep it out of the swarm's page. Browsers ignore `X-Frame-Options` next to ours.
    if target.within == Within::Swarm {
        let own: Vec<_> = headers
            .get_all(header::CONTENT_SECURITY_POLICY)
            .iter()
            .filter_map(without_ancestors)
            .collect();
        headers.remove(header::CONTENT_SECURITY_POLICY);
        for own in own {
            headers.append(header::CONTENT_SECURITY_POLICY, own);
        }
    }
    if let Ok(ours) = format!("frame-ancestors {ancestors}").parse() {
        // Browsers keep to all of them, so this can only forbid more.
        headers.append(header::CONTENT_SECURITY_POLICY, ours);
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

/// The rest of a policy, or of several with commas between them.
fn without_ancestors(policy: &HeaderValue) -> Option<HeaderValue> {
    let is_other = |rule: &&[u8]| {
        let name = rule.trim_ascii_start();
        let name = name.split(u8::is_ascii_whitespace).next();
        !name.is_some_and(|name| name.eq_ignore_ascii_case(b"frame-ancestors"))
    };
    let policies = policy.as_bytes().split(|byte| *byte == b',');
    let rest = policies.map(|policy| {
        let rules = policy.split(|byte| *byte == b';').filter(is_other);
        rules.collect::<Vec<_>>().join(&b';')
    });
    let rest: Vec<_> = rest.filter(|rest| !rest.trim_ascii().is_empty()).collect();
    (!rest.is_empty()).then(|| HeaderValue::from_bytes(&rest.join(&b',')).ok())?
}

fn is_program(url: &Url, target: &Target) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        && url.port_or_known_default() == Some(target.port)
        // Browsers would take such a path for another host.
        && !url.path().starts_with("//")
}

fn is_ours(cookie: &[u8], place: &Place) -> bool {
    [Within::Tab, Within::Swarm]
        .iter()
        .any(|within| is_called(cookie, place.cookie_name(*within)))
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
///
/// Some send the one for the swarm's page from any site at all. So with that one, only the preview itself
/// may ask, and a browser has to say so. Not even the swarm's page may send it there: it only leads in
/// with a link.
fn from_the_preview(request: &Request, origin: &str, web_socket: bool, within: Within) -> bool {
    let headers = request.headers();
    let reads = [Method::GET, Method::HEAD].contains(request.method());
    if web_socket {
        return text(headers, "origin") == origin;
    }
    match text(headers, "sec-fetch-site") {
        "same-origin" => true,
        _ if within == Within::Swarm => false,
        "none" => true,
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

const LINK_USED: &str = "This link doesn't work any more. Open the preview again on the page of the \
    session or its sandbox, or with the link that someone shared with you.";
const CLOSED: &str = "This preview is closed, or it isn't open in this tab. Open it again on the page of the session \
    or its sandbox, or with the link that someone shared with you.";
const ONLY_IN_A_TAB: &str = "Your browser can't show the preview here. Choose \"Open in tab\" on the page of \
    the session.";
/// What our own small pages may do.
const OWN_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'";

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
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'"),
        ],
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

/// A small page of our own. It may go on to where a link is followed. No page can show it inside, unless
/// it is made [`embeddable`].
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
    ];
    let answer = (status, headers, page).into_response();
    let mut answer = embeddable(answer, "'none'");
    let next = link.and_then(|link| format!("0; url={ENTER}{link}").parse().ok());
    if let Some(next) = next {
        answer.headers_mut().insert(header::REFRESH, next);
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_address_gets_into_a_policy() {
        let asks = |origin: Option<&str>, host| {
            let mut headers = HeaderMap::new();
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
            page_that_asks(&headers, host, true)
        };
        for own in [
            "https://192.168.1.20:8080",
            "http://localhost:8080",
            "https://swarm.example.com",
        ] {
            assert_eq!(asks(Some(own), "proxy.test").as_deref(), Some(own));
        }
        // Older browsers.
        let own = asks(None, "home.local:8080");
        assert_eq!(own.as_deref(), Some("https://home.local:8080"));
        for other in [
            "null",
            "https://*",
            "https://*.example.com",
            "https://a.test;script-src",
            "https://a.test,b.test",
            "https://a.test https://b.test",
            "https://a.test/",
            "data:text/html,a",
        ] {
            assert_eq!(asks(Some(other), "home.local"), None, "{other}");
        }
        assert_eq!(asks(None, ""), None);
    }

    #[test]
    fn a_program_doesnt_choose_who_shows_it() {
        let rest = |policy: &'static str| {
            let rest = without_ancestors(&HeaderValue::from_static(policy));
            rest.map(|rest| rest.to_str().unwrap().to_owned())
        };
        for only in [
            "frame-ancestors 'none'",
            " Frame-Ancestors  'self' ;",
            "frame-ancestors",
        ] {
            assert_eq!(rest(only), None, "{only}");
        }
        assert_eq!(
            rest("default-src 'self'; frame-ancestors 'none'; img-src *").unwrap(),
            "default-src 'self'; img-src *"
        );
        assert_eq!(
            rest("frame-ancestors 'none', script-src 'self'").unwrap(),
            " script-src 'self'"
        );
        let other = "script-src 'self'; report-to frame-ancestors";
        assert_eq!(rest(other).unwrap(), other);
    }
}
