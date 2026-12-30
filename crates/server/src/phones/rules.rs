//! What a phone may ask its person's OpenCode for. Everything else is refused, also what a later
//! version of OpenCode brings.
//!
//! That OpenCode runs next to the server, and its own API can run programs and read files. A list
//! of routes isn't enough against that: an attachment of a normal prompt can name a file there. So
//! this also reads what is in each request, and builds a new one that only has what it knows.

use axum::http::Method;
use serde_json::{Map, Value, json};
use url::form_urlencoded;
use uuid::Uuid;

/// What the app takes for the folder for temporary files of that OpenCode.
pub const TEMPORARY: &str = "/tmp";

/// Which folder a request is about.
const FOLDER: &str = "location[directory]";
const LONGEST_ID: usize = 200;

/// What the server does with the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    AsItIs,
    /// The server gives it, and doesn't ask that OpenCode.
    Info,
    Projects,
    Sessions,
    Session,
    Plugins,
    /// The server does all of it itself.
    Nothing,
}

/// What a request says about notifications. Only the server acts on that, so none of it goes on.
#[derive(Debug, PartialEq)]
pub enum Wish {
    /// With what the phone sent, which nobody has looked at yet.
    Pair(Value),
    /// To hear how this prompt goes on, in the session with this ID in the app. Also has the address
    /// for notifications that the phone names.
    Prompt(String, String),
    /// To hear of everything in the session from now on, or not any more. An address only comes with
    /// the first.
    Always(String, bool, Option<String>),
    /// What an Android phone has asked for so far.
    Shown,
    /// The same as [`Self::Pair`] on Android, for the ID that the app has for itself.
    Register(String, Value),
    Unregister(String),
    /// For the app with this ID, to hear nothing of this session, or of it like of others again.
    Mute(String, String, bool),
}

#[derive(Clone, Copy)]
enum Takes {
    /// A body is left out, because OpenCode reads none.
    Nothing,
    NewSession,
    SessionChange,
    Agent,
    Model,
    Prompt,
    View,
    FormReply,
    PermissionReply,
    Pairing,
    /// The next ones are how Android asks for notifications. Three of them have no body.
    Shown,
    Register,
    Unregister,
    Mute,
    Unmute,
}

struct Route {
    method: &'static str,
    /// Each `{}` is one ID.
    path: &'static str,
    query: &'static [&'static str],
    takes: Takes,
    answer: Answer,
}

const fn get(path: &'static str, query: &'static [&'static str]) -> Route {
    Route {
        method: "GET",
        path,
        query,
        takes: Takes::Nothing,
        answer: Answer::AsItIs,
    }
}

const fn get_as(path: &'static str, query: &'static [&'static str], answer: Answer) -> Route {
    Route {
        answer,
        ..get(path, query)
    }
}

const fn change(method: &'static str, path: &'static str, takes: Takes) -> Route {
    Route {
        method,
        path,
        query: &[],
        takes,
        answer: Answer::AsItIs,
    }
}

const fn ours(method: &'static str, path: &'static str, takes: Takes) -> Route {
    Route {
        answer: Answer::Nothing,
        ..change(method, path, takes)
    }
}

const ROUTES: &[Route] = &[
    get_as("/api/info", &[], Answer::Info),
    get("/api/location", &[FOLDER]),
    get("/api/agent", &[FOLDER]),
    get_as("/api/plugin", &[FOLDER], Answer::Plugins),
    get("/api/model", &[FOLDER, "types"]),
    get("/api/model/default", &[FOLDER]),
    get("/api/provider", &[FOLDER]),
    get("/api/mcp", &[FOLDER]),
    get("/api/command", &[FOLDER]),
    get("/api/skill", &[FOLDER]),
    get("/api/form", &[FOLDER]),
    get("/api/permission/request", &[FOLDER]),
    get_as("/api/project", &["archived"], Answer::Projects),
    get("/api/event", &["types"]),
    get_as(
        "/api/session",
        &[
            "limit",
            "order",
            "search",
            "parentID",
            "archived",
            "directory",
            "project",
            "cursor",
        ],
        Answer::Sessions,
    ),
    change("POST", "/api/session", Takes::NewSession),
    get("/api/session/active", &[]),
    get_as("/api/session/{}", &[], Answer::Session),
    change("PATCH", "/api/session/{}", Takes::SessionChange),
    change("POST", "/api/session/{}/agent", Takes::Agent),
    change("POST", "/api/session/{}/model", Takes::Model),
    change("POST", "/api/session/{}/prompt", Takes::Prompt),
    Route {
        query: &["resume"],
        ..change("POST", "/api/session/{}/interrupt", Takes::Nothing)
    },
    // Returns once the agent is done, in case the event about that got lost.
    change("POST", "/api/experimental/session/{}/wait", Takes::Nothing),
    change("POST", "/api/session/{}/view", Takes::View),
    get(
        "/api/session/{}/message",
        &["limit", "order", "cursor", "type"],
    ),
    get("/api/session/{}/message/{}", &[]),
    get("/api/session/{}/inbox", &[]),
    change("DELETE", "/api/session/{}/inbox/{}", Takes::Nothing),
    get("/api/session/{}/form", &[]),
    get("/api/session/{}/form/{}", &[]),
    Route {
        query: &["message"],
        ..change("DELETE", "/api/session/{}/form/{}", Takes::Nothing)
    },
    change("POST", "/api/session/{}/form/{}/reply", Takes::FormReply),
    get("/api/session/{}/permission", &[]),
    get("/api/session/{}/permission/{}", &[]),
    change(
        "POST",
        "/api/session/{}/permission/{}/reply",
        Takes::PermissionReply,
    ),
    // Pictures that are in a session.
    get("/api/experimental/media/{}", &[]),
    // What a plugin of the app's maker offers in other OpenCodes.
    ours("POST", "/api/rpc/mobile-notifications/pair", Takes::Pairing),
    ours("GET", "/api/experimental/push", Takes::Shown),
    ours("PUT", "/api/experimental/push/device/{}", Takes::Register),
    ours(
        "DELETE",
        "/api/experimental/push/device/{}",
        Takes::Unregister,
    ),
    ours(
        "PUT",
        "/api/experimental/push/device/{}/session/{}",
        Takes::Mute,
    ),
    ours(
        "DELETE",
        "/api/experimental/push/device/{}/session/{}",
        Takes::Unmute,
    ),
];

/// A request that may go on, once each of its folders is one of the person's machines.
#[derive(Debug, PartialEq)]
pub struct Allowed {
    pub method: Method,
    pub path_and_query: String,
    pub body: Option<String>,
    pub folders: Vec<String>,
    pub answer: Answer,
    pub wish: Option<Wish>,
    /// The files that a prompt names, which came before it.
    pub uploads: Vec<Uuid>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// As if this OpenCode didn't have it. The app then does without.
    Route,
    /// The route is fine, and this part of the request isn't.
    Part(&'static str),
}

/// Whether there is such a route at all. Asked before the body arrives.
pub fn is_known(method: &Method, path: &str) -> bool {
    find(method, path).is_some()
}

pub fn check(method: &Method, path: &str, query: &str, body: &[u8]) -> Result<Allowed, Refused> {
    let route = find(method, path).ok_or(Refused::Route)?;
    let mut folders = Vec::new();
    let mut path_and_query = path.to_owned();
    let mut asks = form_urlencoded::Serializer::new(String::new());
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        if !route.query.contains(&&*name) {
            return Err(Refused::Part("query"));
        }
        if [FOLDER, "directory"].contains(&&*name) {
            folders.push(value.clone().into_owned());
        }
        asks.append_pair(&name, &value);
    }
    let asks = asks.finish();
    if !asks.is_empty() {
        path_and_query = format!("{path_and_query}?{asks}");
    }
    let takes = route.takes;
    let has_body = !matches!(
        takes,
        Takes::Nothing | Takes::Shown | Takes::Unregister | Takes::Unmute
    );
    let mut body = if has_body {
        serde_json::from_slice(body).map_err(|_| Refused::Part("body"))?
    } else {
        Fields::new()
    };
    let wish = takes.wish(path, &mut body);
    let body = takes.check(body, &mut folders).map_err(Refused::Part)?;
    let mut answer = route.answer;
    if body.is_empty() && matches!(wish, Some(Wish::Always(..))) {
        answer = Answer::Nothing;
    }
    let uploads = uploads_in(&body).collect();
    let body = has_body.then(|| Value::Object(body).to_string());
    Ok(Allowed {
        method: method.clone(),
        path_and_query,
        body,
        folders,
        answer,
        wish,
        uploads,
    })
}

/// A file that the app wants to put where that OpenCode is, for a prompt that comes later. The
/// server keeps it instead, and its path is only a name there. Nothing is ever written to it.
#[derive(Debug, PartialEq, Eq)]
pub struct Upload {
    pub id: Uuid,
    pub name: String,
}

impl Upload {
    /// Only a path in exactly the form that the app makes.
    pub fn at(path: &str) -> Option<Self> {
        let rest = path.strip_prefix(TEMPORARY)?.strip_prefix("/uploads/")?;
        let (given, name) = rest.split_once('/')?;
        let id: Uuid = given.parse().ok()?;
        let is_plain = given == id.to_string() && !name.is_empty() && !name.contains('/');
        is_plain.then(|| Self {
            id,
            name: name.to_owned(),
        })
    }

    pub fn path(&self) -> String {
        format!("{TEMPORARY}/uploads/{}/{}", self.id, self.name)
    }
}

/// What the app sends as a file, if this is such a request. That is known before its body arrives,
/// which the rest here never sees. Also returns the folder of the machine of its session. Nobody checked
/// that one, and it only helps to say what went wrong.
pub fn upload(
    method: &Method,
    path: &str,
    query: &str,
) -> Option<Result<(Upload, String), Refused>> {
    if method != Method::POST || path != "/api/experimental/fs/write" {
        return None;
    }
    let (mut uploads, mut folder) = (Vec::new(), String::new());
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        match &*name {
            "path" => uploads.push(Upload::at(&value)),
            FOLDER => folder = value.into_owned(),
            _ => return Some(Err(Refused::Part("query"))),
        }
    }
    let upload = match <[_; 1]>::try_from(uploads) {
        Ok([Some(upload)]) => Ok((upload, folder)),
        _ => Err(Refused::Part("path")),
    };
    Some(upload)
}

/// Compares the path as it arrived. Anything that another program could read differently, such as
/// `%2e` or `//`, is in none of these.
fn find(method: &Method, path: &str) -> Option<&'static Route> {
    ROUTES.iter().find(|route| {
        let mut parts = path.split('/');
        let fits = route.path.split('/').all(|own| match parts.next() {
            Some(part) if own == "{}" => is_id(part),
            part => part == Some(own),
        });
        method == route.method && fits && parts.next().is_none()
    })
}

fn is_id(text: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_-".contains(&byte);
    (1..=LONGEST_ID).contains(&text.len()) && text.bytes().all(plain)
}

type Fields = Map<String, Value>;
type Fits = fn(&Value) -> bool;

const TEXT: Fits = |value| value.is_string();
const NUMBER: Fits = |value| value.is_number();
const YES_OR_NO: Fits = |value| value.is_boolean();
const ID: Fits = |value| value.as_str().is_some_and(is_id);

/// Whether these are all, and each fits. OpenCode takes `null` for one that is missing.
fn only(fields: &mut Fields, known: &[(&str, Fits)]) -> bool {
    fields.retain(|_, value| !value.is_null());
    fields.iter().all(|(name, value)| {
        let known = known.iter().find(|(known, _)| known == name);
        known.is_some_and(|(_, fits)| fits(value))
    })
}

/// The same for something inside of a body.
fn only_in(value: &mut Value, known: &[(&str, Fits)]) -> bool {
    value.as_object_mut().is_some_and(|it| only(it, known))
}

fn is_model(value: &Value) -> bool {
    let known = [("id", TEXT), ("providerID", TEXT), ("variant", TEXT)];
    only_in(&mut value.clone(), &known)
}

/// Whether these notes only have files that the app sent before, and say no more about them than it does.
fn names_uploads(notes: &Value) -> bool {
    let is_upload: Fits = |path| path.as_str().and_then(Upload::at).is_some();
    let known = [("name", TEXT), ("mime", TEXT), ("path", is_upload)];
    let mut files = notes["attachments"].as_array().cloned();
    files.as_mut().is_some_and(|files| {
        files
            .iter_mut()
            .all(|file| !file["path"].is_null() && only_in(file, &known))
    })
}

fn uploads_in(body: &Fields) -> impl Iterator<Item = Uuid> {
    let files = body
        .get("metadata")
        .and_then(|it| it["attachments"].as_array());
    let paths = files
        .into_iter()
        .flatten()
        .filter_map(|it| it["path"].as_str());
    paths.filter_map(Upload::at).map(|upload| upload.id)
}

fn address_in(notes: &Value) -> Option<String> {
    let address = notes["notification"]["callbackURL"].as_str();
    address.map(str::to_owned)
}

impl Takes {
    /// Takes out what is about notifications. The app has that in its notes for itself.
    fn wish(self, path: &str, body: &mut Fields) -> Option<Wish> {
        let part = |number| path.split('/').nth(number).unwrap_or_default().to_owned();
        let session = || part(3);
        match self {
            Self::Prompt => {
                let mut notes = body.remove("metadata")?;
                // By these, the app shows files instead of the lines about them in the text.
                let attached = notes.get_mut("attachments").map(Value::take);
                if let Some(attached) = attached.filter(|it| !it.is_null()) {
                    body.insert("metadata".into(), json!({ "attachments": attached }));
                }
                Some(Wish::Prompt(session(), address_in(&notes)?))
            }
            // It always sends all of its notes, so none about this means that it doesn't want any.
            Self::SessionChange => {
                let notes = body.remove("metadata").filter(Value::is_object)?;
                let always = notes["notification"]["always"] == true;
                Some(Wish::Always(session(), always, address_in(&notes)))
            }
            Self::Pairing => body.remove("input").map(Wish::Pair),
            Self::Shown => Some(Wish::Shown),
            Self::Register => Some(Wish::Register(part(5), Value::Object(std::mem::take(body)))),
            Self::Unregister => Some(Wish::Unregister(part(5))),
            // The app knows no other level for a session.
            Self::Mute => {
                let muted = body.remove("level")? == "none";
                muted.then(|| Wish::Mute(part(5), part(7), true))
            }
            Self::Unmute => Some(Wish::Mute(part(5), part(7), false)),
            _ => None,
        }
    }

    /// Returns what goes on, or the name of the part that may not.
    fn check(self, mut body: Fields, folders: &mut Vec<String>) -> Result<Fields, &'static str> {
        let known: &[(&str, Fits)] = match self {
            Self::Nothing
            | Self::Pairing
            | Self::Shown
            | Self::Register
            | Self::Unregister
            | Self::Mute
            | Self::Unmute => &[],
            Self::NewSession => &[
                ("id", ID),
                ("title", TEXT),
                ("agent", TEXT),
                ("model", is_model),
                ("location", Value::is_object),
            ],
            Self::SessionChange => &[("title", TEXT), ("archived", YES_OR_NO)],
            Self::Agent => &[("agent", TEXT)],
            Self::Model => &[("model", is_model)],
            Self::Prompt => &[
                ("id", ID),
                ("text", TEXT),
                ("delivery", TEXT),
                ("files", Value::is_array),
                ("metadata", names_uploads),
            ],
            Self::View => &[("idle", NUMBER)],
            Self::FormReply => &[("answer", Value::is_object)],
            Self::PermissionReply => &[("decision", TEXT), ("message", TEXT)],
        };
        match self {
            Self::NewSession => {
                // Notes of the app for itself. Ours are there too, and say which remote session it is.
                body.remove("metadata");
                let place = body.get_mut("location").ok_or("location")?;
                let folder = place["directory"].as_str().unwrap_or_default().to_owned();
                if !only_in(place, &[("directory", TEXT)]) {
                    return Err("location");
                }
                folders.push(folder);
            }
            Self::Prompt => {
                // These are only names of what OpenCode would run or read by itself.
                for name in ["agents", "skills"] {
                    if body
                        .get(name)
                        .is_some_and(|all| *all == Value::Array(vec![]))
                    {
                        body.remove(name);
                    }
                }
                let files = body.get_mut("files").and_then(Value::as_array_mut);
                if !files.is_none_or(|files| files.iter_mut().all(came_along)) {
                    return Err("files");
                }
            }
            _ => {}
        }
        if only(&mut body, known) {
            Ok(body)
        } else {
            Err("body")
        }
    }
}

/// Whether a file's contents are in the request itself. Any other address would have OpenCode read
/// something of its own computer or network.
fn came_along(file: &mut Value) -> bool {
    let mention = |value: &Value| {
        let known = [("start", NUMBER), ("end", NUMBER), ("text", TEXT)];
        only_in(&mut value.clone(), &known)
    };
    let known: [(&str, Fits); 4] = [
        ("uri", |uri| {
            uri.as_str().is_some_and(|uri| uri.starts_with("data:"))
        }),
        ("name", TEXT),
        ("description", TEXT),
        ("mention", mention),
    ];
    file.get("uri").is_some() && only_in(file, &known)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SESSION: &str = "/api/session/ses_1";

    fn sent(method: Method, path: &str, body: &Value) -> Result<Allowed, Refused> {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        check(&method, path, query, body.to_string().as_bytes())
    }

    fn body_of(method: Method, path: &str, body: &Value) -> Option<Value> {
        let allowed = sent(method, path, body).ok()?;
        serde_json::from_str(&allowed.body?).ok()
    }

    #[test]
    fn only_plain_paths_that_are_listed_go_on() {
        for path in [
            "/api/session",
            "/api/session/ses_1/message/msg_1",
            "/api/experimental/media/0a1b",
        ] {
            assert!(is_known(&Method::GET, path), "{path}");
        }
        for path in [
            "",
            "/",
            "/api",
            "/api/session/",
            "/api//session",
            "/API/session",
            "/api/session/ses_1/",
            "/api/session/../shell",
            "/api/session/%2e%2e/message",
            "/api/session/ses_1%2f..%2fshell/message",
            "/api/session/ses 1",
            "/api/shell",
            "/api/pair",
            "/api/fs/read/etc/hosts",
            "/openapi.json",
        ] {
            assert!(!is_known(&Method::GET, path), "{path}");
        }
        let long = format!("/api/session/{}", "a".repeat(LONGEST_ID + 1));
        assert!(!is_known(&Method::GET, &long));
        // The same path is another route with another method.
        for method in [Method::DELETE, Method::PUT, Method::HEAD, Method::OPTIONS] {
            assert!(!is_known(&method, SESSION), "{method}");
        }
    }

    #[test]
    fn questions_only_have_what_is_known() {
        let ask = |path: &str| sent(Method::GET, path, &Value::Null);
        let asked = ask("/api/agent?location%5Bdirectory%5D=%2Fpeople%2F1%2FLinux%20one").unwrap();
        assert_eq!(asked.folders, ["/people/1/Linux one"]);
        assert_eq!(asked.body, None);
        // Written anew, so that both understand the same.
        assert_eq!(
            asked.path_and_query,
            "/api/agent?location%5Bdirectory%5D=%2Fpeople%2F1%2FLinux+one"
        );
        // Each folder counts, however often there is one.
        let twice = "/api/agent?location[directory]=/a&location%5bdirectory%5d=/b";
        assert_eq!(ask(twice).unwrap().folders, ["/a", "/b"]);
        assert_eq!(ask("/api/session?directory=/a").unwrap().folders, ["/a"]);
        for path in [
            "/api/session?auth_token=x",
            "/api/agent?location=%7B%22directory%22%3A%22%2Fetc%22%7D",
            "/api/agent?location[workspace]=x",
            "/api/agent?directory=/etc",
        ] {
            assert_eq!(ask(path), Err(Refused::Part("query")), "{path}");
        }
    }

    #[test]
    fn a_prompt_can_only_bring_its_own_files() {
        let path = "/api/session/ses_1/prompt";
        let kept = json!({ "text": "Look", "files": [
            { "uri": "data:text/plain;base64,SGk=", "name": "a.txt",
              "mention": { "start": 0, "end": 2, "text": "@a" } }
        ] });
        assert_eq!(body_of(Method::POST, path, &kept), Some(kept.clone()));
        for file in [
            json!({ "uri": "file:///etc/hosts", "name": "hosts" }),
            json!({ "uri": "FILE:///etc/hosts" }),
            json!({ "uri": "/etc/hosts" }),
            json!({ "uri": "https://swarm.example/" }),
            json!({ "uri": " data:," }),
            // What an OpenCode kept from an earlier prompt. 2.6.7 never gives out such an address, so
            // the app has none to send.
            json!({ "uri": format!("media:{}", "0a".repeat(32)) }),
            json!({ "uri": "data:,", "source": { "type": "file", "path": "/etc/hosts" } }),
            json!({ "uri": ["data:,"] }),
            json!({ "name": "hosts" }),
            json!("file:///etc/hosts"),
        ] {
            let prompt = json!({ "text": "Look", "files": [file] });
            let refused = sent(Method::POST, path, &prompt);
            assert_eq!(refused, Err(Refused::Part("files")), "{prompt}");
        }
        // Not a list, which something could still take for one.
        let odd = json!({ "text": "Look", "files": { "uri": "file:///etc/hosts" } });
        assert_eq!(sent(Method::POST, path, &odd), Err(Refused::Part("body")));
    }

    #[test]
    fn a_prompt_loses_what_only_the_app_needs() {
        let path = "/api/session/ses_1/prompt";
        let prompt = json!({ "id": "msg_1", "text": "Go on", "delivery": null, "agents": [],
            "metadata": { "swarm": { "entry": "x" } } });
        let kept = json!({ "id": "msg_1", "text": "Go on" });
        assert_eq!(body_of(Method::POST, path, &prompt), Some(kept));
        for more in [
            json!({ "agents": [{ "name": "build" }] }),
            json!({ "skills": [{ "id": "x" }] }),
            json!({ "resume": false }),
            json!({ "id": "../x" }),
        ] {
            let mut prompt = json!({ "text": "Go on" });
            let more = more.as_object().unwrap().clone();
            prompt.as_object_mut().unwrap().extend(more);
            let refused = sent(Method::POST, path, &prompt);
            assert_eq!(refused, Err(Refused::Part("body")), "{prompt}");
        }
    }

    #[test]
    fn a_prompt_can_only_name_files_that_the_app_sent() {
        let path = "/api/session/ses_1/prompt";
        let id: Uuid = "0b6e3c1e-7a53-4a4c-9d0c-0f6f3f0b7a11".parse().unwrap();
        let place = format!("/tmp/uploads/{id}/clip.mov");
        let prompt = |files: Value| {
            json!({ "text": "Look", "metadata": { "displayText": "Look", "comments": [],
                "attachments": files, "swarm": { "files": ["x"] },
                "notification": { "callbackURL": "https://relay.example/x" } } })
        };
        let clip = json!({ "name": "clip.mov", "mime": "video/quicktime", "path": place });
        let allowed = sent(Method::POST, path, &prompt(json!([clip]))).unwrap();
        assert_eq!(allowed.uploads, [id]);
        assert!(matches!(allowed.wish, Some(Wish::Prompt(..))));
        let left = json!({ "text": "Look", "metadata": { "attachments": [clip] } });
        let body: Value = serde_json::from_str(&allowed.body.unwrap()).unwrap();
        assert_eq!(body, left);
        let none = sent(Method::POST, path, &prompt(Value::Null)).unwrap();
        assert_eq!(
            (none.uploads, none.body.unwrap()),
            (vec![], r#"{"text":"Look"}"#.into())
        );
        for files in [
            json!("x"),
            json!(["x"]),
            json!([{}]),
            json!([{ "path": "/etc/passwd" }]),
            json!([clip, { "path": format!("{place}/x") }]),
            json!([{ "path": place, "uri": "file:///etc/hosts" }]),
            json!([{ "path": place, "name": ["x"] }]),
        ] {
            let refused = sent(Method::POST, path, &prompt(files.clone()));
            assert_eq!(refused, Err(Refused::Part("body")), "{files}");
        }
        // Nothing else has such notes.
        let place =
            json!({ "location": { "directory": "/a" }, "metadata": { "attachments": [clip] } });
        let started = sent(Method::POST, "/api/session", &place).unwrap();
        assert!(started.uploads.is_empty());
    }

    #[test]
    fn a_session_starts_in_a_folder_and_with_nothing_else() {
        let new = |body: Value| sent(Method::POST, "/api/session", &body);
        let place = json!({ "directory": "/people/1/Linux" });
        let model = json!({ "id": "m", "providerID": "swarm" });
        let made = new(json!({ "location": place, "model": model })).unwrap();
        assert_eq!(made.folders, ["/people/1/Linux"]);
        for body in [
            json!({}),
            json!({ "location": null }),
            json!({ "location": "/etc" }),
            json!({ "location": { "directory": "/a", "workspaceID": "x" } }),
            json!({ "location": place, "permissions": [
                { "action": "*", "resource": "*", "effect": "allow" }] }),
            json!({ "location": place, "parentID": "ses_1" }),
            json!({ "location": place, "model": { "id": "m", "headers": {} } }),
        ] {
            assert!(matches!(new(body.clone()), Err(Refused::Part(_))), "{body}");
        }
        // One without a text for its folder is about no machine.
        let odd = new(json!({ "location": { "directory": null } })).unwrap();
        assert_eq!(odd.folders, [""]);
    }

    #[test]
    fn a_session_keeps_its_rights() {
        let named = json!({ "title": "Fish" });
        assert_eq!(body_of(Method::PATCH, SESSION, &named), Some(named));
        for body in [
            json!({ "permissions": [] }),
            json!({ "metadata": {}, "permissions": [] }),
            json!({ "title": ["Fish"] }),
            json!([]),
        ] {
            assert!(sent(Method::PATCH, SESSION, &body).is_err(), "{body}");
        }
    }

    #[test]
    fn what_is_about_notifications_stays_here() {
        let address = "https://relay.example/v2/notify/x";
        let ask = |method: Method, path: &str, body: Value| {
            let allowed = sent(method, path, &body).unwrap();
            (allowed.wish, allowed.answer, allowed.body.unwrap())
        };
        let session = || "ses_1".to_owned();
        let prompt = "/api/session/ses_1/prompt";
        let notes = json!({ "notification": { "callbackURL": address }, "displayText": "Hi" });
        let asked = ask(
            Method::POST,
            prompt,
            json!({ "text": "Hi", "metadata": notes }),
        );
        let left = r#"{"text":"Hi"}"#.to_owned();
        assert_eq!(
            asked,
            (
                Some(Wish::Prompt(session(), address.to_owned())),
                Answer::AsItIs,
                left
            )
        );

        // Together with something else, that goes on.
        let always = json!({ "notification": { "always": true, "callbackURL": address } });
        for (body, on, answer, left) in [
            (json!({ "metadata": always }), true, Answer::Nothing, "{}"),
            (json!({ "metadata": {} }), false, Answer::Nothing, "{}"),
            (
                json!({ "metadata": always, "title": "Fish" }),
                true,
                Answer::AsItIs,
                r#"{"title":"Fish"}"#,
            ),
        ] {
            let asked = ask(Method::PATCH, SESSION, body);
            let wish = Some(Wish::Always(session(), on, on.then(|| address.to_owned())));
            assert_eq!(asked, (wish, answer, left.to_owned()));
        }

        let pair = "/api/rpc/mobile-notifications/pair";
        let (wish, answer, _) = ask(Method::POST, pair, json!({ "input": { "ref": "x" } }));
        assert_eq!(wish, Some(Wish::Pair(json!({ "ref": "x" }))));
        assert_eq!(answer, Answer::Nothing);

        let phone = "/api/experimental/push/device/x";
        let bell = "/api/experimental/push/device/x/session/ses_1";
        let id = || "x".to_owned();
        let muted = |on| Wish::Mute(id(), session(), on);
        let wanted = json!({ "platform": "android" });
        for (method, path, body, wish) in [
            (
                Method::GET,
                "/api/experimental/push",
                json!({}),
                Wish::Shown,
            ),
            (
                Method::PUT,
                phone,
                wanted.clone(),
                Wish::Register(id(), wanted),
            ),
            (Method::DELETE, phone, json!({}), Wish::Unregister(id())),
            (Method::PUT, bell, json!({ "level": "none" }), muted(true)),
            (Method::DELETE, bell, json!({}), muted(false)),
        ] {
            let allowed = sent(method, path, &body).unwrap();
            assert_eq!(
                (allowed.wish, allowed.answer),
                (Some(wish), Answer::Nothing)
            );
        }
        let louder = sent(Method::PUT, bell, &json!({ "level": "all" })).unwrap();
        assert_eq!(louder.wish, None);

        for path in [
            "/api/rpc/mobile-notifications/test",
            "/api/rpc/swarm-phones/fill",
        ] {
            assert!(!is_known(&Method::POST, path), "{path}");
        }
    }

    #[test]
    fn a_file_can_only_be_named_and_not_put_anywhere() {
        let route = "/api/experimental/fs/write";
        let id = "0b6e3c1e-7a53-4a4c-9d0c-0f6f3f0b7a11";
        let asked = |path: &str| {
            let mut query = form_urlencoded::Serializer::new(String::new());
            query.append_pair(FOLDER, "/people/1/Linux");
            let query = query.append_pair("path", path).finish();
            upload(&Method::POST, route, &query).unwrap()
        };
        // Whatever else a name may not be is the same for all files of prompts.
        for name in ["clip.mov", "Zo\u{eb} + 1.pdf", "..", "a\n`b`"] {
            let path = format!("/tmp/uploads/{id}/{name}");
            let (taken, folder) = asked(&path).unwrap();
            assert_eq!(folder, "/people/1/Linux");
            assert_eq!((taken.id.to_string(), &*taken.name), (id.into(), name));
            assert_eq!(taken.path(), path);
        }
        for path in [
            "",
            "/etc/passwd",
            "/tmp/clip.mov",
            &format!("/tmp/uploads/{id}"),
            &format!("/tmp/uploads/{id}/"),
            &format!("/tmp/uploads/{id}/../clip.mov"),
            &format!("/tmp/uploads/{id}//clip.mov"),
            &format!("/tmp/uploads/{}/clip.mov", id.to_uppercase()),
            &format!("/tmp/uploads/{}/clip.mov", id.replace('-', "")),
            &format!("/tmp//uploads/{id}/clip.mov"),
            &format!("/tmp2/uploads/{id}/clip.mov"),
            &format!("tmp/uploads/{id}/clip.mov"),
            &format!("/private/tmp/uploads/{id}/clip.mov"),
            "/tmp/uploads/../clip.mov",
        ] {
            assert_eq!(asked(path), Err(Refused::Part("path")), "{path}");
        }
        let path = format!("path=/tmp/uploads/{id}/a");
        for (query, part) in [
            ("", "path"),
            (&*format!("{path}&{path}"), "path"),
            (&*format!("{path}&append=true"), "query"),
        ] {
            let refused = upload(&Method::POST, route, query);
            assert_eq!(refused, Some(Err(Refused::Part(part))), "{query}");
        }
        assert_eq!(upload(&Method::PUT, route, &path), None);
        assert_eq!(upload(&Method::POST, "/api/session", &path), None);
        // Nothing else could let it through by mistake.
        assert!(!is_known(&Method::POST, route));
    }

    /// Otherwise the last one of these could count for OpenCode, and the first one here.
    #[test]
    fn a_repeated_field_goes_on_once() {
        let body = br#"{"text":"a","files":[{"uri":"file:///etc/hosts"}],"files":[]}"#;
        let path = "/api/session/ses_1/prompt";
        let allowed = check(&Method::POST, path, "", body).unwrap();
        assert_eq!(allowed.body.unwrap(), r#"{"files":[],"text":"a"}"#);
    }
}
