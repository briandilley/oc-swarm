//! Gives `git` and `gh` their owner's login at a Git host, each time they need it. It comes
//! from the server and is never written to a file, so nothing is left of it here once it has
//! ended. Any program in the sandbox could ask in the same way.

use std::{
    convert::Infallible,
    env::{join_paths, split_paths, var, var_os},
    ffi::{OsStr, OsString},
    fs::{self, Permissions},
    io,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use rustix::process::geteuid;
use swarm_protocol::{
    LOGINS, NOT_APPROVED, PROXY_PORT,
    streams::{read, write},
    v1::{Login, LoginRequest},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, stdin},
    net::{TcpStream, UnixListener, UnixStream},
    time::{sleep, timeout},
};

use crate::{Around, around, own_programs, programs};

pub const GIT: &str = "git-login";
pub const GH: &str = "gh";

/// Only visible in this sandbox, and not a file. Only Linux has such names. On macOS, others always
/// share the computer, so it uses the one below.
const SOCKET: &str = "\0swarm-logins";
/// Everyone on a computer sees names like the one above. So a sandbox that shares it with others has
/// a socket in a private folder of its home instead, and this tells programs where.
const OWN_SOCKET: &str = "SWARM_LOGINS";
const OWN_FOLDER: &str = ".swarm-logins";
const GITHUB: &str = "github.com";
/// What `gh` needs for nearly everything, unlike `git`.
const GITHUB_API: &str = "api.github.com";
/// The server may first have to get a new login from the Git host.
const TIME_LIMIT: Duration = Duration::from_secs(60);
/// The helper is away for a moment after its worker was updated.
const TRIES: u32 = 20;
const PAUSE: Duration = Duration::from_millis(250);
/// It only explains why something won't work, so nobody waits long for that.
const LOOK_TIME_LIMIT: Duration = Duration::from_secs(5);
const LONGEST_HEAD: usize = 4096;

pub const NO_HELPER: &str =
    "This sandbox isn't connected to OpenCode Swarm right now. Try again shortly.";
const NO_GH: &str = "gh isn't installed in this sandbox. Ask an administrator to add it to this \
    machine's image, or to use the standard setup, which has it. New sandboxes then have it, and \
    yours has it after a reset.";
const NO_API: &str = "gh can't reach GitHub, because sandboxes on this machine may not connect to \
    api.github.com. Ask an administrator to add api.github.com to the approved destinations, \
    under \"Internet access\" in the machine's settings.";

/// What every command gets, so that `git` and `gh` find us. Those of agents and people are `for_people`, and
/// also find programs that they installed.
pub fn environment(for_people: bool) -> Vec<(OsString, OsString)> {
    // After those that are there already.
    let count = var("GIT_CONFIG_COUNT").ok();
    let count: usize = count.and_then(|count| count.parse().ok()).unwrap_or(0);
    let mut all: Vec<(OsString, OsString)> = vec![
        ("GIT_CONFIG_COUNT".into(), (count + 1).to_string().into()),
        // Git asks this one last, after any that people set up themselves.
        (
            format!("GIT_CONFIG_KEY_{count}").into(),
            format!("credential.https://{GITHUB}.helper").into(),
        ),
        (
            format!("GIT_CONFIG_VALUE_{count}").into(),
            format!("{}/helper {GIT}", programs().display()).into(),
        ),
        (
            "GIT_CONFIG_SYSTEM".into(),
            programs().join("gitconfig").into(),
        ),
    ];
    // Also if there is no other `gh`, because ours says how to get it.
    let path = var_os("PATH").unwrap_or_default();
    if !path.is_empty() {
        let mut folders = vec![instead()];
        if for_people {
            folders.extend(own_programs::folders());
            folders.extend(split_paths(&path));
        } else {
            folders.extend(own_programs::system_first(&path));
        }
        if let Ok(path) = join_paths(folders) {
            all.push(("PATH".into(), path));
        }
    }
    if around() == Around::Others {
        all.push((OWN_SOCKET.into(), own_folder().join("socket").into()));
    }
    all
}

fn own_folder() -> PathBuf {
    Path::new(&var_os("HOME").unwrap_or_default()).join(OWN_FOLDER)
}

/// Our programs with the names of others.
fn instead() -> PathBuf {
    programs().join("bin")
}

/// The `gh` that isn't ours. It gets a login, so never one that something put in the home folder, and one in
/// `/usr/local` only if there is no other.
fn find_gh(path: &OsStr) -> Option<PathBuf> {
    let own = own_programs::folders();
    own_programs::system_first(path)
        .filter(|folder| *folder != instead() && !own.contains(folder))
        .map(|folder| folder.join(GH))
        .find(|file| file.is_file())
}

/// Where programs in the sandbox ask.
pub fn listen() -> io::Result<UnixListener> {
    if around() != Around::Others {
        return UnixListener::bind(SOCKET);
    }
    listen_in_home("socket")
}

fn listen_in_home(name: &str) -> io::Result<UnixListener> {
    let folder = own_folder();
    let made = fs::create_dir(&folder);
    made.or_else(|error| unless(error, io::ErrorKind::AlreadyExists))?;
    fs::set_permissions(&folder, Permissions::from_mode(0o700))?;
    // The last helper leaves it there.
    let socket = folder.join(name);
    let removed = fs::remove_file(&socket);
    removed.or_else(|error| unless(error, io::ErrorKind::NotFound))?;
    UnixListener::bind(socket)
}

/// Why nobody listens in this sandbox's home, in words to show. The helper there can't tell, but it does
/// the same as this.
fn explain_silence() -> io::Error {
    let folder = own_folder();
    let Err(error) = listen_in_home("check") else {
        let _ = fs::remove_file(folder.join("check"));
        return io::Error::other(NO_HELPER);
    };
    let folder = folder.display();
    io::Error::other(format!(
        "This sandbox can't give git and gh your login, because it can't open a socket in {folder}: \
         {error}. Make sure that this is a folder that you may change, and that the disk isn't full. \
         Then try again."
    ))
}

fn unless(error: io::Error, fine: io::ErrorKind) -> io::Result<()> {
    if error.kind() == fine {
        Ok(())
    } else {
        Err(error)
    }
}

/// Whether the other end has our user number. Only matters if others share the computer, and the
/// folder of the socket keeps them out as well.
pub fn is_ours(stream: &UnixStream) -> bool {
    let other = stream.peer_cred();
    other.is_ok_and(|other| other.uid() == geteuid().as_raw())
}

/// Answers `git`, in the way that `git help credential` describes.
pub async fn git(action: Option<OsString>) -> io::Result<()> {
    // It also says when a login worked or didn't, but there is nothing to save or forget.
    if action.as_deref() != Some(OsStr::new("get")) {
        return Ok(());
    }
    let (mut protocol, mut host) = (String::new(), String::new());
    let mut lines = BufReader::new(stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        match line.split_once('=') {
            Some(("protocol", value)) => protocol = value.into(),
            Some(("host", value)) => host = value.into(),
            Some(_) => {}
            None => break,
        }
    }
    if protocol != "https" {
        return Ok(());
    }
    match ask(&host).await {
        Ok(login) if !login.password.is_empty() => {
            let (name, password, until) = (login.username, login.password, login.expires_at);
            println!("username={name}\npassword={password}\npassword_expiry_utc={until}");
        }
        Ok(_) => {}
        Err(problem) => {
            eprintln!("OpenCode Swarm: {problem}");
            std::process::exit(1);
        }
    }
    Ok(())
}

/// Becomes the real `gh`, with the login unless there is another one.
pub async fn gh(arguments: Vec<OsString>) -> io::Result<Infallible> {
    let path = var_os("PATH").unwrap_or_default();
    let Some(real) = find_gh(&path) else {
        eprintln!("OpenCode Swarm: {NO_GH}");
        // What a shell says about a program that it can't find.
        std::process::exit(127);
    };
    let mut command = Command::new(&real);
    command.args(&arguments);
    if needs_github(&arguments) && is_api_refused().await {
        // It still runs, because it may do something else there.
        eprintln!("OpenCode Swarm: {NO_API}");
    }
    if needs_login(&arguments) && !has_own(&real) {
        match ask(GITHUB).await {
            Ok(login) if !login.password.is_empty() => {
                command.env("GH_TOKEN", login.password);
            }
            Ok(_) => {}
            // What it is asked to do may work without one.
            Err(problem) => eprintln!("OpenCode Swarm: {problem}"),
        }
    }
    Err(command.exec())
}

fn needs_github(arguments: &[OsString]) -> bool {
    let first = arguments.first().map(|one| one.to_string_lossy());
    let alone = [
        "help",
        "--help",
        "version",
        "--version",
        "completion",
        "config",
        "alias",
    ];
    first.is_some_and(|first| !alone.contains(&&*first))
}

fn needs_login(arguments: &[OsString]) -> bool {
    let words: Vec<_> = arguments.iter().filter_map(|one| one.to_str()).collect();
    match words.as_slice() {
        // These are for logins that `gh` keeps itself. It refuses them while it gets one.
        ["auth", action, ..] => ["status", "token", "git-credential"].contains(action),
        _ => needs_github(arguments),
    }
}

/// Asks our proxy, if `gh` will use that. Only the worker knows what the machine allows. An approval doesn't help if the
/// name leads to a private network.
async fn is_api_refused() -> bool {
    let is = |name: &str, value: &str| var(name).is_ok_and(|one| one == value);
    let ours = format!("http://127.0.0.1:{PROXY_PORT}");
    let elsewhere = var_os("GH_HOST").is_some_and(|host| host != GITHUB);
    if elsewhere || !(is("HTTPS_PROXY", &ours) || is("https_proxy", &ours)) {
        return false;
    }
    let answer = timeout(LOOK_TIME_LIMIT, async {
        let mut stream = TcpStream::connect(("127.0.0.1", PROXY_PORT)).await?;
        open(&mut stream, &format!("{GITHUB_API}:443")).await
    });
    matches!(answer.await, Ok(Ok(head)) if head.starts_with("HTTP/1.1 403 ") && head.contains(NOT_APPROVED))
}

/// Whether someone gave this `gh` a login, which then counts.
fn has_own(gh: &Path) -> bool {
    let given = ["GH_TOKEN", "GITHUB_TOKEN"].map(|name| var_os(name).unwrap_or_default());
    // It only looks at its settings for this.
    let mut find = Command::new(gh);
    find.args(["auth", "token", "--hostname", GITHUB])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    given.iter().any(|one| !one.is_empty()) || find.status().is_ok_and(|status| status.success())
}

/// Asks the server, through the helper that serves this sandbox and the worker.
async fn ask(host: &str) -> io::Result<Login> {
    let answer = timeout(TIME_LIMIT, async {
        let mut stream = connect().await?;
        reach(&mut stream, LOGINS).await?;
        let request = LoginRequest {
            host: host.into(),
            clone: var("SWARM_CLONE").unwrap_or_default(),
        };
        write(&mut stream, &request).await?;
        read::<Login>(&mut stream).await
    });
    let login = match answer.await {
        Ok(Ok(login)) => login,
        Ok(Err(error)) if error.kind() == io::ErrorKind::Other => return Err(error),
        // The connection was lost.
        _ => return Err(io::Error::other(NO_HELPER)),
    };
    if login.problem.is_empty() {
        Ok(login)
    } else {
        Err(io::Error::other(login.problem))
    }
}

/// Asks the worker for a connection to a part of the server. An error with the kind `Other` has
/// words to show.
pub async fn reach(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    part: &str,
) -> io::Result<()> {
    let head = open(stream, &format!("{part}:80")).await?;
    if head.starts_with("HTTP/1.1 200 ") {
        return Ok(());
    }
    let mut lines = head.lines();
    let problem = lines.find_map(|line| line.strip_prefix("X-Swarm-Problem: "));
    Err(io::Error::other(problem.unwrap_or(NO_HELPER).to_owned()))
}

/// Asks the worker for a connection, and returns the head of its answer.
async fn open(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), to: &str) -> io::Result<String> {
    let head = format!("CONNECT {to} HTTP/1.1\r\n\r\n");
    stream.write_all(head.as_bytes()).await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > LONGEST_HEAD {
            return Err(io::ErrorKind::InvalidData.into());
        }
        head.push(stream.read_u8().await?);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

async fn connect() -> io::Result<UnixStream> {
    let own = var_os(OWN_SOCKET);
    let socket = own.as_deref().unwrap_or(OsStr::new(SOCKET));
    let mut tries = 1;
    let stream = loop {
        match UnixStream::connect(socket).await {
            Err(_) if tries < TRIES => sleep(PAUSE).await,
            Err(_) if own.is_some() => return Err(explain_silence()),
            done => break done?,
        }
        tries += 1;
    };
    if own.is_some() && !is_ours(&stream) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gh_only_asks_when_it_may_need_a_login() {
        for (line, github, login) in [
            ("pr create", true, true),
            ("api user", true, true),
            ("auth status", true, true),
            ("auth token", true, true),
            ("auth login", true, false),
            ("auth login --with-token", true, false),
            ("auth setup-git", true, false),
            ("auth", true, true),
            ("--version", false, false),
            ("help pr", false, false),
            ("config set editor vi", false, false),
            ("", false, false),
        ] {
            let words: Vec<_> = line.split_whitespace().map(OsString::from).collect();
            assert_eq!(needs_github(&words), github, "{line}");
            assert_eq!(needs_login(&words), login, "{line}");
        }
    }
}
