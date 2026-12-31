//! Terminals in a person's own sandboxes, and signing in to tools there. Browsers only need ordinary
//! requests for them, because older versions of Safari may refuse WebSockets where someone accepted the
//! server's certificate in a warning.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::stream::unfold;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use swarm_protocol::v1::{self, ShowTerminal, TerminalInput, TerminalSize, helper_reply};
use tokio::time::sleep;
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Body, Ids},
    sandboxes::{FIND_OUT_WHY, as_they_happen, while_allowed},
};
use crate::{
    commands::short,
    files::visible,
    identity::SignedIn,
    lasting::Lasting,
    logins::{Login, Tool},
    sandboxes::Sandboxes,
    terminals::{Shown, Terminals, Typed},
};

const LONGEST_NAME: usize = 64;
const MOST_LISTED: usize = 50;
/// As long as Linux allows.
const LONGEST_FOLDER: usize = 4096;

/// Not for devices. A person opens these in a browser.
pub fn router() -> Router<App> {
    Router::new()
        .route("/sandboxes/{id}/terminals", get(list).post(start))
        .route("/sandboxes/{id}/terminals/{terminal}/end", post(end))
        .route("/sandboxes/{id}/terminals/{terminal}/show", post(show))
        .route("/terminal-input/{view}", post(input))
        .route("/sandboxes/{id}/logins/{tool}", get(login).post(sign_in))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Terminal {
    id: String,
    number: u32,
    folder: String,
    idle_seconds: u64,
    /// The tool that its person signs in to there.
    login: Option<Tool>,
}

async fn list(
    State(terminals): State<Terminals>,
    by: SignedIn,
    Ids(sandbox): Ids<Uuid>,
) -> Result<Json<Vec<Terminal>>, Problem> {
    let helper_reply::Body::Terminals(all) = terminals.list(&by, sandbox).await?? else {
        return Err(Problem::conflict("The sandbox isn't answering."));
    };
    Ok(Json(listed(all)))
}

/// The helper keeps to less than this, but what comes from a sandbox isn't trusted.
fn listed(all: v1::Terminals) -> Vec<Terminal> {
    let describe = |one: v1::Terminal| {
        let id = Uuid::parse_str(&one.id).ok()?.to_string();
        let folder: String = one.folder.chars().take(LONGEST_FOLDER).collect();
        Some(Terminal {
            login: Tool::of_terminal(&id),
            id,
            number: one.number,
            folder: visible(folder.as_bytes()),
            idle_seconds: one.idle_seconds,
        })
    };
    let all = all.terminals.into_iter().filter_map(describe);
    all.take(MOST_LISTED).collect()
}

#[derive(Clone, Copy, Deserialize)]
pub struct Size {
    columns: u32,
    rows: u32,
}

impl From<Size> for TerminalSize {
    fn from(Size { columns, rows }: Size) -> Self {
        Self { columns, rows }
    }
}

#[derive(Deserialize)]
struct New {
    /// Where it starts, from the first folder of the sandbox.
    #[serde(default)]
    folder: String,
    size: Size,
}

async fn start(
    State(terminals): State<Terminals>,
    by: SignedIn,
    Ids(sandbox): Ids<Uuid>,
    Body(new): Body<New>,
) -> Result<Json<Value>, Problem> {
    let size = new.size.into();
    let id = terminals.start(&by, sandbox, new.folder, size).await??;
    Ok(Json(json!({ "id": id })))
}

async fn login(
    State(sandboxes): State<Sandboxes>,
    by: SignedIn,
    Ids((sandbox, tool)): Ids<(Uuid, Tool)>,
) -> Result<Json<Login>, Problem> {
    Ok(Json(sandboxes.login(&by, sandbox, tool).await??))
}

#[derive(Deserialize)]
struct SignIn {
    size: Size,
}

/// Answers as if it started, if it already runs.
async fn sign_in(
    State(terminals): State<Terminals>,
    by: SignedIn,
    Ids((sandbox, tool)): Ids<(Uuid, Tool)>,
    Body(SignIn { size }): Body<SignIn>,
) -> Result<Json<Value>, Problem> {
    let started = terminals.sign_in(&by, sandbox, tool, size.into()).await?;
    started?;
    Ok(Json(json!({ "id": tool.terminal() })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct End {
    unless_busy: bool,
}

/// Says whether it ended. If not, more than its shell runs there.
async fn end(
    State(terminals): State<Terminals>,
    by: SignedIn,
    Ids((sandbox, id)): Ids<(Uuid, Uuid)>,
    Body(end): Body<End>,
) -> Result<Json<Value>, Problem> {
    let ended = terminals.end(&by, sandbox, id, end.unless_busy).await??;
    Ok(Json(json!({ "ended": ended })))
}

#[derive(Deserialize)]
pub struct Show {
    size: Size,
    /// Any random text, to recognize the page when it connects again.
    page: String,
    /// Whether it does that by itself.
    again: bool,
    /// How much of the output it has.
    have: Option<u64>,
}

impl Show {
    pub fn of(self, terminal: Uuid, by: &SignedIn) -> ShowTerminal {
        ShowTerminal {
            id: terminal.to_string(),
            size: Some(self.size.into()),
            sign_in: by.id.to_string(),
            page: self.page.chars().take(LONGEST_NAME).collect(),
            again: self.again,
            have: self.have,
        }
    }
}

async fn show(
    State(terminals): State<Terminals>,
    State(lasting): State<Lasting>,
    by: SignedIn,
    Ids((sandbox, id)): Ids<(Uuid, Uuid)>,
    Body(show): Body<Show>,
) -> Result<Response, Problem> {
    let shown = terminals.show(&by, sandbox, show.of(id, &by)).await??;
    Ok(show_until(shown, lasting.sandbox_lost(by, sandbox)))
}

/// Answers with one line of JSON for each event, until the terminal ends, another page shows it,
/// or `lost` says why its person may not see it any more.
pub fn show_until(
    shown: Shown,
    lost: impl Future<Output = Option<String>> + Send + 'static,
) -> Response {
    let lines = unfold(Some(shown), async |shown| {
        let mut shown = shown?;
        let Some((event, last)) = event(&mut shown).await else {
            sleep(FIND_OUT_WHY).await;
            return None;
        };
        Some((format!("{event}\n"), (!last).then_some(shown)))
    });
    as_they_happen(while_allowed(lines, lost))
}

/// The next event, and whether it is the last one. Nothing if the connection ended, so the page
/// connects again.
async fn event(shown: &mut Shown) -> Option<(Value, bool)> {
    Some(match shown.next().await? {
        helper_reply::Body::TerminalShown(start) => {
            let start = json!({
                "view": shown.id,
                "from": start.from,
                "fresh": start.fresh,
                "before": STANDARD.encode(start.before),
                "oldUntil": start.old_until,
                "taken": start.taken,
            });
            (json!({ "start": start }), false)
        }
        helper_reply::Body::Stdout(bytes) => (json!({ "output": STANDARD.encode(bytes) }), false),
        helper_reply::Body::Exit(code) => (json!({ "exit": code }), true),
        helper_reply::Body::TerminalMoved(_) => (json!({ "moved": true }), true),
        helper_reply::Body::Problem(problem) => (json!({ "problem": short(&problem) }), true),
        _ => return None,
    })
}

#[derive(Deserialize)]
struct Input {
    /// How many bytes this page typed before these.
    at: u64,
    /// In base64.
    typed: String,
    size: Size,
    /// How much of the output it has shown.
    shown: u64,
    /// Whether its person just did something there.
    active: bool,
}

/// Says how many typed bytes arrived. The page sends the rest again.
async fn input(
    State(terminals): State<Terminals>,
    by: SignedIn,
    Ids(view): Ids<Uuid>,
    Body(input): Body<Input>,
) -> Result<Json<Value>, Problem> {
    let typed = STANDARD.decode(&input.typed);
    let typed = typed.map_err(|_| Problem::mistake("What was typed isn't readable."))?;
    let typed = Typed {
        at: input.at,
        input: TerminalInput {
            typed,
            size: Some(input.size.into()),
            shown: input.shown,
            active: input.active,
        },
    };
    let taken = terminals.take(&by, view, typed).await;
    let gone = Problem::new(
        StatusCode::GONE,
        "This page doesn't show the terminal any more.",
    );
    Ok(Json(json!({ "taken": taken.ok_or(gone)? })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_of_terminals_has_a_limit() {
        let terminal = |id: &str, folder: &str| v1::Terminal {
            id: id.into(),
            number: 1,
            folder: folder.into(),
            idle_seconds: 0,
        };
        let id = Uuid::from_u128(1).to_string();
        let mut terminals = vec![
            terminal("something else", "/"),
            terminal(&id, "/work/\u{202e}shop"),
            terminal(&id, &"x".repeat(100_000)),
        ];
        let few = listed(v1::Terminals {
            terminals: terminals.clone(),
            ..Default::default()
        });
        assert_eq!(few.len(), 2);
        assert_eq!(
            (&few[0].id, few[0].folder.as_str()),
            (&id, "/work/[U+202E]shop")
        );
        assert_eq!(few[1].folder.len(), LONGEST_FOLDER);

        terminals.extend(vec![terminal(&id, "/"); 1000]);
        let many = listed(v1::Terminals {
            terminals,
            ..Default::default()
        });
        assert_eq!(many.len(), MOST_LISTED);
    }
}
