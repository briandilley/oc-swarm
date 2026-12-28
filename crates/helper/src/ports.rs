//! Finds the ports that programs in the sandbox listen on, the way `ss` does.

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use swarm_protocol::{
    PROXY_PORT,
    v1::{Port, Ports, helper_reply::Body},
};
use tokio::task::spawn_blocking;

use crate::Stop;

const MOST_PORTS: usize = 200;
/// In bytes, enough to recognize it.
const LONGEST_COMMAND: usize = 200;
/// What Linux calls a socket that listens.
const LISTENS: &str = "0A";

/// Leaves out the port of the helper's own proxy, if it has one.
pub async fn list(with_proxy: bool) -> Result<Body, Stop> {
    // Elsewhere, because there can be many programs and other requests shouldn't wait for it.
    let found = spawn_blocking(move || find(with_proxy)).await;
    let found = found.unwrap_or_else(|error| Err(error.into()));
    let problem = |error| Stop::Problem(format!("The sandbox's ports can't be listed: {error}."));
    Ok(Body::Ports(found.map_err(problem)?))
}

fn find(with_proxy: bool) -> io::Result<Ports> {
    // For each port, the first is what a connection reaches.
    let mut sockets = BTreeMap::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let lines = match File::open(table) {
            Ok(file) => BufReader::new(file).lines(),
            // Without IPv6.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for line in lines.skip(1) {
            if let Some((port, socket)) = listener(&line?) {
                sockets.entry(port).or_insert(socket);
            }
        }
    }
    if with_proxy {
        sockets.remove(&PROXY_PORT);
    }

    let more = sockets.len() > MOST_PORTS;
    let sockets: Vec<_> = sockets.into_iter().take(MOST_PORTS).collect();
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

/// The port and the socket's number, if a connection to this computer itself reaches it.
fn listener(line: &str) -> Option<(u16, String)> {
    let mut words = line.split_whitespace().skip(1);
    let (address, port) = words.next()?.split_once(':')?;
    if words.nth(1)? != LISTENS {
        return None;
    }
    let reached = match address_of(address)? {
        IpAddr::V4(address) => address == Ipv4Addr::LOCALHOST || address.is_unspecified(),
        IpAddr::V6(address) => address == Ipv6Addr::LOCALHOST || address.is_unspecified(),
    };
    let port = u16::from_str_radix(port, 16).ok()?;
    let socket = words.nth(5)?;
    reached.then(|| (port, socket.into()))
}

/// Linux writes an address as numbers of 32 bits, each in this computer's own order.
fn address_of(text: &str) -> Option<IpAddr> {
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
        let line = |address: &str, state: &str| {
            format!(
                "   0: {address}:1F90 00000000:0000 {state} 00000000:00000000 00:00000000 \
                 00000000  1000        0 4242 1 0000000000000000 100 0 0 10 0"
            )
        };
        let reached = Some((8080, "4242".to_owned()));
        for address in [
            "0100007F",
            "00000000",
            "00000000000000000000000001000000",
            "00000000000000000000000000000000",
            "0000000000000000FFFF00000100007F",
        ] {
            assert_eq!(listener(&line(address, "0A")), reached, "{address}");
        }
        // Connected already, and listening elsewhere.
        assert_eq!(listener(&line("0100007F", "01")), None);
        assert_eq!(listener(&line("0200007F", "0A")), None);
        assert_eq!(listener(&line("0B00007F", "0A")), None);
        assert_eq!(listener("nonsense"), None);
    }

    #[test]
    fn commands_are_one_line() {
        assert_eq!(printable(b"node\0server.js\0"), "node server.js");
        assert_eq!(printable(b"a\x1b[2J\nb\0\0"), "a [2J b");
    }
}
