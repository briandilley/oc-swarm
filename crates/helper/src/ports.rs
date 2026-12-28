//! Finds the ports that programs in the sandbox listen on, the way `ss` does. If others share the
//! computer, Linux lists theirs too, and also says whose each one is.

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

use rustix::process::geteuid;
use swarm_protocol::v1::{Port, Ports, helper_reply::Body};
use tokio::{net::TcpStream, task::spawn_blocking};

use crate::{Around, Stop, around, own_port};

const MOST_PORTS: usize = 200;
/// In bytes, enough to recognize it.
const LONGEST_COMMAND: usize = 200;
/// What Linux calls a socket that listens, and one that is connected.
const LISTENS: &str = "0A";
const CONNECTED: &str = "01";
/// The number of a socket that no program has open, such as one that waits to be accepted.
const NOBODYS: &str = "0";

/// A line of Linux's list.
struct Socket {
    /// IPv4 and IPv6 have a list each.
    list: &'static str,
    own: SocketAddr,
    other: SocketAddr,
    state: String,
    user: u32,
    number: String,
}

impl Socket {
    fn parse(list: &'static str, line: &str) -> Option<Self> {
        let mut words = line.split_whitespace().skip(1);
        Some(Self {
            list,
            own: address_of(words.next()?)?,
            other: address_of(words.next()?)?,
            state: words.next()?.into(),
            user: words.nth(3)?.parse().ok()?,
            number: words.nth(1)?.into(),
        })
    }

    /// Whether connections to this address on this computer arrive here.
    fn takes(&self, to: IpAddr) -> bool {
        let own = self.own.ip();
        let everywhere = own.is_unspecified() && (own.is_ipv6() || to.is_ipv4());
        self.state == LISTENS && (own == to || everywhere)
    }
}

/// In each list, those that listen come first, and Linux looks at them first too.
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
            all.extend(Socket::parse(list, &line?));
        }
    }
    Ok(all)
}

/// Connects to a program with our user number, and never to one of somebody else.
///
/// A port can change hands at any moment. So looking at it first only keeps us from disturbing
/// others, and what counts is whose the connection is, before anything goes through it.
pub async fn connect_to_ours(places: [SocketAddr; 2]) -> Option<TcpStream> {
    let us = geteuid().as_raw();
    let look = async || spawn_blocking(sockets).await.ok()?.ok();
    for place in places {
        let all = look().await?;
        if !all.iter().any(|one| takes(one, place) && one.user == us) {
            continue;
        }
        let Ok(stream) = TcpStream::connect(place).await else {
            continue;
        };
        if is_ours(&look().await?, us, place, stream.local_addr().ok()?) {
            return Some(stream);
        }
    }
    None
}

fn takes(socket: &Socket, place: SocketAddr) -> bool {
    socket.own.port() == place.port() && socket.takes(place.ip())
}

/// Whether the other end of our connection to `place` belongs to this user.
fn is_ours(all: &[Socket], user: u32, place: SocketAddr, from: SocketAddr) -> bool {
    let end = all
        .iter()
        .find(|one| one.state == CONNECTED && (one.own, one.other) == (place, from));
    // If it has closed the connection already, nobody can say any more whose it was.
    let Some(end) = end else {
        return false;
    };
    if end.number != NOBODYS {
        return end.user == user;
    }
    // No program has accepted it yet. It waits at the port, and would have ended with that. So
    // whoever has the port now is who gets it.
    let there = all.iter();
    let there = there.filter(|one| one.list == end.list && takes(one, place));
    let users: Vec<_> = there.map(|one| one.user).collect();
    !users.is_empty() && users.iter().all(|one| *one == user)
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
    socket.takes(Ipv4Addr::LOCALHOST.into()) || socket.takes(Ipv6Addr::LOCALHOST.into())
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
            let socket = Socket::parse("tcp", &line).unwrap();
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
        assert!(Socket::parse("tcp", "nonsense").is_none());
    }

    #[test]
    fn a_connection_belongs_to_whoever_has_its_other_end() {
        let (ours, others) = (70001, 70002);
        let from = SocketAddr::from((Ipv4Addr::LOCALHOST, 50000));
        let place = SocketAddr::from((Ipv4Addr::LOCALHOST, 8080));
        let socket = |own: &str, state: &str, user, number: &str| Socket {
            list: "tcp",
            own: own.parse().unwrap(),
            other: if state == CONNECTED {
                from
            } else {
                "0.0.0.0:0".parse().unwrap()
            },
            state: state.into(),
            user,
            number: number.into(),
        };
        let port = |user| socket("127.0.0.1:8080", LISTENS, user, "1");
        let accepted = |user| socket("127.0.0.1:8080", CONNECTED, user, "2");
        let waits = || socket("127.0.0.1:8080", CONNECTED, 0, NOBODYS);
        let is_ours = |all: &[Socket]| is_ours(all, ours, place, from);
        assert!(is_ours(&[port(ours), accepted(ours)]));
        assert!(is_ours(&[accepted(ours)]));
        assert!(is_ours(&[port(ours), waits()]));
        // The port changed hands before or after that.
        assert!(!is_ours(&[port(ours), accepted(others)]));
        assert!(!is_ours(&[port(others), waits()]));
        assert!(!is_ours(&[waits()]));
        // It may wait at either of these.
        let everywhere = socket("0.0.0.0:8080", LISTENS, others, "3");
        assert!(!is_ours(&[port(ours), everywhere, waits()]));
        // Closed again, or about something else.
        assert!(!is_ours(&[port(ours)]));
        assert!(!is_ours(&[
            port(ours),
            socket("127.0.0.1:8081", CONNECTED, ours, "2")
        ]));
    }

    #[test]
    fn commands_are_one_line() {
        assert_eq!(printable(b"node\0server.js\0"), "node server.js");
        assert_eq!(printable(b"a\x1b[2J\nb\0\0"), "a [2J b");
    }
}
