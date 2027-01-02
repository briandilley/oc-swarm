//! Runs commands in sandboxes, and passes on what they print as it arrives.

use std::{collections::HashMap, io, time::Duration};

use swarm_protocol::{
    streams::{self, CantOpen, Stream},
    v1::{
        ClaudeSignIn, HelperReply, HelperRequest, OpenModelServer, OpenSandbox, Opened, Run,
        helper_reply, helper_request,
    },
};
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    files::visible,
    hosts::Hosts,
    identity::SignedIn,
    sandboxes::{Denied, Sandboxes},
};

/// Longer than the worker takes to give up on a sandbox.
const OPEN_TIMEOUT: Duration = Duration::from_secs(45);
/// Longer than the helper takes to end what doesn't want to.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);

pub const LOST_HOST: &str = "The connection to this machine was lost. Try again.";
const SILENT: &str = "This machine isn't answering.";
pub const LOST: &str = "The connection to the sandbox was lost, so the command was stopped.";

/// In characters.
const LONGEST_PROBLEM: usize = 300;
const LONGEST_FROM_WORKER: usize = 1000;

/// What a helper says went wrong, for people, the log and the database. Any program in a sandbox may
/// have written it.
pub fn short(problem: &str) -> String {
    start_of(problem, LONGEST_PROBLEM)
}

/// The same for what the worker itself says. Errors of other programs in there can have several lines,
/// which become one.
fn from_worker(problem: &str) -> String {
    start_of(
        &problem.replace(['\r', '\n', '\t'], " "),
        LONGEST_FROM_WORKER,
    )
}

fn start_of(problem: &str, most: usize) -> String {
    let start: String = problem.chars().take(most).collect();
    visible(start.as_bytes())
}

/// A running command. Dropping it stops the command and everything it started.
pub struct Command(Stream);

pub enum Event {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    /// Nothing follows this or what is below.
    Exit(i32),
    Problem(String),
    /// The connection ended, and the command with it.
    Lost,
}

impl Command {
    pub async fn next(&mut self) -> Event {
        let reply: io::Result<HelperReply> = streams::read(&mut self.0).await;
        match reply.ok().and_then(|reply| reply.body) {
            Some(helper_reply::Body::Stdout(bytes)) => Event::Stdout(bytes),
            Some(helper_reply::Body::Stderr(bytes)) => Event::Stderr(bytes),
            Some(helper_reply::Body::Exit(code)) => Event::Exit(code),
            Some(helper_reply::Body::Problem(problem)) => Event::Problem(short(&problem)),
            _ => Event::Lost,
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
        let host = match self.wake(by, id).await? {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        let run = Run {
            command: vec!["sh".into(), "-c".into(), command.into()],
            folder: String::new(),
            environment: HashMap::new(),
            input: false,
            group: String::new(),
            finds_own_programs: true,
        };
        let started = self.hosts.run(host, id, by.user_id, run).await;
        Ok(started.map_err(Denied::Unavailable))
    }

    /// The host of a sandbox that this person may run things in right now.
    pub async fn host_of_running(
        &self,
        by: &SignedIn,
        id: Uuid,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let Some(sandbox) = self.get(by, id).await? else {
            return Ok(Err(Denied::Missing));
        };
        if let Some(why) = sandbox.why_gone() {
            return Ok(Denied::unavailable(why));
        }
        // They may have lost access to the machine since they made it.
        let machine = self.access.machine(by.user_id, sandbox.machine_id).await?;
        let Some(machine) = machine else {
            return Ok(Denied::unavailable("You can't use this machine any more."));
        };
        if sandbox.is_asleep()
            && let Some(why) = &sandbox.slept_because
        {
            return Ok(Err(Denied::Unavailable(format!(
                "This sandbox isn't running. {why} That ended what ran in it."
            ))));
        }
        if sandbox.is_asleep() {
            return Ok(Denied::unavailable(
                "This sandbox went to sleep, because nobody used it for a while. That ended what \
                 ran in it.",
            ));
        }
        if !sandbox.is_running() {
            return Ok(Denied::unavailable("This sandbox isn't running."));
        }
        Ok(Ok(machine.host_id))
    }
}

impl Hosts {
    /// Starts a command in a sandbox. Otherwise says why not, in words to show the owner.
    pub async fn run(
        &self,
        host: Uuid,
        sandbox: Uuid,
        owner: Uuid,
        run: Run,
    ) -> Result<Command, String> {
        let request = HelperRequest {
            body: Some(helper_request::Body::Run(run)),
        };
        let mut stream = self.open_sandbox(host, sandbox, owner, false).await?;
        match streams::write(&mut stream, &request).await {
            Ok(()) => Ok(Command(stream)),
            Err(_) => Err(LOST_HOST.into()),
        }
    }

    /// Opens a stream to the helper in a sandbox, or to an agent daemon. Otherwise says
    /// why not, in words to show the owner.
    pub async fn open_sandbox(
        &self,
        host: Uuid,
        id: Uuid,
        owner: Uuid,
        agent: bool,
    ) -> Result<Stream, String> {
        let open = OpenSandbox {
            sandbox_id: id.to_string(),
            owner_id: owner.to_string(),
            agent,
            ..Default::default()
        };
        self.open_stream(host, open).await
    }

    /// The same for a request that leads to a port.
    pub async fn open_port(&self, host: Uuid, id: Uuid, owner: Uuid) -> Result<Stream, String> {
        let open = OpenSandbox {
            sandbox_id: id.to_string(),
            owner_id: owner.to_string(),
            port: true,
            ..Default::default()
        };
        self.open_stream(host, open).await
    }

    /// Asks a worker for something about signing in to Claude next to an agent daemon. The
    /// answer comes through the stream.
    pub async fn open_claude_sign_in(
        &self,
        host: Uuid,
        agent: Uuid,
        owner: Uuid,
        asked: ClaudeSignIn,
    ) -> Result<Stream, String> {
        let open = OpenSandbox {
            sandbox_id: agent.to_string(),
            owner_id: owner.to_string(),
            agent: true,
            claude_sign_in: Some(asked),
            ..Default::default()
        };
        self.open_stream(host, open).await
    }

    /// Opens a stream for one request to a model server that the host reaches. Otherwise says why
    /// not, to whoever manages that.
    pub async fn open_model_server(&self, host: Uuid, address: &str) -> Result<Stream, String> {
        let busy = "Too many requests go through this host at once. Try again shortly.";
        let open = OpenSandbox {
            model_server: Some(OpenModelServer {
                address: address.into(),
            }),
            ..Default::default()
        };
        let places = self.model_places(host).ok_or("This host is offline.")?;
        let place = places.try_acquire_owned().map_err(|_| busy)?;
        let mut stream = self.open_stream(host, open).await?;
        stream.hold(place);
        Ok(stream)
    }

    async fn open_stream(&self, host: Uuid, open: OpenSandbox) -> Result<Stream, String> {
        let silent = match open.model_server {
            Some(_) => "The host isn't answering.",
            None => SILENT,
        };
        let opener = self.opener(host).ok_or("This machine is offline.")?;
        let mut stream = opener.open().await.map_err(|problem| match problem {
            CantOpen::Busy => "This machine is doing too much. Try again.",
            CantOpen::Closed => "This machine is offline.",
        })?;
        let start = async {
            streams::write(&mut stream, &open).await?;
            let opened: Opened = streams::read(&mut stream).await?;
            io::Result::Ok(opened.problem)
        };
        match timeout(OPEN_TIMEOUT, start).await {
            Ok(Ok(problem)) if problem.is_empty() => Ok(stream),
            // From the worker itself, which may have more to explain.
            Ok(Ok(problem)) => Err(from_worker(&problem)),
            Ok(Err(_)) => Err(LOST_HOST.into()),
            Err(_) => Err(silent.into()),
        }
    }

    /// Asks the helper in a person's sandbox something that has one answer. Otherwise says why
    /// there is none, in words to show them.
    pub async fn ask(
        &self,
        host: Uuid,
        sandbox: Uuid,
        owner: Uuid,
        request: helper_request::Body,
    ) -> Result<helper_reply::Body, String> {
        let mut stream = self.open_sandbox(host, sandbox, owner, false).await?;
        let request = HelperRequest {
            body: Some(request),
        };
        let answer = async {
            streams::write(&mut stream, &request).await?;
            streams::read(&mut stream).await
        };
        only_answer(answer).await
    }
}

/// What a helper says to something that has one answer. Otherwise says why there is none, in
/// words to show the owner.
pub async fn only_answer(
    answer: impl Future<Output = io::Result<HelperReply>>,
) -> Result<helper_reply::Body, String> {
    match timeout(ANSWER_TIMEOUT, answer).await {
        Ok(Ok(HelperReply { body: Some(body) })) => match body {
            helper_reply::Body::Problem(problem) => Err(short(&problem)),
            body => Ok(body),
        },
        Ok(_) => Err(LOST_HOST.into()),
        Err(_) => Err(SILENT.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_that_a_helper_names_is_short() {
        let said = short(&format!("no\0 room\n{}", "x".repeat(100_000)));
        assert!(said.starts_with("no[U+0000] room[U+000A]xxx"), "{said}");
        assert!(said.len() < 350);
    }

    #[test]
    fn a_workers_explanation_is_one_line() {
        let said = from_worker("Node can't start:\nno room\u{202e}");
        assert_eq!(said, "Node can't start: no room[U+202E]");
        assert_eq!(from_worker(&"x".repeat(2000)).len(), LONGEST_FROM_WORKER);
    }
}
