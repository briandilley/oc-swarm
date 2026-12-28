//! What the worker may ask for: one line with a version, a word, and at most a sandbox's ID.

use std::{
    fmt,
    io::{ErrorKind, Read},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

/// Of the requests and answers. The worker says the same one.
pub const VERSION: &str = "1";
/// How long a connection may take to send its request, and to take the answer.
pub const LONGEST: Duration = Duration::from_secs(5);
/// The longest request has 45 bytes.
const MOST_BYTES: usize = 64;

#[derive(Debug, PartialEq)]
pub enum Request {
    List,
    Make(Id),
    Stop(Id),
    Delete(Id),
}

impl Request {
    pub fn read(worker: &UnixStream) -> Result<Self, String> {
        Self::parse(&read_line(worker, LONGEST)?)
    }

    fn parse(line: &str) -> Result<Self, String> {
        let words: Vec<_> = line.split(' ').collect();
        let [version, request @ ..] = &words[..] else {
            return Err(NOT_ALLOWED.into());
        };
        if *version != VERSION {
            return Err(format!(
                "The program for accounts on this host speaks version {VERSION}, and its worker \
                 another one. Install the one that belongs to the worker."
            ));
        }
        match request {
            ["list"] => Ok(Self::List),
            ["make", id] => Ok(Self::Make(Id::parse(id)?)),
            ["stop", id] => Ok(Self::Stop(Id::parse(id)?)),
            ["delete", id] => Ok(Self::Delete(Id::parse(id)?)),
            _ => Err(NOT_ALLOWED.into()),
        }
    }
}

const NOT_ALLOWED: &str = "The program for accounts doesn't know this request.";

/// A sandbox's ID. Names of files come from it, so nothing else gets through.
#[derive(Clone, Debug, PartialEq)]
pub struct Id(String);

impl Id {
    /// Only accepts a UUID in the way that the worker writes it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let fits = |(at, letter): (usize, u8)| match at {
            8 | 13 | 18 | 23 => letter == b'-',
            _ => matches!(letter, b'0'..=b'9' | b'a'..=b'f'),
        };
        if text.len() == 36 && text.bytes().enumerate().all(fits) {
            Ok(Self(text.into()))
        } else {
            Err("This isn't the ID of a sandbox.".into())
        }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str(&self.0)
    }
}

/// Takes one byte at a time, so that whatever follows the line stays in the connection.
fn read_line(mut worker: &UnixStream, longest: Duration) -> Result<String, String> {
    let late = Instant::now() + longest;
    let mut line = Vec::with_capacity(MOST_BYTES);
    loop {
        let left = late.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("The request took too long.".into());
        }
        let limited = worker.set_read_timeout(Some(left));
        limited.map_err(|error| format!("Can't read the request: {error}."))?;
        let mut byte = [0];
        match worker.read(&mut byte) {
            Ok(0) => return Err("The request isn't complete.".into()),
            Ok(_) if byte == *b"\n" => break,
            Ok(_) if line.len() == MOST_BYTES => return Err("The request is too long.".into()),
            Ok(_) => line.extend(byte),
            Err(error) => match error.kind() {
                ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted => {}
                _ => return Err(format!("Can't read the request: {error}.")),
            },
        }
    }
    String::from_utf8(line).map_err(|_| NOT_ALLOWED.into())
}

#[cfg(test)]
mod tests {
    use std::{io::Write, thread};

    use super::*;

    const ID: &str = "0b1c2d3e-4f50-4a6b-8c7d-9e8f70615243";

    #[test]
    fn only_knows_these_requests() {
        let id = || Id::parse(ID).unwrap();
        for (line, request) in [
            ("1 list".into(), Request::List),
            (format!("1 make {ID}"), Request::Make(id())),
            (format!("1 stop {ID}"), Request::Stop(id())),
            (format!("1 delete {ID}"), Request::Delete(id())),
        ] {
            assert!(line.len() <= MOST_BYTES);
            assert_eq!(Request::parse(&line), Ok(request), "{line}");
        }
        for line in [
            "",
            "1",
            "1 ",
            "list",
            "2 list",
            "1 list all",
            "1  list",
            "1 List",
            "1 make",
            "1 stop",
            "1 delete",
            "1 delete ../../etc",
            &format!("1 make {ID} root"),
            &format!("1 delete {ID}/"),
            &format!("1 run {ID}"),
        ] {
            assert!(Request::parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn only_takes_ids_of_sandboxes() {
        assert!(Id::parse(ID).is_ok());
        for text in [
            "",
            "70000",
            "../../etc",
            &format!("{ID}/"),
            &ID.to_uppercase(),
            &ID.replace('-', ""),
            &ID.replace('-', "0"),
            &format!("{}/..", &ID[..33]),
            &format!("{}\0", &ID[..35]),
        ] {
            assert!(Id::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn requests_are_short_and_quick() {
        let read = |sent: Vec<u8>, ends: bool| {
            let (mut worker, program) = UnixStream::pair().unwrap();
            worker.write_all(&sent).unwrap();
            let still_open = (!ends).then_some(worker);
            let line = read_line(&program, Duration::from_millis(200));
            drop(still_open);
            line
        };
        assert_eq!(read(b"1 list\nmore".into(), false), Ok("1 list".into()));
        assert_eq!(
            read(vec![b'x'; 1 << 16], false),
            read(vec![b'x'; 65], false)
        );
        let problem = |sent: &[u8], ends| read(sent.into(), ends).unwrap_err();
        assert_eq!(problem(&[b'x'; 65], false), "The request is too long.");
        assert_eq!(problem(b"1 list", false), "The request took too long.");
        assert_eq!(problem(b"1 list", true), "The request isn't complete.");
        assert_eq!(problem(b"1 \xff\n", false), NOT_ALLOWED);
    }

    /// The limit is for the whole request, not for each byte.
    #[test]
    fn a_slow_request_ends_too() {
        let (mut worker, program) = UnixStream::pair().unwrap();
        let sends = thread::spawn(move || {
            while worker.write_all(b"1").is_ok() {
                thread::sleep(Duration::from_millis(50));
            }
        });
        let line = read_line(&program, Duration::from_millis(300));
        assert_eq!(line, Err("The request took too long.".into()));
        drop(program);
        sends.join().unwrap();
    }
}
