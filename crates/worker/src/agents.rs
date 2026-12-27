//! Runs agent daemons. Each has a container like a sandbox, but its program is ours and
//! it can also reach the sandboxes of the same person.

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::Context;
use swarm_protocol::{
    AGENT_PORT,
    streams::{self, Stream},
    v1::{
        Connect, FilePart, HelperReply, HelperRequest, Run, WriteFile, helper_reply::Body,
        helper_request,
    },
};
use tokio::time::{Instant, sleep};

use crate::links::Links;

/// Anything with a recent Node would do.
pub const IMAGE: &str = "docker.io/library/node:24-alpine";
/// For the name of a sandbox, as an agent daemon asks for it.
pub const SUFFIX: &str = ".sandbox";

const FILE: &str = "agent-daemon.mjs";
const PLACE: &str = "/home/agent/.swarm-daemon.mjs";
const PART: usize = 256 * 1024;
const RETRY_AFTER: Duration = Duration::from_secs(5);
/// Includes the time a daemon takes to start.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(40);

/// Where to find the daemon's program.
#[derive(Clone)]
pub struct Program {
    pub folders: Vec<PathBuf>,
}

impl Program {
    async fn read(&self) -> anyhow::Result<Vec<u8>> {
        let mut paths = self.folders.iter().map(|folder| folder.join(FILE));
        let path = paths
            .find(|path| path.exists())
            .with_context(|| format!("can't find {FILE}. Set SWARM_HELPER_DIR to its folder"))?;
        Ok(tokio::fs::read(path).await?)
    }
}

/// Keeps a daemon running until dropped.
pub async fn keep_running(links: Arc<Links>, id: String, program: Program) {
    loop {
        let ended = run(&links, &id, &program).await;
        let reason = ended.map_or_else(|error| format!("{error:#}"), |code| format!("exit {code}"));
        tracing::warn!(
            agent = id,
            reason,
            "an agent daemon ended, starting it again"
        );
        sleep(RETRY_AFTER).await;
    }
}

async fn run(links: &Arc<Links>, id: &str, program: &Program) -> anyhow::Result<i32> {
    let ask = async |body| {
        let mut stream = links.open(id).await.map_err(anyhow::Error::msg)?;
        streams::write(&mut stream, &HelperRequest { body: Some(body) }).await?;
        anyhow::Ok(stream)
    };
    // Every time, because this worker may be newer than what is there.
    let contents = program.read().await?;
    let path = PLACE.to_owned();
    let mut stream = ask(helper_request::Body::WriteFile(WriteFile { path })).await?;
    let mut parts = contents.chunks(PART).peekable();
    while let Some(part) = parts.next() {
        let contents = part.to_vec();
        let last = parts.peek().is_none();
        streams::write(&mut stream, &FilePart { contents, last }).await?;
    }
    if let Some(Body::Problem(problem)) = reply(&mut stream).await? {
        anyhow::bail!(problem);
    }

    let run = Run {
        command: ["node", PLACE].map(String::from).into(),
        folder: "/home/agent".into(),
        environment: [
            ("PORT".into(), AGENT_PORT.to_string()),
            // Makes Node use the proxy variables that are already there.
            ("NODE_USE_ENV_PROXY".into(), "1".into()),
        ]
        .into(),
        input: false,
        group: String::new(),
    };
    let mut stream = ask(helper_request::Body::Run(run)).await?;
    tracing::info!(agent = id, "started an agent daemon");
    loop {
        match reply(&mut stream).await? {
            Some(Body::Stdout(text) | Body::Stderr(text)) => {
                let text = String::from_utf8_lossy(&text);
                for line in text.lines().filter(|line| !line.is_empty()) {
                    let line: String = line.chars().take(500).collect();
                    tracing::info!(agent = id, line, "from an agent daemon");
                }
            }
            Some(Body::Exit(code)) => return Ok(code),
            Some(Body::Problem(problem)) => anyhow::bail!(problem),
            _ => anyhow::bail!("unexpected answer from the helper"),
        }
    }
}

async fn reply(stream: &mut Stream) -> anyhow::Result<Option<Body>> {
    let reply: HelperReply = streams::read(stream).await?;
    Ok(reply.body)
}

/// Connects to a daemon, which may still be starting.
pub async fn connect(links: &Arc<Links>, id: &str) -> Result<Stream, String> {
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    let connect = HelperRequest {
        body: Some(helper_request::Body::Connect(Connect {
            port: AGENT_PORT.into(),
        })),
    };
    loop {
        if let Ok(mut stream) = links.open(id).await
            && streams::write(&mut stream, &connect).await.is_ok()
            && let Ok(Some(Body::Done(_))) = reply(&mut stream).await
        {
            return Ok(stream);
        }
        if Instant::now() > deadline {
            return Err("Your agent on this machine isn't answering.".into());
        }
        sleep(Duration::from_millis(200)).await;
    }
}
