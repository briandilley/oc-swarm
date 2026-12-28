//! What answers at the port for phones: OpenCode Mobile over HTTPS, and one page over plain HTTP.
//!
//! That page only has the certificate, which isn't secret. It can't be over HTTPS, because the phone
//! trusts no certificate of this server yet, and going on after a browser's warning proves nothing
//! either. Whoever wants to be sure compares its fingerprint with the one on the swarm's own pages.

use axum::{
    Router,
    extract::State,
    http::{HeaderValue, StatusCode, header},
    middleware,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{App, split};
use crate::phones::own_port::{Authority, OwnPort};

const FILE: &str = "/opencode-swarm.crt";

/// What people install, and where. Phones and people see the same words.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Certificate {
    /// Where the phone gets it.
    page: String,
    name: String,
    /// As phones show it, to compare.
    fingerprint: String,
    /// Whether the person's phones have another one, because the server's address changed.
    pub is_new: bool,
}

impl Certificate {
    pub fn of(port: &OwnPort, authority: &Authority, is_new: bool) -> Self {
        let hash = Sha256::digest(&authority.certificate);
        let pairs: Vec<_> = hash.iter().map(|byte| format!("{byte:02X}")).collect();
        Self {
            page: port.page(),
            name: authority.name.clone(),
            fingerprint: pairs.join(" "),
            is_new,
        }
    }
}

/// Over HTTPS. Nothing here knows cookies or has a page.
pub fn for_phones(app: App) -> Router {
    Router::new()
        .fallback(async || {
            (
                StatusCode::NOT_FOUND,
                "Only OpenCode Mobile can use this.\n",
            )
        })
        .layer(middleware::from_fn_with_state(app, split))
}

/// Without encryption. Phones only get in here if an administrator allows that.
pub fn plain(app: App, port: OwnPort) -> Router {
    Router::new()
        .route("/", get(page))
        .route(FILE, get(file))
        .fallback(async || {
            (
                StatusCode::NOT_FOUND,
                "Only OpenCode Mobile can use this.\n",
            )
        })
        .layer(middleware::map_response(async |mut response: Response| {
            for (name, value) in [
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
                ),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
            ] {
                let headers = response.headers_mut();
                headers.insert(name, HeaderValue::from_static(value));
            }
            response
        }))
        .with_state(port)
        .layer(middleware::from_fn_with_state(app, split))
}

const STARTING: (StatusCode, &str) = (
    StatusCode::SERVICE_UNAVAILABLE,
    "The swarm is still starting. Try again shortly.\n",
);

async fn file(State(port): State<OwnPort>) -> Response {
    let Some(authority) = port.authority() else {
        return STARTING.into_response();
    };
    // Phones offer to install this type.
    let kind = [(header::CONTENT_TYPE, "application/x-x509-ca-cert")];
    (kind, authority.certificate.clone()).into_response()
}

async fn page(State(port): State<OwnPort>) -> Response {
    let Some(authority) = port.authority() else {
        return STARTING.into_response();
    };
    // Letters, digits and spaces only.
    let name = &authority.name;
    Html(format!(
        r#"<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Certificate for phones</title>
<style>
  :root {{ color-scheme: light dark }}
  body {{ font: 1.05rem/1.5 system-ui, sans-serif; max-width: 34rem; margin: 0 auto; padding: 1.2rem }}
  h1 {{ font-size: 1.5rem }} h2 {{ font-size: 1.15rem; margin-top: 2rem }}
  li {{ margin: .6rem 0 }}
  .get {{ display: block; text-align: center; padding: .8rem; border-radius: .5rem; background: #1c6fd1; color: #fff; text-decoration: none; font-weight: 600 }}
</style>
<h1>Have this phone trust the swarm</h1>
<p>OpenCode Mobile only connects after this. You do it once on each phone.</p>
<p><a class="get" href="{FILE}">Get the certificate</a></p>
<h2>On an iPhone or iPad</h2>
<ol>
  <li>Tap the button above, and then <strong>Allow</strong>.</li>
  <li>Open <strong>Settings</strong>, tap <strong>Profile Downloaded</strong> near the top, and then
    <strong>Install</strong>.</li>
  <li><strong>Installing alone isn't enough.</strong> Go to Settings &gt; General &gt; About &gt;
    <strong>Certificate Trust Settings</strong>, and turn on <strong>{name}</strong>.</li>
</ol>
<h2>On Android</h2>
<ol>
  <li>Tap the button above to save the file.</li>
  <li>Open <strong>Settings</strong>, search for <strong>CA certificate</strong>, and choose
    <strong>Install anyway</strong>.</li>
  <li>Choose the file <strong>opencode-swarm.crt</strong>.</li>
</ol>
<h2>Then</h2>
<p>Go back to the swarm's page where you add a phone.</p>
</html>
"#
    ))
    .into_response()
}
