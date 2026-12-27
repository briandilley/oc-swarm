//! The program the worker puts in every sandbox. It is a static Linux program,
//! so it runs in any image without needing anything else there.

#[cfg(target_os = "linux")]
mod boot;
#[cfg(target_os = "linux")]
mod browse;
mod commands;
mod files;

use std::{io, net::Ipv4Addr, process::ExitCode, time::Duration};

use rustix::process::{WaitOptions, wait};
use swarm_protocol::{
    PROXY_PORT, SANDBOX_CONNECTIONS, SANDBOX_REQUESTS,
    streams::{self, End, Opener, Stream},
    v1::{Connect, Done, HelperReply, HelperRequest, helper_reply, helper_request::Body},
};
use tokio::{
    io::{AsyncWriteExt, WriteHalf, copy, copy_bidirectional, join, sink, split, stdin, stdout},
    net::{TcpListener, TcpStream},
    signal::unix::{SignalKind, signal},
    time::sleep,
};

/// Where relative paths start.
const WORKSPACE: &str = "/workspace";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let result = match arguments.next().as_ref().and_then(|mode| mode.to_str()) {
        Some("init") => init().await,
        Some("serve") => {
            let end = End::Far(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
            let (opener, work) = streams::connect(join(stdin(), stdout()), end, handle);
            tokio::select! {
                () = work => {}
                () = proxy(opener) => {}
            }
            Ok(())
        }
        Some(commands::SUPERVISE) => commands::supervise(arguments.collect()).await,
        #[cfg(target_os = "linux")]
        Some("boot") => boot::start(boot::boot),
        #[cfg(target_os = "linux")]
        Some("fill") => boot::start(boot::fill),
        #[cfg(target_os = "linux")]
        Some("virtual-machine") => boot::virtual_machine().await,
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

/// Passes connections to the worker, which decides what they may reach.
async fn proxy(opener: Opener) {
    let listener = loop {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, PROXY_PORT)).await {
            Ok(listener) => break listener,
            // Another program may be using it, or the last helper is just leaving.
            Err(_) => sleep(Duration::from_secs(1)).await,
        }
    };
    loop {
        let Ok((mut program, _)) = listener.accept().await else {
            // Too many open files, for example.
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        let opener = opener.clone();
        tokio::spawn(async move {
            if let Ok(mut worker) = opener.open().await {
                let _ = copy_bidirectional(&mut program, &mut worker).await;
            }
        });
    }
}

/// Answers one request. Fails quietly if whoever asked has left.
async fn handle(mut stream: Stream) {
    let Ok(request) = streams::read::<HelperRequest>(&mut stream).await else {
        return;
    };
    if let Some(Body::Connect(connect)) = request.body {
        return pass_on(stream, connect).await;
    }
    let (mut from, to) = split(stream);
    let mut replies = Replies(to);
    let result = match request.body {
        Some(Body::Run(run)) => commands::run(run, &mut from, &mut replies).await,
        #[cfg(target_os = "linux")]
        Some(Body::ReadFile(read)) => browse::read(&read.path, &mut replies).await,
        #[cfg(target_os = "linux")]
        Some(Body::ListFolder(list)) => browse::list(list, &mut replies).await,
        #[cfg(target_os = "linux")]
        Some(Body::PackFolder(pack)) => browse::pack(pack, &mut replies).await,
        #[cfg(target_os = "linux")]
        Some(Body::Upload(upload)) => browse::upload(upload, &mut from).await,
        Some(Body::WriteFile(write)) => files::write(&write.path, &mut from).await,
        Some(Body::ListFiles(list)) => {
            files::list_all(&list.path, list.with_contents, &mut replies).await
        }
        Some(Body::End(end)) => commands::end(&end.groups).await,
        Some(Body::Remove(remove)) => files::remove(&remove).await,
        Some(Body::Resolve(resolve)) => files::resolve(&resolve.path).await,
        _ => Err(Stop::Problem("This sandbox is too old for that.".into())),
    };
    let last = match result {
        Ok(last) => last,
        Err(Stop::Problem(problem)) => helper_reply::Body::Problem(problem),
        Err(Stop::Canceled) => return,
    };
    if replies.send(last).await.is_ok() {
        let _ = replies.0.shutdown().await;
        // Whoever asked may still be sending, and only reads the answer after that.
        let _ = copy(&mut from, &mut sink()).await;
    }
}

/// Connects whoever asked to a program in the sandbox.
async fn pass_on(mut stream: Stream, to: Connect) {
    let port = u16::try_from(to.port).unwrap_or_default();
    let program = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await;
    let body = match &program {
        Ok(_) => DONE,
        Err(_) => helper_reply::Body::Problem(format!("Nothing answers on port {}.", to.port)),
    };
    let reply = HelperReply { body: Some(body) };
    if streams::write(&mut stream, &reply).await.is_err() {
        return;
    }
    match program {
        Ok(mut program) => drop(copy_bidirectional(&mut stream, &mut program).await),
        Err(_) => drop(stream.shutdown().await),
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
