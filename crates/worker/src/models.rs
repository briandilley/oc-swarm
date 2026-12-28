//! Passes requests on to model servers that only this host reaches, because they listen on its
//! loopback address or are in its network. An administrator decides which on the web page, and
//! the server keeps that list. So this relies on the server for the choice, and for nothing else.

use std::{
    convert::Infallible,
    net::{IpAddr, SocketAddr, UdpSocket},
    time::Duration,
};

use hyper::{
    Method, Request, Response, StatusCode, body::Incoming, header::CONTENT_TYPE,
    server::conn::http1, service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use reqwest::{Body, Client, redirect};
use swarm_protocol::{
    NO_MODEL_SERVER, TO_MODEL_SERVER,
    address::{is_public, is_this_computer, may_have_model_server},
    streams::{self, Stream},
    v1::Opened,
};
use tokio::{net::lookup_host, time::timeout};
use url::Url;

use crate::outside::is_a_container;

/// The only requests that get through: the four protocols, and what models there are. The same
/// port often has others that load, delete or stop them.
const ALLOWED: [(Method, &str); 8] = [
    (Method::POST, "/v1/chat/completions"),
    (Method::POST, "/v1/messages"),
    (Method::POST, "/v1/responses"),
    (Method::POST, "/api/chat"),
    (Method::GET, "/v1/models"),
    (Method::GET, "/api/tags"),
    (Method::GET, "/api/version"),
    (Method::POST, "/api/show"),
];
const PASSED_ON: [&str; 3] = ["content-type", "authorization", "anthropic-version"];

const TIMEOUT: Duration = Duration::from_secs(10);

const NOT_ALLOWED: &str = "Model servers can't be at that address.";
const IS_THE_SWARM: &str = "That address is the swarm server itself.";
const UNENCRYPTED: &str = "That address is on the internet, so it must start with https://.";

/// Handles one request from the server.
pub async fn serve(mut stream: Stream, address: &str, server: &Url) {
    let found = find(address, server).await;
    let problem = found.as_ref().err().cloned().unwrap_or_default();
    let answered = streams::write(&mut stream, &Opened { problem }).await;
    let (Ok(()), Ok(place)) = (answered, found) else {
        return;
    };
    let pass = service_fn(|request| pass(&place, request));
    // This also ends once the server leaves, and the request to the model with it.
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(TIMEOUT)
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), pass)
        .await;
}

struct Place {
    address: Url,
    client: Client,
}

/// Looks the address up anew each time, and connects to nothing else than what was checked.
async fn find(address: &str, server: &Url) -> Result<Place, String> {
    let address = Url::parse(address).map_err(|_| NOT_ALLOWED)?;
    let bare = address.path() == "/" && address.query().is_none() && address.username().is_empty();
    if !bare || !["http", "https"].contains(&address.scheme()) {
        return Err(NOT_ALLOWED.into());
    }
    let host = address.host_str().unwrap_or_default();
    let found = look_up(&address).await;
    if found.is_empty() {
        return Err(format!("This host can't find {host}."));
    }
    let servers = look_up(server).await;
    for at in &found {
        if let Some(problem) = refused(&address, at.ip()) {
            return Err(problem.into());
        }
        let is_server = |one: &SocketAddr| {
            one.port() == at.port() && (one.ip() == at.ip() || is_own(one.ip()) && is_own(at.ip()))
        };
        if servers.iter().any(is_server) {
            return Err(IS_THE_SWARM.into());
        }
        if is_a_container(at.ip().to_canonical()).await {
            return Err(NOT_ALLOWED.into());
        }
    }
    let client = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .resolve_to_addrs(host, &found)
        .connect_timeout(TIMEOUT)
        .build();
    let client = client.map_err(|_| "This host can't connect right now.")?;
    Ok(Place { address, client })
}

async fn look_up(url: &Url) -> Vec<SocketAddr> {
    let host = url.host_str().unwrap_or_default();
    // A literal IPv6 address has brackets that a lookup doesn't expect.
    let name = host.trim_matches(['[', ']']);
    let port = url.port_or_known_default().unwrap_or(80);
    let found = timeout(TIMEOUT, lookup_host((name, port))).await;
    found.into_iter().flatten().flatten().collect()
}

/// Why nobody may point this host there, if so.
fn refused(address: &Url, ip: IpAddr) -> Option<&'static str> {
    let ip = ip.to_canonical();
    // Whoever runs a name could let it lead here later, and nobody would have approved that.
    let allowed = if ip.is_loopback() {
        is_this_computer(address)
    } else {
        may_have_model_server(ip)
    };
    if !allowed {
        Some(NOT_ALLOWED)
    } else if address.scheme() == "http" && is_public(ip) {
        Some(UNENCRYPTED)
    } else {
        None
    }
}

/// Whether it belongs to this computer, because only then something could listen on it.
fn is_own(address: IpAddr) -> bool {
    UdpSocket::bind((address, 0)).is_ok()
}

/// Makes a new request with the parts that a model server needs, so that nothing else can hide in
/// it.
async fn pass(place: &Place, request: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    let known = |(method, allowed): &(Method, &str)| parts.method == method && path == *allowed;
    let elsewhere = parts.uri.authority().is_some() || parts.uri.query().is_some();
    if elsewhere || !ALLOWED.iter().any(known) {
        return Ok(empty(StatusCode::NOT_FOUND));
    }
    let mut address = place.address.clone();
    address.set_path(path);
    let mut request = place.client.request(parts.method.clone(), address);
    for name in PASSED_ON {
        if let Some(value) = parts.headers.get(name) {
            request = request.header(name, value);
        }
    }
    if parts.method == Method::POST {
        request = request.body(Body::wrap(body));
    }
    let Ok(given) = request.header(TO_MODEL_SERVER, "1").send().await else {
        let mut answer = empty(StatusCode::BAD_GATEWAY);
        let said = hyper::header::HeaderValue::from_static("1");
        answer.headers_mut().insert(NO_MODEL_SERVER, said);
        return Ok(answer);
    };
    let mut answer = empty(given.status());
    if let Some(kind) = given.headers().get(CONTENT_TYPE) {
        answer.headers_mut().insert(CONTENT_TYPE, kind.clone());
    }
    *answer.body_mut() = given.into();
    Ok(answer)
}

fn empty(status: StatusCode) -> Response<Body> {
    let mut answer = Response::new(Body::default());
    *answer.status_mut() = status;
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_never_leads_to_special_addresses() {
        let why = |address: &str, ip: &str| {
            let address = Url::parse(address).unwrap();
            refused(&address, ip.parse().unwrap())
        };
        for (address, ip) in [
            ("http://127.0.0.1:1", "127.0.0.1"),
            ("http://localhost:1", "::1"),
            ("http://[::1]:1", "::1"),
            ("http://tower:1", "192.168.1.20"),
            ("https://ai.example:1", "1.1.1.1"),
        ] {
            assert_eq!(why(address, ip), None, "{address}");
        }
        for ip in [
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "0.0.0.0",
            "169.254.169.254",
            "fd00:ec2::254",
            "224.0.0.1",
        ] {
            assert_eq!(why("https://tower:1", ip), Some(NOT_ALLOWED), "{ip}");
        }
        assert_eq!(why("http://ai.example:1", "1.1.1.1"), Some(UNENCRYPTED));
    }
}
