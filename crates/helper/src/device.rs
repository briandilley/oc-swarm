//! Makes a network device whose other end is this program, instead of a network card.
#![expect(
    unsafe_code,
    reason = "Linux has no other way to say what the opened file is for"
)]

use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::fs::OpenOptionsExt,
};

use rustix::{
    fs::OFlags,
    ioctl::{Updater, ioctl, opcode},
};

/// The numbers are from Linux's `if_tun.h`.
const CHOOSE: rustix::ioctl::Opcode = opcode::write::<i32>(b'T', 202);
const PACKETS: u16 = 0x0001;
const NOTHING_ELSE: u16 = 0x1000;

const LONGEST_NAME: usize = 15;

/// What Linux calls `ifreq`. It is never larger than this.
#[repr(C, align(8))]
struct Request {
    name: [u8; LONGEST_NAME + 1],
    kind: u16,
    rest: [u8; 22],
}

/// Each read takes one packet that programs sent, and each write is one for them. Neither waits.
/// The device goes away with the file.
pub fn open(name: &str) -> io::Result<File> {
    let device = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(OFlags::NONBLOCK.bits().cast_signed())
        .open("/dev/net/tun")?;
    let mut request = Request {
        name: [0; LONGEST_NAME + 1],
        kind: PACKETS | NOTHING_ELSE,
        rest: [0; 22],
    };
    let long = || io::Error::from(io::ErrorKind::InvalidInput);
    let place = request.name[..LONGEST_NAME].get_mut(..name.len());
    place.ok_or_else(long)?.copy_from_slice(name.as_bytes());
    // SAFETY: For this number, Linux reads one `ifreq` and writes it back, and keeps no pointer
    // to it. `Request` is at least as large, any bytes are valid in it, and nothing else uses it
    // meanwhile. On another file than this device, Linux refuses the number.
    unsafe { ioctl(&device, Updater::<CHOOSE, Request>::new(&mut request))? };
    Ok(device)
}
