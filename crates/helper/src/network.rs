//! The network of a sandbox. Programs inside use it like any other. What they send
//! arrives here instead of at a network card. This makes connections of it, and the worker makes
//! the real ones, which it may also refuse. Without the normal network, the worker hears by name
//! where they should lead, and decides as it does for the proxy.

use std::{
    collections::HashMap,
    fs::{self, File},
    future::{pending, poll_fn},
    io::{self, ErrorKind, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddrV4},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll},
    time::Duration,
};

use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketType, netlink::SocketAddrNetlink, recv, sendto,
    socket,
};
use smoltcp::{
    iface::{Config, Interface, PollResult, SocketHandle, SocketSet},
    phy::{self, ChecksumCapabilities, Device, DeviceCapabilities, Medium},
    socket::tcp::{self, RecvError, State},
    time::Instant,
    wire::{
        HardwareAddress, Icmpv4DstUnreachable, Icmpv4Packet, Icmpv4Repr, Icmpv6DstUnreachable,
        Icmpv6Packet, Icmpv6Repr, IpAddress, IpCidr, IpEndpoint, IpProtocol, Ipv4Packet, Ipv4Repr,
        Ipv6Packet, Ipv6Repr, TcpControl, TcpPacket, TcpRepr, TcpSeqNumber, UdpPacket, UdpRepr,
    },
};
use swarm_protocol::{
    NAME_SERVER,
    parts::{LARGEST_PART, pass_on, read_part, write_part},
    streams::{self, CantOpen, Opener, Stream},
    v1::{Dial, Dialed},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf, split, unix::AsyncFd},
    sync::{Notify, Semaphore, mpsc},
    task::yield_now,
    time::{sleep, timeout},
};

use crate::{
    device,
    lookups::{Forgotten, Names},
};

const NAME: &str = "net0";
/// Neither exists on any real network.
pub const ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const NEWER_ADDRESS: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
/// The largest there is. So no packet ever has to be split, and few are needed.
const LARGEST_PACKET: usize = 65_535;
/// How much each direction of a connection may hold. Memory is only used once it's needed.
const BUFFER: usize = 128 * 1024;
/// How many packets to take before others get their turn.
const AT_ONCE: usize = 32;
/// How many datagrams may wait. More get lost, as on any network.
const MOST_WAITING: usize = 64;
const NAME_PORT: u16 = 53;
/// How many names the worker is asked about at once.
const MOST_LOOKUPS: usize = 32;
/// How long it may take. Programs ask again after 5 seconds, or 2.5.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a program that asked for a connection may take to notice that it has one.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// How often to ask whether a program that has stopped sending is still there. Linux itself
/// forgets its connection a minute after it ended.
const GONE_INTERVAL: Duration = Duration::from_secs(15);

/// Makes the network that programs see, and leads everything there that isn't for the
/// sandbox itself. IPv6 only leads there so that `refuse` hears what programs tried.
pub fn create(refuse_newer: bool) -> io::Result<File> {
    let device = device::open(NAME)?;
    let newer = format!("/proc/sys/net/ipv6/conf/{NAME}/disable_ipv6");
    if !refuse_newer {
        // There is no way to the internet with IPv6, so programs shouldn't try.
        fs::write(&newer, "1")?;
    }
    let index = fs::read_to_string(format!("/sys/class/net/{NAME}/ifindex"))?;
    let index: u32 = index.trim().parse().map_err(io::Error::other)?;
    turn_on(index, Some(LARGEST_PACKET as u32))?;
    add_address(index, ADDRESS.into())?;
    add_route(index, AddressFamily::INET)?;
    if refuse_newer {
        // Linux itself refuses these at once if this fails, and only the list lacks them.
        let _ = fs::write(newer, "0");
        let _ = add_address(index, NEWER_ADDRESS.into());
        let _ = add_route(index, AddressFamily::INET6);
    }
    fs::write("/etc/resolv.conf", format!("nameserver {NAME_SERVER}\n"))?;
    Ok(device)
}

/// Every connection, and who to tell when one changes.
#[derive(Clone)]
struct Connections {
    all: Arc<Mutex<All>>,
    changed: Arc<Notify>,
}

struct All {
    sockets: SocketSet<'static>,
    /// Those that nobody needs any more, but that may still have something to say.
    leaving: Vec<SocketHandle>,
}

impl Connections {
    fn lock(&self) -> MutexGuard<'_, All> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Between which addresses datagrams go: the program's, and the other one.
type Pair = (SocketAddrV4, SocketAddrV4);

/// Works for as long as the device does. With `names`, the worker gets those instead of
/// addresses, and there is nothing but connections.
pub async fn run(device: File, opener: Opener, mut names: Option<Names>) -> io::Result<()> {
    #[expect(
        deprecated,
        reason = "the other way is unsafe, for files that close too early. This one never does"
    )]
    let device = AsyncFd::new(device)?;
    // Kept for the next packet, because new memory for each one costs a lot of time.
    let mut arrived = vec![0; LARGEST_PACKET];
    let mut leaving = vec![0; LARGEST_PACKET];
    let now = Instant::now();
    let mut interface = Interface::new(
        Config::new(HardwareAddress::Ip),
        &mut Taken(None, device.get_ref(), &mut leaving),
        now,
    );
    // Takes packets for every address.
    interface.set_any_ip(true);
    interface.update_ip_addrs(|addresses| {
        let _ = addresses.push(IpCidr::new(IpAddress::Ipv4(ADDRESS), 32));
    });
    let _ = interface.routes_mut().add_default_ipv4_route(ADDRESS);
    let connections = Connections {
        all: Arc::new(Mutex::new(All {
            sockets: SocketSet::new(Vec::new()),
            leaving: Vec::new(),
        })),
        changed: Arc::default(),
    };
    let (answers, mut answered) = mpsc::channel::<Vec<u8>>(MOST_WAITING);
    let mut flows = Flows {
        all: HashMap::new(),
        answers,
        opener: opener.clone(),
    };
    // What the worker says about names, and what it should list.
    let (existing, mut exist) = mpsc::channel(MOST_WAITING);
    let lookups = Arc::new(Semaphore::new(MOST_LOOKUPS));
    let mut refusals = Refusals::new(opener.clone());
    let mut first = None;
    loop {
        let mut taken = 0;
        let next = {
            let mut all = connections.lock();
            let now = Instant::now();
            while taken < AT_ONCE {
                let length = match first.take() {
                    None => receive(device.get_ref(), &mut arrived)?,
                    length => length,
                };
                let Some(length) = length else { break };
                let packet = &arrived[..length];
                taken += 1;
                match Arrived::read(packet) {
                    Some(Arrived::Datagram(pair, contents)) => match &mut names {
                        None => flows.pass_on(pair, contents),
                        Some(names) => {
                            if pair.1 != SocketAddrV4::new(NAME_SERVER, NAME_PORT) {
                                if let Some(reply) = refusal(packet) {
                                    send(device.get_ref(), &reply);
                                }
                                if let Ok(to) = place(pair.1, Some(names)) {
                                    refusals.tell(Dial {
                                        datagrams: true,
                                        ..to
                                    });
                                }
                            } else if let Some(found) = names.answer(contents) {
                                let (opener, answers) = (opener.clone(), flows.answers.clone());
                                let existing = existing.clone();
                                let place = lookups.clone().try_acquire_owned();
                                tokio::spawn(async move {
                                    // With too many at once, connecting says it later.
                                    let ask = found.unsure.as_deref().filter(|_| place.is_ok());
                                    let packet = match ask {
                                        Some(name) => match exists(&opener, name).await {
                                            Some(true) => {
                                                let _ = existing.send(name.to_owned()).await;
                                                found.packet
                                            }
                                            Some(false) => found.no_such_name(),
                                            None => found.packet,
                                        },
                                        None => found.packet,
                                    };
                                    if let Some(reply) = answer(pair.1, pair.0, &packet) {
                                        let _ = answers.send(reply).await;
                                    }
                                });
                            }
                        }
                    },
                    Some(Arrived::Connection { from, to, new }) => {
                        if new && let Some(handle) = all.add(from, to) {
                            let connections = connections.clone();
                            let connection = Connection {
                                connections,
                                handle,
                                in_order: false,
                                silent: false,
                            };
                            let (to, opener) = (place(to, names.as_mut()), opener.clone());
                            tokio::spawn(async move {
                                // Otherwise the program hears at once that nobody is there. Not
                                // before this runs, because that also needs what is locked now.
                                if let Ok(to) = to {
                                    connect(connection, to, opener).await;
                                }
                            });
                        }
                        let mut device = Taken(Some(packet), device.get_ref(), &mut leaving);
                        interface.poll_ingress_single(now, &mut device, &mut all.sockets);
                    }
                    None if names.is_some() => {
                        if let Some((reply, to)) = newer_refusal(packet) {
                            send(device.get_ref(), &reply);
                            refusals.tell(to);
                        }
                    }
                    None => {}
                }
            }
            let mut device = Taken(None, device.get_ref(), &mut leaving);
            while interface.poll_egress(now, &mut device, &mut all.sockets) != PollResult::None {}
            all.clean_up();
            interface.poll_delay(now, &all.sockets)
        };
        if taken == AT_ONCE {
            yield_now().await;
            continue;
        }
        let wait = async {
            match next {
                Some(next) => sleep(next.into()).await,
                None => pending().await,
            }
        };
        tokio::select! {
            ready = device.readable() => {
                let mut ready = ready?;
                first = receive(ready.get_inner(), &mut arrived)?;
                if first.is_none() {
                    // Doesn't forget a packet that has come since.
                    ready.clear_ready();
                }
            }
            Some(packet) = answered.recv() => send(device.get_ref(), &packet),
            Some(name) = exist.recv() => {
                if let Some(names) = &mut names {
                    names.exists(&name);
                }
            }
            () = connections.changed.notified() => {}
            () = wait => {}
        }
    }
}

/// Returns the length of the next packet, if there is one.
fn receive(mut device: &File, packet: &mut [u8]) -> io::Result<Option<usize>> {
    match device.read(packet) {
        Ok(length) => Ok(Some(length)),
        Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}

/// Packets may get lost, as on any network. If the device itself is broken, reading says so.
fn send(mut device: &File, packet: &[u8]) {
    let _ = device.write(packet);
}

/// Offers one packet that was already taken from a device, and sends with that device. Packets
/// are put together in the memory that comes last.
struct Taken<'a>(Option<&'a [u8]>, &'a File, &'a mut [u8]);

struct Packet<'a>(&'a [u8]);

impl phy::RxToken for Packet<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, read: F) -> R {
        read(self.0)
    }
}

struct Place<'a>(&'a File, &'a mut [u8]);

impl phy::TxToken for Place<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, write: F) -> R {
        let packet = &mut self.1[..length];
        let result = write(packet);
        send(self.0, packet);
        result
    }
}

impl<'p> Device for Taken<'p> {
    type RxToken<'a>
        = Packet<'p>
    where
        Self: 'a;
    type TxToken<'a>
        = Place<'a>
    where
        Self: 'a;

    fn receive(&mut self, _: Instant) -> Option<(Packet<'p>, Place<'_>)> {
        Some((Packet(self.0.take()?), Place(self.1, self.2)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Place<'_>> {
        Some(Place(self.1, self.2))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ip;
        capabilities.max_transmission_unit = LARGEST_PACKET;
        capabilities
    }
}

/// What a program sent.
enum Arrived<'a> {
    Datagram(Pair, &'a [u8]),
    Connection {
        from: SocketAddrV4,
        to: SocketAddrV4,
        /// Whether it asks for a new one.
        new: bool,
    },
}

impl<'a> Arrived<'a> {
    /// Returns nothing for anything else, such as a ping.
    fn read(packet: &'a [u8]) -> Option<Self> {
        let packet = Ipv4Packet::new_checked(packet).ok()?;
        if packet.more_frags() || packet.frag_offset() != 0 {
            return None;
        }
        let (from, to) = (packet.src_addr(), packet.dst_addr());
        match packet.next_header() {
            IpProtocol::Udp => {
                let datagram = UdpPacket::new_checked(packet.payload()).ok()?;
                let pair = (
                    SocketAddrV4::new(from, datagram.src_port()),
                    SocketAddrV4::new(to, datagram.dst_port()),
                );
                Some(Self::Datagram(pair, datagram.payload()))
            }
            IpProtocol::Tcp => {
                let part = TcpPacket::new_checked(packet.payload()).ok()?;
                Some(Self::Connection {
                    from: SocketAddrV4::new(from, part.src_port()),
                    to: SocketAddrV4::new(to, part.dst_port()),
                    new: part.syn() && !part.ack(),
                })
            }
            _ => None,
        }
    }
}

/// Everyone who exchanges datagrams.
struct Flows {
    all: HashMap<Pair, mpsc::Sender<Vec<u8>>>,
    /// Whole packets for the programs here.
    answers: mpsc::Sender<Vec<u8>>,
    opener: Opener,
}

impl Flows {
    fn pass_on(&mut self, pair: Pair, contents: &[u8]) {
        // Would mean the end.
        if contents.is_empty() {
            return;
        }
        if self.all.get(&pair).is_none_or(mpsc::Sender::is_closed) {
            self.all.retain(|_, flow| !flow.is_closed());
            let (flow, waiting) = mpsc::channel(MOST_WAITING);
            let (opener, answers) = (self.opener.clone(), self.answers.clone());
            tokio::spawn(async move {
                // Whoever sent it only notices that no answer comes.
                let _ = exchange(pair, waiting, answers, opener).await;
            });
            self.all.insert(pair, flow);
        }
        let _ = self.all[&pair].try_send(contents.into());
    }
}

/// Passes datagrams on until the worker ends it, because none came for a while.
async fn exchange(
    (program, other): Pair,
    mut waiting: mpsc::Receiver<Vec<u8>>,
    answers: mpsc::Sender<Vec<u8>>,
    opener: Opener,
) -> io::Result<()> {
    let to = Dial {
        address: other.ip().to_bits(),
        port: other.port().into(),
        datagrams: true,
        ..Default::default()
    };
    let (mut from, mut to) = split(dial(&opener, &to).await?);
    let leaving = async {
        let mut part = vec![0; 2 + LARGEST_PART];
        while let Some(datagram) = waiting.recv().await {
            part[2..2 + datagram.len()].copy_from_slice(&datagram);
            write_part(&mut to, &mut part, datagram.len()).await?;
        }
        Ok(())
    };
    let arriving = async {
        let mut part = vec![0; LARGEST_PART];
        loop {
            let length = read_part(&mut from, &mut part).await?;
            if length == 0 {
                return Ok(());
            }
            if let Some(packet) = answer(other, program, &part[..length]) {
                let _ = answers.send(packet).await;
            }
        }
    };
    tokio::select! {
        ended = leaving => ended,
        ended = arriving => ended,
    }
}

/// Returns nothing if it is too large for a packet.
fn answer(from: SocketAddrV4, to: SocketAddrV4, contents: &[u8]) -> Option<Vec<u8>> {
    let datagram = UdpRepr {
        src_port: from.port(),
        dst_port: to.port(),
    };
    let length = datagram.header_len() + contents.len();
    let around = Ipv4Repr {
        src_addr: *from.ip(),
        dst_addr: *to.ip(),
        next_header: IpProtocol::Udp,
        payload_len: length,
        hop_limit: 64,
    };
    if around.buffer_len() + length > LARGEST_PACKET {
        return None;
    }
    let checks = ChecksumCapabilities::default();
    let mut packet = vec![0; around.buffer_len() + length];
    around.emit(&mut Ipv4Packet::new_unchecked(&mut packet), &checks);
    datagram.emit(
        &mut UdpPacket::new_unchecked(&mut packet[around.buffer_len()..]),
        &IpAddress::Ipv4(*from.ip()),
        &IpAddress::Ipv4(*to.ip()),
        contents.len(),
        |to| to.copy_from_slice(contents),
        &checks,
    );
    Some(packet)
}

/// Tells a program that nobody takes its datagram, so that it doesn't wait for an answer.
fn refusal(packet: &[u8]) -> Option<Vec<u8>> {
    /// The most of a packet that comes back, which is enough for Linux to find the program.
    const QUOTED: usize = 8;
    let packet = Ipv4Packet::new_checked(packet).ok()?;
    let data = packet.payload();
    let refusal = Icmpv4Repr::DstUnreachable {
        reason: Icmpv4DstUnreachable::PortUnreachable,
        header: Ipv4Repr {
            src_addr: packet.src_addr(),
            dst_addr: packet.dst_addr(),
            next_header: packet.next_header(),
            payload_len: data.len(),
            hop_limit: packet.hop_limit(),
        },
        data: &data[..data.len().min(QUOTED)],
    };
    let around = Ipv4Repr {
        src_addr: packet.dst_addr(),
        dst_addr: packet.src_addr(),
        next_header: IpProtocol::Icmp,
        payload_len: refusal.buffer_len(),
        hop_limit: 64,
    };
    let checks = ChecksumCapabilities::default();
    let mut answer = vec![0; around.buffer_len() + refusal.buffer_len()];
    around.emit(&mut Ipv4Packet::new_unchecked(&mut answer), &checks);
    let inside = &mut answer[around.buffer_len()..];
    refusal.emit(&mut Icmpv4Packet::new_unchecked(inside), &checks);
    Some(answer)
}

/// The same for anything with IPv6, and where it should have gone. Returns nothing for what isn't
/// from a program, or belongs to something that was refused already.
fn newer_refusal(packet: &[u8]) -> Option<(Vec<u8>, Dial)> {
    const QUOTED: usize = 8;
    let packet = Ipv6Packet::new_checked(packet).ok()?;
    let (from, to) = (packet.src_addr(), packet.dst_addr());
    let data = packet.payload();
    let (port, datagrams) = match packet.next_header() {
        IpProtocol::Udp => (UdpPacket::new_checked(data).ok()?.dst_port(), true),
        IpProtocol::Tcp => {
            let part = TcpPacket::new_checked(data).ok()?;
            (part.dst_port(), false)
        }
        _ => return None,
    };
    if to.is_multicast() {
        return None;
    }
    let place = Dial {
        port: port.into(),
        datagrams,
        name: format!("[{to}]"),
        ..Default::default()
    };
    if let Some(answer) = reset(&packet) {
        return Some((answer, place));
    }
    let refusal = Icmpv6Repr::DstUnreachable {
        reason: Icmpv6DstUnreachable::PortUnreachable,
        header: Ipv6Repr {
            src_addr: from,
            dst_addr: to,
            next_header: packet.next_header(),
            payload_len: data.len(),
            hop_limit: packet.hop_limit(),
        },
        data: &data[..data.len().min(QUOTED)],
    };
    let around = Ipv6Repr {
        src_addr: to,
        dst_addr: from,
        next_header: IpProtocol::Icmpv6,
        payload_len: refusal.buffer_len(),
        hop_limit: 64,
    };
    let mut answer = vec![0; around.buffer_len() + refusal.buffer_len()];
    around.emit(&mut Ipv6Packet::new_unchecked(&mut answer));
    let inside = &mut answer[around.buffer_len()..];
    let checks = ChecksumCapabilities::default();
    refusal.emit(
        &to,
        &from,
        &mut Icmpv6Packet::new_unchecked(inside),
        &checks,
    );
    Some((answer, place))
}

/// Refuses a new connection with IPv6. Linux forgets the other kind of refusal if it comes while
/// the program is still in `connect`, and only asks again after a second. This one waits for the
/// program. Returns nothing for anything else.
fn reset(packet: &Ipv6Packet<&[u8]>) -> Option<Vec<u8>> {
    if packet.next_header() != IpProtocol::Tcp {
        return None;
    }
    let asked = TcpPacket::new_checked(packet.payload()).ok()?;
    if !asked.syn() || asked.ack() || asked.rst() {
        return None;
    }
    let refusal = TcpRepr {
        src_port: asked.dst_port(),
        dst_port: asked.src_port(),
        control: TcpControl::Rst,
        seq_number: TcpSeqNumber(0),
        ack_number: Some(asked.seq_number() + 1),
        window_len: 0,
        window_scale: None,
        max_seg_size: None,
        sack_permitted: false,
        sack_ranges: [None; 3],
        timestamp: None,
        payload: &[],
    };
    let around = Ipv6Repr {
        src_addr: packet.dst_addr(),
        dst_addr: packet.src_addr(),
        next_header: IpProtocol::Tcp,
        payload_len: refusal.buffer_len(),
        hop_limit: 64,
    };
    let mut answer = vec![0; around.buffer_len() + refusal.buffer_len()];
    around.emit(&mut Ipv6Packet::new_unchecked(&mut answer));
    refusal.emit(
        &mut TcpPacket::new_unchecked(&mut answer[around.buffer_len()..]),
        &around.src_addr.into(),
        &around.dst_addr.into(),
        &ChecksumCapabilities::default(),
    );
    Some(answer)
}

/// Tells the worker what was refused here, for the administrator's list. Not everything, because
/// programs can try thousands of times a second.
struct Refusals {
    told: HashMap<(u32, String, u32, bool), Instant>,
    waiting: mpsc::Sender<Dial>,
}

impl Refusals {
    /// How long until the same is worth telling again.
    const PAUSE: smoltcp::time::Duration = smoltcp::time::Duration::from_secs(60);
    /// The worker lists far fewer.
    const MOST: usize = 256;

    fn new(opener: Opener) -> Self {
        let (waiting, mut next) = mpsc::channel::<Dial>(MOST_WAITING);
        // One after the other, so that they take a single place from connections.
        tokio::spawn(async move {
            while let Some(to) = next.recv().await {
                let _ = timeout(LOOKUP_TIMEOUT, dial(&opener, &to)).await;
            }
        });
        Self {
            told: HashMap::new(),
            waiting,
        }
    }

    fn tell(&mut self, to: Dial) {
        let now = Instant::now();
        // The address of a name only means something here.
        let address = if to.name.is_empty() { to.address } else { 0 };
        let what = (address, to.name.clone(), to.port, to.datagrams);
        if self.told.len() >= Self::MOST {
            self.told.retain(|_, told| *told + Self::PAUSE > now);
        }
        let recently = self.told.get(&what);
        if recently.is_some_and(|told| *told + Self::PAUSE > now) || self.told.len() >= Self::MOST {
            return;
        }
        if self.waiting.try_send(to).is_ok() {
            self.told.insert(what, now);
        }
    }
}

/// Asks the worker whether there is such a name. Returns nothing if it doesn't say so soon.
async fn exists(opener: &Opener, name: &str) -> Option<bool> {
    let ask = Dial {
        name: name.into(),
        only_name: true,
        ..Default::default()
    };
    match timeout(LOOKUP_TIMEOUT, dial(opener, &ask)).await.ok()? {
        Ok(_) => Some(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// Where a program wants to connect, as the worker should hear it.
fn place(to: SocketAddrV4, names: Option<&mut Names>) -> Result<Dial, Forgotten> {
    let name = match names {
        // Only answers questions that come in one datagram, and has short answers for all.
        Some(_) if *to.ip() == NAME_SERVER => return Err(Forgotten),
        Some(names) => names.name(*to.ip())?,
        None => None,
    };
    Ok(Dial {
        address: to.ip().to_bits(),
        port: to.port().into(),
        name: name.unwrap_or_default(),
        ..Default::default()
    })
}

/// Has the worker connect.
async fn dial(opener: &Opener, to: &Dial) -> io::Result<Stream> {
    let mut stream = opener.open().await.map_err(|error| match error {
        CantOpen::Busy => ErrorKind::ResourceBusy,
        CantOpen::Closed => ErrorKind::ConnectionRefused,
    })?;
    streams::write(&mut stream, to).await?;
    let answer: Dialed = streams::read(&mut stream).await?;
    if answer.connected {
        Ok(stream)
    } else if to.only_name {
        Err(ErrorKind::NotFound.into())
    } else {
        Err(ErrorKind::ConnectionRefused.into())
    }
}

/// Lets the program wait until the worker has a connection. Only then does it get one, or
/// hears that there is none.
async fn connect(mut connection: Connection, to: Dial, opener: Opener) {
    let stream = match dial(&opener, &to).await {
        Ok(stream) => stream,
        Err(error) => {
            // Linux asks again after a moment, so the program waits for its turn.
            connection.silent = error.kind() == ErrorKind::ResourceBusy;
            return;
        }
    };
    let accepted = timeout(ANSWER_TIMEOUT, connection.accept()).await;
    if !matches!(accepted, Ok(Ok(()))) {
        return;
    }
    let gone = connection.gone();
    if pass_on(stream, &mut connection, gone).await.is_ok() {
        connection.in_order = true;
    }
}

impl All {
    /// Returns nothing for a program that only asks again.
    fn add(&mut self, from: SocketAddrV4, to: SocketAddrV4) -> Option<SocketHandle> {
        let (from, to) = (IpEndpoint::from(from), IpEndpoint::from(to));
        for (_, socket) in self.sockets.iter_mut() {
            let smoltcp::socket::Socket::Tcp(socket) = socket;
            if socket.is_listening() {
                // Its program gave up before it was connected. This would take the next one.
                socket.abort();
            } else if socket.remote_endpoint() == Some(from)
                && socket.local_endpoint() == Some(to)
                && socket.state() != State::TimeWait
            {
                return None;
            }
        }
        let buffer = || tcp::SocketBuffer::new(vec![0; BUFFER]);
        let mut socket = tcp::Socket::new(buffer(), buffer());
        // Nothing here is far away, so nothing is gained by waiting for more.
        socket.set_nagle_enabled(false);
        socket.set_ack_delay(None);
        socket.pause_synack(true);
        socket.listen(to).ok()?;
        Some(self.sockets.add(socket))
    }

    /// Forgets those that have said everything.
    fn clean_up(&mut self) {
        let sockets = &mut self.sockets;
        self.leaving.retain(|&handle| {
            let socket = sockets.get::<tcp::Socket>(handle);
            let done = socket.state() == State::Closed && socket.remote_endpoint().is_none();
            if done {
                sockets.remove(handle);
            }
            !done
        });
    }
}

/// A program's connection, which ends here.
struct Connection {
    connections: Connections,
    handle: SocketHandle,
    /// Whether both sides have said that they are done. The program otherwise hears that it
    /// was cut off.
    in_order: bool,
    /// Whether the program hears nothing at all.
    silent: bool,
}

impl Connection {
    fn change<T>(&self, change: impl FnOnce(&mut tcp::Socket<'static>) -> T) -> T {
        let result = change(self.connections.lock().sockets.get_mut(self.handle));
        self.connections.changed.notify_one();
        result
    }

    async fn accept(&mut self) -> io::Result<()> {
        self.change(|socket| socket.pause_synack(false));
        poll_fn(|cx| {
            let mut all = self.connections.lock();
            let socket: &mut tcp::Socket = all.sockets.get_mut(self.handle);
            match socket.state() {
                State::SynReceived => {
                    socket.register_send_waker(cx.waker());
                    Poll::Pending
                }
                State::Listen | State::Closed => {
                    Poll::Ready(Err(ErrorKind::ConnectionReset.into()))
                }
                _ => Poll::Ready(Ok(())),
            }
        })
        .await
    }

    /// Asks Linux from time to time whether it still knows this connection. Only for one
    /// whose program has stopped sending, which it also does when it ends.
    fn gone(&self) -> impl Future<Output = ()> + use<> {
        let (connections, handle) = (self.connections.clone(), self.handle);
        async move {
            let asks = Some(GONE_INTERVAL.into());
            let start = |all: &mut All| {
                let socket: &mut tcp::Socket = all.sockets.get_mut(handle);
                socket.set_keep_alive(asks);
            };
            start(&mut connections.lock());
            connections.changed.notify_one();
            poll_fn(|cx| {
                let mut all = connections.lock();
                let socket: &mut tcp::Socket = all.sockets.get_mut(handle);
                if socket.state() == State::Closed {
                    return Poll::Ready(());
                }
                socket.register_recv_waker(cx.waker());
                Poll::Pending
            })
            .await;
        }
    }
}

impl AsyncRead for Connection {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.change(|socket| {
            match socket.recv_slice(buffer.initialize_unfilled()) {
                Ok(0) => {
                    socket.register_recv_waker(cx.waker());
                    return Poll::Pending;
                }
                Ok(length) => buffer.advance(length),
                Err(RecvError::Finished) => {}
                Err(RecvError::InvalidState) => {
                    return Poll::Ready(Err(ErrorKind::ConnectionReset.into()));
                }
            }
            Poll::Ready(Ok(()))
        })
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.change(|socket| match socket.send_slice(bytes) {
            Ok(0) => {
                socket.register_send_waker(cx.waker());
                Poll::Pending
            }
            Ok(length) => Poll::Ready(Ok(length)),
            Err(_) => Poll::Ready(Err(ErrorKind::BrokenPipe.into())),
        })
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.change(tcp::Socket::close);
        Poll::Ready(Ok(()))
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if self.silent {
            self.connections.lock().sockets.remove(self.handle);
            return;
        }
        if !self.in_order {
            self.change(tcp::Socket::abort);
        }
        self.connections.lock().leaving.push(self.handle);
        self.connections.changed.notify_one();
    }
}

/// Turns on a network device of this sandbox, and may change how large its packets
/// can be.
pub fn turn_on(index: u32, largest_packet: Option<u32>) -> io::Result<()> {
    const NEW_LINK: u16 = 16;
    const LARGEST: u16 = 4;
    const UP: u32 = 1;
    // The kinds of address and of device don't matter.
    let mut body = vec![0; 4];
    for field in [index, UP, UP] {
        body.extend(field.to_ne_bytes());
    }
    if let Some(largest) = largest_packet {
        add_field(&mut body, LARGEST, &largest.to_ne_bytes());
    }
    ask_linux(NEW_LINK, 0, &body)
}

fn add_address(index: u32, address: IpAddr) -> io::Result<()> {
    const NEW_ADDRESS: u16 = 20;
    const OWN: u16 = 2;
    let (family, bits) = match address {
        IpAddr::V4(_) => (AddressFamily::INET, 32),
        IpAddr::V6(_) => (AddressFamily::INET6, 128),
    };
    let mut body = vec![family.as_raw() as u8, bits, 0, 0];
    body.extend(index.to_ne_bytes());
    match address {
        IpAddr::V4(address) => add_field(&mut body, OWN, &address.octets()),
        IpAddr::V6(address) => add_field(&mut body, OWN, &address.octets()),
    }
    ask_linux(NEW_ADDRESS, NEW, &body)
}

/// For every address that isn't the sandbox's own.
fn add_route(index: u32, family: AddressFamily) -> io::Result<()> {
    const NEW_ROUTE: u16 = 24;
    const DEVICE: u16 = 4;
    const MAIN_TABLE: u8 = 254;
    const BY_HAND: u8 = 4;
    const DIRECT: u8 = 253;
    const ORDINARY: u8 = 1;
    let family = family.as_raw() as u8;
    let mut body = vec![family, 0, 0, 0, MAIN_TABLE, BY_HAND, DIRECT, ORDINARY];
    body.extend([0; 4]);
    add_field(&mut body, DEVICE, &index.to_ne_bytes());
    ask_linux(NEW_ROUTE, NEW, &body)
}

/// The length of each value is a multiple of 4, as Linux wants it.
fn add_field(body: &mut Vec<u8>, kind: u16, value: &[u8]) {
    body.extend((4 + value.len() as u16).to_ne_bytes());
    body.extend(kind.to_ne_bytes());
    body.extend(value);
}

const NEW: u16 = 0x400;

/// Changes something about this sandbox's networks.
fn ask_linux(what: u16, how: u16, body: &[u8]) -> io::Result<()> {
    const REQUEST_AND_ACKNOWLEDGE: u16 = 1 | 4;
    let mut message = Vec::new();
    message.extend((16 + body.len() as u32).to_ne_bytes());
    message.extend(what.to_ne_bytes());
    message.extend((how | REQUEST_AND_ACKNOWLEDGE).to_ne_bytes());
    // Its number and sender, which don't matter.
    message.extend([0; 8]);
    message.extend(body);
    let socket = socket(AddressFamily::NETLINK, SocketType::RAW, None)?;
    sendto(
        &socket,
        &message,
        SendFlags::empty(),
        &SocketAddrNetlink::new(0, 0),
    )?;
    let mut answer = [0; 256];
    let (length, _) = recv(&socket, &mut answer[..], RecvFlags::empty())?;
    // An error number follows the header, or 0. Errors are negative.
    match answer[..length].get(16..20) {
        Some(&[0, 0, 0, 0]) => Ok(()),
        Some(&[a, b, c, d]) => {
            let error = i32::from_ne_bytes([a, b, c, d]);
            Err(io::Error::from_raw_os_error(-error))
        }
        _ => Err(io::Error::other("Linux doesn't answer about the network")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_with_ipv6_is_refused_in_a_way_that_linux_never_forgets() {
        let (program, far) = (
            NEWER_ADDRESS,
            Ipv6Addr::new(0x2606, 0x4700, 0, 0, 0, 0, 0, 1),
        );
        let checks = ChecksumCapabilities::default();
        let sent = |control, ack_number| {
            let part = TcpRepr {
                src_port: 40_000,
                dst_port: 443,
                control,
                seq_number: TcpSeqNumber(-1),
                ack_number,
                window_len: 1000,
                window_scale: None,
                max_seg_size: None,
                sack_permitted: false,
                sack_ranges: [None; 3],
                timestamp: None,
                payload: &[],
            };
            let around = Ipv6Repr {
                src_addr: program,
                dst_addr: far,
                next_header: IpProtocol::Tcp,
                payload_len: part.buffer_len(),
                hop_limit: 64,
            };
            let mut packet = vec![0; around.buffer_len() + part.buffer_len()];
            around.emit(&mut Ipv6Packet::new_unchecked(&mut packet));
            part.emit(
                &mut TcpPacket::new_unchecked(&mut packet[around.buffer_len()..]),
                &program.into(),
                &far.into(),
                &checks,
            );
            packet
        };
        let (answer, to) = newer_refusal(&sent(TcpControl::Syn, None)).unwrap();
        assert_eq!(
            (&*to.name, to.port, to.datagrams),
            ("[2606:4700::1]", 443, false)
        );
        let around = Ipv6Packet::new_checked(&answer[..]).unwrap();
        assert_eq!((around.src_addr(), around.dst_addr()), (far, program));
        let part = TcpPacket::new_checked(around.payload()).unwrap();
        assert!(part.rst() && part.ack());
        // Linux only believes it with the number after the one that it sent.
        assert_eq!(part.ack_number(), TcpSeqNumber(0));
        assert_eq!((part.src_port(), part.dst_port()), (443, 40_000));
        assert!(part.verify_checksum(&far.into(), &program.into()));

        // Everything else is refused as before, and a refusal never looks like a connection.
        for control in [TcpControl::None, TcpControl::Rst, TcpControl::Fin] {
            let packet = sent(control, Some(TcpSeqNumber(1)));
            let (answer, _) = newer_refusal(&packet).unwrap();
            let around = Ipv6Packet::new_checked(&answer[..]).unwrap();
            assert_eq!(around.next_header(), IpProtocol::Icmpv6);
        }
        assert!(!part.syn());
    }
}
