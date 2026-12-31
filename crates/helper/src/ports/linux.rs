//! Linux lists sockets in `/proc/net`, and says about a single one in the way that `ss` asks.

use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

use rustix::{
    net::{
        AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, netlink::SOCK_DIAG, recv,
        send, socket_with,
    },
    process::Pid,
};

use super::{Socket, State};

impl State {
    /// From Linux's `tcp_states.h`.
    fn of(number: u8) -> Self {
        match number {
            1 => Self::Connected,
            3 => Self::Arrives,
            10 => Self::Listens,
            _ => Self::Other,
        }
    }
}

/// In each list, those that listen come first.
pub fn sockets() -> io::Result<Vec<Socket>> {
    let mut all = Vec::new();
    for list in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let lines = match File::open(list) {
            Ok(file) => BufReader::new(file).lines(),
            // Without IPv6.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for line in lines.skip(1) {
            all.extend(parse(&line?));
        }
    }
    Ok(all)
}

fn parse(line: &str) -> Option<Socket> {
    let mut words = line.split_whitespace().skip(1);
    Some(Socket {
        own: address_of(words.next()?)?,
        other: address_of(words.next()?)?,
        state: State::of(u8::from_str_radix(words.next()?, 16).ok()?),
        user: words.nth(3)?.parse().ok()?,
        number: words.nth(1)?.into(),
    })
}

/// Asks Linux about a single socket, the way `ss` does.
pub fn ask(own: SocketAddr, other: Option<SocketAddr>) -> io::Result<Option<Socket>> {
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
        state: State::of(*bytes.get(17)?),
        user: u32::from_ne_bytes(part(bytes, 80)?),
        number: u32::from_ne_bytes(part(bytes, 84)?).to_string(),
    })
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

/// The numbers of all sockets that a process has open. Empty if it has ended.
pub fn sockets_of(process: Pid) -> Vec<String> {
    let open = fs::read_dir(format!("/proc/{}/fd", process.as_raw_nonzero()));
    let open = open.into_iter().flatten().flatten();
    let number = |file: fs::DirEntry| {
        let target = fs::read_link(file.path()).ok()?;
        let number = target.to_str()?.strip_prefix("socket:[")?;
        Some(number.strip_suffix(']')?.to_owned())
    };
    open.filter_map(number).collect()
}

#[cfg(test)]
mod tests {
    use std::{
        net::TcpListener,
        thread::sleep,
        time::{Duration, Instant},
    };

    use rustix::process::geteuid;

    use super::{
        super::{NOBODYS, is_reached},
        *,
    };

    #[test]
    fn reads_what_linux_lists() {
        let read = |address: &str, state: &str| {
            let line = format!(
                "   0: {address}:1F90 00000000:0000 {state} 00000000:00000000 00:00000000 \
                 00000000  1000        0 4242 1 0000000000000000 100 0 0 10 0"
            );
            let socket = parse(&line).unwrap();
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
        assert!(parse("nonsense").is_none());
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
        // A program that another test starts has copies of our sockets for a moment, which keep them open.
        let ends = |own: SocketAddr, other: Option<SocketAddr>| {
            let is_open = || {
                let mut listed = sockets().unwrap().into_iter();
                ask(own, other).unwrap().is_some() || listed.any(|one| one.is_at(own, other))
            };
            let end = Instant::now() + Duration::from_secs(5);
            while is_open() {
                assert!(Instant::now() < end, "{own} is still open");
                sleep(Duration::from_millis(5));
            }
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
            ends(place, Some(from));
            drop(server);
            ends(place, None);
        }
    }
}
