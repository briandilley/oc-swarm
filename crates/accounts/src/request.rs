//! What the worker may ask for: one line with a version, a word, and at most a sandbox's ID.

use std::{
    fmt,
    io::{self, ErrorKind, Read},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

use crate::{ACCOUNTS_STAY, accounts::FILES};

/// Of the requests and answers. The worker says the same one.
pub const VERSION: &str = "1";
/// How long a connection may take to send its request, and to take the answer.
pub const LONGEST: Duration = Duration::from_secs(5);
/// The longest request has 104 bytes.
const MOST_BYTES: usize = 128;
/// Of a sandbox's programs together, and how long they may take.
const MOST_UPLOAD: u64 = 64 << 20;
const LONGEST_UPLOAD: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq)]
pub enum Request {
    Check,
    /// The same, with an answer for each kind.
    CheckEach,
    List,
    Measure,
    /// Where accounts stay, also for whom it is.
    Make(Id, Option<Whose>),
    /// The files come after the line, with these lengths.
    Start(Id, Size, [u64; FILES.len()]),
    Stop(Id),
    Delete(Id),
}

/// What one sandbox may use. Never more than all of them together, see `limits`.
#[derive(Debug, PartialEq)]
pub struct Size {
    /// In MB.
    pub memory: u32,
    pub processes: u32,
    /// In percent of one processor.
    pub processors: u32,
}

impl Request {
    pub fn read(worker: &UnixStream) -> Result<Self, String> {
        Self::parse(&read_line(worker, LONGEST)?, ACCOUNTS_STAY)
    }

    fn parse(line: &str, accounts_stay: bool) -> Result<Self, String> {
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
            ["check"] => Ok(Self::Check),
            ["check", "each"] => Ok(Self::CheckEach),
            ["list"] => Ok(Self::List),
            ["measure"] => Ok(Self::Measure),
            ["make", id] if !accounts_stay => Ok(Self::Make(Id::parse(id)?, None)),
            ["make", id, person] if accounts_stay => {
                let whose = Whose::new(Id::parse(person)?, Kind::Sandbox);
                Ok(Self::Make(Id::parse(id)?, Some(whose)))
            }
            ["make", id, person, AGENT] if accounts_stay => {
                let whose = Whose::new(Id::parse(person)?, Kind::Agent);
                Ok(Self::Make(Id::parse(id)?, Some(whose)))
            }
            ["start", id, memory, processes, processors, lengths @ ..] => {
                let size = Size {
                    memory: number(memory)?,
                    processes: number(processes)?,
                    processors: number(processors)?,
                };
                let lengths: Result<Vec<u64>, _> = lengths
                    .iter()
                    .map(|&one| number(one).map(Into::into))
                    .collect();
                let lengths: [u64; FILES.len()] = lengths?.try_into().map_err(|_| NOT_ALLOWED)?;
                if lengths.iter().sum::<u64>() > MOST_UPLOAD {
                    return Err("The sandbox's programs are too large.".into());
                }
                Ok(Self::Start(Id::parse(id)?, size, lengths))
            }
            ["stop", id] => Ok(Self::Stop(Id::parse(id)?)),
            ["delete", id] => Ok(Self::Delete(Id::parse(id)?)),
            _ => Err(NOT_ALLOWED.into()),
        }
    }
}

/// Only digits, and more than zero.
fn number(text: &str) -> Result<u32, String> {
    let is_plain = !text.starts_with('0') && text.bytes().all(|digit| digit.is_ascii_digit());
    let number = text.parse().ok().filter(|_| is_plain);
    number.ok_or_else(|| NOT_ALLOWED.into())
}

/// Whom an account that stays is for. It never changes, so an account is only used again for the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Whose {
    pub person: Id,
    pub kind: Kind,
}

/// The daemon of somebody's agent has that person's keys. Nobody can tell whether something of a sandbox is
/// left in an emptied account, so a daemon never gets one that had a sandbox, or the other way round.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Sandbox,
    Agent,
}

/// The word for the second kind, in requests and records.
const AGENT: &str = "agent";

impl Whose {
    pub fn new(person: Id, kind: Kind) -> Self {
        Self { person, kind }
    }

    /// As in a record.
    pub fn parse(words: &[&str]) -> Option<Self> {
        let (person, kind) = match words {
            [person] => (person, Kind::Sandbox),
            [person, AGENT] => (person, Kind::Agent),
            _ => return None,
        };
        Some(Self::new(Id::parse(person).ok()?, kind))
    }
}

impl fmt::Display for Whose {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            Kind::Sandbox => write!(to, "{}", self.person),
            Kind::Agent => write!(to, "{} {AGENT}", self.person),
        }
    }
}

const NOT_ALLOWED: &str = "The program for accounts doesn't know this request.";

/// The ID of a sandbox or a person. Names of files come from it, so nothing else gets through.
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
            Err("This isn't the ID of a sandbox or a person.".into())
        }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str(&self.0)
    }
}

/// Reads what the worker sends, until a time that holds for all of it.
pub struct Upload<'a> {
    worker: &'a UnixStream,
    late: Instant,
}

impl<'a> Upload<'a> {
    pub fn new(worker: &'a UnixStream) -> Self {
        Self::within(worker, LONGEST_UPLOAD)
    }

    fn within(worker: &'a UnixStream, longest: Duration) -> Self {
        let late = Instant::now() + longest;
        Self { worker, late }
    }
}

impl Read for Upload<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            let left = self.late.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(ErrorKind::TimedOut, "it took too long"));
            }
            match self.worker.set_read_timeout(Some(left)) {
                // macOS says this once the worker has left. Then nothing waits any more, and what it sent
                // before is still there.
                Err(error) if error.kind() == ErrorKind::InvalidInput => {}
                done => done?,
            }
            match self.worker.read(into) {
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                done => return done,
            }
        }
    }
}

/// Takes one byte at a time, so that whatever follows the line stays in the connection.
fn read_line(worker: &UnixStream, longest: Duration) -> Result<String, String> {
    let mut worker = Upload::within(worker, longest);
    let mut line = Vec::with_capacity(MOST_BYTES);
    loop {
        let mut byte = [0];
        let read = worker.read(&mut byte);
        let read = read.map_err(|error| match error.kind() {
            ErrorKind::TimedOut => "The request took too long.".into(),
            _ => format!("Can't read the request: {error}."),
        })?;
        match read {
            0 => return Err("The request isn't complete.".into()),
            _ if byte == *b"\n" => break,
            _ if line.len() == MOST_BYTES => return Err("The request is too long.".into()),
            _ => line.extend(byte),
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
            ("1 check".into(), Request::Check),
            ("1 check each".into(), Request::CheckEach),
            ("1 list".into(), Request::List),
            ("1 measure".into(), Request::Measure),
            (format!("1 make {ID}"), Request::Make(id(), None)),
            (
                format!("1 start {ID} 512 100 50 7 8 9"),
                Request::Start(
                    id(),
                    Size {
                        memory: 512,
                        processes: 100,
                        processors: 50,
                    },
                    [7, 8, 9],
                ),
            ),
            (format!("1 stop {ID}"), Request::Stop(id())),
            (format!("1 delete {ID}"), Request::Delete(id())),
        ] {
            assert!(line.len() <= MOST_BYTES);
            assert_eq!(Request::parse(&line, false), Ok(request), "{line}");
        }
        for line in [
            "",
            "1",
            "1 ",
            "list",
            "2 list",
            "1 list all",
            "1 check all",
            "1 check each agent",
            "1 measure /etc",
            "1  list",
            "1 List",
            "1 make",
            "1 stop",
            "1 delete",
            "1 delete ../../etc",
            &format!("1 make {ID} root"),
            &format!("1 delete {ID}/"),
            &format!("1 run {ID}"),
            &format!("1 start {ID}"),
            &format!("1 start {ID} 512 100 50"),
            &format!("1 start {ID} 512 100 50 7 8"),
            &format!("1 start {ID} 512 100 50 7 8 9 9"),
            &format!("1 start {ID} 512 100 50 7 8 0"),
            &format!("1 start {ID} 0 100 50 7 8 9"),
            &format!("1 start {ID} 512 -1 50 7 8 9"),
            &format!("1 start {ID} 512 100 +50 7 8 9"),
            &format!("1 start {ID} 512 100 max 7 8 9"),
            &format!("1 start {ID} 512 100 5000000000 7 8 9"),
            &format!("1 start {ID} 512 100 50 7 8 67108864"),
            "1 start ../../etc 512 100 50 7 8 9",
        ] {
            assert!(Request::parse(line, false).is_err(), "{line}");
        }
    }

    #[test]
    fn asks_whose_sandbox_it_is_where_accounts_stay() {
        let person = "1b1c2d3e-4f50-4a6b-8c7d-9e8f70615243";
        let line = format!("1 make {ID} {person}");
        for (line, kind) in [
            (line.clone(), Kind::Sandbox),
            (format!("{line} agent"), Kind::Agent),
        ] {
            let whose = Whose::new(Id::parse(person).unwrap(), kind);
            let expected = Request::Make(Id::parse(ID).unwrap(), Some(whose));
            assert_eq!(Request::parse(&line, true), Ok(expected));
            assert!(Request::parse(&line, false).is_err());
        }
        for line in [
            &format!("1 make {ID}"),
            &format!("1 make {ID} "),
            &format!("1 make {ID} riley"),
            &format!("1 make {ID} {person} {person}"),
            &format!("1 make {ID} {person} sandbox"),
            &format!("1 make {ID} {person} agent agent"),
            &format!("1 make {ID} agent"),
        ] {
            assert!(Request::parse(line, true).is_err(), "{line}");
        }
    }

    #[test]
    fn the_longest_request_fits() {
        let (most, file) = (u32::MAX, MOST_UPLOAD / 3);
        let line = format!("1 start {ID} {most} {most} {most} {file} {file} {file}");
        assert_eq!(line.len(), 104);
        assert!(Request::parse(&line, false).is_ok());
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
            // macOS has less room for what nobody reads, so this waits there until the program leaves.
            let sends = thread::spawn(move || {
                let _ = worker.write_all(&sent);
                (!ends).then_some(worker)
            });
            let line = read_line(&program, Duration::from_millis(200));
            drop(program);
            sends.join().unwrap();
            line
        };
        assert_eq!(read(b"1 list\nmore".into(), false), Ok("1 list".into()));
        assert_eq!(read(b"1 list\n".into(), true), Ok("1 list".into()));
        assert_eq!(
            read(vec![b'x'; 1 << 16], false),
            read(vec![b'x'; 129], false)
        );
        let problem = |sent: &[u8], ends| read(sent.into(), ends).unwrap_err();
        assert_eq!(problem(&[b'x'; 129], false), "The request is too long.");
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
