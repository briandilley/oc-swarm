//! The web pages, which are built from `web/` and included in this program.

use axum::{
    http::{Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use rust_embed::Embed;

use super::Problem;

#[derive(Embed)]
#[folder = "../../web/dist"]
#[allow_missing = true]
struct Files;

pub async fn serve(method: Method, uri: Uri) -> Response {
    if ![Method::GET, Method::HEAD].contains(&method) {
        return Problem::NOT_FOUND.into_response();
    }
    let path = uri.path().trim_start_matches('/');
    // The build puts a hash of the contents in these names.
    if path.starts_with("assets/") {
        return match Files::get(path) {
            Some(file) => respond(file, "public, max-age=31536000, immutable"),
            None => Problem::NOT_FOUND.into_response(),
        };
    }
    // Every other address is a page, which the app itself works out.
    match Files::get(path).or_else(|| Files::get("index.html")) {
        Some(file) => respond(file, "no-cache"),
        None => (
            StatusCode::NOT_FOUND,
            "This server was built without its web pages.\n",
        )
            .into_response(),
    }
}

fn respond(file: rust_embed::EmbeddedFile, keep: &'static str) -> Response {
    let headers = [
        (header::CONTENT_TYPE, file.metadata.mimetype().to_owned()),
        (header::CACHE_CONTROL, keep.to_owned()),
    ];
    (headers, file.data).into_response()
}
