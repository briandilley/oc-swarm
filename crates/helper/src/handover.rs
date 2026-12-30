//! How a container gets the network device that programs there use. Nothing in the container has
//! the right to make one. So a container of ours that joins its network for a moment makes it, and
//! hands it to this program in there. That runs as a user of its own, so that programs of the
//! ordinary user can't take the device from it. Where those run as root, it starts as root too, and
//! becomes that user by itself. Root in a sandbox can take the device. The device still leads only
//! here, and the worker decides about each connection. See `docs/adr/0052`.

use std::{
    fs::{self, File},
    io::{self, IoSlice, IoSliceMut, Write},
    mem::MaybeUninit,
    net::Ipv4Addr,
    os::{fd::AsFd, unix::process::CommandExt},
    process::Command,
    time::Duration,
};

use rustix::{
    cmsg_space,
    io::Errno,
    net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
    },
    process::getuid,
};
use smoltcp::{
    phy::ChecksumCapabilities,
    wire::{
        IpAddress, IpProtocol, Ipv4Packet, Ipv4Repr, TcpControl, TcpPacket, TcpRepr, TcpSeqNumber,
    },
};
use swarm_protocol::{
    DEVICE_USER, PROGRAM_CONNECTIONS, READY, WAITING,
    streams::{self, End},
};
use tokio::{
    io::{AsyncWriteExt, Interest, join, stdin, stdout},
    net::{UnixListener, UnixStream},
    time::{Instant, sleep, timeout},
};

use crate::{
    lookups::Names,
    network::{self, ADDRESS},
};

/// How long the worker may take to start the other side.
const DEVICE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the device of an earlier helper may take to go away.
const LEFT_TIMEOUT: Duration = Duration::from_secs(5);
const LEFT_PAUSE: Duration = Duration::from_millis(50);
/// What comes along with the device. Otherwise it is the reason why there is none.
const DEVICE: &[u8] = b"device";
const LONGEST_REASON: usize = 300;

/// In the container: waits for a device and tells the worker, then lets programs connect until the
/// worker leaves. `name` is new each time.
pub async fn serve(name: &str) -> io::Result<()> {
    if getuid().is_root() {
        let mut again = Command::new("/proc/self/exe");
        again.arg0("/.swarm/helper").args(["network", name]);
        // Only returns if that didn't work.
        return Err(again.uid(DEVICE_USER).gid(DEVICE_USER).exec());
    }
    let mut worker = join(stdin(), stdout());
    let listener = UnixListener::bind(address(name))?;
    say(&mut worker, WAITING).await?;
    let device = timeout(DEVICE_TIMEOUT, take(&listener)).await;
    let device = device.unwrap_or_else(|_| Err(io::Error::other("no device came")));
    let mut device = match device {
        Ok(device) => device,
        Err(error) => return say(&mut worker, &error.to_string().replace('\n', " ")).await,
    };
    drop(listener);
    for packet in left_over(&fs::read_to_string("/proc/net/tcp").unwrap_or_default()) {
        let _ = device.write(&packet);
    }
    say(&mut worker, READY).await?;
    let (opener, work) = streams::connect(worker, End::Far(0, PROGRAM_CONNECTIONS), async |_| {});
    tokio::select! {
        () = work => Ok(()),
        ended = network::run(device, opener, Some(Names::new())) => ended,
    }
}

/// Outside of the container except for its network: makes the device and hands it over.
pub async fn hand_over(name: &str) -> io::Result<()> {
    let stream = UnixStream::connect(address(name)).await?;
    // Only our helper runs as this user, unless root in there chose otherwise. Anyone else gets
    // nothing, whoever was there first.
    if stream.peer_cred()?.uid() != DEVICE_USER {
        return Err(io::Error::other("someone else took the device's place"));
    }
    let made = make().await;
    let stream = stream.into_std()?;
    stream.set_nonblocking(false)?;
    let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(1))];
    let mut more = SendAncillaryBuffer::new(&mut space);
    match made {
        Ok(device) => {
            let files = [device.as_fd()];
            more.push(SendAncillaryMessage::ScmRights(&files));
            sendmsg(
                &stream,
                &[IoSlice::new(DEVICE)],
                &mut more,
                SendFlags::NOSIGNAL,
            )?;
            Ok(())
        }
        Err(error) => {
            let reason = error.to_string();
            let reason = [IoSlice::new(reason.as_bytes())];
            sendmsg(&stream, &reason, &mut more, SendFlags::NOSIGNAL)?;
            Err(error)
        }
    }
}

/// In Linux's own list of names instead of a folder, which programs in the container could change.
fn address(name: &str) -> String {
    format!("\0swarm-network-{name}")
}

async fn say(worker: &mut (impl AsyncWriteExt + Unpin), what: &str) -> io::Result<()> {
    worker.write_all(format!("{what}\n").as_bytes()).await?;
    worker.flush().await
}

/// Only from root outside of the container. Linux shows the number of a process there as 0, which
/// no process in here can have.
async fn take(listener: &UnixListener) -> io::Result<File> {
    loop {
        let (stream, _) = listener.accept().await?;
        let from = stream.peer_cred()?;
        if from.uid() == 0 && from.pid() == Some(0) {
            // Again if it only seemed to be there.
            let received = stream.async_io(Interest::READABLE, || receive(&stream));
            return received.await;
        }
    }
}

fn receive(stream: &UnixStream) -> io::Result<File> {
    let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(1))];
    let mut more = RecvAncillaryBuffer::new(&mut space);
    let mut text = [0; LONGEST_REASON];
    let mut into = [IoSliceMut::new(&mut text)];
    let length = recvmsg(stream, &mut into, &mut more, RecvFlags::CMSG_CLOEXEC)?.bytes;
    for message in more.drain() {
        if let RecvAncillaryMessage::ScmRights(mut files) = message
            && let Some(device) = files.next()
        {
            return Ok(device.into());
        }
    }
    Err(io::Error::other(
        String::from_utf8_lossy(&text[..length]).into_owned(),
    ))
}

async fn make() -> io::Result<File> {
    let started = Instant::now();
    loop {
        match network::create(true) {
            Err(error)
                if error.raw_os_error() == Some(Errno::BUSY.raw_os_error())
                    && started.elapsed() < LEFT_TIMEOUT =>
            {
                sleep(LEFT_PAUSE).await;
            }
            made => return made,
        }
    }
}

/// One packet for each connection that an earlier helper left, given Linux's list of them. Linux
/// answers those with where it is, and then hears that nobody knows the connection. Otherwise a
/// program that only waits for data would wait forever.
fn left_over(list: &str) -> Vec<Vec<u8>> {
    let end = |text: &str| {
        let (address, port) = text.split_once(':')?;
        // Linux writes the bytes of an address as if they were one of this processor's numbers.
        let address = u32::from_str_radix(address, 16).ok()?.to_ne_bytes();
        let port = u16::from_str_radix(port, 16).ok()?;
        Some((Ipv4Addr::from(address), port))
    };
    let connections = list.lines().skip(1).filter_map(|line| {
        let mut words = line.split_whitespace().skip(1);
        Some((end(words.next()?)?, end(words.next()?)?))
    });
    connections
        .filter(|(program, other)| program.0 == ADDRESS && other.1 != 0)
        .map(|(program, other)| {
            let part = TcpRepr {
                src_port: other.1,
                dst_port: program.1,
                control: TcpControl::None,
                seq_number: TcpSeqNumber(0),
                ack_number: Some(TcpSeqNumber(0)),
                window_len: 0,
                window_scale: None,
                max_seg_size: None,
                sack_permitted: false,
                sack_ranges: [None; 3],
                timestamp: None,
                payload: &[],
            };
            let around = Ipv4Repr {
                src_addr: other.0,
                dst_addr: program.0,
                next_header: IpProtocol::Tcp,
                payload_len: part.buffer_len(),
                hop_limit: 64,
            };
            let checks = ChecksumCapabilities::default();
            let mut packet = vec![0; around.buffer_len() + part.buffer_len()];
            around.emit(&mut Ipv4Packet::new_unchecked(&mut packet), &checks);
            part.emit(
                &mut TcpPacket::new_unchecked(&mut packet[around.buffer_len()..]),
                &IpAddress::Ipv4(other.0),
                &IpAddress::Ipv4(program.0),
                &checks,
            );
            packet
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_about_each_connection_that_was_left() {
        // The second one is a program that listens, and the third one stays inside.
        let list = "  sl  local_address rem_address   st tx_queue rx_queue\n   \
            0: 010200C0:9208 442F13C6:1B62 01 00000000:00000000\n   \
            1: 00000000:0C38 00000000:0000 0A 00000000:00000000\n   \
            2: 0100007F:0C38 0100007F:9210 01 00000000:00000000\n";
        let packets = left_over(list);
        assert_eq!(packets.len(), 1);
        let packet = Ipv4Packet::new_checked(&packets[0]).unwrap();
        assert!(packet.verify_checksum());
        let (from, to) = (packet.src_addr(), packet.dst_addr());
        assert_eq!((from, to), (Ipv4Addr::new(198, 19, 47, 68), ADDRESS));
        let part = TcpPacket::new_checked(packet.payload()).unwrap();
        assert!(part.verify_checksum(&from.into(), &to.into()));
        assert_eq!((part.src_port(), part.dst_port()), (7010, 0x9208));
        assert!(part.ack() && !part.syn() && !part.rst());
        assert!(left_over("").is_empty());
    }
}
