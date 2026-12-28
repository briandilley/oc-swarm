//! What macOS says about processes and sockets. It has no `/proc`, only calls of C for this.
//!
//! These functions return plain bytes. Whoever asks knows from Apple's headers what is where in them.
#![expect(
    unsafe_code,
    reason = "macOS has no other way to ask about processes than calls of C"
)]

use std::{ffi::CStr, io, ptr::null_mut};

use rustix::process::Pid;

/// From `sys/proc_info.h`: only those that belong to this user, also while they run a program that
/// has more rights.
const PROC_RUID_ONLY: u32 = 5;
/// From `sys/syslimits.h`. No program gets more arguments and environment than this.
const ARG_MAX: usize = 1024 * 1024;
/// How much a list may grow between the question for its size and the one for the list.
const ROOM: usize = 4096;
const TRIES: usize = 10;

/// The processes of a user, also those that have ended, but that nobody has asked about yet.
pub fn processes_of(user: u32) -> io::Result<Vec<Pid>> {
    let list = fill(|buffer, size| {
        // SAFETY: `fill` gives a buffer of this size, or none to ask how large it has to be.
        // macOS writes at most that much, and keeps no pointer to it.
        unsafe { libc::proc_listpids(PROC_RUID_ONLY, user, buffer, size) }
    })?;
    let numbers = list.chunks_exact(4).filter_map(|bytes| number(bytes, 0));
    let numbers = numbers.map(u32::cast_signed);
    Ok(numbers.filter_map(Pid::from_raw).collect())
}

/// What macOS says about a process for one of its questions, such as `PROC_PIDT_SHORTBSDINFO`.
/// `N` is the size of that answer. Nothing if the process has ended or belongs to somebody else.
pub fn about<const N: usize>(process: Pid, question: i32) -> Option<[u8; N]> {
    let mut answer = [0; N];
    // SAFETY: The buffer has the size that is said, and macOS keeps no pointer to it.
    let length = unsafe {
        let buffer = answer.as_mut_ptr().cast();
        libc::proc_pidinfo(raw(process), question, 0, buffer, small(N))
    };
    (length == small(N)).then_some(answer)
}

/// The same about all open files of a process.
pub fn files_of(process: Pid) -> io::Result<Vec<u8>> {
    fill(|buffer, size| {
        // SAFETY: As for `processes_of`.
        unsafe { libc::proc_pidinfo(raw(process), libc::PROC_PIDLISTFDS, 0, buffer, size) }
    })
}

/// The same about one of them.
pub fn about_file<const N: usize>(process: Pid, file: i32, question: i32) -> Option<[u8; N]> {
    let mut answer = [0; N];
    // SAFETY: As for `about`.
    let length = unsafe {
        let buffer = answer.as_mut_ptr().cast();
        libc::proc_pidfdinfo(raw(process), file, question, buffer, small(N))
    };
    (length == small(N)).then_some(answer)
}

/// The file of its program.
pub fn path_of(process: Pid) -> Option<Vec<u8>> {
    let mut path = vec![0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: As for `about`.
    let length = unsafe {
        let buffer = path.as_mut_ptr().cast();
        libc::proc_pidpath(raw(process), buffer, path.len() as u32)
    };
    path.truncate(usize::try_from(length).ok().filter(|length| *length > 0)?);
    Some(path)
}

/// The count of its arguments, then its file, its arguments and its environment, all with a zero at
/// their ends. Nothing if it belongs to somebody else.
pub fn started_with(process: Pid) -> Option<Vec<u8>> {
    let mut place = [libc::CTL_KERN, libc::KERN_PROCARGS2, raw(process)];
    // With less room, macOS would give the end of it and not the start.
    let mut all = vec![0; ARG_MAX];
    let mut length = all.len();
    // SAFETY: `place` has 3 numbers and `all` has `length` bytes. macOS writes no more than that, says
    // in `length` how much it was, and keeps no pointers. Nothing gets changed.
    let failed = unsafe {
        let (place, length) = (place.as_mut_ptr(), &raw mut length);
        libc::sysctl(place, 3, all.as_mut_ptr().cast(), length, null_mut(), 0)
    };
    all.truncate(length);
    (failed == 0).then_some(all)
}

/// One of the system's own lists, by its name.
pub fn list(name: &CStr) -> io::Result<Vec<u8>> {
    for _ in 0..TRIES {
        let mut length = 0;
        // SAFETY: `name` ends with a zero. Without a buffer, macOS only says how large it has to be.
        let failed = unsafe {
            let length = &raw mut length;
            libc::sysctlbyname(name.as_ptr(), null_mut(), length, null_mut(), 0)
        };
        if failed != 0 {
            return Err(io::Error::last_os_error());
        }
        length += ROOM;
        let mut all = vec![0; length];
        // SAFETY: `all` has `length` bytes. macOS writes no more than that, says in `length` how much
        // it was, and keeps no pointers. Nothing gets changed.
        let failed = unsafe {
            let (all, length) = (all.as_mut_ptr().cast(), &raw mut length);
            libc::sysctlbyname(name.as_ptr(), all, length, null_mut(), 0)
        };
        if failed == 0 {
            all.truncate(length);
            return Ok(all);
        }
        let error = io::Error::last_os_error();
        // It has grown by more than that.
        if error.raw_os_error() != Some(libc::ENOMEM) {
            return Err(error);
        }
    }
    Err(io::ErrorKind::OutOfMemory.into())
}

/// Reads a list that grows and shrinks. `ask` returns how many bytes it wrote, or how many there are
/// if it gets no buffer. Never returns one that was cut off.
fn fill(ask: impl Fn(*mut libc::c_void, i32) -> i32) -> io::Result<Vec<u8>> {
    for _ in 0..TRIES {
        let Ok(size @ 1..) = usize::try_from(ask(null_mut(), 0)) else {
            return Err(io::Error::last_os_error());
        };
        let mut list = vec![0; size + ROOM];
        let length = ask(list.as_mut_ptr().cast(), small(list.len()));
        let length = usize::try_from(length).unwrap_or_default();
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length < list.len() {
            list.truncate(length);
            return Ok(list);
        }
    }
    Err(io::ErrorKind::OutOfMemory.into())
}

/// Reads a number at a place in such an answer.
pub fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let four = bytes.get(at..at + 4)?;
    Some(u32::from_ne_bytes(four.try_into().ok()?))
}

fn raw(process: Pid) -> i32 {
    process.as_raw_nonzero().get()
}

fn small(size: usize) -> i32 {
    i32::try_from(size).unwrap_or(i32::MAX)
}
