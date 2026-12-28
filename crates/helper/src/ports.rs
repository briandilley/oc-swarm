//! Finds the ports that programs in the sandbox listen on, the way `ss` does. If others share the
//! computer, Linux lists theirs too, and also says whose each one is.

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use rustix::process::geteuid;
use swarm_protocol::v1::{Port, Ports, helper_reply::Body};
use tokio::{
    net::TcpStream,
    task::spawn_blocking,
    time::{Instant, sleep},
};

use crate::{Around, Stop, around, own_port};

const MOST_PORTS: usize = 200;
/// In bytes, enough to recognize it.
const LONGEST_COMMAND: usize = 200;
/// What Linux calls a socket that listens, and one that is connected.
const LISTENS: &str = "0A";
const CONNECTED: &str = "01";
/// The number of a socket that no program has open, such as one that waits to be accepted.
const NOBODYS: &str = "0";
/// How long a program may take to accept a connection. The server gives up after 20 seconds, and
/// then can't say why.
pub const LONGEST_ACCEPT: Duration = Duration::from_secs(15);
/// Most programs accept at once.
const FIRST_PAUSE: Duration = Duration::from_millis(1);
const LONGEST_PAUSE: Duration = Duration::from_millis(250);

/// A line of Linux's list.
struct Socket {
    own: SocketAddr,
    other: SocketAddr,
    state: String,
    user: u32,
    number: String,
}

impl Socket {
    fn parse(line: &str) -> Option<Self> {
        let mut words = line.split_whitespace().skip(1);
        Some(Self {
            own: address_of(words.next()?)?,
            other: address_of(words.next()?)?,
            state: words.next()?.into(),
            user: words.nth(3)?.parse().ok()?,
            number: words.nth(1)?.into(),
        })
    }

    /// Whether connections to this place on this computer arrive here.
    fn takes(&self, to: SocketAddr) -> bool {
        self.own.port() == to.port() && self.is_reached_at(to.ip())
    }

    fn is_reached_at(&self, to: IpAddr) -> bool {
        let own = self.own.ip();
        let everywhere = own.is_unspecified() && (own.is_ipv6() || to.is_ipv4());
        self.state == LISTENS && (own == to || everywhere)
    }
}

/// In each list, those that listen come first.
fn sockets() -> io::Result<Vec<Socket>> {
    let mut all = Vec::new();
    for list in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let lines = match File::open(list) {
            Ok(file) => BufReader::new(file).lines(),
            // Without IPv6.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for line in lines.skip(1) {
            all.extend(Socket::parse(&line?));
        }
    }
    Ok(all)
}

async fn look() -> io::Result<Vec<Socket>> {
    // Elsewhere, because there can be many.
    spawn_blocking(sockets).await?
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
        let all = look().await?;
        if !all.iter().any(|one| one.user == us && one.takes(place)) {
            continue;
        }
        let Ok(stream) = TcpStream::connect(place).await else {
            continue;
        };
        let mut other_end = OtherEnd::new(place, stream.local_addr()?);
        let mut pause = FIRST_PAUSE;
        loop {
            match other_end.see(&look().await?) {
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

/// Whoever is at the other end of our connection to `place`.
struct OtherEnd {
    place: SocketAddr,
    from: SocketAddr,
    /// The socket's number, once it has one.
    number: Option<String>,
}

enum Seen {
    /// It has closed the connection already, so nobody can say any more whose it was.
    Gone,
    /// No program has it yet. Whose port that is now says nothing, because one may have taken the
    /// connection just before the port changed hands, and Linux only names it a moment later.
    Waits,
    /// It has a name, but Linux doesn't read a line all at once. So the owner may be from before.
    Again,
    Named(u32),
}

impl OtherEnd {
    fn new(place: SocketAddr, from: SocketAddr) -> Self {
        Self {
            place,
            from,
            number: None,
        }
    }

    fn see(&mut self, all: &[Socket]) -> Seen {
        let is_it = |one: &&Socket| {
            one.state == CONNECTED && (one.own, one.other) == (self.place, self.from)
        };
        let Some(end) = all.iter().find(is_it) else {
            return Seen::Gone;
        };
        if end.number == NOBODYS {
            return Seen::Waits;
        }
        if self.number.as_ref() == Some(&end.number) {
            return Seen::Named(end.user);
        }
        self.number = Some(end.number.clone());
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

fn address_of(text: &str) -> Option<SocketAddr> {
    let (ip, port) = text.split_once(':')?;
    Some((ip_of(ip)?, u16::from_str_radix(port, 16).ok()?).into())
}

/// Linux writes an address as numbers of 32 bits, each in this computer's own order.
fn ip_of(text: &str) -> Option<IpAddr> {
    let mut bytes = Vec::new();
    for start in (0..text.len()).step_by(8) {
        let number = u32::from_str_radix(text.get(start..start + 8)?, 16).ok()?;
        bytes.extend(number.to_ne_bytes());
    }
    if let Ok(four) = <[u8; 4]>::try_from(bytes.as_slice()) {
        return Some(Ipv4Addr::from(four).into());
    }
    let sixteen = <[u8; 16]>::try_from(bytes.as_slice()).ok()?;
    Some(Ipv6Addr::from(sixteen).to_canonical())
}

/// The commands that have these sockets open. Of several, the one that started first, because
/// the others usually got it from there.
fn commands<'a>(sockets: impl Iterator<Item = &'a str>) -> HashMap<String, String> {
    let mut wanted: HashMap<_, _> = sockets
        .map(|socket| (format!("socket:[{socket}]"), socket))
        .collect();
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    let mut processes: Vec<u32> = all
        .filter_map(|process| process.file_name().to_str()?.parse().ok())
        .collect();
    processes.sort_unstable();

    let mut found = HashMap::new();
    for process in processes {
        if wanted.is_empty() {
            break;
        }
        // Any of them may have ended by now.
        let open = fs::read_dir(format!("/proc/{process}/fd"));
        for file in open.into_iter().flatten().flatten() {
            let target = fs::read_link(file.path()).unwrap_or_default();
            let socket = target.to_str().and_then(|target| wanted.remove(target));
            if let Some(socket) = socket {
                found.insert(socket.into(), command_of(process));
            }
        }
    }
    found
}

fn command_of(process: u32) -> String {
    let mut line = Vec::new();
    if let Ok(file) = File::open(format!("/proc/{process}/cmdline")) {
        // What can't be read stays empty.
        let _ = file.take(LONGEST_COMMAND as u64).read_to_end(&mut line);
    }
    printable(&line)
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
    fn reads_what_linux_lists() {
        let read = |address: &str, state: &str| {
            let line = format!(
                "   0: {address}:1F90 00000000:0000 {state} 00000000:00000000 00:00000000 \
                 00000000  1000        0 4242 1 0000000000000000 100 0 0 10 0"
            );
            let socket = Socket::parse(&line).unwrap();
            assert_eq!(
                (socket.own.port(), socket.user, &*socket.number),
                (8080, 1000, "4242")
            );
            is_reached(&socket)
        };
        for address in [
            "0100007F",
            "00000000",
            "00000000000000000000000001000000",
            "00000000000000000000000000000000",
            "0000000000000000FFFF00000100007F",
        ] {
            assert!(read(address, "0A"), "{address}");
        }
        // Connected already, and listening elsewhere.
        assert!(!read("0100007F", "01"));
        assert!(!read("0200007F", "0A"));
        assert!(!read("0B00007F", "0A"));
        assert!(Socket::parse("nonsense").is_none());
    }

    #[test]
    fn a_connection_belongs_to_whoever_takes_it() {
        let (ours, others) = (70001, 70002);
        let from = SocketAddr::from((Ipv4Addr::LOCALHOST, 50000));
        let place = SocketAddr::from((Ipv4Addr::LOCALHOST, 8080));
        let socket = |state: &str, user, number: &str| Socket {
            own: place,
            other: if state == CONNECTED {
                from
            } else {
                (Ipv4Addr::UNSPECIFIED, 0).into()
            },
            state: state.into(),
            user,
            number: number.into(),
        };
        let port = |user| socket(LISTENS, user, "1");
        let taken = |user| socket(CONNECTED, user, "2");
        let waits = |user| socket(CONNECTED, user, NOBODYS);

        // Others took it just before the port was ours. Newer Linux already names an owner while it
        // waits, which is whoever had the port.
        let mut end = OtherEnd::new(place, from);
        for early in [0, ours] {
            assert!(matches!(end.see(&[port(ours), waits(early)]), Seen::Waits));
        }
        assert!(matches!(end.see(&[port(ours), taken(ours)]), Seen::Again));
        let seen = end.see(&[port(ours), taken(others)]);
        assert!(matches!(seen, Seen::Named(user) if user == others));

        let mut end = OtherEnd::new(place, from);
        assert!(matches!(end.see(&[taken(0)]), Seen::Again));
        let seen = end.see(&[port(others), taken(ours)]);
        assert!(matches!(seen, Seen::Named(user) if user == ours));

        // Closed again, or somebody else's connection.
        assert!(matches!(end.see(&[port(ours)]), Seen::Gone));
        let mut other = taken(ours);
        other.other.set_port(50001);
        assert!(matches!(end.see(&[port(ours), other]), Seen::Gone));
    }

    #[test]
    fn commands_are_one_line() {
        assert_eq!(printable(b"node\0server.js\0"), "node server.js");
        assert_eq!(printable(b"a\x1b[2J\nb\0\0"), "a [2J b");
    }
}
