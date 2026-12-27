//! Runs commands in sandboxes, and passes on what they print as it arrives.

use std::{collections::HashMap, io, time::Duration};

use swarm_protocol::{
    streams::{self, CantOpen, Stream},
    v1::{HelperReply, HelperRequest, OpenSandbox, Opened, Run, helper_reply, helper_request},
};
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    identity::SignedIn,
    sandboxes::{Denied, Sandboxes},
};

/// Longer than the worker takes to give up on a sandbox.
const OPEN_TIMEOUT: Duration = Duration::from_secs(45);

const LOST: &str = "The connection to the sandbox was lost, so the command was stopped.";

/// A running command. Dropping it stops the command and everything it started.
pub struct Command(Stream);

pub enum Event {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    /// Nothing follows this or a problem.
    Exit(i32),
    Problem(String),
}

impl Command {
    pub async fn next(&mut self) -> Event {
        let reply: io::Result<HelperReply> = streams::read(&mut self.0).await;
        match reply.ok().and_then(|reply| reply.body) {
            Some(helper_reply::Body::Stdout(bytes)) => Event::Stdout(bytes),
            Some(helper_reply::Body::Stderr(bytes)) => Event::Stderr(bytes),
            Some(helper_reply::Body::Exit(code)) => Event::Exit(code),
            Some(helper_reply::Body::Problem(problem)) => {
                Event::Problem(problem.chars().take(300).collect())
            }
            _ => Event::Problem(LOST.into()),
        }
    }
}

impl Sandboxes {
    /// Runs a shell command in one of the person's own sandboxes.
    pub async fn run(
        &self,
        by: &SignedIn,
        id: Uuid,
        command: &str,
    ) -> sqlx::Result<Result<Command, Denied>> {
        let host = match self.host_of_running(by, id).await? {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        let unavailable = |reason: &str| Ok(Denied::unavailable(reason));
        let Some(opener) = self.hosts.opener(host) else {
            return unavailable("This machine is offline.");
        };
        let mut stream = match opener.open().await {
            Ok(stream) => stream,
            Err(CantOpen::Busy) => {
                return unavailable("This machine is doing too much. Try again.");
            }
            Err(CantOpen::Closed) => return unavailable("This machine is offline."),
        };
        let open = OpenSandbox {
            sandbox_id: id.to_string(),
            owner_id: by.user_id.to_string(),
            agent: false,
        };
        let run = Run {
            command: vec!["sh".into(), "-c".into(), command.into()],
            folder: String::new(),
            environment: HashMap::new(),
            input: false,
        };
        let request = HelperRequest {
            body: Some(helper_request::Body::Run(run)),
        };
        let start = async {
            streams::write(&mut stream, &open).await?;
            let opened: Opened = streams::read(&mut stream).await?;
            if opened.problem.is_empty() {
                streams::write(&mut stream, &request).await?;
            }
            io::Result::Ok(opened.problem)
        };
        match timeout(OPEN_TIMEOUT, start).await {
            Ok(Ok(problem)) if problem.is_empty() => Ok(Ok(Command(stream))),
            Ok(Ok(problem)) => Ok(Err(Denied::Unavailable(problem))),
            Ok(Err(_)) => unavailable("The connection to this machine was lost. Try again."),
            Err(_) => unavailable("The sandbox isn't answering."),
        }
    }

    /// The host of a sandbox that this person may run things in right now.
    async fn host_of_running(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Result<Uuid, Denied>> {
        let Some(sandbox) = self.get(by, id).await? else {
            return Ok(Err(Denied::Missing));
        };
        // They may have lost access to the machine since they made it.
        let machine = self.access.machine(by.user_id, sandbox.machine_id).await?;
        let Some(machine) = machine else {
            return Ok(Denied::unavailable("You can't use this machine any more."));
        };
        if !sandbox.is_running() {
            return Ok(Denied::unavailable("This sandbox isn't running."));
        }
        Ok(Ok(machine.host_id))
    }
}
