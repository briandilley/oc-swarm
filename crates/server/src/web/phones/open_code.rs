//! Both ways between the server and the OpenCode of each person who uses a phone.

use std::{collections::HashMap, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, HeaderValue, Request, Response, header},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use hyper::{client::conn::http1 as client, server::conn::http1 as server};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use tokio::{net::UnixStream, time::sleep};
use uuid::Uuid;

use super::super::{App, devices, request::PhonesOf};
use crate::phones::{
    keeper::{Keeper, Opened},
    rules::Allowed,
};

const TRY_AGAIN_AFTER: Duration = Duration::from_secs(1);
const SAYS_NOTHING: Duration = Duration::from_secs(10);
/// Of each person at once. The plugin follows each session that it shows on one of its own.
const MOST_CONNECTIONS: usize = 64;
/// What the app can show, which OpenCode asks for in its answers. Nothing else of the phone goes on.
const KEPT: [&str; 2] = ["accept", "x-opencode-capabilities"];

/// Sends one request on a connection of its own, which ends with the answer.
pub async fn send(
    opened: Opened,
    allowed: Allowed,
    from: &HeaderMap,
) -> anyhow::Result<Response<Body>> {
    let password = format!("opencode:{}", opened.password.reveal());
    let password = format!("Basic {}", BASE64_STANDARD.encode(password));
    let mut password = HeaderValue::try_from(password)?;
    // So that nothing prints it.
    password.set_sensitive(true);
    let mut request = Request::builder()
        .method(allowed.method)
        .uri(allowed.path_and_query)
        .header(header::HOST, "opencode")
        .header(header::AUTHORIZATION, password);
    for name in KEPT {
        if let Some(value) = from.get(name) {
            request = request.header(name, value);
        }
    }
    let request = match allowed.body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body)),
        None => request.body(Body::empty()),
    }?;
    let (mut open_code, connection) = client::handshake(TokioIo::new(opened.stream)).await?;
    tokio::spawn(connection);
    Ok(open_code.send_request(request).await?.map(Body::new))
}

/// Answers what the plugin in each of these OpenCodes asks, for as long as the server runs.
pub async fn answer_open_codes(app: App, keeper: Keeper) {
    let router = Router::new()
        .nest("/api/device", devices::phones_router())
        .with_state(app.clone());
    // Each connection holds one for its person, so counting those tells how many there are.
    let mut open: HashMap<Uuid, Arc<()>> = HashMap::new();
    loop {
        match keeper.serve().await {
            Ok((stream, person)) => {
                open.retain(|_, all| Arc::strong_count(all) > 1);
                let all = open.entry(person).or_default();
                if Arc::strong_count(all) > MOST_CONNECTIONS {
                    tracing::warn!(%person, "an OpenCode for phones has too many connections");
                    continue;
                }
                let one = all.clone();
                let answered = answer(app.clone(), router.clone(), stream, person);
                tokio::spawn(async move {
                    answered.await;
                    drop(one);
                });
            }
            // The container is away, or not there yet.
            Err(_) => sleep(TRY_AGAIN_AFTER).await,
        }
    }
}

/// Ends as soon as the person has no phone any more, whatever is under way.
async fn answer(app: App, router: Router, stream: UnixStream, person: Uuid) {
    let router = router.layer(axum::Extension(PhonesOf(person)));
    let served = server::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(SAYS_NOTHING)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router));
    tokio::select! {
        biased;
        () = app.identity.phones_ended(person) => {}
        _ = served => {}
    }
}
