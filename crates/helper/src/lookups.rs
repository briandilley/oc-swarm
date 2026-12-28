//! Names in a sandbox without a network of its own. Each gets an address that only means something
//! here, and the worker gets the name once a program connects to that. Before, the worker only says
//! whether an approved name exists. Nobody is asked about others, because already a question could
//! carry data out.

use std::{
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    net::Ipv4Addr,
    ops::Range,
    time::{Duration, Instant},
};

/// 198.18.0.0/15, which is for tests between networks, so nothing on the internet has one of them.
const ADDRESSES: Range<u32> = 0xc612_0000..0xc614_0000;
/// How many names are remembered. After that, those that weren't used for longest go first.
const MOST_NAMES: usize = 8192;
/// How long programs may keep an answer, in seconds.
const VALID: u32 = 60;
/// The most that the name system allows.
const LONGEST_NAME: usize = 253;

const HEAD: usize = 12;
const ADDRESS: [u8; 4] = [0, 1, 0, 1];
const NO_ERROR: u8 = 0;
const NO_SUCH_NAME: u8 = 3;

pub struct Names {
    by_name: HashMap<String, u32>,
    by_address: HashMap<u32, Known>,
    next: u32,
    /// Counts every use.
    now: u64,
}

struct Known {
    name: String,
    used: u64,
    /// When the worker last said that it exists.
    exists: Option<Instant>,
}

/// An answer, unless the name turns out not to exist.
#[derive(Debug, PartialEq)]
pub struct Answer {
    pub packet: Vec<u8>,
    /// What the worker has to be asked about first.
    pub unsure: Option<String>,
    /// Where the question ends.
    end: usize,
}

impl Answer {
    pub fn no_such_name(mut self) -> Vec<u8> {
        self.packet.truncate(self.end);
        self.packet[3] = 0b1000_0000 | NO_SUCH_NAME;
        self.packet[7] = 0;
        self.packet
    }
}

impl Names {
    /// Starts anywhere, so that an address from before a restart hardly ever means another name.
    pub fn new() -> Self {
        let any = RandomState::new().hash_one(0) as u32;
        Self {
            by_name: HashMap::new(),
            by_address: HashMap::new(),
            next: any % ADDRESSES.len() as u32,
            now: 0,
        }
    }

    /// Answers a question in the way that name servers do. Returns nothing if it isn't one.
    pub fn answer(&mut self, question: &[u8]) -> Option<Answer> {
        let head = question.first_chunk::<HEAD>()?;
        // An answer, or something else than an ordinary question, or not exactly one.
        if head[2] & 0b1111_1000 != 0 || head[4..6] != [0, 1] {
            return None;
        }
        let (name, length) = read_name(&question[HEAD..])?;
        let end = HEAD + length + ADDRESS.len();
        let kind = question.get(HEAD + length..end)?;
        let mut answer = question[..end].to_vec();
        answer[6..HEAD].fill(0);
        // With what was asked for: that others may be asked too.
        answer[2] |= 0b1000_0000;
        let result = if name.is_some() {
            NO_ERROR
        } else {
            NO_SUCH_NAME
        };
        answer[3] = 0b1000_0000 | result;
        let unsure = name.clone().filter(|name| !self.surely_exists(name));
        // Anything else than such an address has an empty answer. So programs don't try IPv6.
        if let Some(name) = name.filter(|_| kind == ADDRESS) {
            answer[7] = 1;
            // Points to the name in the question.
            answer.extend([0xc0, HEAD as u8]);
            answer.extend(ADDRESS);
            answer.extend(VALID.to_be_bytes());
            answer.extend([0, 4]);
            answer.extend(self.address(name).octets());
        }
        Some(Answer {
            packet: answer,
            unsure,
            end,
        })
    }

    fn surely_exists(&self, name: &str) -> bool {
        let known = self.by_name.get(name);
        let known = known.and_then(|address| self.by_address.get(address)?.exists);
        known.is_some_and(|since| since.elapsed() < Duration::from_secs(VALID.into()))
    }

    /// The worker doesn't have to be asked again for a while.
    pub fn exists(&mut self, name: &str) {
        if let Some(address) = self.by_name.get(name)
            && let Some(known) = self.by_address.get_mut(address)
        {
            known.exists = Some(Instant::now());
        }
    }

    fn address(&mut self, name: String) -> Ipv4Addr {
        self.now += 1;
        if let Some(&address) = self.by_name.get(&name) {
            if let Some(known) = self.by_address.get_mut(&address) {
                known.used = self.now;
            }
            return address.into();
        }
        if self.by_name.len() >= MOST_NAMES {
            self.forget_half();
        }
        // There are far more addresses than names, so the next free one was free for long.
        let address = loop {
            let address = ADDRESSES.start + self.next;
            self.next = (self.next + 1) % ADDRESSES.len() as u32;
            if !self.by_address.contains_key(&address) {
                break address;
            }
        };
        self.by_name.insert(name.clone(), address);
        let used = self.now;
        let known = Known {
            name,
            used,
            exists: None,
        };
        self.by_address.insert(address, known);
        address.into()
    }

    fn forget_half(&mut self) {
        let mut times: Vec<_> = self.by_address.values().map(|known| known.used).collect();
        let middle = times.len() / 2;
        let (_, &mut middle, _) = times.select_nth_unstable(middle);
        self.by_address.retain(|_, known| known.used >= middle);
        let left = &self.by_address;
        self.by_name.retain(|_, address| left.contains_key(address));
    }

    /// Which name a program means with an address. An error if that was one of ours, but not any
    /// more, and nothing for an address that never was.
    pub fn name(&mut self, address: Ipv4Addr) -> Result<Option<String>, Forgotten> {
        if !ADDRESSES.contains(&address.to_bits()) {
            return Ok(None);
        }
        self.now += 1;
        let known = self.by_address.get_mut(&address.to_bits());
        let known = known.ok_or(Forgotten)?;
        known.used = self.now;
        Ok(Some(known.name.clone()))
    }
}

#[derive(Debug, PartialEq)]
pub struct Forgotten;

/// Returns the name, unless no computer can be called that, and how many bytes it takes there.
fn read_name(from: &[u8]) -> Option<(Option<String>, usize)> {
    let (mut name, mut at, mut usable) = (String::new(), 0, true);
    loop {
        let length = usize::from(*from.get(at)?);
        at += 1;
        if length == 0 {
            break;
        }
        // Questions don't point elsewhere.
        if length > 63 {
            return None;
        }
        let part = from.get(at..at + length)?;
        at += length;
        usable &= part
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if !name.is_empty() {
            name.push('.');
        }
        name.extend(
            part.iter()
                .map(|&byte| char::from(byte.to_ascii_lowercase())),
        );
    }
    usable &= !name.is_empty() && name.len() <= LONGEST_NAME;
    Some((usable.then_some(name), at))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEWER_ADDRESS: u8 = 28;

    fn question(name: &str, kind: u8) -> Vec<u8> {
        let mut question = vec![7, 9, 1, 0, 0, 1, 0, 0, 0, 0, 0, 1];
        for part in name.split('.') {
            question.push(part.len() as u8);
            question.extend(part.as_bytes());
        }
        question.extend([0, 0, kind, 0, 1]);
        // What many programs add, which says how long an answer may be.
        question.extend([0, 0, 41, 4, 0, 0, 0, 0, 0, 0, 0]);
        question
    }

    fn ask(names: &mut Names, name: &str) -> Ipv4Addr {
        let answer = names.answer(&question(name, 1)).unwrap().packet;
        assert_eq!((answer[3] & 15, answer[7]), (NO_ERROR, 1), "{name}");
        Ipv4Addr::from(*answer.last_chunk::<4>().unwrap())
    }

    #[test]
    fn each_name_has_an_address_of_its_own() {
        let mut names = Names::new();
        let shop = ask(&mut names, "shop.example.com");
        let other = ask(&mut names, "example.com");
        assert_ne!(shop, other);
        assert_eq!(ask(&mut names, "Shop.EXAMPLE.com"), shop);
        assert_eq!(names.name(shop), Ok(Some("shop.example.com".into())));
        assert_eq!(names.name(other), Ok(Some("example.com".into())));
        // Programs may also have an address from elsewhere, or from before.
        assert_eq!(names.name(Ipv4Addr::new(192, 168, 1, 1)), Ok(None));
        let next = Ipv4Addr::from(ADDRESSES.start + names.next);
        assert_eq!(names.name(next), Err(Forgotten));
    }

    #[test]
    fn answers_fit_their_questions() {
        let mut names = Names::new();
        let asked = question("shop.example.com", 1);
        let answer = names.answer(&asked).unwrap().packet;
        // The same number and question, one answer, and nothing about what was added.
        assert_eq!(answer[..2], asked[..2]);
        assert_eq!(answer[2..HEAD], [0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
        let end = asked.len() - 11;
        assert_eq!(answer[HEAD..end], asked[HEAD..end]);
        assert_eq!(answer.len(), end + 16);

        let newer = names.answer(&question("shop.example.com", NEWER_ADDRESS));
        let newer = newer.unwrap().packet;
        assert_eq!(newer[2..HEAD], [0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0]);
        for unusable in ["a b.test", "a\0.test", "ä.test", &["a"; 200].join(".")] {
            let answer = names.answer(&question(unusable, 1)).unwrap();
            assert_eq!(answer.unsure, None);
            let answer = answer.packet;
            assert_eq!((answer[3] & 15, answer[7]), (NO_SUCH_NAME, 0));
        }
    }

    #[test]
    fn the_worker_says_whether_a_name_exists() {
        let mut names = Names::new();
        let asked = question("shop.example.com", 1);
        let answer = names.answer(&asked).unwrap();
        assert_eq!(answer.unsure.as_deref(), Some("shop.example.com"));
        let missing = answer.no_such_name();
        assert_eq!(missing[2..HEAD], [0x81, 0x83, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(missing[HEAD..], asked[HEAD..asked.len() - 11]);

        // Once is enough for both kinds of address, and nothing for other names.
        names.exists("shop.example.com");
        names.exists("never.asked.test");
        for kind in [1, NEWER_ADDRESS] {
            let answer = names.answer(&question("shop.example.com", kind));
            assert_eq!(answer.unwrap().unsure, None);
        }
        assert!(
            names
                .answer(&question("example.com", 1))
                .unwrap()
                .unsure
                .is_some()
        );
    }

    #[test]
    fn nonsense_has_no_answer() {
        let mut names = Names::new();
        let good = question("example.com", 1);
        for length in 0..good.len() - 11 {
            assert_eq!(names.answer(&good[..length]), None, "{length}");
        }
        let changed = |at: usize, byte| {
            let mut bad = good.clone();
            bad[at] = byte;
            bad
        };
        // An answer, two questions, and a name that points elsewhere.
        for bad in [changed(2, 0x81), changed(5, 2), changed(HEAD, 0xc0)] {
            assert_eq!(names.answer(&bad), None);
        }
    }

    #[test]
    fn what_is_in_use_stays_and_memory_has_an_end() {
        let mut names = Names::new();
        let used = ask(&mut names, "used.test");
        let unused = ask(&mut names, "unused.test");
        // More than there are addresses, so all were taken at least once.
        for number in 0..ADDRESSES.len() + 10 {
            ask(&mut names, &format!("{number}.test"));
            if number % 1000 == 0 {
                assert_eq!(names.name(used), Ok(Some("used.test".into())), "{number}");
            }
            assert!(names.by_name.len() <= MOST_NAMES);
            assert_eq!(names.by_name.len(), names.by_address.len());
        }
        assert_ne!(names.name(unused), Ok(Some("unused.test".into())));
    }
}
