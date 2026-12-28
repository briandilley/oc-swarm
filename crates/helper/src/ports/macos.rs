//! macOS has one list of all TCP sockets on the computer, which `netstat` reads too, and says about each
//! process of this account which of them it has open.
//!
//! A connection that waits to be accepted is in that list as well. It always belongs to whoever opened
//! the listening socket that it came through, also after the port has changed hands
//! (`sonewconn_internal` in macOS's kernel).

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

use rustix::process::Pid;

use super::{NOBODYS, Socket, State};
use crate::libproc::{self, number};

/// The size of `xtcpcb64` from `netinet/tcp_var.h`, which the list has one of for each socket.
/// Another size means that its parts are elsewhere too.
const ONE: usize = 472;
/// The size of `xinpgen` from `netinet/in_pcb.h`, which comes before the first and after the last.
const EDGE: usize = 24;
/// From `sys/proc_info.h`: the size of `socket_fdinfo`, the question for it, and the kind that TCP is.
const FILE: usize = 792;
const PROC_PIDFDSOCKETINFO: i32 = 3;
const SOCKINFO_TCP: u32 = 2;
/// From `netinet/in_pcb.h`: this one takes IPv6.
const INP_IPV6: u8 = 2;
/// From `sys/socketvar.h`: no program has it open, or none has accepted it yet.
const SS_NOFDREF: u16 = 0x0001;
const SS_INCOMP: u16 = 0x0800;
const SS_COMP: u16 = 0x1000;

impl State {
    /// From `netinet/tcp_fsm.h`.
    fn of(number: u32) -> Self {
        match number {
            1 => Self::Listens,
            3 => Self::Arrives,
            4 => Self::Connected,
            _ => Self::Other,
        }
    }
}

/// Those that listen come first, in the order in which macOS asks them whether they take a connection.
pub fn sockets() -> io::Result<Vec<Socket>> {
    let mut all = parse(&libproc::list(c"net.inet.tcp.pcblist64")?)?;
    all.sort_by_key(|one| {
        let ip = one.own.ip();
        (
            one.state != State::Listens,
            ip.is_unspecified(),
            ip.is_ipv6(),
        )
    });
    Ok(all)
}

/// Always nothing, because macOS only has the whole list.
pub fn ask(_: SocketAddr, _: Option<SocketAddr>) -> io::Result<Option<Socket>> {
    Ok(None)
}

/// The numbers of all TCP sockets that a process has open. Empty if it has ended.
pub fn sockets_of(process: Pid) -> Vec<String> {
    let files = libproc::files_of(process).unwrap_or_default();
    let sockets = files.chunks_exact(8).filter_map(|file| {
        // `proc_fdinfo` from `sys/proc_info.h`.
        let (file, kind) = (number(file, 0)?, number(file, 4)?);
        if kind != libc::PROX_FDTYPE_SOCKET as u32 {
            return None;
        }
        let about: [u8; FILE] =
            libproc::about_file(process, file.cast_signed(), PROC_PIDFDSOCKETINFO)?;
        (number(&about, 256)? == SOCKINFO_TCP).then(|| long(&about, 272))?
    });
    sockets.map(|number| number.to_string()).collect()
}

/// Fails instead of leaving something out, because nobody would notice that.
fn parse(mut list: &[u8]) -> io::Result<Vec<Socket>> {
    let unknown = || io::Error::other("this version of macOS lists its sockets in another way");
    list = list.get(EDGE..).ok_or_else(unknown)?;
    let mut all = Vec::new();
    // Without any sockets, there is only one edge.
    while !list.is_empty() {
        match number(list, 0) {
            Some(length) if length as usize == EDGE => break,
            Some(length) if length as usize == ONE => {}
            _ => return Err(unknown()),
        }
        let (one, rest) = list.split_at_checked(ONE).ok_or_else(unknown)?;
        all.push(read(one).ok_or_else(unknown)?);
        list = rest;
    }
    Ok(all)
}

/// Each place is where Apple's compiler puts this part of `xtcpcb64`, on both kinds of processors.
fn read(one: &[u8]) -> Option<Socket> {
    let is_ipv6 = one.get(96)? & INP_IPV6 != 0;
    let place = |port: usize, address: usize| {
        let ip: [u8; 16] = one.get(address..address + 16)?.try_into().ok()?;
        let ip = if is_ipv6 {
            Ipv6Addr::from(ip).to_canonical()
        } else {
            // The last part of the same place.
            IpAddr::from(Ipv4Addr::new(ip[12], ip[13], ip[14], ip[15]))
        };
        let port: [u8; 2] = one.get(port..port + 2)?.try_into().ok()?;
        Some(SocketAddr::new(ip, u16::from_be_bytes(port)))
    };
    let state: [u8; 2] = one.get(166..168)?.try_into().ok()?;
    let waits = u16::from_ne_bytes(state) & (SS_NOFDREF | SS_INCOMP | SS_COMP) != 0;
    Some(Socket {
        own: place(22, 116)?,
        other: place(20, 100)?,
        state: State::of(number(one, 292)?),
        user: number(one, 252)?,
        number: if waits {
            NOBODYS.into()
        } else {
            long(one, 80)?.to_string()
        },
    })
}

fn long(bytes: &[u8], at: usize) -> Option<u64> {
    let eight = bytes.get(at..at + 8)?;
    Some(u64::from_ne_bytes(eight.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    use rustix::process::{geteuid, getpid};

    use super::*;

    #[test]
    fn a_list_that_it_does_not_understand_is_an_error() {
        let edge = [&24_u32.to_ne_bytes()[..], &[0; 20]].concat();
        let one = |length: u32| [&length.to_ne_bytes()[..], &[0; 468]].concat();
        assert_eq!(parse(&edge).unwrap().len(), 0);
        let whole = [&edge[..], &one(472), &one(472), &edge].concat();
        assert_eq!(parse(&whole).unwrap().len(), 2);
        for broken in [vec![], one(480), one(0), one(472)[..400].to_vec()] {
            let list = [&edge[..], &broken].concat();
            assert_eq!(parse(&list).is_err(), !broken.is_empty());
        }
        assert!(parse(&edge[..20]).is_err());
    }

    /// Also shows that the numbers above are right, because macOS has to say what this test did.
    #[test]
    fn macos_says_whose_a_connection_is_and_who_has_it() {
        let us = geteuid().as_raw();
        let find = |own: SocketAddr, other: Option<SocketAddr>| {
            let mut all = sockets().unwrap().into_iter();
            all.find(|one| one.is_at(own, other))
        };
        for (listens_at, reached_at) in [
            ("127.0.0.1", "127.0.0.1"),
            ("0.0.0.0", "127.0.0.1"),
            ("::", "127.0.0.1"),
            ("::", "::1"),
            ("::1", "::1"),
        ] {
            let listens_at: IpAddr = listens_at.parse().unwrap();
            let server = TcpListener::bind((listens_at, 0)).unwrap();
            let port = server.local_addr().unwrap().port();
            let place = SocketAddr::new(reached_at.parse().unwrap(), port);
            let listens = find(place, None).unwrap();
            assert_eq!((listens.user, listens.state), (us, State::Listens));
            assert!(sockets_of(getpid()).contains(&listens.number));

            let ours = TcpStream::connect(place).unwrap();
            let from = ours.local_addr().unwrap();
            let waits = find(place, Some(from)).unwrap();
            assert_eq!((waits.user, &*waits.number), (us, NOBODYS));
            let (taken, _) = server.accept().unwrap();
            let end = find(place, Some(from)).unwrap();
            assert_eq!((end.user, end.state), (us, State::Connected));
            assert!(sockets_of(getpid()).contains(&end.number));
            assert_ne!(end.number, listens.number);

            drop(taken);
            assert!(find(place, Some(from)).is_none());
            drop(server);
            assert!(find(place, None).is_none());
        }
    }

    #[test]
    fn the_one_that_gets_a_connection_comes_first() {
        let everywhere = TcpListener::bind("[::]:0").unwrap();
        let port = everywhere.local_addr().unwrap().port();
        let here = TcpListener::bind(("::1", port)).unwrap();
        let place = here.local_addr().unwrap();
        let first = sockets().unwrap().into_iter().find(|one| one.takes(place));
        assert_eq!(first.unwrap().own, place);
    }
}
