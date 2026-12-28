//! Has nobody reach the OpenCode of someone else, although all of them are in one network.
//!
//! OpenCode can only listen at an address with a port, and Linux lets every user of a computer connect
//! to those. So each person has an address of their own, and rules for routes say which user gets to
//! which one. They are made once, before anything else runs. After that, the keeper gives up the right
//! to change them.

use std::{io, net::Ipv4Addr, ops::Range, os::fd::AsRawFd};

use nix::{
    errno::Errno,
    sys::socket::{
        AddressFamily, MsgFlags, NetlinkAddr, SockFlag, SockProtocol, SockType, bind, recv, send,
        socket,
    },
};
use rustix::thread::{CapabilitySet, capabilities, set_capabilities};

/// The Linux users that people can have here. Nothing else in the container has one of these.
pub const NUMBERS: Range<u32> = 20_001..21_001;
/// From here, the keeper connects to each OpenCode.
const KEEPER: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// Where the OpenCode of this user listens.
pub fn address_of(number: u32) -> Ipv4Addr {
    let place = number - NUMBERS.start;
    let [_, _, high, low] = place.to_be_bytes();
    Ipv4Addr::new(127, 1, high, low)
}

const NEW_RULE: u16 = 32;
const DELETE_RULE: u16 = 33;
const REQUEST_AND_ACKNOWLEDGE: u16 = 0x1 | 0x4;
const CREATE_ONLY_ONCE: u16 = 0x400 | 0x200;
/// Knows every address of this computer. Linux looks there first for everyone, until the end of `separate`.
const LOCAL_TABLE: u8 = 255;
const LOOK_THERE: u8 = 1;
/// The parts of a rule.
const TO: u16 = 1;
const PRIORITY: u16 = 6;
const USERS: u16 = 20;

struct Rule {
    priority: u32,
    users: Option<Range<u32>>,
    to: Option<Ipv4Addr>,
}

pub fn separate() -> io::Result<()> {
    let route = Route::open()?;
    // The keeper gets everywhere. Linux itself counts as root too.
    route.add(&Rule {
        priority: 10,
        users: Some(0..NUMBERS.start),
        to: None,
    })?;
    // Only for answers, because nothing listens there.
    route.add(&Rule {
        priority: 11,
        users: Some(NUMBERS),
        to: Some(KEEPER),
    })?;
    for number in NUMBERS {
        route.add(&Rule {
            priority: 12,
            users: Some(number..number + 1),
            to: Some(address_of(number)),
        })?;
    }
    route.ask(
        DELETE_RULE,
        0,
        &Rule {
            priority: 0,
            users: None,
            to: None,
        },
    )?;
    let mut rights = capabilities(None)?;
    for set in [
        &mut rights.effective,
        &mut rights.permitted,
        &mut rights.inheritable,
    ] {
        set.remove(CapabilitySet::NET_ADMIN);
    }
    Ok(set_capabilities(None, rights)?)
}

/// A connection to the part of Linux that knows the routes.
struct Route(std::os::fd::OwnedFd);

impl Route {
    fn open() -> io::Result<Self> {
        let route = socket(
            AddressFamily::Netlink,
            SockType::Raw,
            SockFlag::SOCK_CLOEXEC,
            SockProtocol::NetlinkRoute,
        )?;
        bind(route.as_raw_fd(), &NetlinkAddr::new(0, 0))?;
        Ok(Self(route))
    }

    fn add(&self, rule: &Rule) -> io::Result<()> {
        self.ask(NEW_RULE, CREATE_ONLY_ONCE, rule)
    }

    fn ask(&self, what: u16, flags: u16, rule: &Rule) -> io::Result<()> {
        let message = message(what, flags | REQUEST_AND_ACKNOWLEDGE, rule);
        send(self.0.as_raw_fd(), &message, MsgFlags::empty())?;
        let mut answer = [0; 1024];
        let length = recv(self.0.as_raw_fd(), &mut answer, MsgFlags::empty())?;
        // After the header, it begins with 0 or the error as a negative number.
        let error = answer[..length]
            .get(16..20)
            .and_then(|it| it.try_into().ok());
        match error.map(i32::from_ne_bytes) {
            Some(0) => Ok(()),
            Some(error) => Err(Errno::from_raw(-error).into()),
            None => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

fn message(what: u16, flags: u16, rule: &Rule) -> Vec<u8> {
    let family = AddressFamily::Inet as u8;
    let whole_address = if rule.to.is_some() { 32 } else { 0 };
    let mut body = vec![family, whole_address, 0, 0, LOCAL_TABLE, 0, 0, LOOK_THERE];
    body.extend(0_u32.to_ne_bytes());
    let mut attribute = |kind: u16, value: &[u8]| {
        body.extend((4 + value.len() as u16).to_ne_bytes());
        body.extend(kind.to_ne_bytes());
        body.extend(value);
    };
    attribute(PRIORITY, &rule.priority.to_ne_bytes());
    if let Some(to) = rule.to {
        attribute(TO, &to.octets());
    }
    if let Some(users) = &rule.users {
        let ends = [users.start, users.end - 1].map(u32::to_ne_bytes);
        attribute(USERS, ends.as_flattened());
    }
    let mut message = (16 + body.len() as u32).to_ne_bytes().to_vec();
    message.extend(what.to_ne_bytes());
    message.extend(flags.to_ne_bytes());
    message.extend([0; 8]);
    message.extend(body);
    message
}
