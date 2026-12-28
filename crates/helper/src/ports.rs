//! Finds the ports that programs in the sandbox listen on, the way `ss` does. If others share the
//! computer, Linux lists theirs too, and also says whose each one is.

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use rustix::{
    net::{
        AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, netlink::SOCK_DIAG, recv,
        send, socket_with,
    },
    process::geteuid,
};
use swarm_protocol::v1::{Port, Ports, helper_reply::Body};
use tokio::{
    net::TcpStream,
    task::spawn_blocking,
    time::{Instant, sleep, timeout_at},
};

use crate::{Around, Stop, around, own_port};

const MOST_PORTS: usize = 200;
/// In bytes, enough to recognize it.
const LONGEST_COMMAND: usize = 200;
/// What Linux calls a socket that is connected, one that is about to be, and one that listens.
const CONNECTED: u8 = 1;
const ARRIVES: u8 = 3;
const LISTENS: u8 = 10;
/// The number of a socket that no program has open, such as one that waits to be accepted.
const NOBODYS: &str = "0";
/// How long a program may take to accept a connection. The server gives up after 20 seconds, and
/// then can't say why.
pub const LONGEST_ACCEPT: Duration = Duration::from_secs(15);
/// Most programs accept at once.
const FIRST_PAUSE: Duration = Duration::from_millis(1);
const LONGEST_PAUSE: Duration = Duration::from_millis(250);

/// What Linux says about one.
struct Socket {
    own: SocketAddr,
    other: SocketAddr,
    state: u8,
    user: u32,
    number: String,
}

impl Socket {
    fn parse(line: &str) -> Option<Self> {
        let mut words = line.split_whitespace().skip(1);
        Some(Self {
            own: address_of(words.next()?)?,
            other: address_of(words.next()?)?,
            state: u8::from_str_radix(words.next()?, 16).ok()?,
            user: words.nth(3)?.parse().ok()?,
            number: words.nth(1)?.into(),
        })
    }

    /// Whether this is the end at `own` of the connection with `other`, or what listens there.
    fn is_at(&self, own: SocketAddr, other: Option<SocketAddr>) -> bool {
        match other {
            Some(other) => {
                [CONNECTED, ARRIVES].contains(&self.state) && (self.own, self.other) == (own, other)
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

/// What is at the end at `own` of the connection with `other`, or what listens there.
async fn find_at(own: SocketAddr, other: Option<SocketAddr>) -> io::Result<Option<Socket>> {
    if let Ok(Some(socket)) = ask(own, other) {
        return Ok(Some(socket));
    }
    // Nothing is there, or this Linux doesn't answer such questions. Its lists say which. They take
    // much longer, even if they are almost empty, so they are read elsewhere.
    let all = spawn_blocking(sockets).await??;
    Ok(all.into_iter().find(|one| one.is_at(own, other)))
}

/// Asks Linux about a single socket, the way `ss` does.
fn ask(own: SocketAddr, other: Option<SocketAddr>) -> io::Result<Option<Socket>> {
    let linux = socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        Some(SOCK_DIAG),
    )?;
    // The answer is there as soon as this returns.
    send(&linux, &question(own, other), SendFlags::empty())?;
    let mut answer = [0; 1024];
    let (length, _) = recv(&linux, &mut answer[..], RecvFlags::empty())?;
    let socket = read_answer(&answer[..length]);
    Ok(socket.filter(|socket| socket.is_at(own, other)))
}

/// The kind of message that asks about sockets, and that answers.
const ABOUT_SOCKETS: u16 = 20;

/// Linux's `nlmsghdr` with an `inet_diag_req_v2`.
fn question(own: SocketAddr, other: Option<SocketAddr>) -> Vec<u8> {
    const LENGTH: u32 = 72;
    const IS_REQUEST: u16 = 1;
    const TCP: u8 = 6;
    let family = if own.is_ipv4() {
        AddressFamily::INET
    } else {
        AddressFamily::INET6
    };
    let address = |place: Option<SocketAddr>| {
        let mut bytes = [0; 16];
        match place.map(|place| place.ip()) {
            Some(IpAddr::V4(ip)) => bytes[..4].copy_from_slice(&ip.octets()),
            Some(IpAddr::V6(ip)) => bytes = ip.octets(),
            None => {}
        }
        bytes
    };
    let mut all = Vec::new();
    all.extend(LENGTH.to_ne_bytes());
    all.extend(ABOUT_SOCKETS.to_ne_bytes());
    all.extend(IS_REQUEST.to_ne_bytes());
    all.extend([0; 8]);
    #[expect(clippy::cast_possible_truncation, reason = "both are small")]
    all.extend([family.as_raw() as u8, TCP, 0, 0]);
    // In any state.
    all.extend([0xff; 4]);
    all.extend(own.port().to_be_bytes());
    all.extend(other.map_or(0, |other| other.port()).to_be_bytes());
    all.extend(address(Some(own)));
    all.extend(address(other));
    // On any network device, and without the number that Linux gave it.
    all.extend([0; 4]);
    all.extend([0xff; 8]);
    all
}

/// Linux's `nlmsghdr` with an `inet_diag_msg`. Nothing if it says that there is no such socket.
fn read_answer(bytes: &[u8]) -> Option<Socket> {
    fn part<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
        bytes.get(at..at + N)?.try_into().ok()
    }
    if u16::from_ne_bytes(part(bytes, 4)?) != ABOUT_SOCKETS {
        return None;
    }
    let is_ipv4 = u16::from(*bytes.get(16)?) == AddressFamily::INET.as_raw();
    let place = |port: usize, address: usize| {
        let ip = if is_ipv4 {
            Ipv4Addr::from(part::<4>(bytes, address)?).into()
        } else {
            Ipv6Addr::from(part::<16>(bytes, address)?).to_canonical()
        };
        Some(SocketAddr::new(ip, u16::from_be_bytes(part(bytes, port)?)))
    };
    Some(Socket {
        own: place(20, 24)?,
        other: place(22, 40)?,
        state: *bytes.get(17)?,
        user: u32::from_ne_bytes(part(bytes, 80)?),
        number: u32::from_ne_bytes(part(bytes, 84)?).to_string(),
    })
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
            // So many wait for the program already that Linux doesn't take any more.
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
    /// connection just before the port changed hands, and Linux only names it a moment later.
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
    use std::net::TcpListener;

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
        let end = |user, number: &str| {
            Some(Socket {
                own: (Ipv4Addr::LOCALHOST, 8080).into(),
                other: (Ipv4Addr::LOCALHOST, 50000).into(),
                state: CONNECTED,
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

    /// Both ways have to say the same, because the lists are only for a Linux that doesn't answer.
    #[test]
    fn linux_answers_what_its_lists_say() {
        let same = |own: SocketAddr, other: Option<SocketAddr>| {
            let asked = ask(own, other).unwrap();
            let mut listed = sockets().unwrap().into_iter();
            let listed = listed.find(|one| one.is_at(own, other));
            let all = |one: Socket| (one.own, one.other, one.state, one.user, one.number);
            let (asked, listed) = (asked.map(all), listed.map(all));
            assert_eq!(asked, listed);
            asked.map(|(.., user, number)| (user, number != NOBODYS))
        };
        let us = geteuid().as_raw();
        for (listens_at, reached_at) in [
            ("127.0.0.1", "127.0.0.1"),
            ("0.0.0.0", "127.0.0.1"),
            ("::", "127.0.0.1"),
            ("::", "::1"),
            ("::1", "::1"),
        ] {
            let listens_at: IpAddr = listens_at.parse().unwrap();
            let Ok(server) = TcpListener::bind((listens_at, 0)) else {
                assert!(listens_at.is_ipv6(), "{listens_at}");
                continue; // Without IPv6.
            };
            let port = server.local_addr().unwrap().port();
            let place = SocketAddr::new(reached_at.parse().unwrap(), port);
            assert_eq!(same(place, None), Some((us, true)));

            let ours = std::net::TcpStream::connect(place).unwrap();
            let from = ours.local_addr().unwrap();
            let waits = same(place, Some(from)).unwrap();
            assert!(!waits.1);
            let (taken, _) = server.accept().unwrap();
            assert_eq!(same(place, Some(from)), Some((us, true)));

            drop(taken);
            assert_eq!(same(place, Some(from)), None);
            drop(server);
            assert_eq!(same(place, None), None);
        }
    }

    #[test]
    fn commands_are_one_line() {
        assert_eq!(printable(b"node\0server.js\0"), "node server.js");
        assert_eq!(printable(b"a\x1b[2J\nb\0\0"), "a [2J b");
    }
}
