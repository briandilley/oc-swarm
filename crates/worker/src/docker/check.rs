//! Tries a program for agent daemons in a container that nothing else uses. The program may be
//! hostile, so it gets nothing that a daemon has: no logins, no helper, and no way out.

use std::{pin::pin, time::Duration};

use anyhow::anyhow;
use bollard::{
    body_full,
    container::LogOutput,
    errors::Error,
    models::ContainerCreateBody,
    query_parameters::{
        AttachContainerOptions, CreateContainerOptions, UploadToContainerOptions,
        WaitContainerOptions,
    },
};
use futures_util::{Stream, TryStreamExt};
use tokio::time::timeout;

use super::{DAEMON, DAEMON_USERS, Docker, HOST, add, confined, explain, network::CHECK};
use crate::{
    agents::IMAGE,
    backend::{Failure, HOME, Tried, clean},
    budget,
};

/// The check itself ends after ten minutes, and then says in which part.
pub const LONGEST: Duration = Duration::from_secs(11 * 60);
/// How long its last words may take once it has ended.
const LAST_WORDS: Duration = Duration::from_secs(10);
/// Belongs to root, so the program can't change itself.
const PLACE: &str = "/.swarm/agent-daemon.mjs";
/// The check needs an empty folder, and refuses the home folder.
const EMPTY: &str = "/home/agent/check";
/// How much of the end of what it says is kept, in bytes.
const KEPT: usize = 4 * 1024;
/// How many lines of its problems go to the log.
const LOGGED: usize = 50;

impl Docker {
    pub(super) async fn check(&self, program: &[u8]) -> Result<Tried, Failure> {
        self.pull_if_missing(IMAGE).await?;
        let api = self.api().await?;
        let running = self.network.keep_check(api);
        let container = body(&self.host, &running.label);
        // Docker finishes this even if nobody waits any more, and then it has to go too.
        let made = tokio::spawn({
            let (network, api) = (self.network.clone(), api.clone());
            async move {
                let made = api.create_container(None::<CreateContainerOptions>, container);
                let made = made.await;
                network.clean_up(&api);
                made
            }
        });
        let container = made.await?.map_err(explain)?.id;
        let into = UploadToContainerOptions {
            path: "/".into(),
            ..Default::default()
        };
        let files = body_full(files(program)?.into());
        let uploaded = api.upload_to_container(&container, Some(into), files);
        uploaded.await.map_err(explain)?;

        let options = AttachContainerOptions {
            stream: true,
            stdout: true,
            stderr: true,
            ..Default::default()
        };
        // Before it starts, because Docker keeps nothing of what it says.
        let attached = api.attach_container(&container, Some(options)).await;
        let output = attached.map_err(explain)?.output;
        let run = async {
            let started = api.start_container(&container, None).await;
            started.map_err(explain)?;
            let ended = async {
                let mut wait =
                    Box::pin(api.wait_container(&container, None::<WaitContainerOptions>));
                match wait.try_next().await {
                    Ok(Some(ended)) => Ok(ended.status_code),
                    Err(Error::DockerContainerWaitError { code, .. }) => Ok(code),
                    Ok(None) => Err(anyhow!("Docker didn't say how it ended").into()),
                    Err(error) => Err(explain(error)),
                }
            };
            let mut said = Said::default();
            let mut listening = Box::pin(said.listen(output));
            let mut ended = pin!(ended);
            let code = tokio::select! {
                code = &mut ended => {
                    let _ = timeout(LAST_WORDS, &mut listening).await;
                    code?
                }
                // It can close its output and go on.
                () = &mut listening => ended.await?,
            };
            drop(listening);
            Ok((code, said.last_line()))
        };
        let ran = timeout(self.check_timeout, run).await;
        // The same as when this is dropped, but nothing else starts before it is gone.
        let removed = self.remove(&container).await;
        if let Err(failure) = removed {
            tracing::warn!(container, ?failure, "can't remove a check yet");
        }
        match ran {
            Ok(Ok((0, _))) => Ok(Tried::Works),
            Ok(Ok((_, last))) => Ok(Tried::Fails(last)),
            Ok(Err(failure)) => Err(failure),
            Err(_) => Ok(Tried::Fails("It took too long.".into())),
        }
    }
}

fn body(host: &str, label: &str) -> ContainerCreateBody {
    // With threads for V8, Node 24 can hang forever when it ends (nodejs/node#64274).
    let command = ["node", "--single-threaded", PLACE, "check", EMPTY];
    ContainerCreateBody {
        image: Some(IMAGE.into()),
        hostname: Some("sandbox".into()),
        user: Some(format!("{DAEMON}:{DAEMON}")),
        working_dir: Some(HOME.1.into()),
        env: Some(vec![format!("{}={}", HOME.0, HOME.1)]),
        entrypoint: Some(command.map(String::from).into()),
        cmd: Some(Vec::new()),
        labels: Some(
            [(HOST, host), (CHECK, label)]
                .map(|(key, value)| (key.into(), value.into()))
                .into(),
        ),
        host_config: Some(confined(budget::CHECK.cpu_millis, budget::CHECK.memory_mb)),
        ..Default::default()
    }
}

fn files(program: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut files = tar::Builder::new(Vec::new());
    add(&mut files, ".swarm/", 0, None)?;
    add(&mut files, &PLACE[1..], 0, Some(program))?;
    add(&mut files, "home/agent/", DAEMON, None)?;
    add(&mut files, "etc/passwd", 0, Some(DAEMON_USERS.as_bytes()))?;
    files.into_inner()
}

/// It can say as much as it wants, so only the end is kept.
#[derive(Default)]
struct Said {
    end: Vec<u8>,
    logged: usize,
}

impl Said {
    async fn listen(&mut self, mut output: impl Stream<Item = Result<LogOutput, Error>> + Unpin) {
        while let Ok(Some(part)) = output.try_next().await {
            match part {
                LogOutput::StdOut { message } => {
                    self.end.extend(message);
                    let more = self.end.len().saturating_sub(KEPT);
                    self.end.drain(..more);
                }
                LogOutput::StdErr { message } => {
                    for line in String::from_utf8_lossy(&message).lines() {
                        if self.logged < LOGGED {
                            self.logged += 1;
                            tracing::info!(line = clean(line), "from the check of a program");
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn last_line(&self) -> String {
        let end = String::from_utf8_lossy(&self.end);
        let last = end.lines().rfind(|line| !line.trim().is_empty());
        last.unwrap_or_default().into()
    }
}
