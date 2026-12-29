//! Tries another program on a copy of what a daemon has, before the daemon runs it. That it starts
//! says little about a program: only the next prompt shows whether it can go on with the sessions
//! of an older or a newer one. Until then, nothing changes the daemon's own files.
//!
//! The copy is next to them, in the same container, so it never leaves that, and other people's
//! agents can't get at it.

use std::{sync::Arc, time::Duration};

use swarm_protocol::v1::{Run, helper_reply::Body, helper_request};
use tokio::time::timeout;

use super::{GROUP, ask, end_all, folders_of, node, reply, write};
use crate::{
    backend::clean,
    links::Links,
    programs::{SILENT, Said},
};

/// With making the copy. The server lets prompts wait for a change, but not much longer than this.
pub const LONGEST: Duration = Duration::from_secs(150);
/// These are in the daemon's home folder, and so is all that a command here names.
const COPY: &str = ".swarm-copy";
const PROGRAM: &str = ".swarm-next.mjs";
const NOTHING_THERE: i32 = 3;
const FULL: i32 = 4;
/// Leaves out logins, which the check doesn't need, and what commands said, which can be a lot.
/// Changing a database can write all of it once more, and the rest is for the program and logs.
const MAKE: &str = r#"
set -eu
[ -e .swarm-daemon/opencode.db ] || exit 3
set -- .swarm-daemon/opencode.db*
for one in .local/share/opencode/*; do
  case "$one" in */tool-output | */log | */auth.json | */mcp-auth.json) continue ;; esac
  [ ! -e "$one" ] || set -- "$@" "$one"
done
needed=$(find "$@" -type f -exec ls -ln {} + | awk '{ all += $5 } END { printf "%.0f", all / 1024 }')
free=$(df -Pk . | awk 'END { print $4 }')
[ "$free" -gt $((2 * needed + 256 * 1024)) ] || exit 4
mkdir -p .swarm-copy/.swarm-daemon .swarm-copy/.local/share/opencode
for one; do cp -a "$one" ".swarm-copy/$one"; done
"#;

const NO_ROOM: &str = "This host doesn't have enough free disk space to try it on a copy first.";
const NOT_COPIED: &str = "This host couldn't make a copy to try it on. The worker's log says why.";
const TOO_LONG: &str = "The check took too long.";

/// Whether a program can go on with what a daemon has, or why not, in words for administrators that
/// say nothing about its owner's work. Fails if nobody could find that out. The daemon must not run
/// meanwhile, and `longest` is without removing the copy. If this is dropped, [`remove`] has to
/// follow, which each start of a daemon does.
pub async fn fits(
    links: &Arc<Links>,
    id: &str,
    program: &[u8],
    longest: Duration,
) -> anyhow::Result<Result<(), String>> {
    let tried = timeout(longest, check(links, id, program)).await;
    if tried.is_err() {
        tracing::warn!(agent = id, "the check on a copy took too long");
    }
    // Whatever came out. People may delete a session later, and it would still be in there.
    remove(links, id).await?;
    tried.unwrap_or_else(|_| Ok(Err(TOO_LONG.into())))
}

/// Ends all that runs for a daemon, such as a check, and removes the copy, if there is one.
pub async fn remove(links: &Arc<Links>, id: &str) -> anyhow::Result<()> {
    end_all(links, id).await?;
    let Ended { code, .. } = run(links, id, &["rm", "-rf", COPY, PROGRAM]).await?;
    anyhow::ensure!(code == 0, "can't remove a copy of what a daemon has");
    Ok(())
}

async fn check(links: &Arc<Links>, id: &str, program: &[u8]) -> anyhow::Result<Result<(), String>> {
    let made = run(links, id, &["sh", "-c", MAKE]).await?;
    match made.code {
        0 => {}
        // Every program can begin with nothing, and the host has tried that already.
        NOTHING_THERE => return Ok(Ok(())),
        FULL => return Ok(Err(NO_ROOM.into())),
        code => {
            // What comes before the reason can be the name of a file.
            let reason = clean(made.problem.rsplit(": ").next().unwrap_or_default());
            tracing::warn!(agent = id, code, reason, "can't copy what a daemon has");
            return Ok(Err(NOT_COPIED.into()));
        }
    }
    let folders = folders_of(links, id).map_err(anyhow::Error::msg)?;
    write(links, id, &folders.at_home(PROGRAM), program).await?;
    // With threads for V8, Node 24 can hang forever when it ends (nodejs/node#64274).
    let node = node(links, id, &folders);
    let command = [&node, "--single-threaded", PROGRAM, "check", COPY];
    let Ended { code, last, .. } = run(links, id, &command).await?;
    if code == 0 {
        return Ok(Ok(()));
    }
    // Anything else could quote a conversation, so it isn't even in the log.
    let part = last.strip_prefix("failed: ").map(clean);
    let problem = part.unwrap_or_else(|| SILENT.into());
    tracing::warn!(
        agent = id,
        code,
        problem,
        "a program can't go on with a copy"
    );
    Ok(Err(problem))
}

/// How a command ended, with the last line of its output and of its problems.
struct Ended {
    code: i32,
    last: String,
    problem: String,
}

async fn run(links: &Arc<Links>, id: &str, command: &[&str]) -> anyhow::Result<Ended> {
    let folders = folders_of(links, id).map_err(anyhow::Error::msg)?;
    let run = Run {
        command: command.iter().map(|&part| part.into()).collect(),
        folder: folders.home,
        group: GROUP.into(),
        ..Default::default()
    };
    let mut stream = ask(links, id, helper_request::Body::Run(run)).await?;
    let (mut said, mut problems) = (Said::default(), Said::default());
    loop {
        match reply(&mut stream).await? {
            Some(Body::Stdout(text)) => said.output(&text),
            Some(Body::Stderr(text)) => problems.output(&text),
            Some(Body::Exit(code)) => {
                return Ok(Ended {
                    code,
                    last: said.last_line(),
                    problem: problems.last_line(),
                });
            }
            Some(Body::Problem(problem)) => anyhow::bail!(problem),
            _ => anyhow::bail!("unexpected answer from the helper"),
        }
    }
}
