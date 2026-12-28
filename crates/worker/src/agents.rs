//! Runs agent daemons. Each has a container like a sandbox, but its program is ours and
//! it can also reach the sandboxes of the same person.

use std::{collections::HashMap, path::PathBuf, pin::pin, sync::Arc, time::Duration};

use anyhow::Context;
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
    claude::{Checked, Claude},
    links::Links,
    programs::{self, AgentPrograms},
};

/// Anything with a recent Node would do.
pub const IMAGE: &str = "docker.io/library/node:24-alpine";
/// For the name of a sandbox, as an agent daemon asks for it.
pub const SUFFIX: &str = ".sandbox";

const FILE: &str = "agent-daemon.mjs";
const PLACE: &str = "/home/agent/.swarm-daemon.mjs";
/// Where the daemon expects Claude Code. The program comes last, because it looks for that.
const CLAUDE_PACKAGE: &str = "/home/agent/.swarm-claude/sdk.mjs";
const CLAUDE_PROGRAM: &str = "/home/agent/.swarm-claude/claude";
/// Everything that a daemon starts belongs to this, so that nothing outlives it.
const GROUP: &str = "daemon";
/// Where a daemon finds the certificate of what stands in for AI services in tests.
#[cfg(debug_assertions)]
const STAND_IN: &str = "/home/agent/.stand-in.pem";
/// Counts the processes in a container that Linux ended because memory ran out.
const MEMORY_EVENTS: &str = "/sys/fs/cgroup/memory.events";
/// What Node says before it ends because its own part of the memory is full.
const NODE_IS_FULL: &str = "JavaScript heap out of memory";
/// How a program ends that Linux killed.
const KILLED: i32 = 128 + 9;
/// How long signing in to Claude waits for its person, in seconds.
const SIGN_IN_WAITS: u32 = 15 * 60;
const PART: usize = 256 * 1024;
const TOO_OLD: &str = "This machine is too old for that.";
const RETRY_AFTER: Duration = Duration::from_secs(5);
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
    /// Those that the server sends. No daemon runs one of them yet.
    pub sent: Arc<AgentPrograms>,
}

/// The program that came with the worker.
pub fn find(folders: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let mut paths = folders.iter().map(|folder| folder.join(FILE));
    let path = paths.find(|path| path.exists());
    path.with_context(|| format!("can't find {FILE}. Set SWARM_HELPER_DIR to its folder"))
}

/// Keeps a daemon running until dropped.
pub async fn keep_running(links: Arc<Links>, id: String, program: Program) {
    let mut out_of_memory = false;
    loop {
        let ended = run(&links, &id, &program, &mut out_of_memory).await;
        let reason = ended.map_or_else(|error| format!("{error:#}"), |code| format!("exit {code}"));
        tracing::warn!(
            agent = id,
            reason,
            out_of_memory,
            "an agent daemon ended, starting it again"
        );
        sleep(RETRY_AFTER).await;
    }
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

/// The next daemon tells whoever lost their work if `out_of_memory` ended the one before it.
async fn run(
    links: &Arc<Links>,
    id: &str,
    program: &Program,
    out_of_memory: &mut bool,
) -> anyhow::Result<i32> {
    // An earlier daemon may have ended without ending what it started.
    end_all(links, id).await?;
    // Every time, because this worker may be newer than what is there.
    let (contents, sum) = programs::read(find(&program.folders)?).await?;
    write(links, id, PLACE, contents.as_slice()).await?;
    program.sent.starts(id, sum);
    let before = killed_for_memory(links, id).await?;
    let told = *out_of_memory;
    let mut daemon = pin!(run_daemon(links, id, told));
    // Meanwhile, since only some sessions need it.
    let ended = tokio::select! {
        ended = &mut daemon => ended,
        () = add_claude(links, id, &program.claude) => daemon.as_mut().await,
    };
    *out_of_memory = match ended {
        Ok((_, true)) => true,
        Ok((KILLED, _)) => killed_for_memory(links, id).await? > before,
        _ => false,
    };
    end_all(links, id).await?;
    ended.map(|(code, _)| code)
}

async fn killed_for_memory(links: &Arc<Links>, id: &str) -> anyhow::Result<u64> {
    let events = run_briefly(links, id, ["cat", MEMORY_EVENTS].map(String::from).into()).await?;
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
    out_of_memory: bool,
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
        write(links, id, STAND_IN, File::open(certificate).await?).await?;
        environment.insert("NODE_EXTRA_CA_CERTS".into(), STAND_IN.into());
    }
    let run = Run {
        command: ["node", PLACE].map(String::from).into(),
        folder: "/home/agent".into(),
        environment,
        input: false,
        group: GROUP.into(),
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

/// Puts Claude Code next to a daemon that needs it, and tries until that works.
async fn add_claude(links: &Arc<Links>, id: &str, claude: &Claude) {
    let files = claude.files_for(id).await;
    let add = async || {
        for (file, place) in [
            (&files.package, CLAUDE_PACKAGE),
            (&files.program, CLAUDE_PROGRAM),
        ] {
            if !has(links, id, file, place).await? {
                write(links, id, place, File::open(&file.path).await?).await?;
            }
        }
        let command = ["chmod", "755", CLAUDE_PROGRAM].map(String::from);
        run_briefly(links, id, command.into()).await
    };
    while let Err(error) = add().await {
        let reason = format!("{error:#}");
        tracing::warn!(agent = id, reason, "can't add Claude Code, trying again");
        sleep(RETRY_AFTER).await;
    }
}

/// Whether a daemon's container has exactly this file.
async fn has(links: &Arc<Links>, id: &str, file: &Checked, place: &str) -> anyhow::Result<bool> {
    let sum = run_briefly(links, id, ["sha256sum", place].map(String::from).into()).await?;
    Ok(sum.starts_with(&file.sum))
}

/// Returns what a small command says. It may fail.
async fn run_briefly(links: &Arc<Links>, id: &str, command: Vec<String>) -> anyhow::Result<String> {
    let run = Run {
        command,
        folder: "/home/agent".into(),
        ..Default::default()
    };
    let mut stream = ask(links, id, helper_request::Body::Run(run)).await?;
    let mut said = String::new();
    loop {
        match reply(&mut stream).await? {
            Some(Body::Stdout(text)) => said.push_str(&String::from_utf8_lossy(&text)),
            Some(Body::Stderr(_)) => {}
            Some(Body::Exit(_)) => return Ok(said),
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
            helper_request::Body::StartTerminal(sign_in(start).ok_or(TOO_OLD)?)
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

fn sign_in(start: StartClaudeSignIn) -> Option<StartTerminal> {
    // With threads for V8, Node 24 can hang forever when it ends (nodejs/node#64274). The page
    // would then never hear how signing in ended.
    let mut command = vec!["node", "--single-threaded", PLACE];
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
        folder: "/home/agent".into(),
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

async fn reply(stream: &mut Stream) -> anyhow::Result<Option<Body>> {
    let reply: HelperReply = streams::read(stream).await?;
    Ok(reply.body)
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
        sleep(Duration::from_millis(200)).await;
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
