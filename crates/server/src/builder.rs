//! Has the agent daemon built and tried with another version of OpenCode, by a container beside the
//! server. See ADR 0062.
//!
//! That container has no network and runs code of other people, so nothing that it says counts by
//! itself. It only asks, at a socket that nobody else has. This hands out packages after
//! [`crate::packages`] has checked them, and takes the finished program before anything of the new
//! version runs. What the container says after that can only be a wrong result, never another program.
//!
//! One connection stays open for as long as the container lives. It brings the job, and its end is how
//! each side notices that the other one is gone. The container ends after each job, and Docker starts
//! it again without anything of the last one. What was tried could stay for a moment longer and
//! pretend to be the next container. So until that connection is gone, no other one counts.

#[cfg(test)]
mod tests;

use std::{
    convert::Infallible,
    fmt, fs,
    future::pending,
    io::ErrorKind,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, bail, ensure};
use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{self, Request},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use futures_util::{StreamExt, TryStreamExt, stream};
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{json, value::RawValue};
use tokio::{
    net::UnixListener,
    sync::{Semaphore, mpsc, oneshot, watch},
    task::{JoinSet, spawn_blocking},
    time::{Instant, sleep, timeout, timeout_at},
};
use uuid::Uuid;

use crate::{
    packages::{self, Approved, Kind, Origin, Problem, Registry, Told, Version},
    programs::{LARGEST_PACKED, Label, Program},
};

/// Of what both say to each other. `agent/builder.mjs` has it too, and both change together.
const VERSION: u32 = 1;
const JOB: &str = "swarm-job";

/// The container starts anew after each job.
const STARTS_WITHIN: Duration = Duration::from_secs(10);
/// For all parts together. Without problems, they take about five minutes.
const LONGEST: Duration = Duration::from_secs(60 * 60);
/// For anything that the container sends, and until it has asked for something.
const LONGEST_REQUEST: Duration = Duration::from_secs(60);
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// After this, a container that was told to end probably never does.
const ENDS_WITHIN: Duration = Duration::from_secs(30);
const OVER: Bytes = Bytes::from_static(b"{\"over\":true}\n");
/// npm opens 15.
const MOST_CONNECTIONS: usize = 64;
const MOST_AT_ONCE: usize = 8;
const LARGEST_LOCK: usize = 4 * 1024 * 1024;
/// For everything else besides the program.
const LARGEST_MESSAGE: usize = 256 * 1024;

const TOO_LONG: &str = "It took longer than an hour, so the server stopped it.";
/// Also if its memory ran out, because the container ends then and says nothing about the version.
const GONE: &str = "What builds it stopped in the middle. If that happens again, it needs more \
    memory: a higher setting SWARM_BUILDER_MEMORY, or more in the server's computer.";
const NOT_BUILT: &str =
    "What came out isn't an agent program for these hosts. The server's log says more.";

/// What is tried, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Part {
    Packages,
    Fits,
    Basics,
    Sandbox,
    Claude,
    Chatgpt,
    Back,
}

impl Part {
    pub const ALL: [Self; 7] = [
        Self::Packages,
        Self::Fits,
        Self::Basics,
        Self::Sandbox,
        Self::Claude,
        Self::Chatgpt,
        Self::Back,
    ];

    /// People may use a version in which only these don't work.
    pub fn is_about_plans(self) -> bool {
        matches!(self, Self::Claude | Self::Chatgpt)
    }

    /// Why a version can't be used after this.
    fn problem(self) -> &'static str {
        match self {
            Self::Packages => "Its packages can't be put together.",
            Self::Fits => "The swarm's agent daemon can't be built with it.",
            Self::Basics => {
                "Agents don't work with it at all: they have to answer, ask before a command, stop, \
                 and go on with a session."
            }
            Self::Sandbox => "Agents don't work with sandboxes, keys and subagents in it.",
            Self::Claude => "Agents with a Claude plan don't work with it.",
            Self::Chatgpt => "Agents with a ChatGPT plan don't work with it.",
            Self::Back => "Agents can't go back from it with all of their conversations.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PartIs {
    /// In a result, this means that it was never tried.
    Waiting,
    Running,
    Passed,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartState {
    pub part: Part,
    pub state: PartIs,
}

/// Whether a version can be tried now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// The container isn't there, is just starting, or hasn't ended after the last job.
    Missing,
    /// It is from another version of the swarm.
    Unfitting,
    Ready,
    Working,
}

/// Why none was started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotStarted {
    Missing,
    Unfitting,
    Working,
    OnlyReleases,
}

impl fmt::Display for NotStarted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => {
                "What builds it isn't ready beside the server. Run oc-swarm server there, or ./deploy/start in a \
                 copy of the source, and try again. \
                 If that doesn't help, restart the container \"builder\"."
            }
            Self::Unfitting => {
                "What builds it is from another version of the swarm. Run oc-swarm server there, or \
                 ./deploy/start in a copy of the source, and try again."
            }
            Self::Working => "Another version is being built. Wait for that, or stop it.",
            Self::OnlyReleases => "Only releases of OpenCode can be tried, such as 2.7.0.",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Progress {
    pub build: Uuid,
    pub version: Version,
    pub parts: Vec<PartState>,
}

/// How it ended.
#[derive(Debug)]
pub struct Ended {
    pub version: Version,
    pub parts: Vec<PartState>,
    pub outcome: Outcome,
}

#[derive(Debug)]
pub enum Outcome {
    Passed(Program),
    /// Everything but plans works. People may use it after a warning that names these parts.
    OnlyPlansFailed(Program),
    /// Nobody may use it.
    Refused {
        reason: String,
    },
    /// It says nothing about this version, and trying again can help.
    Unfinished {
        reason: String,
    },
    Stopped,
}

/// One that runs. It stops if this is dropped, because then nobody would hear how it ended.
pub struct Build {
    pub id: Uuid,
    version: Version,
    until: Instant,
    ended: oneshot::Receiver<Ended>,
    builder: Builder,
}

impl Build {
    pub async fn ended(mut self) -> Ended {
        if let Ok(Ok(ended)) = timeout_at(self.until, &mut self.ended).await {
            return ended;
        }
        self.builder.end(self.id, unfinished(TOO_LONG));
        let ended = (&mut self.ended).await;
        // Whoever takes a job away says how it ended.
        ended.unwrap_or_else(|_| Ended {
            version: self.version.clone(),
            parts: nothing_yet(),
            outcome: unfinished(GONE),
        })
    }
}

impl Drop for Build {
    fn drop(&mut self) {
        self.builder.stop(self.id);
    }
}

fn unfinished(reason: &str) -> Outcome {
    Outcome::Unfinished {
        reason: reason.into(),
    }
}

fn nothing_yet() -> Vec<PartState> {
    let state = PartIs::Waiting;
    Part::ALL.map(|part| PartState { part, state }).into()
}

#[derive(Clone)]
pub struct Builder {
    registry: Registry,
    all: Arc<Mutex<All>>,
    /// Told after each change of what [`Builder::state`] says.
    changed: watch::Sender<()>,
}

#[derive(Default)]
struct All {
    /// The program that came with this server.
    own: Option<Label>,
    /// A container that has nothing to do.
    waiting: Option<Connection>,
    running: Option<Running>,
    /// The connection of a container whose job is over. Until it is gone, code of the version that it
    /// tried may still run, and nothing there can be told apart from the next container.
    leaving: Option<Uuid>,
}

struct Connection {
    id: Uuid,
    fits: bool,
    /// The container is told to end once this is dropped.
    line: mpsc::UnboundedSender<Bytes>,
}

struct Running {
    id: Uuid,
    /// What the container has to name with everything that it says about this job. What it tries
    /// never learns it.
    token: String,
    connection: Connection,
    version: Version,
    parts: Vec<PartState>,
    step: Step,
    packages: Arc<packages::Job>,
    program: Option<Program>,
    /// Why the registry couldn't be asked, the last time that this happened.
    unreachable: Option<String>,
    ended: oneshot::Sender<Ended>,
}

/// How far it is with its packages. This only ever goes on, so what is over can't come back.
#[derive(Clone)]
enum Step {
    /// npm may see which versions there are.
    Choosing,
    /// Its choice is approved, and OpenCode's packages have to prove where they were built.
    Proving(Arc<Approved>),
    /// Only what was approved can be had.
    Fetching(Arc<Approved>),
    /// The program is here. From now on, code of the new version runs there, and gets nothing.
    HandedIn,
}

/// What the container says first.
#[derive(Deserialize)]
struct Hello {
    version: u32,
    /// Of the program in its image, which it goes back to.
    source: String,
}

/// Tells that a container is gone, however its connection ended.
struct Left {
    builder: Builder,
    connection: Uuid,
}

impl Drop for Left {
    fn drop(&mut self) {
        let mut all = self.builder.all();
        all.waiting.take_if(|one| one.id == self.connection);
        let is_it = |one: &&Running| one.connection.id == self.connection;
        if let Some(build) = all.running.as_ref().filter(is_it).map(|one| one.id) {
            tracing::warn!("the container that builds an agent program stopped in the middle");
            all.end(build, unfinished(GONE));
        }
        all.leaving.take_if(|one| *one == self.connection);
        drop(all);
        self.builder.changed.send_replace(());
    }
}

impl All {
    fn end(&mut self, build: Uuid, outcome: Outcome) -> bool {
        let Some(running) = self.running.take_if(|one| one.id == build) else {
            return false;
        };
        self.leaving = Some(running.connection.id);
        let ended = Ended {
            version: running.version,
            parts: running.parts,
            outcome,
        };
        // Nobody waits for it if the build was dropped.
        let _ = running.ended.send(ended);
        true
    }
}

impl Builder {
    pub fn new(registry: Registry) -> Self {
        Self {
            registry,
            all: Arc::default(),
            changed: watch::Sender::new(()),
        }
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn state(&self) -> State {
        let all = self.all();
        match (&all.running, &all.waiting) {
            (Some(_), _) => State::Working,
            (None, None) => State::Missing,
            (None, Some(one)) if one.fits => State::Ready,
            (None, Some(_)) => State::Unfitting,
        }
    }

    pub fn progress(&self) -> Option<Progress> {
        let all = self.all();
        all.running.as_ref().map(|running| Progress {
            build: running.id,
            version: running.version.clone(),
            parts: running.parts.clone(),
        })
    }

    /// Builds and tries this version. One at a time.
    pub async fn start(&self, version: &Version) -> Result<Build, NotStarted> {
        if version.kind() != Kind::Release {
            return Err(NotStarted::OnlyReleases);
        }
        let mut changed = self.changed.subscribe();
        let is_there = changed.wait_for(|()| self.state() != State::Missing);
        // If it never comes, what follows says so.
        let _ = timeout(STARTS_WITHIN, is_there).await;
        let mut all = self.all();
        if all.running.is_some() {
            return Err(NotStarted::Working);
        }
        let Some(connection) = all.waiting.take_if(|one| one.fits) else {
            return Err(match all.waiting {
                Some(_) => NotStarted::Unfitting,
                None => NotStarted::Missing,
            });
        };
        let (id, token) = (Uuid::new_v4(), Uuid::new_v4().to_string());
        let job = json!({ "token": token, "openCode": version.number() });
        if connection.line.send(format!("{job}\n").into()).is_err() {
            return Err(NotStarted::Missing);
        }
        let (tell, ended) = oneshot::channel();
        all.running = Some(Running {
            id,
            token,
            connection,
            version: version.clone(),
            parts: nothing_yet(),
            step: Step::Choosing,
            packages: Arc::new(self.registry.start()),
            program: None,
            unreachable: None,
            ended: tell,
        });
        drop(all);
        self.changed.send_replace(());
        tracing::info!(version = version.number(), "building an agent program");
        Ok(Build {
            id,
            version: version.clone(),
            until: Instant::now() + LONGEST,
            ended,
            builder: self.clone(),
        })
    }

    /// Returns whether it was still running.
    pub fn stop(&self, build: Uuid) -> bool {
        self.end(build, Outcome::Stopped)
    }

    /// Serves the container for as long as the server runs. `own` is the label of the program that
    /// came with this server.
    pub async fn listen(self, socket: PathBuf, own: Label) -> anyhow::Result<Infallible> {
        self.all().own = Some(own);
        // From before this server started.
        match fs::remove_file(&socket) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                return Err(error).context("can't replace the socket from before");
            }
            _ => {}
        }
        let listener = UnixListener::bind(&socket).context("can't make a socket")?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
        let routes = Router::new()
            .route("/-/job", post(connect))
            .route("/-/job/lock", post(take_lock))
            .route("/-/job/origins", post(take_origins))
            .route("/-/job/program", post(take_program))
            .route("/-/job/parts", post(take_part))
            // npm asks for these.
            .fallback(give_package)
            .with_state(self);
        let places = Arc::new(Semaphore::new(MOST_CONNECTIONS));
        // All of them end with this.
        let mut connections = JoinSet::new();
        loop {
            while connections.try_join_next().is_some() {}
            let place = places.clone().acquire_owned().await?;
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                Err(error) => {
                    tracing::warn!(%error, "can't take a connection of what builds agent programs");
                    sleep(RETRY_AFTER).await;
                    continue;
                }
            };
            let routes = TowerToHyperService::new(routes.clone());
            connections.spawn(async move {
                let _ = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(LONGEST_REQUEST)
                    .serve_connection(TokioIo::new(stream), routes)
                    .await;
                drop(place);
            });
        }
    }

    fn all(&self) -> MutexGuard<'_, All> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self, build: Uuid, outcome: Outcome) -> bool {
        let ended = self.all().end(build, outcome);
        self.changed.send_replace(());
        ended
    }

    /// The build that a request is about. Only the one that runs, and only for who knows its token.
    fn asks_about(&self, headers: &HeaderMap) -> Result<Uuid, StatusCode> {
        let token = headers.get(JOB).ok_or(StatusCode::FORBIDDEN)?;
        let all = self.all();
        let running = all.running.as_ref().ok_or(StatusCode::GONE)?;
        if token.as_bytes() != running.token.as_bytes() {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(running.id)
    }

    /// Looks at a build, or changes it. Nothing means that this isn't its turn.
    fn at<T>(
        &self,
        build: Uuid,
        work: impl FnOnce(&mut Running) -> Option<T>,
    ) -> Result<T, StatusCode> {
        let mut all = self.all();
        let running = all.running.as_mut().filter(|one| one.id == build);
        work(running.ok_or(StatusCode::GONE)?).ok_or(StatusCode::CONFLICT)
    }

    /// Ends the build if a package may not be used, whatever the container makes of the answer.
    fn told<T>(&self, build: Uuid, told: Told<T>) -> Result<T, StatusCode> {
        told.map_err(|problem| match problem {
            Problem::Missing => StatusCode::NOT_FOUND,
            // npm asks again by itself.
            Problem::Unreachable(reason) => {
                let _ = self.at(build, |running| Some(running.unreachable.replace(reason)));
                StatusCode::SERVICE_UNAVAILABLE
            }
            Problem::Refused(reason) => {
                self.end(build, Outcome::Refused { reason });
                StatusCode::FORBIDDEN
            }
        })
    }
}

type Answer<T = Response> = Result<T, StatusCode>;

async fn read(request: Request, largest: usize) -> Answer<Bytes> {
    let body = timeout(LONGEST_REQUEST, to_bytes(request.into_body(), largest)).await;
    body.map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)
}

async fn message<T: DeserializeOwned>(request: Request) -> Answer<T> {
    let body = read(request, LARGEST_MESSAGE).await?;
    serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)
}

/// The answer stays open until the container ends. One line in it brings the job, once there is one,
/// and another one says that it is over.
async fn connect(extract::State(builder): extract::State<Builder>, request: Request) -> Answer {
    let hello: Hello = message(request).await?;
    let (line, lines) = mpsc::unbounded_channel();
    let id = Uuid::new_v4();
    {
        let mut all = builder.all();
        if all.waiting.is_some() || all.running.is_some() || all.leaving.is_some() {
            return Err(StatusCode::CONFLICT);
        }
        let is_same = |own: &Label| hello.version == VERSION && hello.source == own.source;
        let fits = all.own.as_ref().is_some_and(is_same);
        if !fits {
            tracing::warn!("the container that builds agent programs is from another version");
        }
        all.waiting = Some(Connection { id, fits, line });
    }
    builder.changed.send_replace(());
    let left = Left {
        builder,
        connection: id,
    };
    let lines = stream::unfold((Some(lines), left), async |(lines, left)| {
        let Some(mut lines) = lines else {
            sleep(ENDS_WITHIN).await;
            tracing::error!(
                "the container that builds agent programs doesn't end after its job, so nobody can \
                 try another version of OpenCode. Restart the container \"builder\""
            );
            // Only the container ends this, and with it `left`.
            return pending().await;
        };
        Some(match lines.recv().await {
            Some(line) => (Ok::<_, Infallible>(line), (Some(lines), left)),
            None => (Ok(OVER), (None, left)),
        })
    });
    Ok(Body::from_stream(lines).into_response())
}

/// One of OpenCode's packages that has to prove where it was built.
#[derive(Serialize)]
struct ToProve {
    name: String,
    number: String,
    integrity: String,
    statements: Box<RawValue>,
}

/// Takes the lock file that npm wrote. From now on, there is only what that names.
async fn take_lock(extract::State(builder): extract::State<Builder>, request: Request) -> Answer {
    let build = builder.asks_about(request.headers())?;
    let (packages, version) = builder.at(build, |running| {
        let is_choosing = matches!(running.step, Step::Choosing);
        is_choosing.then(|| (running.packages.clone(), running.version.clone()))
    })?;
    let lock = read(request, LARGEST_LOCK).await?;
    let approved = Arc::new(builder.told(build, packages.approve(&lock, &version).await)?);
    let packages = &packages;
    let to_prove = stream::iter(approved.needs_origin())
        .map(|one| async move {
            let statements = packages.statements(&one).await?;
            let packages::Package {
                name,
                number,
                integrity,
            } = one;
            Ok(ToProve {
                name,
                number,
                integrity,
                statements,
            })
        })
        .buffer_unordered(MOST_AT_ONCE);
    let to_prove: Vec<_> = builder.told(build, to_prove.try_collect().await)?;
    builder.at(build, |running| {
        let is_choosing = matches!(running.step, Step::Choosing);
        is_choosing.then(|| running.step = Step::Proving(approved.clone()))
    })?;
    tracing::info!(packages = ?approved.others(), "packages that the swarm wasn't tested with");
    Ok(Json(to_prove).into_response())
}

async fn take_origins(
    extract::State(builder): extract::State<Builder>,
    request: Request,
) -> Answer<StatusCode> {
    let build = builder.asks_about(request.headers())?;
    let origins: Vec<Origin> = message(request).await?;
    let approved = builder.at(build, |running| match &running.step {
        Step::Proving(approved) => Some(approved.clone()),
        _ => None,
    })?;
    builder.told(build, approved.check_origins(&origins))?;
    builder.at(build, |running| {
        let is_proving = matches!(running.step, Step::Proving(_));
        is_proving.then(|| running.step = Step::Fetching(approved))
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// What npm asks for: all versions of a package while it chooses, and then the archives.
async fn give_package(
    extract::State(builder): extract::State<Builder>,
    request: Request,
) -> Answer {
    if request.method() != Method::GET || request.uri().query().is_some() {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let path = request.uri().path().trim_start_matches('/').to_owned();
    let (build, packages, step) = {
        let all = builder.all();
        let running = all.running.as_ref().ok_or(StatusCode::GONE)?;
        (running.id, running.packages.clone(), running.step.clone())
    };
    let (kind, found) = match &step {
        Step::Choosing if !path.contains("/-/") => {
            let name = path.replacen("%2f", "/", 1);
            (packages::SHORT, packages.list(&name).await)
        }
        Step::Fetching(approved) => (
            "application/octet-stream",
            packages.archive(approved, &path).await,
        ),
        _ => return Err(StatusCode::FORBIDDEN),
    };
    let found = builder.told(build, found)?;
    Ok(([(header::CONTENT_TYPE, kind)], found).into_response())
}

/// Takes the program that hosts would get. Only once, and before the new version runs.
async fn take_program(
    extract::State(builder): extract::State<Builder>,
    request: Request,
) -> Answer<StatusCode> {
    let build = builder.asks_about(request.headers())?;
    let version = builder.at(build, |running| {
        (running.is_building()).then(|| running.version.clone())
    })?;
    let packed = read(request, LARGEST_PACKED.try_into().unwrap_or(usize::MAX)).await?;
    let own = builder.all().own.clone();
    let program = spawn_blocking(move || check(packed.into(), &version, own.as_ref())).await;
    let program = match program.map_err(anyhow::Error::from).flatten() {
        Ok(program) => program,
        Err(error) => {
            let error = format!("{error:#}");
            tracing::error!(error, "what was built can't be used");
            builder.end(build, unfinished(NOT_BUILT));
            return Err(StatusCode::FORBIDDEN);
        }
    };
    builder.at(build, |running| {
        running.is_building().then(|| {
            running.step = Step::HandedIn;
            running.program = Some(program);
        })
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether hosts can run it like ours, and it only differs in its OpenCode. It never runs here.
fn check(packed: Vec<u8>, version: &Version, own: Option<&Label>) -> anyhow::Result<Program> {
    let own = own.context("this server has no program of its own")?;
    let program = Program::read(packed)?;
    let label = Label::read(program.label.get()).context("its label makes no sense")?;
    if label.open_code != version.number() {
        bail!("it has OpenCode {}", label.open_code);
    }
    let fits = (label.protocol, label.oldest_worker) == (own.protocol, own.oldest_worker);
    ensure!(fits, "it is for another version of the swarm");
    ensure!(
        label.goes_back_to == [own.open_code.clone()],
        "it goes back to another version than the tested one"
    );
    Ok(program)
}

async fn take_part(
    extract::State(builder): extract::State<Builder>,
    request: Request,
) -> Answer<StatusCode> {
    let build = builder.asks_about(request.headers())?;
    let now: PartState = message(request).await?;
    let outcome = builder.at(build, |running| running.goes_on(now))?;
    if let Some(outcome) = outcome {
        builder.end(build, outcome);
    }
    Ok(StatusCode::NO_CONTENT)
}

impl Running {
    /// While its program is built, from packages that were checked.
    fn is_building(&self) -> bool {
        matches!(self.step, Step::Fetching(_))
            && self.parts[Part::Fits as usize].state == PartIs::Running
    }

    /// Notes what the container says about a part. Nothing if that makes no sense, or else what comes
    /// out if this was the last one.
    fn goes_on(&mut self, now: PartState) -> Option<Option<Outcome>> {
        let is_open = |one: &&mut PartState| matches!(one.state, PartIs::Waiting | PartIs::Running);
        let next = self.parts.iter_mut().find(is_open)?;
        let has_all = match now.part {
            Part::Packages => matches!(self.step, Step::Fetching(_)),
            _ => matches!(self.step, Step::HandedIn),
        };
        let fits = match (next.state, now.state) {
            (PartIs::Waiting, PartIs::Running) | (PartIs::Running, PartIs::Failed) => true,
            (PartIs::Running, PartIs::Passed) => has_all,
            _ => false,
        };
        if next.part != now.part || !fits {
            return None;
        }
        next.state = now.state;
        if now.state == PartIs::Failed && !now.part.is_about_plans() {
            let unreachable = self.unreachable.take();
            return Some(Some(match unreachable {
                Some(reason) if now.part == Part::Packages => Outcome::Unfinished { reason },
                _ => Outcome::Refused {
                    reason: now.part.problem().into(),
                },
            }));
        }
        if now.part != Part::Back || now.state != PartIs::Passed {
            return Some(None);
        }
        let program = self.program.take()?;
        let all_passed = self.parts.iter().all(|one| one.state == PartIs::Passed);
        Some(Some(if all_passed {
            Outcome::Passed(program)
        } else {
            Outcome::OnlyPlansFailed(program)
        }))
    }
}
