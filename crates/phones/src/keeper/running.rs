//! One person's OpenCode, from its start to its end.

use std::{
    fs::{self, Permissions},
    io::{self, ErrorKind},
    net::SocketAddrV4,
    os::unix::fs::{PermissionsExt, chown},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use base64::{Engine, prelude::BASE64_STANDARD};
use serde::Deserialize;
use serde_json::json;
use swarm_phones::Password;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpStream, UnixListener, UnixStream},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    time::{Instant, sleep, timeout, timeout_at},
};

use super::{addresses::address_of, people::home_of};

const SOCKETS: &str = "/run/people";
/// For the first line that OpenCode says.
const LONGEST_START: Duration = Duration::from_secs(10);
/// Its list may not be complete after this, such as because the server is busy. It opens anyway.
const LONGEST_FILLING: Duration = Duration::from_secs(15);
/// OpenCode saves what it has when it's asked to end.
const LONGEST_END: Duration = Duration::from_secs(2);
const LONGEST_KILL: Duration = Duration::from_secs(10);
/// In bytes.
const LONGEST_LINE: u64 = 1000;
/// How many connections to the server one plugin can have. The server waits for all people at once.
const MOST_CONNECTIONS: usize = 32;

/// Where this user's plugin finds the server.
pub fn socket_of(number: u32) -> PathBuf {
    Path::new(SOCKETS).join(number.to_string())
}

pub struct Running {
    pub password: Password,
    at: SocketAddrV4,
    number: u32,
    child: Child,
    /// OpenCode ends once this is closed, also if the keeper dies.
    input: Option<ChildStdin>,
    /// Everything that belongs to it ends once this is gone.
    here: watch::Sender<()>,
}

/// What OpenCode says once it listens.
#[derive(Deserialize)]
struct Listens {
    url: String,
}

impl Running {
    /// Starts it, and returns once it can list the person's sessions. `asks` gets each connection that its
    /// plugin makes to the server.
    pub async fn start(
        number: u32,
        asks: impl Fn(UnixStream, OwnedSemaphorePermit, watch::Receiver<()>) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let filled = Instant::now() + LONGEST_FILLING;
        let socket = listen(number)?;
        let password = new_password()?;
        let mut child = opencode(number, &password).spawn()?;
        let input = child.stdin.take();
        let said = child.stdout.take().ok_or(ErrorKind::BrokenPipe)?;
        let mut running = Self {
            password,
            at: SocketAddrV4::new(address_of(number), 0),
            number,
            child,
            input,
            here: watch::channel(()).0,
        };
        tokio::spawn(pass_on(socket, asks, running.here()));
        let mut said = BufReader::new(said);
        match timeout(LONGEST_START, first_line(&mut said)).await {
            Ok(Ok(at)) if at.ip() == running.at.ip() => running.at = at,
            _ => {
                running.end().await?;
                return Err(io::Error::other("it didn't say where it listens"));
            }
        }
        // Nobody needs the rest, but OpenCode would wait if it found no room for it.
        tokio::spawn(async move { tokio::io::copy(&mut said, &mut tokio::io::sink()).await });
        if timeout_at(filled, running.fill()).await.is_err() {
            println!(
                "The OpenCode of user {number} doesn't have all sessions yet, and starts anyway."
            );
        }
        Ok(running)
    }

    /// Changes, or loses its other side, once this ends.
    pub fn here(&self) -> watch::Receiver<()> {
        self.here.subscribe()
    }

    pub fn has_ended(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Asks the plugin to bring the list up to date, and waits until it has.
    async fn fill(&self) {
        while !self.is_filled().await.unwrap_or(false) {
            sleep(Duration::from_millis(50)).await;
        }
    }

    /// OpenCode loads the plugin with the first of these requests, and refuses them until it has.
    async fn is_filled(&self) -> io::Result<bool> {
        let folder = home_of(self.number).join("start");
        let folder = folder.display().to_string().replace('/', "%2F");
        let who = BASE64_STANDARD.encode(format!("opencode:{}", self.password.reveal()));
        let body = json!({ "input": { "address": format!("http://{}", self.at) } }).to_string();
        let request = format!(
            "POST /api/rpc/oc-swarm-phones/fill?location%5Bdirectory%5D={folder} HTTP/1.1\r\n\
             Host: {}\r\nAuthorization: Basic {who}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.at,
            body.len()
        );
        let mut stream = self.connect().await?;
        stream.write_all(request.as_bytes()).await?;
        let mut status = [0; "HTTP/1.1 200".len()];
        stream.read_exact(&mut status).await?;
        Ok(status.ends_with(b" 200"))
    }

    /// A connection to it, and surely not to a program of someone else that took its place after it
    /// ended. That one would get the password.
    pub async fn connect(&self) -> io::Result<TcpStream> {
        let before = listener_at(self.at, self.number)?;
        let stream = TcpStream::connect(self.at).await?;
        if listener_at(self.at, self.number)? != before {
            return Err(ErrorKind::ConnectionRefused.into());
        }
        Ok(stream)
    }

    /// Cuts all connections first. Returns once nothing of it runs any more.
    pub async fn end(&mut self) -> io::Result<()> {
        self.here.send_replace(());
        self.input = None;
        let _ = timeout(LONGEST_END, self.child.wait()).await;
        end_all(self.number).await?;
        self.child.wait().await?;
        Ok(())
    }
}

fn opencode(number: u32, password: &Password) -> Command {
    let home = home_of(number);
    let mut command = Command::new("/proc/self/exe");
    command
        .args(["start", &number.to_string()])
        .env_clear()
        .env("HOME", &home)
        .env("USER", "opencode")
        .env("PATH", "/bin")
        .env("TMPDIR", home.join("start"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("OPENCODE_CONFIG", "/swarm/opencode.json")
        .env("OPENCODE_DISABLE_MODELS_FETCH", "1")
        .env("OPENCODE_DISABLE_FREE_MODELS", "1")
        .env("OPENCODE_DISABLE_FILEWATCHER", "1")
        .env("OPENCODE_DISABLE_CLAUDE_CODE", "1")
        .env("OPENCODE_PASSWORD", password.reveal())
        // OpenCode takes the other one away before it loads any plugin.
        .env("SWARM_PHONES_PASSWORD", password.reveal())
        .env("SWARM_PHONES_SOCKET", socket_of(number))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // It can have parts of sessions in it.
        .stderr(Stdio::null());
    command
}

/// Only this user can connect, so whoever does is this person.
fn listen(number: u32) -> io::Result<UnixListener> {
    fs::create_dir_all(SOCKETS)?;
    fs::set_permissions(SOCKETS, Permissions::from_mode(0o711))?;
    let path = socket_of(number);
    match fs::remove_file(&path) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let socket = UnixListener::bind(&path)?;
    fs::set_permissions(&path, Permissions::from_mode(0o600))?;
    chown(&path, Some(number), Some(number))?;
    Ok(socket)
}

/// Each connection comes with its place among those of this plugin.
async fn pass_on(
    socket: UnixListener,
    asks: impl Fn(UnixStream, OwnedSemaphorePermit, watch::Receiver<()>),
    mut here: watch::Receiver<()>,
) {
    let ends = here.clone();
    let room = Arc::new(Semaphore::new(MOST_CONNECTIONS));
    let next = async {
        loop {
            let place = room.clone().acquire_owned().await.ok()?;
            // Out of files for a moment, for example.
            let Ok((stream, _)) = socket.accept().await else {
                sleep(Duration::from_millis(100)).await;
                continue;
            };
            asks(stream, place, ends.clone());
        }
    };
    tokio::select! {
        _ = here.changed() => {}
        None::<()> = next => {}
    }
}

fn new_password() -> io::Result<Password> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    let text = random.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(Password::new(text))
}

async fn first_line(said: &mut BufReader<ChildStdout>) -> io::Result<SocketAddrV4> {
    let mut line = String::new();
    said.take(LONGEST_LINE).read_line(&mut line).await?;
    let Listens { url } = serde_json::from_str(&line)?;
    let at = url.strip_prefix("http://").and_then(|at| at.parse().ok());
    at.ok_or(ErrorKind::InvalidData.into())
}

/// The number that Linux gave the socket of this user that listens there. It never gets another one.
fn listener_at(at: SocketAddrV4, number: u32) -> io::Result<u64> {
    let all = fs::read_to_string("/proc/net/tcp")?;
    find_listener(&all, at, number).ok_or(ErrorKind::ConnectionRefused.into())
}

fn find_listener(all: &str, at: SocketAddrV4, number: u32) -> Option<u64> {
    const LISTENS: &str = "0A";
    let address = u32::from_ne_bytes(at.ip().octets());
    let at = format!("{address:08X}:{:04X}", at.port());
    all.lines().find_map(|line| {
        let parts: Vec<_> = line.split_whitespace().collect();
        let [_, local, _, state, _, _, _, user, _, inode, ..] = parts[..] else {
            return None;
        };
        let is_it = local == at && state == LISTENS && user == number.to_string();
        is_it.then(|| inode.parse().ok())?
    })
}

/// Ends everything of this user, also what OpenCode left behind.
pub async fn end_all(number: u32) -> io::Result<()> {
    let late = Instant::now() + LONGEST_KILL;
    loop {
        super::run_as("end", number).await?;
        if processes_of(number)?.is_empty() {
            return Ok(());
        }
        if Instant::now() > late {
            return Err(io::Error::other("its programs don't end"));
        }
        sleep(Duration::from_millis(20)).await;
    }
}

/// How much memory everything of this user has, in bytes.
pub fn memory_of(number: u32) -> io::Result<u64> {
    let all = processes_of(number)?;
    let have = all.iter().filter_map(|status| {
        let kilobytes = value(status, "VmRSS:")?;
        kilobytes.parse::<u64>().ok()
    });
    Ok(have.sum::<u64>() * 1024)
}

/// What Linux says about each process of this user that hasn't ended.
fn processes_of(number: u32) -> io::Result<Vec<String>> {
    let number = number.to_string();
    let mut found = Vec::new();
    for process in fs::read_dir("/proc")? {
        // Others end at any time.
        let Ok(status) = process.and_then(|it| fs::read_to_string(it.path().join("status"))) else {
            continue;
        };
        if value(&status, "Uid:") == Some(&number) && value(&status, "State:") != Some("Z") {
            found.push(status);
        }
    }
    Ok(found)
}

fn value<'a>(status: &'a str, name: &str) -> Option<&'a str> {
    let line = status.lines().find_map(|line| line.strip_prefix(name))?;
    line.split_whitespace().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_the_listener_of_this_user() {
        let all = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100017F:A8D1 00000000:0000 0A 00000000:00000000 00:00000000 00000000 20002        0 501 1 0 100 0 0 10 0
   1: 0000017F:A8D1 00000000:0000 0A 00000000:00000000 00:00000000 00000000 20001        0 502 1 0 100 0 0 10 0
   2: 0000017F:A8D2 0100007F:0050 01 00000000:00000000 00:00000000 00000000 20001        0 503 1 0 100 0 0 10 0";
        let at = |port| SocketAddrV4::new(address_of(20_001), port);
        assert_eq!(find_listener(all, at(0xA8D1), 20_001), Some(502));
        assert_eq!(find_listener(all, at(0xA8D1), 20_002), None);
        assert_eq!(find_listener(all, at(0xA8D2), 20_001), None);
    }
}
