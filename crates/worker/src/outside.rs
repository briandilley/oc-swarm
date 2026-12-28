//! Connects virtual machines that have the normal network. Programs in there use it like
//! any other, but only addresses and what is sent to them arrive here. This decides where
//! they may lead, whatever the virtual machine says, and makes the real connections.

use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    future::pending,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use swarm_protocol::{
    NAME_SERVER, VM_NETWORK_CONNECTIONS,
    parts::{LARGEST_PART, pass_on, read_part, write_part},
    streams::{self, Stream},
    v1::{Dial, Dialed},
};
use sysinfo::Networks;
use tokio::{
    io::{AsyncWriteExt, split},
    net::{TcpStream, UdpSocket},
    sync::Semaphore,
    time::{Instant, timeout},
};

use crate::{docker::any_is_dockers, network::is_same_network};

const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Like Linux itself, which waits about this long for an answer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long two addresses may exchange nothing until their datagrams need a new start.
const QUIET_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// The same for names. Programs often ask for each from a new address.
const NAMES_QUIET_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a name server may take before the next one is asked.
const NAME_TIMEOUT: Duration = Duration::from_secs(2);
/// How long one that didn't answer is only asked after the others. Otherwise, every question
/// would wait for it again.
const SILENT_TIME: Duration = Duration::from_secs(60);
const NAME_PORT: u16 = 53;
/// How many of the host's name servers are used, as in its own programs.
const MOST_NAME_SERVERS: usize = 3;

pub struct Outside {
    /// Where an address leads, unless it stays out of reach.
    leads_to: fn(Ipv4Addr) -> Option<Ipv4Addr>,
    name_servers: fn() -> Vec<SocketAddr>,
    /// Shared by all virtual machines, on top of what each may have.
    connections: Semaphore,
}

/// How many connections one virtual machine has.
#[derive(Clone)]
pub struct Places {
    free: Arc<Semaphore>,
    /// When each name server last didn't answer this virtual machine. Not shared with others,
    /// because it can cause that with strange questions.
    silent: Arc<Mutex<HashMap<SocketAddr, Instant>>>,
}

impl Default for Places {
    fn default() -> Self {
        Self {
            free: Arc::new(Semaphore::new(VM_NETWORK_CONNECTIONS)),
            silent: Arc::default(),
        }
    }
}

impl Places {
    /// Whoever was silent just now comes last.
    fn in_order(&self, servers: &[SocketAddr]) -> Vec<SocketAddr> {
        let silent = self.silent.lock().unwrap_or_else(PoisonError::into_inner);
        let mut servers = servers.to_vec();
        servers.sort_by_key(|server| {
            let last = silent.get(server);
            last.is_some_and(|last| last.elapsed() < SILENT_TIME)
        });
        servers
    }

    fn was_silent(&self, server: SocketAddr) {
        let mut silent = self.silent.lock().unwrap_or_else(PoisonError::into_inner);
        silent.retain(|_, last| last.elapsed() < SILENT_TIME);
        silent.insert(server, Instant::now());
    }
}

impl Outside {
    /// All virtual machines together can have this many connections.
    pub fn new(connections: usize) -> Self {
        let leads_to = |address| may_reach(address).then_some(address);
        Self::with_rules(connections, leads_to, name_servers)
    }

    /// For tests, which have only this computer to connect to.
    pub fn with_rules(
        connections: usize,
        leads_to: fn(Ipv4Addr) -> Option<Ipv4Addr>,
        name_servers: fn() -> Vec<SocketAddr>,
    ) -> Self {
        Self {
            leads_to,
            name_servers,
            connections: Semaphore::new(connections),
        }
    }

    /// Handles one connection, or the datagrams between two addresses. Nothing that
    /// arrives is trusted.
    pub async fn serve(&self, places: Places, stream: Stream) {
        // The helper should keep to this by itself, but may be hostile. It can also know a
        // little earlier than this side that another connection has ended.
        let Ok(Ok(_place)) = timeout(DIAL_TIMEOUT, places.free.acquire()).await else {
            return;
        };
        let Ok(_shared) = self.connections.try_acquire() else {
            return;
        };
        // Whoever asked has left, or hears that it was cut off.
        let _ = self.try_serve(&places, stream).await;
    }

    async fn try_serve(&self, places: &Places, mut stream: Stream) -> io::Result<()> {
        let dial: Dial = timeout(DIAL_TIMEOUT, streams::read(&mut stream)).await??;
        let address = Ipv4Addr::from_bits(dial.address);
        let port = u16::try_from(dial.port).unwrap_or_default();
        let names = address == NAME_SERVER && port == NAME_PORT;
        let to = if names {
            (self.name_servers)()
        } else {
            match (self.leads_to)(address) {
                Some(to) if port != 0 && !is_a_container(to.into()).await => {
                    vec![(to, port).into()]
                }
                _ => Vec::new(),
            }
        };
        if dial.datagrams {
            answer(&mut stream, !to.is_empty()).await?;
            return match (names, to.first()) {
                (true, _) => ask(stream, &to, places).await,
                (false, Some(to)) => exchange(stream, *to).await,
                (false, None) => Ok(()),
            };
        }
        let mut found = None;
        for to in to {
            let connecting = timeout(CONNECT_TIMEOUT, TcpStream::connect(to));
            if let Ok(Ok(connection)) = connecting.await {
                found = Some(connection);
                break;
            }
        }
        answer(&mut stream, found.is_some()).await?;
        let Some(mut connection) = found else {
            return stream.shutdown().await;
        };
        connection.set_nodelay(true)?;
        let passed = pass_on(stream, &mut connection, pending()).await;
        if passed.is_err() {
            // The other side hears that it was cut off too, instead of a normal end.
            connection.set_zero_linger()?;
        }
        passed
    }
}

async fn answer(stream: &mut Stream, connected: bool) -> io::Result<()> {
    streams::write(stream, &Dialed { connected }).await
}

/// Passes datagrams on until there are none for a while.
async fn exchange(stream: Stream, to: SocketAddr) -> io::Result<()> {
    let socket = open_socket(to).await?;
    let (mut from_stream, mut to_stream) = split(stream);
    let mut leaving = vec![0; LARGEST_PART];
    let mut arriving = vec![0; 2 + LARGEST_PART];
    // Reading a part may take more than one try, so it isn't started over.
    let leaving = async {
        loop {
            let length = read_part(&mut from_stream, &mut leaving).await?;
            if length == 0 {
                return Ok(());
            }
            // Fails if nobody is there, or if it is too large. Datagrams may get lost.
            let _ = socket.send(&leaving[..length]).await;
        }
    };
    let arriving = async {
        while let Ok(received) = timeout(QUIET_TIMEOUT, socket.recv(&mut arriving[2..])).await {
            if let Ok(length @ 1..) = received {
                write_part(&mut to_stream, &mut arriving, length).await?;
            }
        }
        Ok(())
    };
    tokio::select! {
        ended = leaving => ended,
        ended = arriving => ended,
    }
}

/// Asks the host's name servers, and passes the answers on.
async fn ask(stream: Stream, servers: &[SocketAddr], places: &Places) -> io::Result<()> {
    let (mut from, mut to) = split(stream);
    let mut question = vec![0; LARGEST_PART];
    let mut answer = vec![0; 2 + LARGEST_PART];
    loop {
        let read = read_part(&mut from, &mut question);
        let Ok(length) = timeout(NAMES_QUIET_TIMEOUT, read).await else {
            return Ok(());
        };
        let length = length?;
        if length == 0 {
            return Ok(());
        }
        for server in places.in_order(servers) {
            let asked = async {
                let socket = open_socket(server).await?;
                socket.send(&question[..length]).await?;
                socket.recv(&mut answer[2..]).await
            };
            match timeout(NAME_TIMEOUT, asked).await {
                Ok(Ok(length @ 1..)) => {
                    write_part(&mut to, &mut answer, length).await?;
                    break;
                }
                // It refused, which takes no time.
                Ok(_) => {}
                Err(_) => places.was_silent(server),
            }
        }
    }
}

/// Only gets answers from there.
async fn open_socket(to: SocketAddr) -> io::Result<UdpSocket> {
    let any: IpAddr = match to {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => std::net::Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = UdpSocket::bind((any, 0)).await?;
    socket.connect(to).await?;
    Ok(socket)
}

/// Whether an address can be another device, a site or a service on this computer that
/// others may use too. Never one that only this computer itself should reach.
fn may_reach(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(address.is_loopback()
        // Linux takes 0.0.0.0 for this computer.
        || a == 0
        // Rented servers get their own credentials from 169.254.169.254. Others use the ones
        // below for that.
        || address.is_link_local()
        || address == Ipv4Addr::new(168, 63, 129, 16)
        || address == Ipv4Addr::new(100, 100, 100, 200)
        || (a, b, c) == (192, 0, 0)
        // Multicast, reserved and broadcast.
        || a >= 224)
}

/// Whether an address belongs to a container on this computer, whoever runs it. Docker keeps
/// its networks apart from each other, but not from the host. That is where this connects from,
/// and it would also reach ports that nobody published.
pub async fn is_a_container(address: IpAddr) -> bool {
    let Ok(networks) = Networks::new_with_refreshed_list() else {
        // Can't tell, so assume the worst.
        return true;
    };
    let mut bridges = Vec::new();
    for (name, network) in &networks {
        for own in network.ip_networks() {
            // This computer itself, with its services and published ports.
            if own.addr == address {
                return false;
            }
            if is_same_network(address, own.addr, own.prefix) && is_bridge(name) {
                bridges.push(name.to_string_lossy().into_owned());
            }
        }
    }
    any_is_dockers(&bridges).await.unwrap_or_else(|failure| {
        let problem = failure.describe();
        tracing::warn!(
            ?bridges,
            problem,
            "can't tell whether containers use this network"
        );
        true
    })
}

fn is_bridge(network: &OsStr) -> bool {
    Path::new("/sys/class/net")
        .join(network)
        .join("bridge")
        .exists()
}

/// The ones that this computer's own programs ask.
fn name_servers() -> Vec<SocketAddr> {
    let settings = fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    name_servers_in(&settings)
}

fn name_servers_in(settings: &str) -> Vec<SocketAddr> {
    let lines = settings.lines().map(str::split_whitespace);
    let named = lines.filter_map(|mut words| match words.next()? {
        "nameserver" => words.next()?.parse::<IpAddr>().ok(),
        _ => None,
    });
    let mut all: Vec<_> = named.take(MOST_NAME_SERVERS).collect();
    if all.is_empty() {
        // As Linux programs do.
        all.push(Ipv4Addr::LOCALHOST.into());
    }
    all.into_iter()
        .map(|server| (server, NAME_PORT).into())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computer_itself_stays_out_of_reach() {
        for address in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "168.63.129.16",
            "100.100.100.200",
            "192.0.0.192",
            "224.0.0.251",
            "239.255.255.250",
            "255.255.255.255",
        ] {
            assert!(!may_reach(address.parse().unwrap()), "{address}");
        }
        for address in [
            "1.1.1.1",
            "10.0.0.1",
            "172.17.0.1",
            "192.168.1.1",
            "100.64.0.1",
        ] {
            assert!(may_reach(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn name_servers_are_the_ones_of_this_computer() {
        let found = |settings: &str| -> Vec<String> {
            let servers = name_servers_in(settings).into_iter();
            servers.map(|server| server.to_string()).collect()
        };
        let settings = "# nameserver 9.9.9.9\nsearch home\nnameserver 192.168.1.1\n\
             nameserver fd00::1\nnameserver fe80::1%eth0\nnameserver\n";
        assert_eq!(found(settings), ["192.168.1.1:53", "[fd00::1]:53"]);
        assert_eq!(found(""), ["127.0.0.1:53"]);
    }
}
