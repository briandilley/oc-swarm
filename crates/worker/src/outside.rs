//! Connects virtual machines that have the normal network. Programs in there use it like
//! any other, but only addresses and what is sent to them arrive here. This decides where
//! they may lead, whatever the virtual machine says, and makes the real connections.

use std::{
    ffi::OsStr,
    fs,
    future::pending,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use futures_util::{StreamExt, stream::FuturesUnordered};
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
    sync::{Semaphore, mpsc},
    task::JoinSet,
    time::{Instant, timeout, timeout_at},
};

use crate::{docker::any_is_dockers, network::is_same_network};

const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Like Linux itself, which waits about this long for an answer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long two addresses may exchange nothing until their datagrams need a new start.
const QUIET_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// The same for names. Programs often ask for each from a new address.
const NAMES_QUIET_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a name server may take before the next one is asked too.
const NAME_PATIENCE: Duration = Duration::from_secs(1);
/// Programs ask again or give up after this.
const NAME_TIMEOUT: Duration = Duration::from_secs(5);
/// How long another name server is asked first after it had to step in. Otherwise, every
/// question would wait for the silent one again.
const INSTEAD_TIME: Duration = Duration::from_secs(60);
/// How many names one virtual machine can look up at once. Each may need a few open files.
const MOST_LOOKUPS: usize = 32;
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
    lookups: Arc<Semaphore>,
    /// The name server that answered when the first one didn't, and since when. Not shared with
    /// other virtual machines, because one can cause that with strange questions.
    instead: Arc<Mutex<Option<(SocketAddr, Instant)>>>,
}

impl Default for Places {
    fn default() -> Self {
        Self {
            free: Arc::new(Semaphore::new(VM_NETWORK_CONNECTIONS)),
            lookups: Arc::new(Semaphore::new(MOST_LOOKUPS)),
            instead: Arc::default(),
        }
    }
}

impl Places {
    fn instead(&self) -> MutexGuard<'_, Option<(SocketAddr, Instant)>> {
        let mut instead = self.instead.lock().unwrap_or_else(PoisonError::into_inner);
        instead.take_if(|(_, since)| since.elapsed() >= INSTEAD_TIME);
        instead
    }

    /// Whoever stepped in comes first.
    fn in_order(&self, servers: &[SocketAddr]) -> Vec<SocketAddr> {
        let instead = self.instead().map(|(server, _)| server);
        let mut servers = servers.to_vec();
        servers.sort_by_key(|server| Some(*server) != instead);
        servers
    }

    fn answered(&self, server: SocketAddr, servers: &[SocketAddr]) {
        let mut instead = self.instead();
        if servers.first() == Some(&server) {
            *instead = None;
        } else if instead.is_none_or(|(last, _)| last != server) {
            *instead = Some((server, Instant::now()));
        }
    }

    /// Asks one of the `servers` after the other, and then all once more, because questions and
    /// answers can get lost. The first answer counts, also a late one.
    async fn look_up(&self, question: &[u8], servers: &[SocketAddr]) -> Option<Vec<u8>> {
        let give_up = Instant::now() + NAME_TIMEOUT;
        let order = self.in_order(servers);
        let mut asked = FuturesUnordered::new();
        for (step, next) in order.chunks(1).chain([&order[..]]).enumerate() {
            asked.extend(next.iter().map(|server| ask_one(*server, question)));
            let is_last = step == order.len();
            let until = if is_last {
                give_up
            } else {
                Instant::now() + NAME_PATIENCE
            };
            // Ends at once if all have refused.
            while let Ok(Some(answer)) = timeout_at(until, asked.next()).await {
                if let Ok((server, answer)) = answer {
                    self.answered(server, servers);
                    return Some(answer);
                }
            }
        }
        None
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
        // Long answers come this way.
        let (to, limit) = match names {
            true => (places.in_order(&to), 2 * NAME_PATIENCE),
            false => (to, CONNECT_TIMEOUT),
        };
        let mut found = None;
        for to in to {
            let connecting = timeout(limit, TcpStream::connect(to));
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

/// Asks the host's name servers, and passes the answers on. No question waits for another one.
async fn ask(stream: Stream, servers: &[SocketAddr], places: &Places) -> io::Result<()> {
    let (mut from, mut to) = split(stream);
    let (answers, mut answered) = mpsc::channel::<Vec<u8>>(1);
    let asking = async move {
        let mut lookups = JoinSet::new();
        let mut question = vec![0; LARGEST_PART];
        loop {
            let read = read_part(&mut from, &mut question);
            let Ok(length) = timeout(NAMES_QUIET_TIMEOUT, read).await else {
                return Ok(());
            };
            let length = length?;
            if length == 0 {
                return Ok(());
            }
            let place = places.lookups.clone().acquire_owned().await;
            let place = place.map_err(io::Error::other)?;
            let (places, answers) = (places.clone(), answers.clone());
            let (question, servers) = (question[..length].to_vec(), servers.to_vec());
            while lookups.try_join_next().is_some() {}
            lookups.spawn(async move {
                let answer = places.look_up(&question, &servers).await;
                drop(place);
                if let Some(answer) = answer {
                    let _ = answers.send(answer).await;
                }
            });
        }
    };
    let passing = async {
        let mut part = vec![0; 2 + LARGEST_PART];
        while let Some(answer) = answered.recv().await {
            part[2..2 + answer.len()].copy_from_slice(&answer);
            write_part(&mut to, &mut part, answer.len()).await?;
        }
        Ok(())
    };
    tokio::select! {
        ended = asking => ended,
        ended = passing => ended,
    }
}

/// Fails at once if the server refuses, and waits for as long as it is silent.
async fn ask_one(server: SocketAddr, question: &[u8]) -> io::Result<(SocketAddr, Vec<u8>)> {
    let socket = open_socket(server).await?;
    socket.send(question).await?;
    let mut answer = vec![0; LARGEST_PART];
    let length = socket.recv(&mut answer).await?;
    if length == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    answer.truncate(length);
    Ok((server, answer))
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
    use swarm_protocol::streams::{End, connect, refuse};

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

    /// As when the first name server is switched off, and the network loses something.
    #[tokio::test]
    async fn a_lost_answer_ends_no_lookup() {
        let bind = async || UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let (silent, good) = (bind().await, bind().await);
        let servers = [&silent, &good].map(|server| server.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut question, mut answers) = ([0; 10], false);
            loop {
                let (length, from) = good.recv_from(&mut question).await.unwrap();
                if answers {
                    good.send_to(&question[..length], from).await.unwrap();
                }
                answers = true;
            }
        });
        let (near, far) = tokio::io::duplex(1024);
        let (opener, work) = connect(near, End::Near(1, 0), refuse);
        tokio::spawn(work);
        let asked = move |stream| async move {
            let _ = ask(stream, &servers, &Places::default()).await;
        };
        tokio::spawn(connect(far, End::Far(1, 0), asked).1);
        let (mut from, mut to) = split(opener.open().await.unwrap());

        // Two at once, as programs ask for both kinds of address.
        for question in [b"\0\x01a", b"\0\x01b"] {
            write_part(&mut to, &mut question.to_owned(), 1)
                .await
                .unwrap();
        }
        let mut part = vec![0; LARGEST_PART];
        let mut answers = Vec::new();
        for _ in 0..2 {
            // Programs give up after that.
            let read = timeout(NAME_TIMEOUT, read_part(&mut from, &mut part)).await;
            let length = read.expect("no answer").unwrap();
            answers.push(part[..length].to_vec());
        }
        answers.sort();
        assert_eq!(answers, [b"a", b"b"]);

        // The next one doesn't even ask the silent one.
        while silent.try_recv(&mut [0; 10]).is_ok() {}
        write_part(&mut to, &mut b"\0\x01c".to_owned(), 1)
            .await
            .unwrap();
        assert_eq!(read_part(&mut from, &mut part).await.unwrap(), 1);
        assert_eq!(part[0], b'c');
        let asked = silent.try_recv(&mut [0; 10]);
        assert_eq!(asked.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }
}
