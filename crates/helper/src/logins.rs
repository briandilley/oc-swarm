//! Gives `git` and `gh` their owner's login at a Git host, each time they need it. It comes
//! from the server and is never written to a file, so nothing is left of it here once it has
//! ended. Any program in the sandbox could ask in the same way.

use std::{
    convert::Infallible,
    env::{join_paths, split_paths, var, var_os},
    ffi::{OsStr, OsString},
    io,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use swarm_protocol::{
    LOGINS,
    streams::{read, write},
    v1::{Login, LoginRequest},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, stdin},
    net::{UnixListener, UnixStream},
    time::{sleep, timeout},
};

pub const GIT: &str = "git-login";
pub const GH: &str = "gh";

/// Our programs with the names of others.
const PROGRAMS: &str = "/.swarm/bin";
/// Only visible in this sandbox, and not a file.
const SOCKET: &str = "\0swarm-logins";
const GITHUB: &str = "github.com";
/// The server may first have to get a new login from the Git host.
const TIME_LIMIT: Duration = Duration::from_secs(60);
/// The helper is away for a moment after its worker was updated.
const TRIES: u32 = 20;
const PAUSE: Duration = Duration::from_millis(250);
const LONGEST_HEAD: usize = 4096;

const NO_HELPER: &str =
    "This sandbox isn't connected to OpenCode Swarm right now. Try again shortly.";

/// What every command gets, so that `git` and `gh` find us.
pub fn environment() -> Vec<(OsString, OsString)> {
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
            format!("/.swarm/helper {GIT}").into(),
        ),
        ("GIT_CONFIG_SYSTEM".into(), "/.swarm/gitconfig".into()),
    ];
    // Only if there is one, or scripts would think that it is installed.
    let path = var_os("PATH").unwrap_or_default();
    if find_gh(&path).is_some() {
        let folders = [PathBuf::from(PROGRAMS)]
            .into_iter()
            .chain(split_paths(&path));
        if let Ok(path) = join_paths(folders) {
            all.push(("PATH".into(), path));
        }
    }
    all
}

/// The `gh` that isn't ours.
fn find_gh(path: &OsStr) -> Option<PathBuf> {
    split_paths(path)
        .filter(|folder| folder != Path::new(PROGRAMS))
        .map(|folder| folder.join(GH))
        .find(|file| file.is_file())
}

/// Where programs in the sandbox ask.
pub fn listen() -> io::Result<UnixListener> {
    UnixListener::bind(SOCKET)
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
        eprintln!("gh: not found");
        std::process::exit(127);
    };
    let mut command = Command::new(&real);
    command.args(&arguments);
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

fn needs_login(arguments: &[OsString]) -> bool {
    let words: Vec<_> = arguments.iter().filter_map(|one| one.to_str()).collect();
    match words.as_slice() {
        []
        | [
            "help" | "--help" | "version" | "--version" | "completion",
            ..,
        ] => false,
        // These are for logins that `gh` keeps itself. It refuses them while it gets one.
        ["auth", action, ..] => ["status", "token", "git-credential"].contains(action),
        _ => true,
    }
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
        let head = format!("CONNECT {LOGINS}:80 HTTP/1.1\r\n\r\n");
        stream.write_all(head.as_bytes()).await?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() > LONGEST_HEAD {
                return Err(io::ErrorKind::InvalidData.into());
            }
            head.push(stream.read_u8().await?);
        }
        let head = String::from_utf8_lossy(&head);
        if !head.starts_with("HTTP/1.1 200 ") {
            let mut lines = head.lines();
            let problem = lines.find_map(|line| line.strip_prefix("X-Swarm-Problem: "));
            return Err(io::Error::other(problem.unwrap_or(NO_HELPER).to_owned()));
        }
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

async fn connect() -> io::Result<UnixStream> {
    for _ in 1..TRIES {
        if let Ok(stream) = UnixStream::connect(SOCKET).await {
            return Ok(stream);
        }
        sleep(PAUSE).await;
    }
    UnixStream::connect(SOCKET).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gh_only_asks_when_it_may_need_a_login() {
        for (line, needs) in [
            ("pr create", true),
            ("api user", true),
            ("auth status", true),
            ("auth token", true),
            ("auth login", false),
            ("auth login --with-token", false),
            ("auth setup-git", false),
            ("auth", true),
            ("--version", false),
            ("help pr", false),
            ("", false),
        ] {
            let words: Vec<_> = line.split_whitespace().map(OsString::from).collect();
            assert_eq!(needs_login(&words), needs, "{line}");
        }
    }
}
