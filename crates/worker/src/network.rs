//! Lets sandboxes reach the internet, and nothing else. They have no network of
//! their own. A program inside talks to an HTTP proxy in the helper, which only
//! passes the bytes here. It can also connect as on any other computer, and then the
//! helper says here where to. Everything is decided on this side, by the same rules.

use std::{
    collections::HashMap,
    future::pending,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use nix::{
    ifaddrs::{InterfaceAddress, getifaddrs},
    sys::socket::SockaddrStorage,
};
use swarm_protocol::{
    NOT_APPROVED,
    address::is_public,
    parts::pass_on,
    streams::{self, Rests, Stream, pass_answer_of},
    v1::{Dial, Dialed, Refused, Sandboxes},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional},
    net::{TcpStream, lookup_host},
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    time::{sleep, timeout},
};
use url::{Host, Url};

const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long an agent daemon keeps what is open to a service that it may not use any more. It
/// stops the work with that itself, and then nothing breaks off in the middle.
const LONGEST_REST: Duration = Duration::from_secs(10);
/// The most that the name system allows.
const LONGEST_NAME: usize = 253;
const LONGEST_HEAD: usize = 32 * 1024;
const MOST_HEADERS: usize = 100;
/// For each sandbox, the latest ones.
const MOST_REFUSED: usize = 20;
const MAIL: u16 = 25;
const ONLY_CONNECTIONS: &str = "sandboxes can only use TCP here, not UDP.";
const ONLY_WITH_PROXY: &str = "IPv6 addresses only work through the proxy. Names always work.";
/// Each lookup keeps a thread busy, for a while even if nobody waits for it.
const MOST_LOOKUPS: usize = 128;
const MOST_LOOKUPS_EACH: usize = 16;

/// A connection to what a program asked for.
trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Connects a sandbox or an agent daemon to what it can reach besides the internet, if a name
/// belongs to that.
pub type Inside =
    Box<dyn FnOnce(&str) -> Option<Pin<Box<dyn Future<Output = Reached> + Send>>> + Send>;

type Reached = Result<Within, String>;

pub enum Within {
    /// Goes on until both sides are done.
    Sandbox(Stream),
    /// Over once the server has answered. Otherwise a program that just stays would keep one of
    /// the places that all sandboxes of this host share.
    Server(Stream, Arc<Rests>),
}

pub struct Network {
    may_reach: fn(IpAddr) -> bool,
    /// Names that only tests have.
    known: fn(&str) -> Option<Option<IpAddr>>,
    sandboxes: Mutex<HashMap<String, Sandbox>>,
    /// Shared by all sandboxes, on top of what each may have.
    connections: Semaphore,
    lookups: Arc<Semaphore>,
    /// Lets tests of the whole swarm use their own AI service and Git host. Never part of
    /// a release.
    #[cfg(debug_assertions)]
    pub stand_ins: HashMap<String, SocketAddr>,
}

struct Sandbox {
    /// Whether it is a script of an administrator, which the server's lists don't name.
    is_setup: bool,
    policy: watch::Sender<Arc<Policy>>,
    refused: Vec<Refused>,
    lookups: Arc<Semaphore>,
}

impl Default for Sandbox {
    fn default() -> Self {
        Self {
            is_setup: false,
            policy: watch::Sender::default(),
            refused: Vec::new(),
            lookups: Arc::new(Semaphore::new(MOST_LOOKUPS_EACH)),
        }
    }
}

/// Says that it is connected, and passes on what came with the question.
async fn start(
    client: &mut (impl AsyncWrite + Unpin),
    server: &mut (impl AsyncWrite + Unpin),
    request: &Request,
) -> io::Result<()> {
    if request.tunnel {
        let ready = b"HTTP/1.1 200 Connection established\r\n\r\n";
        client.write_all(ready).await?;
        client.flush().await?;
    }
    server.write_all(&request.first).await?;
    server.flush().await
}

/// Brings one answer of the server.
async fn answer(
    mut client: impl AsyncRead + AsyncWrite + Unpin,
    mut server: Stream,
    request: &Request,
    rests: &Rests,
) {
    if start(&mut client, &mut server, request).await.is_ok() {
        pass_answer_of(client, server, rests).await;
    }
}

/// Where the sandboxes of one machine may connect.
#[derive(Debug, Default)]
pub struct Policy {
    /// Anywhere on the internet, instead of only to `destinations`.
    pub public: bool,
    /// Such as `example.com`, `*.example.com` or `example.com:8443`.
    pub destinations: Vec<String>,
}

impl Policy {
    fn allows(&self, host: &str, port: u16) -> bool {
        if self.public {
            // Open mail ports attract spammers.
            return port != MAIL;
        }
        self.destinations.iter().any(|destination| {
            let (name, ports) = match destination.rsplit_once(':') {
                Some((name, chosen)) => (name, chosen.parse() == Ok(port)),
                None => (destination.as_str(), port == 80 || port == 443),
            };
            ports && is_named(host, name)
        })
    }

    /// Whether a host is approved with any port.
    fn names(&self, host: &str) -> bool {
        let mut destinations = self.destinations.iter();
        self.public
            || destinations.any(|destination| {
                let split = destination.rsplit_once(':');
                is_named(host, split.map_or(destination, |(name, _)| name))
            })
    }
}

/// Whether an approved name, such as `*.example.com`, means this host.
fn is_named(host: &str, name: &str) -> bool {
    match name.strip_prefix("*.") {
        Some(parent) => host
            .strip_suffix(parent)
            .is_some_and(|rest| rest.len() > 1 && rest.ends_with('.')),
        None => host == name,
    }
}

/// See [`Network::allow_setup`].
pub struct Allowed {
    id: String,
    network: Arc<Network>,
}

impl Drop for Allowed {
    fn drop(&mut self) {
        self.network.lock().remove(&self.id);
    }
}

/// Why a connection failed, in words for whoever runs the program that made it.
enum Problem {
    /// Not allowed. Also shown in the sandbox's activity.
    Refused {
        destination: String,
        reason: String,
    },
    Failed(String),
    Unclear,
}

impl Network {
    /// Never reaches this computer or its networks. All sandboxes together can have
    /// this many connections.
    pub fn new(connections: usize) -> Self {
        Self::with_rule(connections, |address| {
            is_public(address) && !is_nearby(address)
        })
    }

    /// For tests, which have nothing public to connect to.
    pub fn with_rule(connections: usize, may_reach: fn(IpAddr) -> bool) -> Self {
        Self::with_names(connections, may_reach, |_| None)
    }

    /// The same with names of their own, which may also not exist.
    pub fn with_names(
        connections: usize,
        may_reach: fn(IpAddr) -> bool,
        known: fn(&str) -> Option<Option<IpAddr>>,
    ) -> Self {
        Self {
            may_reach,
            known,
            sandboxes: Mutex::default(),
            connections: Semaphore::new(connections),
            lookups: Arc::new(Semaphore::new(MOST_LOOKUPS)),
            #[cfg(debug_assertions)]
            stand_ins: HashMap::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Sandbox>> {
        self.sandboxes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies to every connection made from now on, and shortly also to those that agent
    /// daemons have open.
    pub fn set_policies(&self, list: &Sandboxes) {
        let policies: HashMap<_, _> = list
            .machines
            .iter()
            .map(|machine| {
                let network = machine.network.clone().unwrap_or_default();
                let policy = Policy {
                    public: network.public,
                    destinations: network.destinations,
                };
                (machine.id.as_str(), Arc::new(policy))
            })
            .collect();
        let mut sandboxes = self.lock();
        let mut old = std::mem::take(&mut *sandboxes);
        let new = list.sandboxes.iter().map(|sandbox| {
            let policy = match &sandbox.agent {
                Some(agent) => Some(Arc::new(Policy {
                    public: false,
                    destinations: agent.destinations.clone(),
                })),
                None => policies.get(sandbox.machine_id.as_str()).cloned(),
            };
            let known = old.remove(&sandbox.id).unwrap_or_default();
            // Without one, nothing is allowed.
            known.policy.send_replace(policy.unwrap_or_default());
            (sandbox.id.clone(), known)
        });
        let mut new: HashMap<_, _> = new.collect();
        new.extend(old.into_iter().filter(|(_, one)| one.is_setup));
        *sandboxes = new;
    }

    /// Lets a script that sets up an image reach the whole internet until this is dropped, but like
    /// sandboxes never this computer or its networks.
    pub fn allow_setup(self: &Arc<Self>, id: &str) -> Allowed {
        let anywhere = Policy {
            public: true,
            destinations: Vec::new(),
        };
        let setup = Sandbox {
            is_setup: true,
            policy: watch::Sender::new(Arc::new(anywhere)),
            ..Default::default()
        };
        self.lock().insert(id.into(), setup);
        Allowed {
            id: id.into(),
            network: self.clone(),
        }
    }

    pub fn refused(&self, sandbox: &str) -> Vec<Refused> {
        let sandboxes = self.lock();
        sandboxes
            .get(sandbox)
            .map(|sandbox| sandbox.refused.clone())
            .unwrap_or_default()
    }

    /// Handles one connection to the proxy in a sandbox. Nothing in it is trusted.
    pub async fn serve(
        &self,
        sandbox: &str,
        mut client: impl AsyncRead + AsyncWrite + Unpin,
        inside: Option<Inside>,
    ) {
        let Ok(Ok(head)) = timeout(HEAD_TIMEOUT, read_head(&mut client)).await else {
            return;
        };
        let place = self.connections.try_acquire();
        let is_agent = inside.is_some();
        let mut allowed = None;
        let result = match Request::parse(&head) {
            Some(_) if place.is_err() => Err(Problem::Failed(
                "This host has too many connections open. Try again shortly.".into(),
            )),
            Some(request) => {
                let inside = inside.and_then(|inside| inside(&request.to.host.to_string()));
                let to: Result<Box<dyn Io>, _> = match inside {
                    Some(open) => match open.await {
                        Ok(Within::Sandbox(to)) => Ok(Box::new(to) as _),
                        Ok(Within::Server(server, rests)) => {
                            return answer(client, server, &request, &rests).await;
                        }
                        Err(problem) => Err(Problem::Failed(problem)),
                    },
                    None => {
                        allowed = is_agent.then(|| self.while_allowed(sandbox, &request.to));
                        let to = self.connect(sandbox, &request.to).await;
                        to.map(|to| Box::new(to) as _)
                    }
                };
                to.map(|to| (request, to))
            }
            None => Err(Problem::Unclear),
        };
        let (status, text) = match result {
            Ok((request, mut server)) => {
                if start(&mut client, &mut server, &request).await.is_err() {
                    return;
                }
                let copy = copy_bidirectional(&mut client, &mut server);
                match allowed {
                    Some(allowed) => tokio::select! {
                        _ = copy => {}
                        () = allowed => {}
                    },
                    None => drop(copy.await),
                }
                return;
            }
            Err(Problem::Refused {
                destination,
                reason,
            }) => {
                let text = format!("{destination} is blocked: {reason}");
                self.record(sandbox, destination, reason);
                ("403 Forbidden", text)
            }
            Err(Problem::Failed(text)) => ("502 Bad Gateway", text),
            Err(Problem::Unclear) => {
                let text = "This is an HTTP proxy, and that wasn't a request to one.";
                ("400 Bad Request", text.into())
            }
        };
        let answer = format!(
            "HTTP/1.1 {status}\r\nX-Swarm-Problem: {text}\r\nContent-Type: text/plain\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\nOpenCode Swarm: {text}\n",
            text.len() + "OpenCode Swarm: \n".len()
        );
        let _ = client.write_all(answer.as_bytes()).await;
        let _ = client.shutdown().await;
    }

    /// Whether a name can be found. Also says so if it isn't approved, because already looking it
    /// up could leak data. Programs then hear that when they connect.
    async fn exists(&self, sandbox: &str, name: &str) -> bool {
        let Some(to) = Host::parse(name)
            .ok()
            .and_then(|host| Destination::new(host, 0))
        else {
            return false;
        };
        let policy = self
            .lock()
            .get(sandbox)
            .map(|one| one.policy.borrow().clone());
        let approved = policy.is_some_and(|policy| policy.names(&to.name()));
        match &to.host {
            Host::Domain(name) if approved => {
                let found = timeout(CONNECT_TIMEOUT, self.look_up(sandbox, name, 0)).await;
                // Too slow doesn't mean that it doesn't exist.
                !matches!(found, Ok(None))
            }
            _ => true,
        }
    }

    /// Handles one connection that a program in a sandbox made without the proxy, or a question
    /// about a name. Nothing in it is trusted.
    pub async fn serve_program(&self, sandbox: &str, mut stream: Stream) -> io::Result<()> {
        let dial: Dial = timeout(HEAD_TIMEOUT, streams::read(&mut stream)).await??;
        if dial.only_name {
            let connected = self.exists(sandbox, &dial.name).await;
            streams::write(&mut stream, &Dialed { connected }).await?;
            return stream.shutdown().await;
        }
        let place = self.connections.try_acquire();
        let connected = match Destination::dialed(&dial) {
            // The helper has refused these already, and only wants them listed.
            Some(to) if dial.datagrams => Err(to.refused(ONLY_CONNECTIONS)),
            Some(to) if matches!(to.host, Host::Ipv6(_)) => Err(to.refused(ONLY_WITH_PROXY)),
            Some(to) if place.is_ok() => self.connect(sandbox, &to).await,
            _ => Err(Problem::Unclear),
        };
        let answer = Dialed {
            connected: connected.is_ok(),
        };
        // First, so that whoever hears of it can already find it in the list.
        if let Err(Problem::Refused {
            destination,
            reason,
        }) = &connected
        {
            self.record(sandbox, destination.clone(), reason.clone());
        }
        streams::write(&mut stream, &answer).await?;
        let Ok(mut server) = connected else {
            return stream.shutdown().await;
        };
        let passed = pass_on(stream, &mut server, pending()).await;
        if passed.is_err() {
            // The other side hears that it was cut off too, instead of a normal end.
            server.set_zero_linger()?;
        }
        passed
    }

    /// Ends some time after a sandbox may no longer connect to what it asked for.
    fn while_allowed(&self, sandbox: &str, to: &Destination) -> impl Future<Output = ()> + use<> {
        let policy = self.lock().get(sandbox).map(|one| one.policy.subscribe());
        let (name, port) = (to.name(), to.port);
        async move {
            let Some(mut policy) = policy else { return };
            // Fails once the sandbox is gone, which is as good.
            while policy
                .wait_for(|now| !now.allows(&name, port))
                .await
                .is_ok()
            {
                sleep(LONGEST_REST).await;
                if !policy.borrow().allows(&name, port) {
                    return;
                }
            }
        }
    }

    async fn connect(&self, sandbox: &str, to: &Destination) -> Result<TcpStream, Problem> {
        let Destination { host, port } = to;
        let refused = |reason: &str| Err(to.refused(reason));
        let policy = self
            .lock()
            .get(sandbox)
            .map(|one| one.policy.borrow().clone());
        let policy = policy.unwrap_or_default();
        // Before looking the name up, because that alone could leak data.
        if !policy.allows(&to.name(), *port) {
            return refused(if policy.public {
                "sandboxes can't send mail directly."
            } else {
                NOT_APPROVED
            });
        }
        #[cfg(debug_assertions)]
        if let Some(address) = self.stand_ins.get(&host.to_string()) {
            let server = TcpStream::connect(address).await;
            let failed = |error: io::Error| Problem::Failed(error.to_string());
            return server.map_err(failed);
        }
        let addresses: Vec<SocketAddr> = match host {
            Host::Ipv4(address) => vec![(*address, *port).into()],
            Host::Ipv6(address) => vec![(*address, *port).into()],
            Host::Domain(name) => {
                let found = timeout(CONNECT_TIMEOUT, self.look_up(sandbox, name, *port)).await;
                match found {
                    Ok(Some(addresses)) => addresses,
                    _ => return Err(Problem::Failed(format!("{name} can't be found."))),
                }
            }
        };
        // Connects to the very addresses that were checked, because looking the
        // name up again could give others.
        let allowed = addresses
            .iter()
            .filter(|address| (self.may_reach)(address.ip()));
        let mut found = false;
        for address in allowed {
            found = true;
            if let Ok(Ok(server)) = timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
                let _ = server.set_nodelay(true);
                return Ok(server);
            }
        }
        if found {
            Err(Problem::Failed(format!("{} isn't answering.", to.shown())))
        } else {
            refused("sandboxes can't reach this host or private networks.")
        }
    }

    /// Keeps its place until the lookup really ends, even if nobody waits for it.
    async fn look_up(&self, sandbox: &str, name: &str, port: u16) -> Option<Vec<SocketAddr>> {
        if let Some(address) = (self.known)(name) {
            return address.map(|address| vec![(address, port).into()]);
        }
        let own = self.lock().get(sandbox)?.lookups.clone();
        let own: OwnedSemaphorePermit = own.acquire_owned().await.ok()?;
        let shared = self.lookups.clone().acquire_owned().await.ok()?;
        let name = name.to_owned();
        let look_up = tokio::spawn(async move {
            let _places = (own, shared);
            Some(lookup_host((name, port)).await.ok()?.collect())
        });
        look_up.await.ok()?
    }

    fn record(&self, sandbox: &str, destination: String, reason: String) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.unwrap_or_default().as_secs();
        let mut sandboxes = self.lock();
        let Some(sandbox) = sandboxes.get_mut(sandbox) else {
            return;
        };
        let refused = &mut sandbox.refused;
        let same = |one: &Refused| one.destination == destination && one.reason == reason;
        let count = match refused.iter().position(same) {
            Some(index) => refused.remove(index).count,
            None => 0,
        };
        refused.insert(
            0,
            Refused {
                destination,
                reason,
                count: count.saturating_add(1),
                last_at: now,
            },
        );
        refused.truncate(MOST_REFUSED);
    }
}

/// Reads up to the end of the headers, and maybe some of what follows.
async fn read_head(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        if head.len() > LONGEST_HEAD || from.read_buf(&mut head).await? == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(head)
}

/// Where a program wants to connect.
struct Destination {
    host: Host,
    port: u16,
}

impl Destination {
    /// Returns nothing for a name that is too long.
    fn new(host: Host, port: u16) -> Option<Self> {
        let long =
            matches!(&host, Host::Domain(name) if name.trim_end_matches('.').len() > LONGEST_NAME);
        (!long).then_some(Self { host, port })
    }

    fn dialed(dial: &Dial) -> Option<Self> {
        let port = u16::try_from(dial.port).ok().filter(|&port| port != 0)?;
        let host = if dial.name.is_empty() {
            Host::Ipv4(Ipv4Addr::from_bits(dial.address))
        } else {
            // This also turns unusual spellings of an IP address into the usual one.
            Host::parse(&dial.name).ok()?
        };
        Self::new(host, port)
    }

    /// The host as policies have it.
    fn name(&self) -> String {
        self.host.to_string().trim_end_matches('.').to_owned()
    }

    /// As people see it, without a port that is usual.
    fn shown(&self) -> String {
        match self.port {
            80 | 443 => self.host.to_string(),
            port => format!("{}:{port}", self.host),
        }
    }

    fn refused(&self, reason: &str) -> Problem {
        Problem::Refused {
            destination: self.shown(),
            reason: reason.into(),
        }
    }
}

struct Request {
    to: Destination,
    /// The program speaks to the destination itself, usually over TLS.
    tunnel: bool,
    /// What to send to the destination first.
    first: Vec<u8>,
}

impl Request {
    fn parse(head: &[u8]) -> Option<Self> {
        let mut headers = [httparse::EMPTY_HEADER; MOST_HEADERS];
        let mut request = httparse::Request::new(&mut headers);
        let httparse::Status::Complete(length) = request.parse(head).ok()? else {
            return None;
        };
        let (method, target) = (request.method?, request.path?);
        let tunnel = method == "CONNECT";
        // This also turns unusual spellings of an IP address into the usual one.
        let url = if tunnel {
            Url::parse(&format!("http://{target}"))
        } else {
            Url::parse(target)
        };
        let url = url.ok().filter(|url| url.scheme() == "http")?;
        let to = Destination::new(url.host()?.to_owned(), url.port_or_known_default()?)?;
        let rest = &head[length..];
        if tunnel {
            return Some(Self {
                to,
                tunnel,
                first: rest.into(),
            });
        }
        let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let address = &url[url::Position::BeforeHost..url::Position::AfterPort];
        // One request for each connection, since the next could be for elsewhere.
        let mut first =
            format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n")
                .into_bytes();
        for header in request.headers {
            let replaced = [
                "host",
                "connection",
                "proxy-connection",
                "proxy-authorization",
            ];
            if !replaced.contains(&header.name.to_ascii_lowercase().as_str()) {
                first.extend(header.name.as_bytes());
                first.extend(b": ");
                first.extend(header.value);
                first.extend(b"\r\n");
            }
        }
        first.extend(b"\r\n");
        first.extend(rest);
        Some(Self { to, tunnel, first })
    }
}

/// Whether an address is on one of this computer's own networks, even if it is a
/// public one. With IPv6, every device at home usually has a public address.
fn is_nearby(address: IpAddr) -> bool {
    let Ok(networks) = own_networks() else {
        // Can't tell, so assume the worst.
        return true;
    };
    let mut networks = networks.iter();
    networks.any(|own| is_same_network(address, own.address, own.prefix))
}

/// One of this computer's own addresses, and how much of it the network around it shares.
#[derive(Debug, PartialEq)]
pub struct OwnNetwork {
    pub interface: String,
    pub address: IpAddr,
    /// Zero if that is unknown, so that only the address itself counts.
    pub prefix: u8,
}

/// Read anew for each connection, because a network can appear at any time. Only the addresses,
/// because Linux takes long to say everything about many networks.
pub fn own_networks() -> io::Result<Vec<OwnNetwork>> {
    Ok(getifaddrs()?.filter_map(own_network).collect())
}

/// Also for an interface that is down. The other end of a direct connection isn't an own address.
fn own_network(found: InterfaceAddress) -> Option<OwnNetwork> {
    let ip = |address: SockaddrStorage| -> Option<IpAddr> {
        let older = address.as_sockaddr_in().map(|address| address.ip().into());
        older.or_else(|| Some(address.as_sockaddr_in6()?.ip().into()))
    };
    let name = found.interface_name;
    Some(OwnNetwork {
        // More addresses of `eth0` can be called `eth0:1`.
        interface: name
            .rsplit_once(':')
            .map_or(&*name, |(name, _)| name)
            .into(),
        address: ip(found.address?)?,
        prefix: match found.netmask.and_then(ip) {
            Some(IpAddr::V4(mask)) => mask.to_bits().leading_ones() as u8,
            Some(IpAddr::V6(mask)) => mask.to_bits().leading_ones() as u8,
            None => 0,
        },
    })
}

/// Homes get up to 2^80 IPv6 addresses, and often use only part of them on each
/// network. So compare the part that the internet provider chose.
const HOME_PREFIX: u8 = 48;

pub fn is_same_network(address: IpAddr, own: IpAddr, prefix: u8) -> bool {
    let (address, own) = (address.to_canonical(), own.to_canonical());
    if address == own {
        return true;
    }
    // Without a prefix it would contain everything.
    let differs = |bits: u128, total: u8, prefix: u8| {
        prefix == 0 || bits >> total.saturating_sub(prefix).min(127) != 0
    };
    match (address, own) {
        (IpAddr::V4(address), IpAddr::V4(own)) => {
            let bits = address.to_bits() ^ own.to_bits();
            !differs(bits.into(), 32, prefix.min(32))
        }
        (IpAddr::V6(address), IpAddr::V6(own)) => {
            let bits = address.to_bits() ^ own.to_bits();
            !differs(bits, 128, prefix.min(HOME_PREFIX))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use nix::net::if_::InterfaceFlags;

    use super::*;

    fn policy(destinations: &[&str]) -> Policy {
        Policy {
            public: false,
            destinations: destinations.iter().map(|&one| one.into()).collect(),
        }
    }

    #[test]
    fn only_approved_names_match() {
        let policy = policy(&["example.com", "*.example.org", "example.net:8443"]);
        for (host, port, allowed) in [
            ("example.com", 443, true),
            ("example.com", 80, true),
            ("example.com", 22, false),
            ("www.example.com", 443, false),
            ("badexample.com", 443, false),
            ("example.com.evil.test", 443, false),
            ("a.example.org", 443, true),
            ("a.b.example.org", 443, true),
            ("example.org", 443, false),
            (".example.org", 443, false),
            ("badexample.org", 443, false),
            ("example.net", 8443, true),
            ("example.net", 443, false),
        ] {
            assert_eq!(policy.allows(host, port), allowed, "{host}:{port}");
        }
        // Nobody looks up others, whatever port programs want.
        for (host, approved) in [
            ("example.net", true),
            ("a.example.org", true),
            ("example.org", false),
            ("secret.example.com", false),
        ] {
            assert_eq!(policy.names(host), approved, "{host}");
        }
        assert!(!Policy::default().allows("example.com", 443));
        let public = Policy {
            public: true,
            ..Default::default()
        };
        assert!(public.allows("example.com", 22) && !public.allows("example.com", 25));
    }

    #[test]
    fn neighbors_are_nearby() {
        for (address, own, prefix, same) in [
            ("203.0.113.9", "203.0.113.200", 24, true),
            ("203.0.114.9", "203.0.113.200", 24, false),
            ("203.0.113.9", "203.0.113.9", 32, true),
            ("203.0.113.8", "203.0.113.9", 32, false),
            ("8.8.8.8", "203.0.113.9", 0, false),
            ("2001:db8:1:2::9", "2001:db8:1:2::1", 64, true),
            // Another network in the same home.
            ("2001:db8:1:3::9", "2001:db8:1:2::1", 64, true),
            ("2001:db8:1:3::9", "2001:db8:1:2::1", 128, true),
            ("2001:db8:2:2::9", "2001:db8:1:2::1", 64, false),
            ("2606:4700::1111", "::1", 128, false),
            ("::ffff:203.0.113.9", "203.0.113.200", 24, true),
            ("8.8.8.8", "2001:db8::1", 64, false),
        ] {
            let result = is_same_network(address.parse().unwrap(), own.parse().unwrap(), prefix);
            assert_eq!(result, same, "{address} {own}/{prefix}");
        }
    }

    #[test]
    fn requests_are_understood_and_rewritten() {
        let target = |line: &str| {
            let request = Request::parse(format!("{line} HTTP/1.1\r\n\r\n").as_bytes())?;
            Some((request.to.host.to_string(), request.to.port))
        };
        for (line, host, port) in [
            ("CONNECT Example.com:443", "example.com", 443),
            ("CONNECT example.com:80", "example.com", 80),
            ("CONNECT [::1]:22", "[::1]", 22),
            // Other ways to write 127.0.0.1.
            ("CONNECT 2130706433:80", "127.0.0.1", 80),
            ("CONNECT 0x7f.1:80", "127.0.0.1", 80),
            ("CONNECT 0177.0.0.1:80", "127.0.0.1", 80),
            ("GET http://user@example.com:81/a", "example.com", 81),
        ] {
            assert_eq!(target(line), Some((host.into(), port)), "{line}");
        }
        let long = format!("CONNECT {}com:443", "a.".repeat(20_000));
        for line in [
            "GET /",
            "GET https://example.com/",
            "CONNECT ",
            "nonsense",
            &long,
        ] {
            assert_eq!(target(line), None, "{line}");
        }

        let request = "POST http://example.com/a?b=c HTTP/1.1\r\nHost: elsewhere.test\r\n\
             Proxy-Authorization: secret\r\nProxy-Connection: keep-alive\r\n\
             Content-Length: 4\r\n\r\nbody";
        let first = Request::parse(request.as_bytes()).unwrap().first;
        assert_eq!(
            String::from_utf8(first).unwrap(),
            "POST /a?b=c HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\
             Content-Length: 4\r\n\r\nbody"
        );
    }

    #[test]
    fn every_own_address_counts() {
        let own = |name: &str, address: Option<&str>, mask: Option<&str>| {
            let storage = |address: &str| address.parse::<SocketAddr>().unwrap().into();
            let found = own_network(InterfaceAddress {
                interface_name: name.into(),
                // Neither that it is up nor anything else.
                flags: InterfaceFlags::empty(),
                address: address.map(storage),
                netmask: mask.map(storage),
                broadcast: None,
                // Of a direct connection.
                destination: Some(storage("10.9.9.9:0")),
            })?;
            Some((found.interface, found.address.to_string(), found.prefix))
        };
        let is = |name: &str, address: &str, prefix| Some((name.into(), address.into(), prefix));
        let (home, all) = (Some("255.255.255.0:0"), Some("255.255.255.255:0"));
        assert_eq!(
            own("eth0", Some("192.168.1.5:0"), home),
            is("eth0", "192.168.1.5", 24)
        );
        assert_eq!(
            own("br0:1", Some("10.1.0.1:0"), home),
            is("br0", "10.1.0.1", 24)
        );
        assert_eq!(
            own("wg0", Some("10.9.9.1:0"), all),
            is("wg0", "10.9.9.1", 32)
        );
        let half = Some("[ffff:ffff:ffff:ffff::]:0");
        assert_eq!(
            own("eth0", Some("[fe80::1%3]:0"), half),
            is("eth0", "fe80::1", 64)
        );
        assert_eq!(own("eth0", None, home), None);
        assert_eq!(
            own("eth0", Some("10.1.0.1:0"), None),
            is("eth0", "10.1.0.1", 0)
        );
        // Nobody should have such a mask. The larger network keeps more out of reach.
        let odd = Some("255.0.255.0:0");
        assert_eq!(
            own("eth0", Some("10.1.0.1:0"), odd),
            is("eth0", "10.1.0.1", 8)
        );
    }

    #[test]
    fn this_computer_knows_its_own_networks() {
        assert!(is_nearby("127.0.0.1".parse().unwrap()));
        assert!(!is_nearby("1.1.1.1".parse().unwrap()));
    }
}
