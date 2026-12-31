//! Runs agent daemons. Each has a container like a sandbox, or an account of its own on a Mac. But its
//! program is ours, and it can also reach the sandboxes of the same person.

pub mod copy;

use std::{
    collections::HashMap, future::pending, path::PathBuf, pin::pin, sync::Arc, time::Duration,
};

use anyhow::{Context, anyhow};
use swarm_protocol::{
    AGENT_PORT,
    streams::{self, Stream},
    v1::{
        ClaudeAccount, ClaudeSignIn, Connect, End, EndTerminals, FilePart, HelperReply,
        HelperRequest, Remove, Run, StartClaudeSignIn, StartTerminal, WriteFile, claude_sign_in,
        end_terminals::Which, helper_reply::Body, helper_request,
    },
};
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    time::{Instant, sleep, timeout},
};

use crate::{
    backend::{Folders, OwnNode, System, clean_problem},
    claude::{Checked, Claude},
    links::{Links, NOT_RUNNING},
    programs::{self, AgentPrograms, Next, Sum, Watching},
};

/// Anything with a recent Node would do.
pub const IMAGE: &str = "docker.io/library/node:24-alpine";
/// For the name of a sandbox, as an agent daemon asks for it.
pub const SUFFIX: &str = ".sandbox";

const FILE: &str = "agent-daemon.mjs";
/// These are in the daemon's home folder, see [`folders_of`].
const PLACE: &str = ".swarm-daemon.mjs";
/// Where the daemon expects Claude Code. The program comes last, because it looks for that.
const CLAUDE_PACKAGE: &str = ".swarm-claude/sdk.mjs";
const CLAUDE_PROGRAM: &str = ".swarm-claude/claude";
/// Where there is no image that has it.
const NODE: &str = ".swarm-node/node";
/// Everything that a daemon starts belongs to this, so that nothing outlives it.
const GROUP: &str = "daemon";
/// Where a daemon finds the certificate of what stands in for AI services in tests.
#[cfg(debug_assertions)]
const STAND_IN: &str = ".stand-in.pem";
/// Counts the processes in a container that Linux ended because memory ran out.
const MEMORY_EVENTS: &str = "/sys/fs/cgroup/memory.events";
/// What Node says before it ends because its own part of the memory is full.
const NODE_IS_FULL: &str = "JavaScript heap out of memory";
/// How a program ends that Linux killed.
const KILLED: i32 = 128 + 9;
/// How long signing in to Claude waits for its person, in seconds.
const SIGN_IN_WAITS: u32 = 15 * 60;
const PART: usize = 256 * 1024;
/// By a small command, in bytes.
const LONGEST_SAID: usize = 64 * 1024;
const NEVER_READY: &str = "It ended before it was ready.";
const NOT_READY_YET: &str = "It wasn't ready yet when this host went back.";
const NEVER_ANSWERED: &str = "It started, but never answered.";
const NOT_TRIED: &str = "This host couldn't try that. The worker's log says why.";
const TOO_OLD: &str = "This machine is too old for that.";
const RETRY_AFTER: Duration = Duration::from_secs(5);
/// If no program can run for a daemon. Another wish of the server ends it, such as another try. A host
/// that refuses the server's programs hears no wishes, so there only a new start of the worker does.
const STUCK_PAUSE: Duration = Duration::from_secs(60 * 60);
/// How long a new program may take until it answers. Its check had as long for the same files.
const LONGEST_START: Duration = copy::LONGEST;
const FIRST_ANSWER: Duration = Duration::from_secs(10);
const LOOK_AGAIN_AFTER: Duration = Duration::from_millis(200);
/// Includes the time a daemon takes to start.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(40);
/// Longer than a daemon waits for OpenAI to renew a login, which is 30 seconds. Without virtual
/// machines, it also has to fit into the 90 seconds that systemd gives a worker to end.
const LONGEST_END: Duration = Duration::from_secs(40);

/// Where to find the daemon's program.
#[derive(Clone)]
pub struct Program {
    pub folders: Vec<PathBuf>,
    pub claude: Arc<Claude>,
    /// Those that the server sends, and which daemon runs which of them.
    pub sent: Arc<AgentPrograms>,
}

/// The program that came with the worker.
pub fn find(folders: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let mut paths = folders.iter().map(|folder| folder.join(FILE));
    let path = paths.find(|path| path.exists());
    path.with_context(|| format!("can't find {FILE}. Set SWARM_HELPER_DIR to its folder"))
}

/// Keeps a daemon running until dropped, with the program that it should have.
pub async fn keep_running(links: Arc<Links>, id: String, program: Program) {
    let mut last = Last {
        out_of_memory: false,
        never_ready: None,
        pause: RETRY_AFTER,
    };
    program.sent.hear_wishes().await;
    loop {
        let mut wishes = program.sent.watch(&id);
        let reason = match run(&links, &id, &program, &mut wishes, &mut last).await {
            Ok(Ended::ForAnother) => continue,
            Ok(Ended::ByItself(code)) => format!("exit {code}"),
            Ok(Ended::Silent) => NEVER_ANSWERED.into(),
            Err(error) => format!("{error:#}"),
        };
        let out_of_memory = last.out_of_memory;
        tracing::warn!(
            agent = id,
            reason,
            out_of_memory,
            "an agent daemon ended, starting it again"
        );
        let pause = match last.never_ready.is_some() || program.sent.refuses(&id) {
            true if !program.sent.is_unanswered(&id) => last.pause,
            _ => RETRY_AFTER,
        };
        tokio::select! {
            () = sleep(pause) => {}
            // An administrator wants another try, or something else. So this one doesn't go back by
            // itself first.
            () = wishes.changed() => {
                last.never_ready = None;
                last.pause = RETRY_AFTER;
            }
        }
    }
}

/// How the last daemon ended.
struct Last {
    /// The next one tells whoever lost their work.
    out_of_memory: bool,
    /// Why it was never ready since it changed, in words for administrators.
    never_ready: Option<&'static str>,
    /// How long to wait if no program can run for it. Each try takes a copy of its files.
    pause: Duration,
}

enum Ended {
    ByItself(i32),
    /// It has to change to another program.
    ForAnother,
    /// It never answered since it changed.
    Silent,
}

/// Call this before stopping a daemon on purpose, while it is still connected. It then has saved
/// its logins, and doesn't renew them any more. OpenAI ends the old login with each renewal, so
/// one that stops in the middle of that would lose it.
pub async fn end(links: &Arc<Links>, id: &str) {
    let ended = timeout(LONGEST_END, ask_to_end(links, id)).await;
    if let Err(error) = ended.unwrap_or_else(|late| Err(late.into())) {
        let reason = format!("{error:#}");
        tracing::warn!(
            agent = id,
            reason,
            "can't say whether an agent daemon saved its logins"
        );
    }
}

async fn ask_to_end(links: &Arc<Links>, id: &str) -> anyhow::Result<()> {
    let mut stream = open(links, id).await?;
    let request =
        "POST /end HTTP/1.1\r\nHost: agent\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;
    let mut answer = String::new();
    stream.take(1024).read_to_string(&mut answer).await?;
    let status = answer.lines().next().unwrap_or_default();
    anyhow::ensure!(status.contains(" 204 "), "it answered with {status:?}");
    Ok(())
}

async fn run(
    links: &Arc<Links>,
    id: &str,
    program: &Program,
    wishes: &mut Watching,
    last: &mut Last,
) -> anyhow::Result<Ended> {
    let folders = &folders_of(links, id).map_err(anyhow::Error::msg)?;
    // An earlier daemon may have ended without ending what it started, and an earlier worker in the
    // middle of a check.
    copy::remove(links, id).await?;
    let memory_mb = add_node(links, id, folders).await?;
    let (before, next) = (program.sent.before(id), program.sent.next(id));
    let never_ready = last.never_ready.take();
    // Also if the server wants the one from before again. A host that refuses the new one has to
    // say that its own didn't work.
    let before = before.filter(|before| match next {
        Some(next) => next.program == *before && !program.sent.refuses(id),
        None => never_ready.is_some(),
    });
    // Then nothing can run if this doesn't work.
    let is_last = before.is_some() || program.sent.refuses(id);
    let runs = match (before, next) {
        (Some(before), _) => {
            let why = never_ready.unwrap_or(NOT_READY_YET);
            go_back(links, id, program, before, why).await
        }
        (None, Some(next)) => change(links, id, program, next).await,
        (None, None) => Ok(true),
    };
    last.pause = match runs {
        Ok(false) if is_last => STUCK_PAUSE,
        Ok(_) => RETRY_AFTER,
        Err(error) => {
            let reason = format!("{error:#}");
            tracing::warn!(agent = id, reason, "can't try another program now");
            if let Some(next) = next.filter(|_| program.sent.refuses(id)) {
                // Nothing runs until that works, so somebody has to hear of it.
                program.sent.failed(id, next, NOT_TRIED.into()).await;
            }
            (last.pause * 2).min(STUCK_PAUSE)
        }
    };
    // Every time, because this worker may be newer than what is there.
    let contents = read(program, program.sent.of(id)).await?;
    write(links, id, &folders.at_home(PLACE), contents.as_slice()).await?;
    drop(contents);
    let before = killed_for_memory(links, id, folders).await?;
    let told = std::mem::take(&mut last.out_of_memory);
    let mut daemon = pin!(run_daemon(links, id, folders, told, memory_mb));
    // Meanwhile, since only some sessions need it.
    let with_claude = async {
        add_claude(links, id, folders, &program.claude).await;
        pending().await
    };
    let another = async {
        // Before anything ends for it.
        while let Err(error) = read(program, wishes.next().await.program).await {
            let reason = format!("{error:#}");
            tracing::warn!(agent = id, reason, "can't change its program now");
        }
    };
    let ended = tokio::select! {
        ended = &mut daemon => ended,
        () = with_claude => unreachable!("it never ends"),
        () = is_silent(links, id, program) => {
            end_all(links, id).await?;
            last.never_ready = Some(NEVER_ANSWERED);
            return Ok(Ended::Silent);
        }
        () = another => {
            // It still has to be heard while it ends.
            tokio::select! {
                _ = &mut daemon => {}
                () = end(links, id) => {}
            }
            return Ok(Ended::ForAnother);
        }
    };
    last.out_of_memory = match ended {
        Ok((_, true)) => true,
        Ok((KILLED, _)) => killed_for_memory(links, id, folders).await? > before,
        _ => false,
    };
    let was_ready = program.sent.before(id).is_none();
    last.never_ready = (ended.is_ok() && !was_ready).then_some(NEVER_READY);
    end_all(links, id).await?;
    ended.map(|(code, _)| Ended::ByItself(code))
}

/// Has a daemon run another program from now on, if that can go on with what the daemon has. Nothing
/// of the daemon may run. Returns whether it does, and fails if nobody can tell. That says nothing
/// about the program, so the daemon's next start tries it again.
async fn change(
    links: &Arc<Links>,
    id: &str,
    program: &Program,
    next: Next,
) -> anyhow::Result<bool> {
    let contents = read(program, next.program).await?;
    match copy::fits(links, id, &contents, copy::LONGEST).await? {
        Ok(()) => Ok(program.sent.changed(id, next).await),
        Err(problem) => {
            program.sent.failed(id, next, problem).await;
            Ok(false)
        }
    }
}

/// The same for the program from `before`, because the new one was never ready since the daemon
/// changed. That may have written to the daemon's files, so this one has to try a copy too.
async fn go_back(
    links: &Arc<Links>,
    id: &str,
    program: &Program,
    before: Option<Sum>,
    never_ready: &'static str,
) -> anyhow::Result<bool> {
    let tried = async {
        let contents = read(program, before).await?;
        copy::fits(links, id, &contents, copy::LONGEST).await
    };
    let tried = tried.await;
    let problem = match &tried {
        Ok(Ok(())) => return Ok(program.sent.went_back(id, never_ready).await),
        Ok(Err(problem)) => problem,
        // Nothing runs by now, so somebody has to hear of this too.
        Err(_) => NOT_TRIED,
    };
    program.sent.cant_go_back(id, never_ready, problem).await;
    tried.map(|_| false)
}

/// Returns if a daemon doesn't answer for too long since it changed. Once it does, this notes that
/// its program works. Only counts time in which its helper answers, because Docker can be stuck for
/// a while, and that isn't the program's fault.
async fn is_silent(links: &Arc<Links>, id: &str, program: &Program) {
    if program.sent.before(id).is_none() {
        return pending().await;
    }
    let mut silent = Duration::ZERO;
    while silent < LONGEST_START {
        match first_answer(links, id).await {
            Ok(None) => {
                program.sent.is_ready(id).await;
                return pending().await;
            }
            Ok(Some(waited)) => silent += waited + LOOK_AGAIN_AFTER,
            Err(_) => {}
        }
        sleep(LOOK_AGAIN_AFTER).await;
    }
}

/// Asks a daemon for anything at all. If it doesn't answer, this returns how long that took, without
/// what the helper took to connect. Fails if the helper doesn't answer.
async fn first_answer(links: &Arc<Links>, id: &str) -> anyhow::Result<Option<Duration>> {
    let connect = Connect {
        port: AGENT_PORT.into(),
    };
    let mut stream = ask(links, id, helper_request::Body::Connect(connect)).await?;
    let Some(Body::Done(_)) = reply(&mut stream).await? else {
        return Ok(Some(Duration::ZERO));
    };
    let since = Instant::now();
    let answer = async {
        let request = "GET / HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n\r\n";
        stream.write_all(request.as_bytes()).await?;
        stream.flush().await?;
        stream.read_u8().await
    };
    let answered = timeout(FIRST_ANSWER, answer)
        .await
        .is_ok_and(|one| one.is_ok());
    Ok((!answered).then(|| since.elapsed()))
}

/// One of the server's programs, or the one that came with the worker.
async fn read(program: &Program, which: Option<Sum>) -> anyhow::Result<Vec<u8>> {
    match which {
        Some(sum) => program.sent.contents(&sum).await,
        None => Ok(programs::read(find(&program.folders)?).await?.0),
    }
}

/// Where things are around a daemon. Its backend decides that.
fn folders_of(links: &Links, id: &str) -> Result<Folders, String> {
    let daemon = links.running(id).ok_or(NOT_RUNNING)?;
    Ok(daemon.backend.folders(id))
}

/// Always 0 where Linux doesn't count this for the daemon alone.
async fn killed_for_memory(links: &Arc<Links>, id: &str, folders: &Folders) -> anyhow::Result<u64> {
    let events = ["cat", MEMORY_EVENTS].map(String::from).into();
    let events = run_briefly(links, id, folders, events).await?;
    let mut counts = events
        .lines()
        .filter_map(|line| line.strip_prefix("oom_kill "));
    Ok(counts
        .next()
        .and_then(|count| count.parse().ok())
        .unwrap_or_default())
}

/// Returns its exit code, and whether Node's own part of the memory was full.
async fn run_daemon(
    links: &Arc<Links>,
    id: &str,
    folders: &Folders,
    out_of_memory: bool,
    memory_mb: Option<u32>,
) -> anyhow::Result<(i32, bool)> {
    let mut is_full = false;
    #[cfg_attr(
        not(debug_assertions),
        expect(unused_mut, reason = "only tests add to it")
    )]
    let mut environment = HashMap::from([
        ("PORT".into(), AGENT_PORT.to_string()),
        // Makes Node use the proxy variables that are already there.
        ("NODE_USE_ENV_PROXY".into(), "1".into()),
        ("OUT_OF_MEMORY".into(), u8::from(out_of_memory).to_string()),
    ]);
    #[cfg(debug_assertions)]
    if let Ok(certificate) = std::env::var("SWARM_TEST_CERTIFICATE") {
        let place = folders.at_home(STAND_IN);
        write(links, id, &place, File::open(certificate).await?).await?;
        environment.insert("NODE_EXTRA_CA_CERTS".into(), place);
    }
    let mut command = vec![node(links, id, folders)];
    command.extend(memory_mb.map(|most| format!("--max-old-space-size={most}")));
    command.push(folders.at_home(PLACE));
    let run = Run {
        command,
        folder: folders.home.clone(),
        environment,
        input: false,
        group: GROUP.into(),
        finds_own_programs: false,
    };
    let mut stream = ask(links, id, helper_request::Body::Run(run)).await?;
    tracing::info!(agent = id, "started an agent daemon");
    loop {
        match reply(&mut stream).await? {
            Some(Body::Stdout(text) | Body::Stderr(text)) => {
                let text = String::from_utf8_lossy(&text);
                is_full |= text.contains(NODE_IS_FULL);
                for line in text.lines().filter(|line| !line.is_empty()) {
                    let line: String = line.chars().take(500).collect();
                    tracing::info!(agent = id, line, "from an agent daemon");
                }
            }
            Some(Body::Exit(code)) => return Ok((code, is_full)),
            Some(Body::Problem(problem)) => anyhow::bail!(problem),
            _ => anyhow::bail!("unexpected answer from the helper"),
        }
    }
}

/// What starts Node next to a daemon.
fn node(links: &Links, id: &str, folders: &Folders) -> String {
    let runs_on = links
        .running(id)
        .and_then(|daemon| daemon.backend.about().agents);
    match runs_on {
        Some(System::MacOs) => folders.at_home(NODE),
        _ => "node".into(),
    }
}

/// Puts Node next to a daemon whose image doesn't have it. Nothing of the daemon may run. Returns what Node
/// may use then, because nothing else limits it there.
async fn add_node(links: &Arc<Links>, id: &str, folders: &Folders) -> anyhow::Result<Option<u32>> {
    let backend = links.running(id).context(NOT_RUNNING)?.backend;
    let node = backend.node(id).await;
    let Some(OwnNode { file, memory_mb }) = node.map_err(|failure| anyhow!(failure.describe()))?
    else {
        return Ok(None);
    };
    let place = folders.at_home(NODE);
    add(links, id, folders, &file, &place).await?;
    make_program(links, id, folders, &place).await?;
    Ok(Some(memory_mb))
}

/// Puts a file next to a daemon, unless it is there.
async fn add(
    links: &Arc<Links>,
    id: &str,
    folders: &Folders,
    file: &Checked,
    place: &str,
) -> anyhow::Result<()> {
    if !has(links, id, folders, file, place).await? {
        write(links, id, place, File::open(&file.path).await?).await?;
    }
    Ok(())
}

async fn make_program(
    links: &Arc<Links>,
    id: &str,
    folders: &Folders,
    place: &str,
) -> anyhow::Result<()> {
    let command = ["chmod", "755", place].map(String::from);
    run_briefly(links, id, folders, command.into())
        .await
        .map(drop)
}

/// Puts Claude Code next to a daemon that needs it, and tries until that works.
async fn add_claude(links: &Arc<Links>, id: &str, folders: &Folders, claude: &Claude) {
    let files = claude.files_for(id).await;
    let add_both = async || {
        for (file, place) in [
            (&files.package, CLAUDE_PACKAGE),
            (&files.program, CLAUDE_PROGRAM),
        ] {
            add(links, id, folders, file, &folders.at_home(place)).await?;
        }
        make_program(links, id, folders, &folders.at_home(CLAUDE_PROGRAM)).await
    };
    while let Err(error) = add_both().await {
        let reason = format!("{error:#}");
        tracing::warn!(agent = id, reason, "can't add Claude Code, trying again");
        sleep(RETRY_AFTER).await;
    }
}

/// Whether there is exactly this file next to a daemon.
async fn has(
    links: &Arc<Links>,
    id: &str,
    folders: &Folders,
    file: &Checked,
    place: &str,
) -> anyhow::Result<bool> {
    let helper = format!("{}/helper", folders.programs);
    let command = [&helper, "sum", place].map(String::from);
    let sum = run_briefly(links, id, folders, command.into()).await?;
    Ok(sum.starts_with(&file.sum))
}

/// Returns what a small command says. It may fail.
async fn run_briefly(
    links: &Arc<Links>,
    id: &str,
    folders: &Folders,
    command: Vec<String>,
) -> anyhow::Result<String> {
    let run = Run {
        command,
        folder: folders.home.clone(),
        ..Default::default()
    };
    let mut stream = ask(links, id, helper_request::Body::Run(run)).await?;
    all_said(&mut stream).await
}

/// Until the command ends. Those that need this say little.
async fn all_said(stream: &mut (impl AsyncRead + Unpin)) -> anyhow::Result<String> {
    let mut said = Vec::new();
    loop {
        match reply(stream).await? {
            Some(Body::Stdout(text)) if said.len() + text.len() <= LONGEST_SAID => {
                said.extend(text);
            }
            Some(Body::Stdout(_)) => anyhow::bail!("a small command said too much"),
            Some(Body::Stderr(_)) => {}
            Some(Body::Exit(_)) => return Ok(String::from_utf8_lossy(&said).into_owned()),
            Some(Body::Problem(problem)) => anyhow::bail!(problem),
            _ => anyhow::bail!("unexpected answer from the helper"),
        }
    }
}

/// Ends whatever a daemon started, such as Claude Code, and signing in next to it.
async fn end_all(links: &Arc<Links>, id: &str) -> anyhow::Result<()> {
    let end = End {
        groups: vec![GROUP.into()],
    };
    let terminals = EndTerminals {
        which: Some(Which::All(true)),
        unless_busy: false,
    };
    // Signing in goes first, because the others may take a few seconds to end.
    for request in [
        helper_request::Body::EndTerminals(terminals),
        helper_request::Body::End(end),
    ] {
        let mut stream = ask(links, id, request).await?;
        if let Some(Body::Problem(problem)) = reply(&mut stream).await? {
            anyhow::bail!(problem);
        }
    }
    Ok(())
}

/// Lets a person sign in to Claude Code itself, which has to run unchanged and be shown to them
/// as it is. This is all that anyone can start next to a daemon. There is no shell, because
/// people's logins and keys are there. The server only says which kind of account it is for.
pub async fn sign_in_to_claude(
    links: &Arc<Links>,
    id: &str,
    asked: ClaudeSignIn,
) -> Result<Stream, String> {
    use claude_sign_in::Body as Asked;
    let request = match asked.body {
        Some(Asked::Start(start)) => {
            let folders = folders_of(links, id)?;
            helper_request::Body::StartTerminal(
                sign_in(start, &folders, &node(links, id, &folders)).ok_or(TOO_OLD)?,
            )
        }
        Some(Asked::Show(show)) => helper_request::Body::ShowTerminal(show),
        Some(Asked::List(list)) => helper_request::Body::ListTerminals(list),
        Some(Asked::End(end)) => helper_request::Body::EndTerminals(end),
        None => return Err(TOO_OLD.into()),
    };
    let mut stream = links.open(id).await?;
    let body = Some(request);
    let sent = streams::write(&mut stream, &HelperRequest { body }).await;
    sent.map(|()| stream)
        .map_err(|_| "Your agent on this machine isn't answering.".into())
}

fn sign_in(start: StartClaudeSignIn, folders: &Folders, node: &str) -> Option<StartTerminal> {
    let program = folders.at_home(PLACE);
    // With threads for V8, Node 24 can hang forever when it ends (nodejs/node#64274). The page
    // would then never hear how signing in ended.
    let mut command = vec![node, "--single-threaded", &program];
    match start.own_folder {
        // The daemon's program checks the ID, because that becomes the name of a folder.
        true => command.extend(["claude-plan", &start.id]),
        false => command.push("claude"),
    }
    command.extend(["auth", "login"]);
    match start.account() {
        ClaudeAccount::Plan => {}
        ClaudeAccount::Sso => command.push("--sso"),
        ClaudeAccount::Console => command.push("--console"),
        ClaudeAccount::Unspecified => return None,
    }
    let command = command.into_iter().map(String::from).collect();
    Some(StartTerminal {
        id: start.id,
        folder: folders.home.clone(),
        size: start.size,
        sign_in: start.sign_in,
        command,
        forgotten_after_seconds: SIGN_IN_WAITS,
    })
}

pub async fn write(
    links: &Arc<Links>,
    id: &str,
    place: &str,
    mut from: impl AsyncRead + Unpin,
) -> anyhow::Result<()> {
    let path = place.to_owned();
    let mut stream = ask(
        links,
        id,
        helper_request::Body::WriteFile(WriteFile { path }),
    )
    .await?;
    let mut last = false;
    while !last {
        let mut contents = Vec::with_capacity(PART);
        let limit = PART as u64;
        last = (&mut from).take(limit).read_to_end(&mut contents).await? < PART;
        streams::write(&mut stream, &FilePart { contents, last }).await?;
    }
    if let Some(Body::Problem(problem)) = reply(&mut stream).await? {
        anyhow::bail!(problem);
    }
    Ok(())
}

/// Also if there is nothing.
pub async fn remove(links: &Arc<Links>, id: &str, path: &str) -> anyhow::Result<()> {
    let remove = Remove {
        path: path.into(),
        recursive: false,
        may_be_missing: true,
    };
    let mut stream = ask(links, id, helper_request::Body::Remove(remove)).await?;
    match reply(&mut stream).await? {
        Some(Body::Problem(problem)) => anyhow::bail!(problem),
        _ => Ok(()),
    }
}

async fn ask(links: &Arc<Links>, id: &str, body: helper_request::Body) -> anyhow::Result<Stream> {
    let mut stream = links.open(id).await.map_err(anyhow::Error::msg)?;
    streams::write(&mut stream, &HelperRequest { body: Some(body) }).await?;
    Ok(stream)
}

async fn reply(stream: &mut (impl AsyncRead + Unpin)) -> anyhow::Result<Option<Body>> {
    let reply: HelperReply = streams::read(stream).await?;
    Ok(match reply.body {
        Some(Body::Problem(problem)) => Some(Body::Problem(clean_problem(&problem))),
        body => body,
    })
}

/// Connects to a daemon, which may still be starting.
pub async fn connect(links: &Arc<Links>, id: &str) -> Result<Stream, String> {
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    loop {
        if let Ok(stream) = open(links, id).await {
            return Ok(stream);
        }
        if Instant::now() > deadline {
            return Err("Your agent on this machine isn't answering.".into());
        }
        sleep(LOOK_AGAIN_AFTER).await;
    }
}

/// Connects to a daemon that has started.
async fn open(links: &Arc<Links>, id: &str) -> anyhow::Result<Stream> {
    let connect = Connect {
        port: AGENT_PORT.into(),
    };
    let mut stream = ask(links, id, helper_request::Body::Connect(connect)).await?;
    match reply(&mut stream).await? {
        Some(Body::Done(_)) => Ok(stream),
        Some(Body::Problem(problem)) => anyhow::bail!(problem),
        _ => anyhow::bail!("unexpected answer from the helper"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn said(replies: Vec<Body>) -> anyhow::Result<String> {
        let mut all = Vec::new();
        for body in replies {
            let reply = HelperReply { body: Some(body) };
            streams::write(&mut all, &reply).await?;
        }
        all_said(&mut all.as_slice()).await
    }

    #[tokio::test]
    async fn what_a_small_command_says_has_a_limit() {
        let part = Body::Stdout(vec![b'a'; LONGEST_SAID / 4]);
        let mut parts = vec![part.clone(); 4];
        parts.push(Body::Exit(0));
        assert_eq!(said(parts.clone()).await.unwrap().len(), LONGEST_SAID);
        parts.insert(0, Body::Stdout(vec![b'a']));
        let error = said(parts).await.unwrap_err();
        assert_eq!(error.to_string(), "a small command said too much");
    }

    #[tokio::test]
    async fn a_problem_that_a_helper_names_is_short() {
        let problem = format!("no\u{202e} room\n{}", "x".repeat(100_000));
        let error = said(vec![Body::Problem(problem)]).await.unwrap_err();
        let error = error.to_string();
        assert!(
            error.starts_with("no roomxxx") && error.len() == 300,
            "{error}"
        );
    }
}
