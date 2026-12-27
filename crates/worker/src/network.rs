//! Lets sandboxes reach the internet, and nothing else. They have no network of
//! their own. A program inside talks to an HTTP proxy in the helper, which only
//! passes the bytes here. Everything is decided on this side.

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use swarm_protocol::v1::{Refused, Sandboxes};
use sysinfo::Networks;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional},
    net::{TcpStream, lookup_host},
    time::timeout,
};
use url::{Host, Url};

const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const LONGEST_HEAD: usize = 32 * 1024;
const MOST_HEADERS: usize = 100;
/// For each sandbox, the latest ones.
const MOST_REFUSED: usize = 20;
const MAIL: u16 = 25;

pub struct Network {
    may_reach: fn(IpAddr) -> bool,
    sandboxes: Mutex<HashMap<String, Sandbox>>,
}

#[derive(Default)]
struct Sandbox {
    policy: Arc<Policy>,
    refused: Vec<Refused>,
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
            let named = match name.strip_prefix("*.") {
                Some(parent) => host
                    .strip_suffix(parent)
                    .is_some_and(|rest| rest.len() > 1 && rest.ends_with('.')),
                None => host == name,
            };
            ports && named
        })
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
    /// Never reaches this computer or its networks.
    pub fn new() -> Self {
        Self::with_rule(|address| is_public(address) && !is_this_computer(address))
    }

    /// For tests, which have nothing public to connect to.
    pub fn with_rule(may_reach: fn(IpAddr) -> bool) -> Self {
        Self {
            may_reach,
            sandboxes: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Sandbox>> {
        self.sandboxes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies to every connection made from now on.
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
            let policy = policies.get(sandbox.machine_id.as_str());
            let known = old.remove(&sandbox.id).unwrap_or_default();
            let sandbox_now = Sandbox {
                // Without one, nothing is allowed.
                policy: policy.cloned().unwrap_or_default(),
                refused: known.refused,
            };
            (sandbox.id.clone(), sandbox_now)
        });
        *sandboxes = new.collect();
    }

    pub fn refused(&self, sandbox: &str) -> Vec<Refused> {
        let sandboxes = self.lock();
        sandboxes
            .get(sandbox)
            .map(|sandbox| sandbox.refused.clone())
            .unwrap_or_default()
    }

    /// Handles one connection to the proxy in a sandbox. Nothing in it is trusted.
    pub async fn serve(&self, sandbox: &str, mut client: impl AsyncRead + AsyncWrite + Unpin) {
        let Ok(Ok(head)) = timeout(HEAD_TIMEOUT, read_head(&mut client)).await else {
            return;
        };
        let result = match Request::parse(&head) {
            Some(request) => self
                .connect(sandbox, &request)
                .await
                .map(|to| (request, to)),
            None => Err(Problem::Unclear),
        };
        let (status, text) = match result {
            Ok((request, mut server)) => {
                let started = async {
                    if request.tunnel {
                        let ready = b"HTTP/1.1 200 Connection established\r\n\r\n";
                        client.write_all(ready).await?;
                        client.flush().await?;
                    }
                    server.write_all(&request.first).await
                };
                if started.await.is_ok() {
                    let _ = copy_bidirectional(&mut client, &mut server).await;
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

    async fn connect(&self, sandbox: &str, request: &Request) -> Result<TcpStream, Problem> {
        let Request { host, port, .. } = request;
        let destination = match port {
            80 | 443 => host.to_string(),
            _ => format!("{host}:{port}"),
        };
        let refused = |reason: &str| {
            Err(Problem::Refused {
                destination: destination.clone(),
                reason: reason.into(),
            })
        };
        let policy = self.lock().get(sandbox).map(|one| one.policy.clone());
        let policy = policy.unwrap_or_default();
        let name = host.to_string();
        // Before looking the name up, because that alone could leak data.
        if !policy.allows(name.trim_end_matches('.'), *port) {
            return refused(if policy.public {
                "sandboxes can't send mail directly."
            } else {
                "it isn't an approved destination for this machine."
            });
        }
        let addresses: Vec<SocketAddr> = match host {
            Host::Ipv4(address) => vec![(*address, *port).into()],
            Host::Ipv6(address) => vec![(*address, *port).into()],
            Host::Domain(name) => {
                let found = timeout(CONNECT_TIMEOUT, lookup_host((name.as_str(), *port))).await;
                match found {
                    Ok(Ok(addresses)) => addresses.collect(),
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
            Err(Problem::Failed(format!("{destination} isn't answering.")))
        } else {
            refused("sandboxes can't reach this host or private networks.")
        }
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

impl Default for Network {
    fn default() -> Self {
        Self::new()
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

struct Request {
    host: Host,
    port: u16,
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
        let host = url.host()?.to_owned();
        let port = url.port_or_known_default()?;
        let rest = &head[length..];
        if tunnel {
            return Some(Self {
                host,
                port,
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
        Some(Self {
            host,
            port,
            tunnel,
            first,
        })
    }
}

/// Whether an address belongs to the public internet. Leaves out private and
/// link-local ones, and those that lead to other addresses.
fn is_public(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_documentation()
        || a == 0
        // Shared by providers, and used by Tailscale.
        || (a == 100 && (64..128).contains(&b))
        || (a, b, c) == (192, 0, 0)
        || (a, b, c) == (192, 88, 99)
        || (a == 198 && (b == 18 || b == 19))
        // Multicast, reserved and broadcast.
        || a >= 224
        // Looks public, but belongs to the host that an Azure machine runs on.
        || address == Ipv4Addr::new(168, 63, 129, 16))
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    let [a, b, ..] = address.segments();
    // Only this part is in use on the internet.
    (0x2000..0x4000).contains(&a)
        // Special purposes, including Teredo.
        && !(a == 0x2001 && b < 0x0200)
        && !(a == 0x2001 && b == 0x0db8)
        && !(a == 0x3fff && b < 0x1000)
        // Contains an IPv4 address.
        && a != 0x2002
}

fn is_this_computer(address: IpAddr) -> bool {
    let address = address.to_canonical();
    let Ok(networks) = Networks::new_with_refreshed_list() else {
        // Can't tell, so assume the worst.
        return true;
    };
    networks
        .values()
        .flat_map(|network| network.ip_networks())
        .any(|network| network.addr.to_canonical() == address)
}

#[cfg(test)]
mod tests {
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
        assert!(!Policy::default().allows("example.com", 443));
        let public = Policy {
            public: true,
            ..Default::default()
        };
        assert!(public.allows("example.com", 22) && !public.allows("example.com", 25));
    }

    #[test]
    fn only_internet_addresses_are_public() {
        for address in [
            "1.1.1.1",
            "140.82.112.3",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
        ] {
            assert!(is_public(address.parse().unwrap()), "{address}");
        }
        for address in [
            "0.0.0.0",
            "10.1.2.3",
            "100.100.100.200",
            "127.0.0.1",
            "168.63.129.16",
            "169.254.169.254",
            "172.17.0.1",
            "192.0.0.192",
            "192.168.86.159",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::7f00:1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn requests_are_understood_and_rewritten() {
        let target = |line: &str| {
            let request = Request::parse(format!("{line} HTTP/1.1\r\n\r\n").as_bytes())?;
            Some((request.host.to_string(), request.port))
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
        for line in ["GET /", "GET https://example.com/", "CONNECT ", "nonsense"] {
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
    fn this_computer_knows_its_own_addresses() {
        assert!(is_this_computer("127.0.0.1".parse().unwrap()));
        assert!(!is_this_computer("1.1.1.1".parse().unwrap()));
    }
}
