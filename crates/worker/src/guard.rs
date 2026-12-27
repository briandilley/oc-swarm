//! Containers go on without the worker. If this host loses the server too, nobody would stop
//! them after the outage limit. That didn't matter while they couldn't reach anything, so this
//! is only about those with the normal network.
//!
//! A service manager starts the worker again, and it then stops them itself. For workers that
//! run without one, a second small process waits until the worker is gone.

use std::{
    path::PathBuf,
    process::{Child, Stdio},
    sync::{Mutex, PoisonError},
    time::Duration,
};

use swarm_protocol::v1::NetworkKind;
use swarm_worker::{
    backend::{Backend, Problems},
    docker::Docker,
};
use tokio::{
    io::{AsyncReadExt, stdin},
    time::sleep,
};

use crate::lock::{Moment, Record};

const LOOK_EVERY: Duration = Duration::from_secs(5);

/// Has that process running from the first container on that needs it.
pub struct Guard {
    state: PathBuf,
    host: String,
    process: Mutex<Option<Child>>,
}

impl Guard {
    pub fn new(state: PathBuf, host: &str) -> Self {
        Self {
            state,
            host: host.into(),
            process: Mutex::default(),
        }
    }

    /// Does nothing if it is running already.
    pub fn keep(&self) {
        let mut process = self.process.lock().unwrap_or_else(PoisonError::into_inner);
        let runs = |child: &mut Child| matches!(child.try_wait(), Ok(None));
        if process.as_mut().is_some_and(runs) {
            return;
        }
        match self.start() {
            Ok(started) => *process = Some(started),
            Err(error) => {
                tracing::warn!(%error, "nothing would stop containers without this worker")
            }
        }
    }

    fn start(&self) -> std::io::Result<Child> {
        use std::os::unix::process::CommandExt;
        std::process::Command::new(std::env::current_exe()?)
            .arg("--state-dir")
            .arg(&self.state)
            .args(["stop-without-worker", &self.host])
            // Closes when this worker ends, however that happens.
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            // Whoever ends the worker with Ctrl-C doesn't mean this one.
            .process_group(0)
            .spawn()
    }
}

/// Waits until the worker is gone, and then for the outage limit. A new worker that the server
/// answers takes over from here. One without answers stops everything at the same moment.
pub async fn run(record: Option<Record>, docker: Docker) {
    let _ = stdin().read(&mut [0]).await;
    let gone = Moment::now();
    let problems = Problems::default();
    loop {
        let last = record.as_ref().and_then(Record::read);
        if last.is_some_and(|last| last.asked_at > gone) {
            return;
        }
        if last.is_none_or(|last| last.has_ended()) {
            let stopped = stop_all(&docker).await;
            problems.note("stopping containers without a worker".into(), &stopped);
            if stopped.is_ok() {
                return;
            }
        }
        sleep(LOOK_EVERY).await;
    }
}

async fn stop_all(docker: &Docker) -> Result<(), swarm_worker::backend::Failure> {
    let mut result = Ok(());
    for found in docker.list().await? {
        if found.network == NetworkKind::Normal {
            tracing::info!(sandbox = found.id, "stopping a sandbox without a worker");
            // One that fails doesn't keep the others running.
            result = result.and(docker.stop(&found.id).await);
        }
    }
    result
}
