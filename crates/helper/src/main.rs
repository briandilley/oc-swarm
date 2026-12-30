//! The program the worker puts in every sandbox. For Linux it is a static program, so it runs in
//! any image without needing anything else there. On macOS, sandboxes run directly on the computer,
//! so everything about containers and virtual machines is left out.

#[cfg(target_os = "linux")]
mod boot;
mod browse;
mod commands;
#[cfg(target_os = "macos")]
mod confined;
#[cfg(target_os = "linux")]
mod device;
mod files;
#[cfg(target_os = "linux")]
mod handover;
mod kept;
#[cfg(target_os = "macos")]
mod libproc;
mod logins;
#[cfg(any(target_os = "linux", test))]
mod lookups;
mod memory;
mod models;
#[cfg(target_os = "linux")]
mod network;
mod own_programs;
mod ports;
mod processes;
mod programs;
mod reach;
mod terminals;

use std::{
    env::{current_exe, var_os},
    ffi::OsString,
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::OnceLock,
    time::Duration,
};

use rustix::process::{WaitOptions, wait};
use swarm_protocol::{
    AGENT_DAEMON, AGENT_PORT, AGENT_SOCKET, NO_PROXY, PROXY_PORT, SANDBOX_CONNECTIONS,
    SANDBOX_REQUESTS, SHARES_COMPUTER, WORKSPACE,
    streams::{self, End, Opener, Stream},
    v1::{Connect, Done, Folders, HelperReply, HelperRequest, helper_reply, helper_request::Body},
};
use tokio::{
    io::{
        AsyncRead, AsyncWrite, AsyncWriteExt, WriteHalf, copy, copy_bidirectional, join, sink,
        split, stdin, stdout,
    },
    net::{TcpListener, TcpStream, UnixStream},
    process::Command,
    signal::unix::{SignalKind, signal},
    time::sleep,
};

/// What the helper finds around it.
#[derive(Clone, Copy, PartialEq)]
enum Around {
    /// Nothing but this sandbox. It only reaches what our proxy lets it.
    OnlyProxy,
    /// Nothing but this sandbox, which has the normal network.
    Network,
    /// A computer that others use at the same time.
    Others,
}

static AROUND: OnceLock<Around> = OnceLock::new();

fn around() -> Around {
    *AROUND.get().unwrap_or(&Around::OnlyProxy)
}

/// In the home folder, and only for its owner. Short, because the whole path may have at most 103
/// bytes on macOS.
const DAEMON: &str = ".swarm-agent/socket";
/// Where the agent daemon listens, if one runs here and others share the computer.
static DAEMON_SOCKET: OnceLock<PathBuf> = OnceLock::new();

/// Why nothing may run here, although the helper does.
static PROBLEM: OnceLock<String> = OnceLock::new();

/// Where relative paths start.
fn workspace() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| var_os(WORKSPACE.0).map_or_else(|| WORKSPACE.1.into(), PathBuf::from))
}

/// Where the worker has put this program and others.
fn programs() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let own = current_exe().ok();
        let folder = own.as_deref().and_then(Path::parent);
        folder.unwrap_or(Path::new("/.swarm")).into()
    })
}

fn folders() -> Folders {
    let text = |folder: &Path| folder.to_string_lossy().into_owned();
    Folders {
        workspace: text(workspace()),
        home: var_os("HOME").map_or_else(String::new, |home| text(Path::new(&home))),
        programs: text(programs()),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut arguments = std::env::args_os();
    let name = arguments.next().unwrap_or_default();
    if Path::new(&name).ends_with(logins::GH) {
        let Err(error) = logins::gh(arguments.collect()).await;
        eprintln!("gh: {error}");
        return ExitCode::FAILURE;
    }
    let result = match arguments.next().as_ref().and_then(|mode| mode.to_str()) {
        Some("init") => init().await,
        Some("serve") => {
            let end = End::Far(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
            let around = match arguments.next() {
                Some(how) if how == NO_PROXY => Around::Network,
                Some(how) if how == SHARES_COMPUTER => Around::Others,
                _ => Around::OnlyProxy,
            };
            // Nothing there keeps others away, so it must not act as if it were alone.
            if cfg!(target_os = "macos") && around != Around::Others {
                eprintln!("swarm-helper: on macOS, others always share the computer");
                return ExitCode::FAILURE;
            }
            let around = *AROUND.get_or_init(|| around);
            if around == Around::Others && arguments.next().is_some_and(|what| what == AGENT_DAEMON)
            {
                let home = var_os("HOME").unwrap_or_default();
                DAEMON_SOCKET.get_or_init(|| Path::new(&home).join(DAEMON));
            }
            #[cfg(target_os = "macos")]
            let port = match DAEMON_SOCKET.get() {
                Some(_) => match confined::prepare().await {
                    Ok(port) => Some(port),
                    // The worker hears that with its first question.
                    Err(problem) => {
                        PROBLEM.get_or_init(|| problem);
                        None
                    }
                },
                None => None,
            };
            let (opener, work) = streams::connect(join(stdin(), stdout()), end, handle);
            #[cfg(target_os = "macos")]
            if let Some(port) = port {
                tokio::spawn(confined::proxy(port, opener.clone()));
            }
            tokio::select! {
                () = work => {}
                () = proxy(opener.clone()), if around == Around::OnlyProxy => {}
                // Anyone on the computer could use this port, and so the owner's models.
                () = models(opener.clone()), if around != Around::Others => {}
                () = logins(opener) => {}
            }
            Ok(())
        }
        Some("answer") => {
            let (port, secret) = (next(&mut arguments), next(&mut arguments));
            reach::answer(&port, &secret).await
        }
        Some("reach") => {
            let secret = next(&mut arguments);
            let places = arguments.map(|place| place.to_string_lossy().into_owned());
            reach::reach(secret, places.collect()).await;
            Ok(())
        }
        #[cfg(target_os = "macos")]
        Some(confined::TRY) => {
            let (proxy, other) = (next(&mut arguments), next(&mut arguments));
            confined::ways_out(&proxy, &other, arguments.next().is_some())
        }
        Some("sum") => files::print_sum(Path::new(&arguments.next().unwrap_or_default())),
        Some(commands::SUPERVISE) => commands::supervise(arguments.collect()).await,
        Some(commands::BEGIN) => commands::begin(&arguments.collect::<Vec<_>>()),
        Some(logins::GIT) => logins::git(arguments.next()).await,
        Some(terminals::SUPERVISE) => {
            let is_shell = arguments
                .next()
                .is_some_and(|kind| kind == terminals::SHELL);
            terminals::supervise(is_shell, arguments.collect()).await
        }
        Some(terminals::ENTER) => terminals::enter(&arguments.collect::<Vec<_>>()),
        #[cfg(target_os = "linux")]
        Some("boot") => boot::start(boot::boot),
        #[cfg(target_os = "linux")]
        Some("fill") => boot::start(boot::fill),
        #[cfg(target_os = "linux")]
        Some("network") => handover::serve(&next(&mut arguments)).await,
        #[cfg(target_os = "linux")]
        Some("make-network") => handover::hand_over(&next(&mut arguments)).await,
        #[cfg(target_os = "linux")]
        Some("virtual-machine") => {
            let network = boot::Network::from(&next(&mut arguments));
            boot::virtual_machine(network).await
        }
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

/// What commands get besides what is there already. Only those of agents and people are `for_people`.
fn environment(for_people: bool) -> Vec<(OsString, OsString)> {
    let models = (around() != Around::Others).then(models::address);
    let daemon = DAEMON_SOCKET.get();
    let daemon = daemon.map(|socket| (AGENT_SOCKET.into(), socket.into()));
    let own = if for_people {
        own_programs::folders()
    } else {
        Vec::new()
    };
    let all = logins::environment(own).into_iter();
    let all = all.chain(own_programs::language().filter(|_| for_people));
    #[cfg(target_os = "macos")]
    let all = all.chain(confined::environment());
    all.chain(models).chain(daemon).collect()
}

/// This program once more, to look after a command. In a terminal, that is for a person.
fn supervisor(in_terminal: bool) -> io::Result<Command> {
    #[cfg(target_os = "macos")]
    {
        use confined::What;

        let what = if in_terminal {
            What::SignIn
        } else {
            What::Daemon
        };
        if let Some(command) = confined::command(what) {
            return command;
        }
    }
    let _ = in_terminal;
    processes::own_file().map(Command::new)
}

fn next(arguments: &mut impl Iterator<Item = OsString>) -> String {
    let next = arguments.next().unwrap_or_default();
    next.to_string_lossy().into_owned()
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
    listen(PROXY_PORT, |program| {
        connect_to_worker(program, opener.clone())
    })
    .await;
}

/// Handles every connection that a program in the sandbox makes to one of our ports.
async fn listen<F>(port: u16, handle: impl Fn(TcpStream) -> F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let listener = loop {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            Ok(listener) => break listener,
            // Another program may be using it, or the last helper is just leaving.
            Err(_) => sleep(Duration::from_secs(1)).await,
        }
    };
    loop {
        let Ok((program, _)) = listener.accept().await else {
            // Too many open files, for example.
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        tokio::spawn(handle(program));
    }
}

/// Offers the shared models of the sandbox's owner. Works without the proxy too.
async fn models(opener: Opener) {
    listen(swarm_protocol::MODELS_PORT, |program| {
        models::pass_on(program, opener.clone())
    })
    .await;
}

/// The same for `git` and `gh`, which ask the server for a login. Works without the proxy, and
/// nothing else can take its place by using the port.
async fn logins(opener: Opener) {
    use std::io::Write;

    let mut failed = 0;
    loop {
        let listener = match logins::listen() {
            Ok(listener) => listener,
            Err(error) => {
                // At first, the last helper may just be leaving.
                failed += 1;
                if failed == 50 {
                    let _ = writeln!(
                        io::stderr(),
                        "swarm-helper: can't open the socket for logins: {error}"
                    );
                }
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        failed = 0;
        while let Ok((program, _)) = listener.accept().await {
            if around() != Around::Others || logins::is_ours(&program) {
                tokio::spawn(connect_to_worker(program, opener.clone()));
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
}

async fn connect_to_worker(mut program: impl AsyncRead + AsyncWrite + Unpin, opener: Opener) {
    if let Ok(mut worker) = opener.open().await {
        let _ = copy_bidirectional(&mut program, &mut worker).await;
    }
}

/// Answers one request. Fails quietly if whoever asked has left.
async fn handle(mut stream: Stream) {
    let Ok(request) = streams::read::<HelperRequest>(&mut stream).await else {
        return;
    };
    if let Some(problem) = PROBLEM.get() {
        return join_with(stream, Err::<UnixStream, _>(problem.clone())).await;
    }
    if let Some(Body::Connect(connect)) = request.body {
        return pass_on(stream, connect).await;
    }
    let (mut from, to) = split(stream);
    let mut replies = Replies(to);
    let result = match request.body {
        Some(Body::Run(run)) => commands::run(run, &mut from, &mut replies).await,
        Some(Body::ReadFile(read)) => browse::read(&read.path, &mut replies).await,
        Some(Body::ListFolder(list)) => browse::list(list, &mut replies).await,
        Some(Body::PackFolder(pack)) => browse::pack(pack, &mut replies).await,
        Some(Body::Upload(upload)) => browse::upload(upload, &mut from).await,
        Some(Body::PromptFile(file)) => browse::prompt_file(file, &mut from).await,
        Some(Body::WriteFile(write)) => files::write(&write.path, &mut from).await,
        Some(Body::ListFiles(list)) => {
            files::list_all(&list.path, list.with_contents, &mut replies).await
        }
        Some(Body::End(end)) => commands::end(&end.groups).await,
        Some(Body::Remove(remove)) => files::remove(&remove).await,
        Some(Body::AskFolders(_)) => Ok(helper_reply::Body::Folders(folders())),
        Some(Body::Resolve(resolve)) => files::resolve(&resolve.path).await,
        Some(Body::StartTerminal(start)) => terminals::start(start),
        Some(Body::ShowTerminal(show)) => terminals::show(show, &mut from, &mut replies).await,
        Some(Body::ListTerminals(list)) => Ok(terminals::list(list.with_programs)),
        Some(Body::EndTerminals(end)) => terminals::end(end).await,
        Some(Body::ListPorts(_)) => ports::list().await,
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
async fn pass_on(stream: Stream, to: Connect) {
    let port = u16::try_from(to.port).unwrap_or_default();
    if port == AGENT_PORT
        && let Some(socket) = DAEMON_SOCKET.get()
    {
        let daemon = UnixStream::connect(socket).await.ok();
        let daemon = daemon.filter(logins::is_ours);
        return join_with(stream, daemon.ok_or("The agent isn't answering.".into())).await;
    }
    // Where `localhost` leads, some development servers only listen on the newer kind of address.
    let places = [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ];
    let program = if let Some(problem) = own_port(port) {
        Err(problem)
    } else {
        let program = connect(places).await;
        program.map_err(|error| match error.kind() {
            io::ErrorKind::TimedOut if around() == Around::Others => format!(
                "The program on port {} hasn't accepted the connection for {} seconds. It may be \
                 busy or stuck. Try again, or restart the program.",
                to.port,
                ports::LONGEST_ACCEPT.as_secs()
            ),
            _ => format!("Nothing answers on port {}.", to.port),
        })
    };
    join_with(stream, program).await;
}

/// Says whether there is a program, and connects both if so.
async fn join_with(
    mut stream: Stream,
    program: Result<impl AsyncRead + AsyncWrite + Unpin, String>,
) {
    let body = match &program {
        Ok(_) => DONE,
        Err(problem) => helper_reply::Body::Problem(problem.clone()),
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

async fn connect(places: [SocketAddr; 2]) -> io::Result<TcpStream> {
    if around() == Around::Others {
        return ports::connect_to_ours(places).await;
    }
    TcpStream::connect(&places[..]).await
}

/// Why nobody can open this port, if the helper needs it.
fn own_port(port: u16) -> Option<String> {
    match around() {
        Around::Others => None,
        around => swarm_protocol::own_port(port, around == Around::OnlyProxy),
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
