//! The program the worker puts in every sandbox. It is a static Linux program,
//! so it runs in any image without needing anything else there.

mod commands;
mod files;

use std::{io, process::ExitCode};

use rustix::process::{WaitOptions, wait};
use swarm_protocol::{
    SANDBOX_REQUESTS,
    streams::{self, Stream, accept},
    v1::{Done, HelperReply, HelperRequest, helper_reply, helper_request::Body},
};
use tokio::{
    io::{AsyncWriteExt, WriteHalf, join, split, stdin, stdout},
    signal::unix::{SignalKind, signal},
};

/// Where relative paths start.
const WORKSPACE: &str = "/workspace";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let result = match arguments.next().as_ref().and_then(|mode| mode.to_str()) {
        Some("init") => init().await,
        Some("serve") => {
            accept(join(stdin(), stdout()), SANDBOX_REQUESTS, handle).await;
            Ok(())
        }
        Some("supervise") => commands::supervise(arguments.collect()).await,
        _ => Err(io::Error::other(
            "the OpenCode Swarm worker runs this inside sandboxes",
        )),
    };
    // Leave at once, without waiting for reads that may never end.
    match result {
        Ok(()) => std::process::exit(0),
        Err(error) => {
            eprintln!("swarm-helper: {error}");
            std::process::exit(1)
        }
    }
}

/// Keeps the sandbox running until it is asked to stop. As its first process, it
/// also cleans up after any whose parents have ended.
async fn init() -> io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut child_ended = signal(SignalKind::child())?;
    loop {
        while let Ok(Some(_)) = wait(WaitOptions::NOHANG) {}
        tokio::select! {
            _ = terminate.recv() => return Ok(()),
            _ = child_ended.recv() => {}
        }
    }
}

/// Answers one request. Fails quietly if whoever asked has left.
async fn handle(mut stream: Stream) {
    let Ok(request) = streams::read::<HelperRequest>(&mut stream).await else {
        return;
    };
    let (mut from, to) = split(stream);
    let mut replies = Replies(to);
    let result = match request.body {
        Some(Body::Run(run)) => commands::run(run, &mut from, &mut replies).await,
        Some(Body::ReadFile(read)) => files::read(&read.path, &mut replies).await,
        Some(Body::WriteFile(write)) => files::write(&write.path, &mut from).await,
        Some(Body::ListFolder(list)) => files::list(&list.path, &mut replies).await,
        Some(Body::Remove(remove)) => files::remove(&remove.path, remove.recursive).await,
        None => Err(Stop::Problem("This sandbox is too old for that.".into())),
    };
    let last = match result {
        Ok(last) => last,
        Err(Stop::Problem(problem)) => helper_reply::Body::Problem(problem),
        Err(Stop::Canceled) => return,
    };
    if replies.send(last).await.is_ok() {
        let _ = replies.0.shutdown().await;
    }
}

const DONE: helper_reply::Body = helper_reply::Body::Done(Done {});

/// Why a request ended early.
enum Stop {
    Problem(String),
    /// Whoever asked has left.
    Canceled,
}

struct Replies(WriteHalf<Stream>);

impl Replies {
    async fn send(&mut self, body: helper_reply::Body) -> Result<(), Stop> {
        let reply = HelperReply { body: Some(body) };
        let sent = streams::write(&mut self.0, &reply).await;
        sent.map_err(|_| Stop::Canceled)
    }
}
