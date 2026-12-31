//! The files of a sandbox. Everything in them comes from programs that nobody trusts, so a
//! browser never gets to run or show them as a page of ours.

use axum::{
    Json, Router,
    extract::{Query, Request, State},
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use swarm_protocol::v1::{Entry, ListFolder, Upload, entry::Kind};
use time::OffsetDateTime;
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
};
use crate::{
    files::{
        Files, LARGEST_UPLOAD, Listing, Progress, Start, UNEXPECTED, UPLOAD_TOO_LARGE, Uploaded,
        View, in_memory, visible, why,
    },
    identity::SignedIn,
    places::Taken,
    zip::safe,
};

/// As long as Linux allows.
const LONGEST_PATH: usize = 4096;
/// What the texts of a listing may take. Spelled out, a hidden character is eight times as long.
const LARGEST_SHOWN: usize = 8 << 20;

pub fn router() -> Router<App> {
    Router::new()
        .route("/sandboxes/{id}/files", get(list).post(upload))
        .route("/sandboxes/{id}/files/view", get(view))
        .route("/sandboxes/{id}/files/picture", get(picture))
        .route("/sandboxes/{id}/files/download", get(download))
        .route("/sandboxes/{id}/downloads", axum::routing::post(prepare))
        .route("/sandboxes/{id}/downloads/{download}", get(send))
        .route(
            "/sandboxes/{id}/downloads/{download}/progress",
            get(progress),
        )
        .route("/download-attempts/{attempt}", get(attempt))
        .route_layer(middleware::from_fn(only_for_our_pages))
}

/// Other sites can't read answers, but could start downloads, or show a picture and see its size.
async fn only_for_our_pages(request: Request, next: Next) -> Response {
    let site = request.headers().get("sec-fetch-site");
    // People can also open an address themselves. Older browsers don't say.
    if site.is_none_or(|site| site == "same-origin" || site == "none") {
        next.run(request).await
    } else {
        Problem::OTHER_SITE.into_response()
    }
}

/// A path in a sandbox can be any bytes. In our addresses and JSON it is text, where `%` and
/// whatever isn't text are written as `%` and a number.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Place(Vec<u8>);

impl TryFrom<String> for Place {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let bytes: Vec<u8> = percent_decode_str(&text).collect();
        if bytes.contains(&0) || bytes.len() > LONGEST_PATH {
            return Err("this can't be a path");
        }
        Ok(Self(bytes))
    }
}

fn written(path: &[u8]) -> String {
    let mut written = String::new();
    for chunk in path.utf8_chunks() {
        for character in chunk.valid().chars() {
            if character == '%' || character.is_control() {
                written.extend(utf8_percent_encode(
                    character.encode_utf8(&mut [0; 4]),
                    NON_ALPHANUMERIC,
                ));
            } else {
                written.push(character);
            }
        }
        for byte in chunk.invalid() {
            written.push_str(&format!("%{byte:02X}"));
        }
    }
    written
}

fn join(folder: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = folder.to_vec();
    if !path.is_empty() && !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend(name);
    path
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    /// To show. Hidden characters in it are spelled out.
    name: String,
    /// To ask for it.
    path: String,
    kind: &'static str,
    bytes: u64,
    #[serde(with = "time::serde::rfc3339::option")]
    changed_at: Option<OffsetDateTime>,
    version: String,
    /// Where a link points, and what is there.
    target: Option<String>,
    target_kind: Option<&'static str>,
}

fn show(entry: &Entry, path: &[u8]) -> Shown {
    let link = entry.kind() == Kind::Link;
    Shown {
        name: visible(&entry.name),
        path: written(path),
        kind: kind(entry.kind()),
        bytes: entry.bytes,
        changed_at: OffsetDateTime::from_unix_timestamp(entry.changed).ok(),
        version: entry.version.clone(),
        target: link.then(|| visible(&entry.target)),
        target_kind: link.then(|| kind(entry.target_kind())),
    }
}

/// Nothing if it would take too much memory.
fn show_all(entries: &[Entry], folder: &[u8]) -> Option<Vec<Shown>> {
    let (mut all, mut size) = (Vec::with_capacity(entries.len()), 0);
    for entry in entries {
        let one = show(entry, &join(folder, &entry.name));
        size += one.name.len() + one.path.len() + one.target.as_ref().map_or(0, String::len);
        if size > LARGEST_SHOWN {
            return None;
        }
        all.push(one);
    }
    Some(all)
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::File => "file",
        Kind::Folder => "folder",
        Kind::Link => "link",
        Kind::Other => "other",
        Kind::Unspecified => "missing",
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Folder {
    path: Place,
    /// The path of the last one that the page has, and whether that is a folder.
    after: Option<Place>,
    #[serde(default)]
    after_folder: bool,
    #[serde(default)]
    search: String,
    #[serde(default)]
    hidden: bool,
}

/// What is in a folder, or about anything else only what it is.
async fn list(
    State(files): State<Files>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(folder): Query<Folder>,
) -> Result<Response, Problem> {
    let path = folder.path.0;
    let after = folder.after.map(|Place(last)| Entry {
        name: last
            .rsplit(|byte| *byte == b'/')
            .next()
            .unwrap_or_default()
            .into(),
        kind: if folder.after_folder {
            Kind::Folder
        } else {
            Kind::File
        }
        .into(),
        ..Default::default()
    });
    let request = ListFolder {
        path: path.clone(),
        after,
        search: folder.search,
        with_hidden: folder.hidden,
    };
    let (listing, places) = files.list(&by, id, request).await??;
    let answer = match listing {
        Listing::Folder(entries, listed) => {
            let entries = show_all(&entries, &path).ok_or_else(|| Problem::conflict(UNEXPECTED))?;
            json!({
                "entries": entries,
                "total": listed.total,
                "hidden": listed.hidden,
                "more": listed.more,
            })
        }
        Listing::Other(entry) => json!({ "file": show(&entry, &path) }),
    };
    large(&answer, places)
}

/// An answer in JSON that can take a lot of memory, and keeps its places for as long.
pub fn large(answer: &impl Serialize, places: Taken) -> Result<Response, Problem> {
    let answer = in_memory(serde_json::to_vec(answer)?, places);
    Ok(([(header::CONTENT_TYPE, "application/json")], answer).into_response())
}

#[derive(Deserialize)]
struct At {
    path: Place,
}

/// What a page shows of a file.
async fn view(
    State(files): State<Files>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(at): Query<At>,
) -> Result<Response, Problem> {
    let path = at.path.0;
    let (entry, view, places) = files.view(&by, id, path.clone()).await??;
    let mut answer = match view {
        View::Text(text, exact) => json!({ "text": text, "exact": exact }),
        View::Picture(picture) => {
            json!({ "picture": { "width": picture.width, "height": picture.height } })
        }
        View::Nothing(why) => json!({ "nothing": why }),
    };
    answer["file"] = json!(show(&entry, &path));
    large(&answer, places)
}

/// Only what is certainly a picture, and not a large one.
async fn picture(
    State(files): State<Files>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(at): Query<At>,
) -> Result<Response, Problem> {
    let mut opened = files.open(&by, id, at.path.0).await??;
    let picture = opened.picture().await.map_err(Problem::conflict)?;
    let picture = picture.map_err(|_| Problem::mistake("This picture can't be shown."))?;
    let bytes = opened.entry.bytes;
    let mut response = files.send(&by, id, opened)?.into_response();
    protect(&mut response, picture.media_type, Some(bytes));
    Ok(response)
}

async fn download(
    State(files): State<Files>,
    by: Result<SignedIn, Problem>,
    Ids(id): Ids<Uuid>,
    Query(at): Query<At>,
    Query(tapped): Query<Tapped>,
) -> Result<Response, Problem> {
    let answer = async |by: &SignedIn| {
        let opened = files.open(by, id, at.path.0).await??;
        let (name, bytes) = (safe(&opened.entry.name), opened.entry.bytes);
        let mut response = files.send(by, id, opened)?.into_response();
        protect(&mut response, "application/octet-stream", Some(bytes));
        save_as(&mut response, &name);
        Ok(response)
    };
    tapped.answer(&files, by, answer).await
}

/// Our pages add a number to each link, so that they can ask what became of it.
#[derive(Deserialize)]
struct Tapped {
    attempt: Option<Uuid>,
}

impl Tapped {
    /// Some browsers save whatever a link to a download answers, so a refusal must not look like
    /// the file. The page shows the reason.
    async fn answer(
        self,
        files: &Files,
        by: Result<SignedIn, Problem>,
        answer: impl AsyncFnOnce(&SignedIn) -> Result<Response, Problem>,
    ) -> Result<Response, Problem> {
        let answered = match &by {
            Ok(by) => answer(by).await,
            Err(_) => Err(Problem::SIGN_IN),
        };
        let Some(attempt) = self.attempt else {
            return answered;
        };
        let started = match &answered {
            Ok(_) => Start::Started,
            Err(problem) => Start::Refused {
                problem: problem.text().into(),
            },
        };
        if let Ok(by) = &by {
            files.attempted(by, attempt, started);
        }
        answered.or_else(|problem| {
            let text = "This download was refused. The page where you started it says why.\n";
            let mut response = (problem.into_response().status(), text).into_response();
            protect(&mut response, "text/plain; charset=utf-8", None);
            save_as(&mut response, "NOT DOWNLOADED.txt");
            Ok(response)
        })
    }
}

async fn attempt(State(files): State<Files>, by: SignedIn, Ids(attempt): Ids<Uuid>) -> Json<Start> {
    Json(files.attempt(&by, attempt))
}

/// Not even a file that says it is a page can do anything with these.
fn protect(response: &mut Response, media_type: &'static str, bytes: Option<u64>) {
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, media_type),
        (header::CONTENT_SECURITY_POLICY, "sandbox"),
        (
            HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
        // Asks proxies such as nginx not to collect it first.
        (HeaderName::from_static("x-accel-buffering"), "no"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if let Some(bytes) = bytes {
        headers.insert(header::CONTENT_LENGTH, bytes.into());
    }
}

fn save_as(response: &mut Response, name: &str) {
    let plain: String = name
        .chars()
        .map(|character| match character {
            ' '..='~' if !r#""\%"#.contains(character) => character,
            _ => '_',
        })
        .collect();
    let exact = utf8_percent_encode(name, NON_ALPHANUMERIC);
    let value = format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{exact}");
    if let Ok(value) = value.try_into() {
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
}

#[derive(Deserialize)]
struct NewDownload {
    path: Place,
    hidden: bool,
}

/// Counts what is in a folder. The page then shows a link to download it.
async fn prepare(
    State(files): State<Files>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(new): Body<NewDownload>,
) -> Result<Json<Value>, Problem> {
    let ready = files.prepare(&by, id, new.path.0, new.hidden).await??;
    let left_out = ready.left_out.iter();
    let left_out: Vec<_> = left_out
        .map(|one| json!({ "name": visible(&one.path), "why": why(one) }))
        .collect();
    Ok(Json(json!({
        "id": ready.id,
        "files": ready.files,
        "bytes": ready.bytes,
        "hidden": ready.hidden,
        "moreHidden": ready.more_hidden,
        "leftOut": left_out,
        "leftOutCount": ready.left_out_count,
    })))
}

async fn send(
    State(files): State<Files>,
    by: Result<SignedIn, Problem>,
    Ids((id, download)): Ids<(Uuid, Uuid)>,
    Query(tapped): Query<Tapped>,
) -> Result<Response, Problem> {
    let answer = async |by: &SignedIn| {
        let (name, answer) = files.send_pack(by, id, download).await??;
        let mut response = answer.into_response();
        protect(&mut response, "application/zip", None);
        save_as(&mut response, &name);
        Ok(response)
    };
    tapped.answer(&files, by, answer).await
}

async fn progress(
    State(files): State<Files>,
    by: SignedIn,
    Ids((id, download)): Ids<(Uuid, Uuid)>,
) -> Result<Json<Progress>, Problem> {
    let progress = files.progress(&by, id, download);
    Ok(Json(progress.ok_or(Problem::NOT_FOUND)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewFile {
    /// The folder that it goes in.
    path: Place,
    name: String,
    /// The version of the file that it replaces.
    replace: Option<String>,
    #[serde(default)]
    keep_both: bool,
}

/// The body is the file itself.
async fn upload(
    State(files): State<Files>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Query(new): Query<NewFile>,
    request: Request,
) -> Result<Response, Problem> {
    let name = new.name.as_bytes();
    // The last ones are how the sandbox helper calls files that aren't complete.
    if [&b""[..], b".", b".."].contains(&name)
        || name.iter().any(|byte| [0, b'/'].contains(byte))
        || name.starts_with(b".swarm-")
    {
        return Err(Problem::mistake("A file can't have this name."));
    }
    let length = request.headers().get(header::CONTENT_LENGTH);
    let length = length.and_then(|length| length.to_str().ok()?.parse().ok());
    if length.is_some_and(|length: u64| length > LARGEST_UPLOAD) {
        return Err(Problem::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            UPLOAD_TOO_LARGE,
        ));
    }
    let folder = new.path.0;
    let upload = Upload {
        path: join(&folder, name),
        replace: new.replace,
        keep_both: new.keep_both,
    };
    let parts = request.into_body().into_data_stream();
    Ok(match files.upload(&by, id, upload, parts).await?? {
        Uploaded::Done(entry) => {
            let path = join(&folder, &entry.name);
            Json(json!({ "file": show(&entry, &path) })).into_response()
        }
        Uploaded::Exists(entry) => {
            let path = join(&folder, &entry.name);
            let problem = "There is already a file with this name.";
            let answer = json!({ "error": problem, "exists": show(&entry, &path) });
            (StatusCode::CONFLICT, Json(answer)).into_response()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_path_survives_an_address() {
        for (path, expected) in [
            (&b"src/zo\xc3\xab.txt"[..], "src/zo\u{eb}.txt"),
            (b"100%25", "100%2525"),
            (b"not\xfftext\n", "not%FFtext%0A"),
        ] {
            let text = written(path);
            assert_eq!(text, expected);
            assert_eq!(Place::try_from(text).unwrap().0, path);
        }
        assert!(Place::try_from("a%00b".to_owned()).is_err());
    }

    #[test]
    fn what_a_page_gets_of_a_folder_has_a_limit() {
        let shown = |target: &[u8]| {
            let entry = Entry {
                name: vec![b'a'; 255],
                kind: Kind::Link.into(),
                target: target.repeat(LONGEST_PATH),
                ..Default::default()
            };
            show_all(&vec![entry; 500], &[b'b'; LONGEST_PATH - 256]).map(|all| all.len())
        };
        // All that the helper sends of a real folder.
        assert_eq!(shown(b"c"), Some(500));
        // Hidden characters, which are spelled out.
        assert_eq!(shown(b"\x01"), None);
    }
}
