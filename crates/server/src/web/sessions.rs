//! Where people talk to agents. Nobody else's sessions exist here.

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Query, State},
    http::{Extensions, StatusCode, request::Parts},
    response::Response,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    App, Problem,
    files::large,
    request::{Body, FromDevice, Ids, PhonesOf},
    sandboxes::as_they_happen,
};
use crate::{
    agent_text::Told,
    agents::Agents,
    bots::{
        Bots,
        owned::{About, Listed, Owned, WrittenFrom},
    },
    comeback,
    devices::Devices,
    identity::SignedIn,
    lasting::{Lasting, until_lost},
    next_model::Choice,
    prompt_files::PromptFiles,
    repositories::Repository,
    sandboxes::Denied,
    session::Session,
    sessions::{
        Answer, Asking, Author, HowToStop, NewPrompt, NewSession, Sessions, Shown, Stopped,
    },
    stops::{Again, StoppedBy},
    without_asking::{How, Read, Warning},
};

const LONGEST_MODEL: usize = 200;
const LONGEST_PROMPT: usize = 100_000;
const LONGEST_REASON: usize = 2_000;
/// Leaves room for characters that take more than one byte.
pub const LONGEST_BODY: usize = 8 * LONGEST_PROMPT;

/// As whom someone uses the session in the path. Every route that is also for the sessions of a person's bots asks for
/// this, and all others only know the person's own.
pub enum Uses {
    /// Their own, or one that they can't find.
    Own(SignedIn),
    /// One of their bot's.
    OfBot(SignedIn, Box<Owned>),
}

#[derive(Deserialize)]
struct OfSession {
    id: Uuid,
}

impl FromRequestParts<App> for Uses {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Problem> {
        let by = SignedIn::from_request_parts(parts, app).await?;
        let path = Path::<OfSession>::from_request_parts(parts, app).await;
        let Path(OfSession { id }) = path.map_err(|_| Problem::NOT_FOUND)?;
        if !may_use_bots(&parts.extensions, &app.devices, &by).await? {
            return Ok(Self::Own(by));
        }
        Ok(match app.bots.session_of(&by, id).await? {
            Some(owned) => Self::OfBot(by, Box::new(owned)),
            None => Self::Own(by),
        })
    }
}

/// Whether this browser or device can use the sessions of its person's bots. Phones can't, because the app has no way
/// to say that others read what someone writes there.
pub async fn may_use_bots(
    from: &Extensions,
    devices: &Devices,
    by: &SignedIn,
) -> sqlx::Result<bool> {
    if from.get::<PhonesOf>().is_some() {
        return Ok(false);
    }
    match from.get::<FromDevice>() {
        Some(_) => devices.may_use_bots(by).await,
        None => Ok(true),
    }
}

pub fn router() -> Router<App> {
    Router::new()
        .route("/sessions", get(list).post(create))
        .route("/sessions/missing", get(missing))
        .route("/bots/sessions", get(of_bots))
        .route("/sessions/{id}", get(show).delete(delete))
        .route("/sessions/{id}/prompts", post(prompt))
        .route("/sessions/{id}/ai-connection", post(choose_connection))
        .route("/sessions/{id}/questions/{question}", post(answer))
        .route("/sessions/{id}/clone", post(clone_again))
        .route("/sessions/{id}/stop", post(stop))
        .route("/sessions/{id}/changes", post(changes))
        .route("/sessions/{id}/entries", get(follow))
        .route("/sessions/{id}/told", get(told))
        .route("/sessions/{id}/without-asking", post(work_without_asking))
        .layer(DefaultBodyLimit::max(LONGEST_BODY))
}

pub async fn list(
    State(sessions): State<Sessions>,
    by: SignedIn,
) -> Result<Json<Vec<Session>>, Problem> {
    Ok(Json(sessions.list(&by).await?))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfBots {
    /// Whether this browser or device can use them. A device from before has to be approved again.
    may_use: bool,
    /// Whether the person has any bot, so that nobody else is asked to approve anything.
    has_bots: bool,
    sessions: Vec<Listed>,
}

#[derive(Deserialize)]
pub struct OfWhich {
    bot: Option<Uuid>,
}

/// The sessions of the person's bots, or of one. Apart from their own, so that older devices don't take them for those.
pub async fn of_bots(
    State(bots): State<Bots>,
    State(devices): State<Devices>,
    by: SignedIn,
    Query(OfWhich { bot }): Query<OfWhich>,
    device: Option<Extension<FromDevice>>,
) -> Result<Json<OfBots>, Problem> {
    let may_use = match device {
        Some(_) => devices.may_use_bots(&by).await?,
        None => true,
    };
    let sessions = match may_use {
        true => bots.sessions_of_all(&by, bot).await?,
        false => Vec::new(),
    };
    Ok(Json(OfBots {
        may_use,
        has_bots: bots.has_some(&by).await?,
        sessions,
    }))
}

/// Why some may still be missing after a restore.
async fn missing(
    State(sessions): State<Sessions>,
    by: SignedIn,
) -> Result<Json<Vec<String>>, Problem> {
    let hosts = &sessions.sandboxes.hosts;
    Ok(Json(
        comeback::missing(&sessions.pool, hosts, by.user_id).await?,
    ))
}

/// Small, because devices ask often.
pub async fn asking(
    State(sessions): State<Sessions>,
    by: SignedIn,
) -> Result<Json<Vec<Asking>>, Problem> {
    Ok(Json(sessions.asking(&by).await?))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    #[serde(flatten)]
    session: Shown,
    /// Why the last file that the person sent from their phone isn't here, if it isn't.
    phone_file: Option<String>,
    /// For closing that.
    phone_file_id: Option<Uuid>,
    /// If it is one of their bot's. Then others read what they write.
    #[serde(skip_serializing_if = "Option::is_none")]
    bot: Option<About>,
}

pub async fn show(
    State(app): State<App>,
    uses: Uses,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Opened>, Problem> {
    let by = match uses {
        Uses::Own(by) => by,
        Uses::OfBot(_, owned) => {
            let session = app.sessions.get(&owned.user, id).await?;
            return Ok(Json(Opened {
                session: session.ok_or(Problem::NOT_FOUND)?,
                phone_file: None,
                phone_file_id: None,
                bot: Some(owned.about),
            }));
        }
    };
    let session = app.sessions.get(&by, id).await?;
    let session = session.ok_or(Problem::NOT_FOUND)?;
    let note = match &app.phones {
        Some(phones) => {
            let machine = session.machine();
            phones.file_not_taken(by.user_id, id, machine).await?
        }
        None => None,
    };
    let (phone_file_id, phone_file) = note.map(|note| (note.id, note.why)).unzip();
    Ok(Json(Opened {
        session,
        phone_file,
        phone_file_id,
        bot: None,
    }))
}

/// What its agent knows about where it works.
async fn told(
    State(agents): State<Agents>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Json<Told>, Problem> {
    let told = agents.texts().told(&by, id).await?;
    Ok(Json(told.ok_or(Problem::NOT_FOUND)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct New {
    machine_id: Uuid,
    /// A personal sandbox to share, or nothing for a new one, as devices always mean it that
    /// don't know this.
    sandbox_id: Option<Uuid>,
    /// Lets a new sandbox use the person's own Git connection. Only for browsers.
    git_connection_id: Option<Uuid>,
    /// Which of their accounts at GitHub it works with. This opens no sandbox to it.
    git_account_id: Option<Uuid>,
    ai_connection_id: Uuid,
    model: String,
    text: String,
    /// Those that were sent before, in this order.
    #[serde(default)]
    files: Vec<Uuid>,
    /// What the device calls this prompt, so that sending it again does nothing.
    prompt_id: Option<Uuid>,
    /// Both may be empty.
    #[serde(default)]
    repository: String,
    #[serde(default)]
    branch: String,
    /// Its ID in OpenCode Mobile, for one that begins on a phone.
    app_session: Option<String>,
    /// What the person chose for this one. Without it, it works as they want it for all new ones.
    without_asking: Option<bool>,
    /// What they have just read about that.
    #[serde(default)]
    read: Vec<Read>,
}

/// In the app, IDs of sessions are never longer.
const LONGEST_APP_SESSION: usize = 200;

#[derive(Serialize)]
#[serde(untagged)]
pub enum Added {
    Started {
        id: Uuid,
    },
    /// The person has to read this first, so nothing has started. Only for those who chose that an agent
    /// works without asking.
    Unread {
        unread: Vec<Warning>,
    },
}

pub async fn create(
    State(sessions): State<Sessions>,
    State(files): State<PromptFiles>,
    State(devices): State<Devices>,
    by: SignedIn,
    device: Option<Extension<FromDevice>>,
    phone: Option<Extension<PhonesOf>>,
    Body(new): Body<New>,
) -> Result<Json<Added>, Problem> {
    let how = match new.without_asking {
        None => How::AsUsual,
        Some(false) => How::AsksFirst,
        // The app has no way to show what it means, or to turn it back.
        Some(true) if phone.is_some() => {
            return Err(Problem::mistake("Choose this on the web page instead."));
        }
        Some(true) => How::WithoutAsking(new.read),
    };
    if device.is_some() && new.git_connection_id.is_some() {
        return Err(Problem::mistake("Choose this on the web page instead."));
    }
    let may_use_github = devices.may_use_github(&by).await?;
    if new.git_account_id.is_some() && !may_use_github {
        return Err(Problem::APPROVE_FOR_GITHUB);
    }
    let new = NewSession {
        machine: new.machine_id,
        sandbox: new.sandbox_id,
        git_connection: new.git_connection_id,
        git_account: new.git_account_id,
        may_use_github,
        ai_connection: new.ai_connection_id,
        model: model(&new.model)?,
        prompt: NewPrompt {
            id: new.prompt_id,
            text: checked(new.text)?,
            files: new.files,
            author: Author::Owner,
        },
        repository: Repository::parse(&new.repository, &new.branch).map_err(Problem::mistake)?,
        task: None,
        app_session: new
            .app_session
            .filter(|id| id.starts_with("ses_") && id.len() <= LONGEST_APP_SESSION),
        how,
    };
    let created = sessions.create(&by, &new).await?;
    if created.is_err() {
        files.keep_shorter(&by, &new.prompt.files).await?;
    }
    Ok(Json(match created {
        Err(Denied::Unread(unread)) => Added::Unread { unread },
        created => Added::Started { id: created? },
    }))
}

pub fn model(name: &str) -> Result<String, Problem> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Problem::mistake("Choose a model."));
    }
    if name.len() > LONGEST_MODEL || !name.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Problem::mistake("That isn't the name of a model."));
    }
    Ok(name.into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewConnection {
    ai_connection_id: Uuid,
    model: String,
    /// How many choices the device saw.
    choices: Option<i32>,
}

/// Has a session go on with another model. Only devices can do that at any time. Browsers, and
/// devices that don't know this yet, only replace an AI connection that can't be used any more.
pub async fn choose_connection(
    State(sessions): State<Sessions>,
    by: SignedIn,
    device: Option<Extension<FromDevice>>,
    Ids(id): Ids<Uuid>,
    Body(new): Body<NewConnection>,
) -> Result<StatusCode, Problem> {
    let model = model(&new.model)?;
    let chosen = Choice {
        connection: new.ai_connection_id,
        model: &model,
    };
    let seen = new.choices.filter(|_| device.is_some());
    sessions.choose_connection(&by, id, chosen, seen).await??;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    text: String,
    /// Both as in a new session.
    #[serde(default)]
    files: Vec<Uuid>,
    id: Option<Uuid>,
    /// Whether the local agent wrote it, and not the person. A plan only allows so many.
    #[serde(default)]
    by_agent: bool,
}

pub async fn prompt(
    State(sessions): State<Sessions>,
    State(files): State<PromptFiles>,
    State(bots): State<Bots>,
    uses: Uses,
    device: Option<Extension<FromDevice>>,
    Ids(id): Ids<Uuid>,
    Body(prompt): Body<Prompt>,
) -> Result<StatusCode, Problem> {
    let by = match uses {
        Uses::Own(by) => by,
        // Only the person themselves, because it shows as theirs.
        Uses::OfBot(..) if prompt.by_agent => return Err(Problem::NOT_FOUND),
        Uses::OfBot(by, owned) => {
            files.keep_shorter(&by, &prompt.files).await?;
            if !prompt.files.is_empty() {
                return Err(Problem::mistake(
                    "The thread couldn't see these files. Send them there instead.",
                ));
            }
            let from = match device {
                Some(_) => WrittenFrom::OpenCode,
                None => WrittenFrom::Browser,
            };
            let text = checked(prompt.text)?;
            bots.write(&owned, prompt.id, &text, from).await??;
            return Ok(StatusCode::NO_CONTENT);
        }
    };
    let prompt = NewPrompt {
        id: prompt.id,
        text: checked(prompt.text)?,
        files: prompt.files,
        author: match prompt.by_agent {
            true => Author::LocalAgent,
            false => Author::Owner,
        },
    };
    let sent = sessions.prompt(&by, id, &prompt).await?;
    if sent.is_err() {
        files.keep_shorter(&by, &prompt.files).await?;
    }
    sent?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Arrived {
    session_id: Uuid,
    /// The ID that the prompt has in the conversation. Unknown for one from before 0054.
    entry_id: Option<String>,
}

/// Tells a device whether a prompt arrived, after it lost the connection while sending it, and
/// where it is in the conversation.
pub async fn arrived(
    State(sessions): State<Sessions>,
    State(devices): State<Devices>,
    State(bots): State<Bots>,
    by: SignedIn,
    phone: Option<Extension<PhonesOf>>,
    Ids(prompt): Ids<Uuid>,
) -> Result<Json<Arrived>, Problem> {
    let arrived = match sessions.arrived(&by, prompt).await? {
        None if phone.is_none() && devices.may_use_bots(&by).await? => {
            bots.arrived(&by, prompt).await?
        }
        arrived => arrived,
    };
    let (session_id, entry_id) = arrived.ok_or(Problem::NOT_FOUND)?;
    Ok(Json(Arrived {
        session_id,
        entry_id,
    }))
}

fn checked(text: String) -> Result<String, Problem> {
    if text.trim().is_empty() || text.contains('\0') {
        return Err(Problem::mistake("Enter a prompt."));
    }
    if text.chars().count() > LONGEST_PROMPT {
        return Err(Problem::mistake("That prompt is too long."));
    }
    Ok(text)
}

#[derive(Deserialize)]
pub struct NewAnswer {
    answer: Answer,
    /// Why it was refused. The agent sees it and goes on, but stops without one.
    #[serde(default)]
    reason: String,
}

pub async fn answer(
    State(sessions): State<Sessions>,
    State(bots): State<Bots>,
    uses: Uses,
    Ids((id, question)): Ids<(Uuid, String)>,
    Body(new): Body<NewAnswer>,
) -> Result<StatusCode, Problem> {
    if question.contains('\0') {
        return Err(Problem::NOT_FOUND);
    }
    let reason = match new.answer {
        Answer::Refuse => new.reason.trim(),
        _ => "",
    };
    if reason.chars().count() > LONGEST_REASON || reason.contains('\0') {
        return Err(Problem::mistake("That reason is too long."));
    }
    match uses {
        Uses::Own(by) => {
            let answered = sessions.answer(&by, id, &question, new.answer, reason);
            answered.await??;
        }
        Uses::OfBot(_, owned) => {
            let answered = bots.answer_for(&owned, &question, new.answer, reason);
            answered.await??;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HowToWork {
    pub without_asking: bool,
    /// What the person has just read about that.
    #[serde(default)]
    pub read: Vec<Read>,
}

#[derive(Serialize)]
pub struct Unread {
    /// They have to read this first, so nothing has changed. Otherwise it is empty.
    pub unread: Vec<Warning>,
}

/// Has an agent work without asking, or ask first again. No local agent may do that for its person, so
/// the plugin has no tool for it.
pub async fn work_without_asking(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
    Body(how): Body<HowToWork>,
) -> Result<Json<Unread>, Problem> {
    let chosen = sessions.work_without_asking(&by, id, how.without_asking, &how.read);
    Ok(Json(Unread {
        unread: chosen.await??,
    }))
}

pub async fn clone_again(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    sessions.clone_again(&by, id).await??;
    Ok(StatusCode::NO_CONTENT)
}

/// Who ends something.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Who {
    /// Whether the local agent does it, and not the person.
    #[serde(default)]
    pub by_agent: bool,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stop {
    /// As in [`Who`].
    by_agent: bool,
    /// The ID of the prompt that the device sent last, which may still be on its way. Older
    /// plugins don't say.
    last_prompt: Option<Uuid>,
    /// Only if it tries once more, because it doesn't know whether the first time arrived.
    if_nothing_after: Option<NothingAfter>,
}

/// As in [`Again`].
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NothingAfter {
    seen: i64,
    prompts: Vec<Uuid>,
}

pub async fn stop(
    State(sessions): State<Sessions>,
    State(bots): State<Bots>,
    uses: Uses,
    Ids(id): Ids<Uuid>,
    stop: Option<Body<Stop>>,
) -> Result<Json<Value>, Problem> {
    let stop = stop.map(|Body(stop)| stop).unwrap_or_default();
    let last = stop.last_prompt;
    let again = stop
        .if_nothing_after
        .map(|NothingAfter { seen, prompts }| Again { seen, prompts });
    let by = match uses {
        Uses::Own(by) => by,
        Uses::OfBot(..) if stop.by_agent => return Err(Problem::NOT_FOUND),
        Uses::OfBot(_, owned) => {
            let stopped = bots.stop_as_owner(&owned, last, again).await??;
            return Ok(describe_stop(stopped));
        }
    };
    let who = match stop.by_agent {
        true => StoppedBy::Agent,
        false => StoppedBy::Owner,
    };
    let stop = HowToStop {
        last,
        again,
        ..HowToStop::by(who)
    };
    Ok(describe_stop(sessions.stop(&by, id, stop).await??))
}

fn describe_stop(stopped: Stopped) -> Json<Value> {
    Json(match stopped {
        // Commands in the background, also those that nobody waits for.
        Stopped::Now { ends } => json!({ "ends": ends, "late": false }),
        Stopped::Late => json!({ "ends": null, "late": true }),
    })
}

/// Stops a session that a device is just creating, and doesn't have the ID of yet.
pub async fn stop_first(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(prompt): Ids<Uuid>,
) -> Result<Json<Value>, Problem> {
    Ok(describe_stop(sessions.stop_first(&by, prompt).await??))
}

async fn delete(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<StatusCode, Problem> {
    if sessions.delete(&by, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::NOT_FOUND)
    }
}

/// Not a `GET`, because it may start the agent daemon.
pub async fn changes(
    State(sessions): State<Sessions>,
    by: SignedIn,
    Ids(id): Ids<Uuid>,
) -> Result<Response, Problem> {
    let (changes, places) = sessions.changes(&by, id).await??;
    large(&changes, places)
}

#[derive(Deserialize)]
pub struct Position {
    /// The number of the last entry that the page has.
    #[serde(default)]
    after: i64,
}

/// Answers with one line of JSON for each entry, and keeps going as more happens.
pub async fn follow(
    State(sessions): State<Sessions>,
    State(lasting): State<Lasting>,
    State(bots): State<Bots>,
    uses: Uses,
    Ids(id): Ids<Uuid>,
    Query(position): Query<Position>,
) -> Result<Response, Problem> {
    let (by, lines, is_own) = match uses {
        Uses::Own(by) => {
            let lines = sessions.follow(&by, id, position.after).await?;
            (by, lines, true)
        }
        Uses::OfBot(by, owned) => {
            let lines = sessions.follow(&owned.user, id, position.after).await?;
            (by, lines, false)
        }
    };
    let lines = lines.ok_or(Problem::NOT_FOUND)?;
    let ends = async move {
        if is_own {
            lasting.signed_out(by).await;
        } else {
            tokio::select! {
                () = lasting.signed_out(by.clone()) => {}
                () = bots.session_lost(by.clone(), id) => {}
            }
        }
        None
    };
    Ok(as_they_happen(until_lost(lines, ends)))
}
