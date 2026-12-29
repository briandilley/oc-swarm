//! Finds the ports that programs in the sandbox listen on. If others share the computer, the system
//! lists theirs too, and also says whose each one is. How to ask for that is in a file for each system.

#[cfg(target_os = "linux")]
#[path = "ports/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "ports/macos.rs"]
mod system;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use rustix::process::geteuid;
use swarm_protocol::v1::{Port, Ports, helper_reply::Body};
use tokio::{
    net::TcpStream,
    task::spawn_blocking,
    time::{Instant, sleep, timeout_at},
};

use self::system::sockets;
use crate::{Around, Stop, around, own_port, processes};

const MOST_PORTS: usize = 200;
/// In bytes, enough to recognize it.
const LONGEST_COMMAND: usize = 200;
/// The number of a socket that no program has open, such as one that waits to be accepted.
const NOBODYS: &str = "0";
/// How long a program may take to accept a connection. The server gives up after 20 seconds, and
/// then can't say why.
pub const LONGEST_ACCEPT: Duration = Duration::from_secs(15);
/// Most programs accept at once.
const FIRST_PAUSE: Duration = Duration::from_millis(1);
const LONGEST_PAUSE: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Listens,
    /// About to be connected.
    Arrives,
    Connected,
    Other,
}

/// What the system says about one.
struct Socket {
    own: SocketAddr,
    other: SocketAddr,
    state: State,
    user: u32,
    /// Of the socket itself. Nothing else gets it as long as this one is there.
    number: String,
}

impl Socket {
    /// Whether this is the end at `own` of the connection with `other`, or what listens there.
    fn is_at(&self, own: SocketAddr, other: Option<SocketAddr>) -> bool {
        match other {
            Some(other) => {
                [State::Connected, State::Arrives].contains(&self.state)
                    && (self.own, self.other) == (own, other)
            }
            None => self.takes(own),
        }
    }

    /// Whether connections to this place on this computer arrive here.
    fn takes(&self, to: SocketAddr) -> bool {
        self.own.port() == to.port() && self.is_reached_at(to.ip())
    }

    fn is_reached_at(&self, to: IpAddr) -> bool {
        let own = self.own.ip();
        let everywhere = own.is_unspecified() && (own.is_ipv6() || to.is_ipv4());
        self.state == State::Listens && (own == to || everywhere)
    }
}

/// What is at the end at `own` of the connection with `other`, or what listens there.
async fn find_at(own: SocketAddr, other: Option<SocketAddr>) -> io::Result<Option<Socket>> {
    if let Ok(Some(socket)) = system::ask(own, other) {
        return Ok(Some(socket));
    }
    // Nothing is there, or this system doesn't answer such questions. Its lists say which. They take
    // much longer, even if they are almost empty, so they are read elsewhere.
    let all = spawn_blocking(sockets).await??;
    Ok(all.into_iter().find(|one| one.is_at(own, other)))
}

/// Connects to a program with our user number, and never to one of somebody else. The error is
/// `TimedOut` if there is one, but it doesn't take the connection.
///
/// A port can change hands at any moment. So looking at it first only keeps us from disturbing
/// others, and what counts is whose the connection is, before anything goes through it.
pub async fn connect_to_ours(places: [SocketAddr; 2]) -> io::Result<TcpStream> {
    let us = geteuid().as_raw();
    let late = Instant::now() + LONGEST_ACCEPT;
    let mut problem = io::ErrorKind::ConnectionRefused;
    for place in places {
        let listens = find_at(place, None).await?;
        if listens.is_none_or(|one| one.user != us) {
            continue;
        }
        let stream = match timeout_at(late, TcpStream::connect(place)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(_)) => continue,
            // So many wait for the program already that the system doesn't take any more.
            Err(_) => {
                problem = io::ErrorKind::TimedOut;
                continue;
            }
        };
        let from = stream.local_addr()?;
        let mut other_end = OtherEnd::default();
        let mut pause = FIRST_PAUSE;
        loop {
            match other_end.see(find_at(place, Some(from)).await?) {
                Seen::Named(user) if user == us => return Ok(stream),
                Seen::Named(_) | Seen::Gone => break,
                Seen::Again => {}
                Seen::Waits if Instant::now() >= late => {
                    problem = io::ErrorKind::TimedOut;
                    break;
                }
                Seen::Waits => {
                    sleep(pause).await;
                    pause = (2 * pause).min(LONGEST_PAUSE);
                }
            }
        }
    }
    Err(problem.into())
}

/// Whether a program with our user number opened this connection, which one of our own ports got.
#[cfg(target_os = "macos")]
pub async fn is_from_us(connection: &TcpStream) -> io::Result<bool> {
    let (from, to) = (connection.peer_addr()?, connection.local_addr()?);
    let all = spawn_blocking(sockets).await??;
    // Also if it has sent everything already, and only waits for the answer.
    let from = all.iter().find(|one| (one.own, one.other) == (from, to));
    Ok(from.is_some_and(|one| one.user == geteuid().as_raw()))
}

/// Whoever is at the other end of our connection.
#[derive(Default)]
struct OtherEnd {
    /// The socket's number, once it has one.
    number: Option<String>,
}

enum Seen {
    /// It has closed the connection already, so nobody can say any more whose it was.
    Gone,
    /// No program has it yet. Whose port that is now says nothing, because one may have taken the
    /// connection just before the port changed hands, and the system may only name it a moment later.
    Waits,
    /// It has a name, but Linux doesn't read name and owner at once. So the owner may be from before.
    Again,
    Named(u32),
}

impl OtherEnd {
    fn see(&mut self, end: Option<Socket>) -> Seen {
        let Some(end) = end else {
            return Seen::Gone;
        };
        if end.number == NOBODYS {
            return Seen::Waits;
        }
        if self.number.as_ref() == Some(&end.number) {
            return Seen::Named(end.user);
        }
        self.number = Some(end.number);
        Seen::Again
    }
}

/// Leaves out those that the helper itself needs, and those of others on the same computer.
pub async fn list() -> Result<Body, Stop> {
    // Elsewhere, because there can be many programs and other requests shouldn't wait for it.
    let found = spawn_blocking(find).await;
    let found = found.unwrap_or_else(|error| Err(error.into()));
    let problem = |error| Stop::Problem(format!("The sandbox's ports can't be listed: {error}."));
    Ok(Body::Ports(found.map_err(problem)?))
}

fn find() -> io::Result<Ports> {
    let only = (around() == Around::Others).then(|| geteuid().as_raw());
    // For each port, the first is what a connection reaches.
    let mut found = BTreeMap::new();
    for socket in sockets()? {
        let is_reached = is_reached(&socket);
        if is_reached && only.is_none_or(|user| user == socket.user) {
            found.entry(socket.own.port()).or_insert(socket.number);
        }
    }
    found.retain(|&port, _| own_port(port).is_none());

    let more = found.len() > MOST_PORTS;
    let sockets: Vec<_> = found.into_iter().take(MOST_PORTS).collect();
    let mut commands = commands(sockets.iter().map(|(_, socket)| socket.as_str()));
    let port = |(number, socket): (u16, String)| Port {
        number: number.into(),
        command: commands.remove(&socket).unwrap_or_default(),
    };
    Ok(Ports {
        ports: sockets.into_iter().map(port).collect(),
        more,
    })
}

/// Whether a connection to this computer itself arrives there.
fn is_reached(socket: &Socket) -> bool {
    socket.is_reached_at(Ipv4Addr::LOCALHOST.into())
        || socket.is_reached_at(Ipv6Addr::LOCALHOST.into())
}

/// The commands that have these sockets open. Of several, the one that started first, because
/// the others usually got it from there.
fn commands<'a>(sockets: impl Iterator<Item = &'a str>) -> HashMap<String, String> {
    let mut wanted: HashSet<_> = sockets.map(String::from).collect();
    let mut all: Vec<_> = processes::all().collect();
    all.sort_unstable_by_key(|process| process.as_raw_nonzero());

    let mut found = HashMap::new();
    for process in all {
        if wanted.is_empty() {
            break;
        }
        for socket in system::sockets_of(process) {
            if wanted.remove(&socket) {
                let mut line = processes::arguments(process).join(&0);
                line.truncate(LONGEST_COMMAND);
                found.insert(socket, printable(&line));
            }
        }
    }
    found
}

/// The program chooses this text, so it can't be trusted to be one line.
fn printable(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    let words: Vec<_> = text
        .split(|letter: char| letter.is_whitespace() || letter.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_belongs_to_whoever_takes_it() {
        let (ours, others) = (70001, 70002);
        let end = |user, number: &str| {
            Some(Socket {
                own: (Ipv4Addr::LOCALHOST, 8080).into(),
                other: (Ipv4Addr::LOCALHOST, 50000).into(),
                state: State::Connected,
                user,
                number: number.into(),
            })
        };

        // Others took it just before the port was ours. Newer Linux already names an owner while it
        // waits, which is whoever had the port.
        let mut other_end = OtherEnd::default();
        for early in [0, ours] {
            assert!(matches!(other_end.see(end(early, NOBODYS)), Seen::Waits));
        }
        assert!(matches!(other_end.see(end(ours, "2")), Seen::Again));
        let seen = other_end.see(end(others, "2"));
        assert!(matches!(seen, Seen::Named(user) if user == others));

        let mut other_end = OtherEnd::default();
        assert!(matches!(other_end.see(end(0, "2")), Seen::Again));
        let seen = other_end.see(end(ours, "2"));
        assert!(matches!(seen, Seen::Named(user) if user == ours));
        assert!(matches!(other_end.see(None), Seen::Gone));
    }

    #[test]
    fn commands_are_one_line() {
        assert_eq!(printable(b"node\0server.js\0"), "node server.js");
        assert_eq!(printable(b"a\x1b[2J\nb\0\0"), "a [2J b");
    }
}
