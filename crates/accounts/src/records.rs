//! What this program made. It touches no account, process or folder without a record of it.

use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, ErrorKind, Write},
    ops::RangeInclusive,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant},
};

use nix::{
    errno::Errno,
    fcntl::{Flock, FlockArg},
    unistd::geteuid,
};

use crate::{
    ranges::Ranges,
    request::{Id, Whose},
    settings::is_plain,
};

/// The numbers of our accounts. People get up to 60000, and containers with numbers of their own
/// start at 100000.
pub const NUMBERS: RangeInclusive<u32> = 70000..=99998;
/// Nobody may have this one, because the signal that ends a sandbox reaches it too. See `programs`.
pub const NOBODYS_NUMBER: u32 = 99999;
/// Before the number of an account that has no sandbox now, in the name of its record.
const KEPT: &str = "account-";
/// The next number that no account had yet.
const NEXT: &str = "next";
const NUMBERS_LOCK: &str = "numbers.lock";
/// How long another request for the same sandbox may take.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    /// Its account or folders may be missing. It can only be deleted.
    Making,
    Ready,
    /// Some of it may be gone already.
    Deleting,
    /// Nothing of its sandbox is left, and another one of the same person can get the account.
    Empty,
    /// Something stayed in it that we don't know, so nobody gets it any more.
    Spent,
}

impl Stage {
    const ALL: [Self; 5] = [
        Self::Making,
        Self::Ready,
        Self::Deleting,
        Self::Empty,
        Self::Spent,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Making => "making",
            Self::Ready => "ready",
            Self::Deleting => "deleting",
            Self::Empty => "empty",
            Self::Spent => "spent",
        }
    }

    /// Whether everything of its sandbox is gone, apart from the record that says whose it was.
    pub fn is_emptied(self) -> bool {
        matches!(self, Self::Empty | Self::Spent)
    }

    /// What the worker hears. A sandbox has the other two only if something stopped us in between, and
    /// can then only be deleted.
    pub fn name_for_worker(self) -> &'static str {
        if self.is_emptied() {
            Self::Deleting.name()
        } else {
            self.name()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    /// Of the account and its group.
    pub number: u32,
    pub stage: Stage,
    /// Where the sandbox's own folder is. The settings may say something else by now.
    pub parent: PathBuf,
    /// Who may use the account, where accounts stay. Never changes.
    pub whose: Option<Whose>,
}

impl Record {
    /// The sandbox's own one.
    pub fn folder(&self) -> PathBuf {
        self.parent.join(self.number.to_string())
    }

    fn parse(text: &str) -> Option<Self> {
        let mut words = text.strip_suffix('\n')?.split(' ');
        let number = words.next()?.parse().ok()?;
        let stage = words.next()?;
        let stage = Stage::ALL.into_iter().find(|one| one.name() == stage)?;
        let parent = words.next().filter(|parent| is_plain(parent))?;
        let whose = match &words.collect::<Vec<_>>()[..] {
            [] => None,
            words => Some(Whose::parse(words)?),
        };
        let is_complete = whose.is_some() || !stage.is_emptied();
        if !is_complete || !NUMBERS.contains(&number) {
            return None;
        }
        Some(Self {
            number,
            stage,
            parent: parent.into(),
            whose,
        })
    }
}

/// A folder that only root can open. A file for each sandbox is named after its ID, and one for each
/// account without a sandbox after its number. An account never has both, because its file only gets
/// another name.
pub struct Records(PathBuf);

impl Records {
    pub fn open(folder: &Path) -> Result<Self, String> {
        let problem = |error: io::Error| format!("Can't open {}: {error}.", folder.display());
        match DirBuilder::new().mode(0o700).create(folder) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(problem(error)),
        }
        let about = fs::symlink_metadata(folder).map_err(problem)?;
        let is_ours = about.uid() == geteuid().as_raw() && about.mode() & 0o077 == 0;
        if !about.is_dir() || !is_ours {
            let folder = folder.display();
            return Err(format!(
                "{folder} has to be a folder that only root can open."
            ));
        }
        // Until a number was used up, a power cut could still take the folder itself. Then an
        // account would be there without a record.
        if !folder.join(NEXT).exists() {
            let parent = folder.parent().unwrap_or(folder);
            let saved = File::open(parent).and_then(|parent| parent.sync_all());
            saved.map_err(problem)?;
        }
        Ok(Self(folder.into()))
    }

    pub fn all(&self) -> Result<Vec<(Id, Record)>, String> {
        let entries = fs::read_dir(&self.0).map_err(|error| self.problem("records", &error))?;
        let mut all = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| self.problem("records", &error))?;
            let id = entry
                .file_name()
                .to_str()
                .and_then(|name| Id::parse(name).ok());
            let Some(id) = id else {
                continue;
            };
            // It may have been deleted since.
            if let Some(record) = self.get(&id)? {
                all.push((id, record));
            }
        }
        Ok(all)
    }

    /// Leaves out the accounts without a sandbox that an administrator has removed, so that they don't count
    /// any more. Their numbers aren't given out again.
    pub fn forget_removed(
        &self,
        is_there: impl Fn(u32) -> Result<bool, String>,
    ) -> Result<(), String> {
        let _lock = self.lock_file(NUMBERS_LOCK)?;
        for record in self.kept()? {
            if !is_there(record.number)? {
                self.use_up(record.number)?;
                let name = format!("{KEPT}{}", record.number);
                fs::remove_file(self.0.join(&name))
                    .and_then(|()| self.save_names())
                    .map_err(|error| self.problem(&name, &error))?;
            }
        }
        Ok(())
    }

    /// Usually it's used up already, but the file that says so could be gone.
    fn use_up(&self, number: u32) -> Result<(), String> {
        let next = self.read(NEXT)?;
        let next = next.and_then(|text| text.trim().parse::<u32>().ok());
        if next.is_none_or(|next| next <= number) {
            self.replace(NEXT, &format!("{}\n", number + 1))?;
        }
        Ok(())
    }

    /// All of them, with those without a sandbox, and how many of these nobody may use again.
    pub fn count(&self) -> Result<(usize, usize), String> {
        let _lock = self.lock_file(NUMBERS_LOCK)?;
        let kept = self.kept()?;
        Ok((self.all()?.len() + kept.len(), spent(&kept)))
    }

    /// Those without a sandbox. Only looks while it has the lock for numbers.
    fn kept(&self) -> Result<Vec<Record>, String> {
        let entries = fs::read_dir(&self.0).map_err(|error| self.problem("records", &error))?;
        let mut all = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| self.problem("records", &error))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(number) = name.strip_prefix(KEPT) else {
                continue;
            };
            let record = Record::parse(&self.read(&name)?.unwrap_or_default());
            let record = record
                .filter(|record| record.stage.is_emptied() && record.number.to_string() == number);
            let damaged = || format!("The record {} is damaged.", self.0.join(&name).display());
            all.push(record.ok_or_else(damaged)?);
        }
        Ok(all)
    }

    /// The last step of deleting where accounts stay. The record says that it's emptied, and goes on
    /// without the sandbox.
    pub fn keep(&self, id: &Id, record: &Record) -> Result<(), String> {
        let _lock = self.lock_file(NUMBERS_LOCK)?;
        self.write(id, record)?;
        self.rename(&id.to_string(), &format!("{KEPT}{}", record.number))
    }

    /// Gives a new sandbox an account that an earlier one of the same person and kind had. Returns nothing
    /// if there is none.
    pub fn reuse(&self, id: &Id, whose: &Whose) -> Result<Option<Record>, String> {
        let _lock = self.lock_file(NUMBERS_LOCK)?;
        let fits = |one: &Record| one.stage == Stage::Empty && one.whose.as_ref() == Some(whose);
        let all = self.kept()?.into_iter().filter(fits);
        let Some(mut record) = all.min_by_key(|record| record.number) else {
            return Ok(None);
        };
        // If something stops us in between, the sandbox has an emptied account, which can be deleted.
        self.rename(&format!("{KEPT}{}", record.number), &id.to_string())?;
        record.stage = Stage::Making;
        self.write(id, &record)?;
        Ok(Some(record))
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        fs::rename(self.0.join(from), self.0.join(to))
            .and_then(|()| self.save_names())
            .map_err(|error| self.problem(from, &error))
    }

    pub fn get(&self, id: &Id) -> Result<Option<Record>, String> {
        let name = id.to_string();
        let Some(text) = self.read(&name)? else {
            return Ok(None);
        };
        let record = Record::parse(&text);
        let damaged = || format!("The record {} is damaged.", self.0.join(name).display());
        record.map(Some).ok_or_else(damaged)
    }

    pub fn write(&self, id: &Id, record: &Record) -> Result<(), String> {
        let (number, stage) = (record.number, record.stage.name());
        let whose = record.whose.iter().map(|whose| format!(" {whose}"));
        let whose: String = whose.collect();
        let text = format!("{number} {stage} {}{whose}\n", record.parent.display());
        self.replace(&id.to_string(), &text)
    }

    /// The very last step of deleting.
    pub fn remove(&self, id: &Id) -> Result<(), String> {
        let name = id.to_string();
        fs::remove_file(self.0.join(&name))
            .and_then(|()| self.save_names())
            .map_err(|error| self.problem(&name, &error))
    }

    /// Records a new sandbox with a number that nobody ever had, and that nobody's containers may
    /// use. `is_taken` says whether something else on this computer has one.
    pub fn add(
        &self,
        id: &Id,
        whose: Option<&Whose>,
        parent: &Path,
        most: usize,
        ranges: &Ranges,
        is_taken: impl Fn(u32) -> Result<bool, String>,
    ) -> Result<Record, String> {
        let _lock = self.lock_file(NUMBERS_LOCK)?;
        let (all, kept) = (self.all()?, self.kept()?);
        if all.len() + kept.len() >= most && !kept.is_empty() {
            let spent = spent(&kept);
            return Err(format!(
                "This host already has {most} accounts for sandboxes, as many as its administrator \
                 allows. Empty ones that only the people who had them before can use again: {}. Used-up \
                 ones that nobody can use again: {spent}. An administrator can remove accounts on the host \
                 itself, or allow more.",
                kept.len() - spent
            ));
        }
        if all.len() >= most {
            return Err(format!(
                "This host already has {most} sandboxes directly on it, as many as its \
                 administrator allows."
            ));
        }
        let next = match self.read(NEXT)? {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| format!("The file {} is damaged.", self.0.join(NEXT).display()))?,
            None => *NUMBERS.start(),
        };
        let all = all.iter().map(|(_, record)| record).chain(&kept);
        let used = all.map(|record| record.number + 1).max();
        let (mut number, mut any_covered) = (next.max(used.unwrap_or(0)), false);
        loop {
            if !NUMBERS.contains(&number) {
                return Err(if any_covered {
                    "Other people's containers may use every number that is left for accounts, \
                     from 70000 to 99998. Change their ranges in /etc/subuid and /etc/subgid."
                } else {
                    "This host has used up all numbers for accounts."
                }
                .into());
            }
            if ranges.cover(number) {
                any_covered = true;
            } else if !is_taken(number)? {
                break;
            }
            number += 1;
        }
        // Before anything has this number, so that it's never given out twice.
        self.replace(NEXT, &format!("{}\n", number + 1))?;
        let record = Record {
            number,
            stage: Stage::Making,
            parent: parent.into(),
            whose: whose.cloned(),
        };
        self.write(id, &record)?;
        Ok(record)
    }

    /// Waits for other requests about the same sandbox.
    pub fn lock(&self, id: &Id) -> Result<Locked<'_>, String> {
        Ok(Locked {
            _lock: self.lock_file(&lock_of(id))?,
            records: self,
            id: id.clone(),
        })
    }

    fn lock_file(&self, name: &str) -> Result<Flock<File>, String> {
        let late = Instant::now() + LONGEST_WAIT;
        let path = self.0.join(name);
        loop {
            let mut options = OpenOptions::new();
            let options = options.create(true).truncate(false).write(true).mode(0o600);
            let file = options.open(&path);
            let file = file.map_err(|error| self.problem(name, &error))?;
            match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
                // Whoever had it may have removed the file, and somebody else may have a new one.
                Ok(lock) if lock.metadata().is_ok_and(|about| about.nlink() > 0) => {
                    return Ok(lock);
                }
                Ok(_) | Err((_, Errno::EWOULDBLOCK | Errno::EINTR)) => {}
                Err((_, error)) => return Err(self.problem(name, &error.into())),
            }
            if Instant::now() >= late {
                return Err("Another request for the same sandbox still runs.".into());
            }
            sleep(Duration::from_millis(50));
        }
    }

    fn read(&self, name: &str) -> Result<Option<String>, String> {
        match fs::read_to_string(self.0.join(name)) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(self.problem(name, &error)),
        }
    }

    /// After a power cut, there is either the old text or the new one. Returns once it's on disk.
    fn replace(&self, name: &str, text: &str) -> Result<(), String> {
        let new = self.0.join(format!("{name}.new"));
        let write = || {
            let mut options = OpenOptions::new();
            let options = options.create(true).truncate(true).write(true).mode(0o600);
            let mut file = options.open(&new)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(&new, self.0.join(name))?;
            self.save_names()
        };
        write().map_err(|error| self.problem(name, &error))
    }

    fn save_names(&self) -> io::Result<()> {
        File::open(&self.0)?.sync_all()
    }

    fn problem(&self, name: &str, error: &io::Error) -> String {
        format!("Problem with {} in {}: {error}.", name, self.0.display())
    }
}

fn spent(kept: &[Record]) -> usize {
    let is_spent = |record: &&Record| record.stage == Stage::Spent;
    kept.iter().filter(is_spent).count()
}

fn lock_of(id: &Id) -> String {
    format!("{id}.lock")
}

/// Nobody else works on this sandbox as long as this exists.
pub struct Locked<'a> {
    _lock: Flock<File>,
    records: &'a Records,
    id: Id,
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        let folder = &self.records.0;
        // Nobody will ask for it any more. What a power cut left half written goes as well.
        if !folder.join(self.id.to_string()).exists() {
            let _ = fs::remove_file(folder.join(format!("{}.new", self.id)));
            let _ = fs::remove_file(folder.join(lock_of(&self.id)));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt, sync::Mutex, thread};

    use tempfile::TempDir;

    use super::*;
    use crate::request::Kind;

    fn records() -> (TempDir, Records) {
        let folder = tempfile::tempdir().unwrap();
        let records = Records::open(&folder.path().join("records")).unwrap();
        (folder, records)
    }

    fn id(number: u32) -> Id {
        Id::parse(&format!("0b1c2d3e-4f50-4a6b-8c7d-9e8f{number:08}")).unwrap()
    }

    fn none() -> Ranges {
        Ranges(Vec::new())
    }

    fn add(records: &Records, one: u32) -> Result<u32, String> {
        let record = records.add(&id(one), None, Path::new("/a"), 5, &none(), |_| Ok(false));
        record.map(|record| record.number)
    }

    #[test]
    fn a_number_is_never_used_twice() {
        let (_folder, records) = records();
        assert_eq!(add(&records, 1), Ok(70000));
        assert_eq!(add(&records, 2), Ok(70001));
        records.remove(&id(2)).unwrap();
        assert_eq!(add(&records, 3), Ok(70002));

        let is_taken = |number| Ok(number < 70005);
        let record = records.add(&id(4), None, Path::new("/a"), 5, &none(), is_taken);
        let record = record.unwrap();
        assert_eq!(record.number, 70005);
        // Not even if the file with the next one is gone.
        fs::remove_file(records.0.join(NEXT)).unwrap();
        assert_eq!(add(&records, 5), Ok(70006));

        // Or damaged.
        fs::write(records.0.join(NEXT), "").unwrap();
        assert!(add(&records, 6).is_err());
        fs::write(records.0.join(NEXT), "99999\n").unwrap();
        assert!(add(&records, 6).unwrap_err().contains("used up"));
        fs::write(records.0.join(NEXT), "0\n").unwrap();
        assert_eq!(add(&records, 6), Ok(70007));
        assert!(add(&records, 7).unwrap_err().contains("already has 5"));
        assert_eq!(records.get(&id(7)), Ok(None));
    }

    /// Such a range may go away again, so looking for a number doesn't use any up.
    #[test]
    fn numbers_for_containers_are_only_left_out() {
        let (_folder, records) = records();
        let add = |one, range: std::ops::Range<u64>| {
            let ranges = Ranges(vec![range]);
            let record = records.add(&id(one), None, Path::new("/a"), 5, &ranges, |_| Ok(false));
            record.map(|record| record.number)
        };
        let problem = add(1, 65536..131_072).unwrap_err();
        assert!(problem.contains("Other people's containers"), "{problem}");
        assert_eq!(records.all(), Ok(Vec::new()));
        assert_eq!(add(1, 60000..70000), Ok(70000));
        assert_eq!(add(2, 70001..70010), Ok(70010));
        assert!(
            add(3, 70011..100_000)
                .unwrap_err()
                .contains("Other people's containers")
        );
        assert_eq!(add(3, 0..0), Ok(70011));
    }

    #[test]
    fn damaged_records_are_never_guessed() {
        let (_folder, records) = records();
        add(&records, 1).unwrap();
        let path = records.0.join(id(1).to_string());
        let good = fs::read_to_string(&path).unwrap();
        assert_eq!(good, "70000 making /a\n");
        for bad in [
            "",
            "70000 making /a",
            "0 ready /a\n",
            "1000 ready /a\n",
            "99999 ready /a\n",
            "100000 ready /a\n",
            "70000 gone /a\n",
            "70000 ready\n",
            "70000 ready /\n",
            "70000 ready /a/..\n",
            "70000 ready /a b\n",
            // Nobody could say whose it was.
            "70000 empty /a\n",
            "70000 spent /a\n",
        ] {
            fs::write(&path, bad).unwrap();
            assert!(records.get(&id(1)).is_err(), "{bad}");
            assert!(records.all().is_err(), "{bad}");
        }
    }

    const ALEX: u32 = 101;
    const RILEY: u32 = 102;

    /// Makes a sandbox for a person as the program does where accounts stay. Returns the number.
    fn make_for(records: &Records, one: u32, person: u32) -> Result<u32, String> {
        make(records, one, &sandbox_of(person))
    }

    fn sandbox_of(person: u32) -> Whose {
        Whose::new(id(person), Kind::Sandbox)
    }

    fn make(records: &Records, one: u32, whose: &Whose) -> Result<u32, String> {
        let one = id(one);
        if let Some(record) = records.reuse(&one, whose)? {
            assert_eq!(
                (record.stage, records.get(&one)?),
                (Stage::Making, Some(record.clone()))
            );
            return Ok(record.number);
        }
        let (parent, ranges) = (Path::new("/a"), none());
        let record = records.add(&one, Some(whose), parent, 3, &ranges, |_| Ok(false))?;
        Ok(record.number)
    }

    fn keep(records: &Records, one: u32, stage: Stage) {
        let mut record = records.get(&id(one)).unwrap().unwrap();
        record.stage = stage;
        records.keep(&id(one), &record).unwrap();
        assert_eq!(records.get(&id(one)), Ok(None));
    }

    #[test]
    fn an_account_that_stays_is_only_used_again_for_its_person() {
        let (_folder, records) = records();
        assert_eq!(make_for(&records, 1, ALEX), Ok(70000));
        // While it has a sandbox, not even another one of the same person gets it.
        assert_eq!(make_for(&records, 2, ALEX), Ok(70001));
        keep(&records, 1, Stage::Empty);
        assert_eq!(records.all().unwrap().len(), 1);
        assert_eq!(make_for(&records, 3, RILEY), Ok(70002));
        assert_eq!(make_for(&records, 4, ALEX), Ok(70000));
        assert_eq!(
            records.get(&id(4)).unwrap().unwrap().whose,
            Some(sandbox_of(ALEX))
        );

        // Somebody else stays shut out, also after many sandboxes.
        for one in 5..8 {
            keep(&records, one - 1, Stage::Empty);
            assert_eq!(records.reuse(&id(one), &sandbox_of(RILEY)), Ok(None));
            assert_eq!(make_for(&records, one, ALEX), Ok(70000));
        }
    }

    /// Something of a sandbox could be left where nobody can look, and a daemon has its person's keys.
    #[test]
    fn a_daemon_and_a_sandbox_never_get_the_same_account() {
        let (_folder, records) = records();
        let agent = Whose::new(id(ALEX), Kind::Agent);
        assert_eq!(make_for(&records, 1, ALEX), Ok(70000));
        keep(&records, 1, Stage::Empty);
        assert_eq!(make(&records, 2, &agent), Ok(70001));
        keep(&records, 2, Stage::Empty);
        let kept = fs::read_to_string(records.0.join("account-70001")).unwrap();
        assert_eq!(kept, format!("70001 empty /a {} agent\n", id(ALEX)));
        assert_eq!(make_for(&records, 3, ALEX), Ok(70000));
        assert_eq!(records.reuse(&id(4), &sandbox_of(ALEX)), Ok(None));
        let others = Whose::new(id(RILEY), Kind::Agent);
        assert_eq!(records.reuse(&id(4), &others), Ok(None));
        assert_eq!(make(&records, 4, &agent), Ok(70001));
        assert_eq!(records.get(&id(4)).unwrap().unwrap().whose, Some(agent));
    }

    #[test]
    fn an_account_with_something_unknown_is_never_used_again() {
        let (_folder, records) = records();
        assert_eq!(make_for(&records, 1, ALEX), Ok(70000));
        keep(&records, 1, Stage::Spent);
        assert_eq!(make_for(&records, 2, ALEX), Ok(70001));
    }

    #[test]
    fn empty_accounts_count_too() {
        let (_folder, records) = records();
        for (one, stage) in [(1, Stage::Empty), (2, Stage::Spent), (3, Stage::Empty)] {
            make_for(&records, one, ALEX + one).unwrap();
            keep(&records, one, stage);
        }
        let problem = make_for(&records, 4, RILEY + 9).unwrap_err();
        assert!(problem.contains("already has 3 accounts"), "{problem}");
        for part in ["can use again: 2.", "nobody can use again: 1."] {
            assert!(problem.contains(part), "{problem}");
        }
        assert_eq!(records.count(), Ok((3, 1)));
        // Their own people don't need new ones.
        assert_eq!(make_for(&records, 4, ALEX + 1), Ok(70000));
        // Their numbers stay theirs, also if the file with the next one is gone.
        fs::remove_file(records.0.join(NEXT)).unwrap();
        let record = records.add(&id(5), None, Path::new("/a"), 9, &none(), |_| Ok(false));
        assert_eq!(record.unwrap().number, 70003);
    }

    #[test]
    fn an_account_that_somebody_removed_makes_room() {
        let (_folder, records) = records();
        for one in 1..=3 {
            make_for(&records, one, ALEX).unwrap();
        }
        keep(&records, 1, Stage::Spent);
        keep(&records, 3, Stage::Spent);
        // If nobody can tell, everything stays.
        assert!(records.forget_removed(|_| Err("no answer".into())).is_err());
        records.forget_removed(|_| Ok(true)).unwrap();
        assert_eq!(records.count(), Ok((3, 2)));
        assert!(make_for(&records, 4, ALEX).is_err());
        // One with a sandbox is never forgotten.
        fs::remove_file(records.0.join(NEXT)).unwrap();
        records
            .forget_removed(|number| Ok(number == 70000))
            .unwrap();
        assert_eq!(records.count(), Ok((2, 1)));
        assert_eq!(make_for(&records, 4, ALEX), Ok(70003));
    }

    /// As if the power went between two steps.
    #[test]
    fn an_account_is_in_one_place_at_any_time() {
        let (_folder, records) = records();
        make_for(&records, 1, ALEX).unwrap();
        let mut record = records.get(&id(1)).unwrap().unwrap();
        record.stage = Stage::Empty;
        // Emptied, but still under the name of its sandbox. So the sandbox can be deleted again.
        records.write(&id(1), &record).unwrap();
        assert_eq!(records.kept(), Ok(Vec::new()));
        assert_eq!(records.reuse(&id(2), &sandbox_of(ALEX)), Ok(None));
        assert_eq!(record.stage.name_for_worker(), "deleting");
        records.keep(&id(1), &record).unwrap();
        assert_eq!(records.all(), Ok(Vec::new()));
        assert_eq!(records.kept(), Ok(vec![record]));
    }

    #[test]
    fn damaged_records_of_empty_accounts_are_never_guessed() {
        let (_folder, records) = records();
        make_for(&records, 1, ALEX).unwrap();
        keep(&records, 1, Stage::Empty);
        let path = records.0.join("account-70000");
        let good = fs::read_to_string(&path).unwrap();
        assert_eq!(good, format!("70000 empty /a {}\n", id(ALEX)));
        for (from, to) in [
            ("70000", "70001"),
            ("empty", "ready"),
            (" /a", ""),
            ("0b1c", "0B1C"),
            ("\n", ""),
            ("\n", " x\n"),
        ] {
            fs::write(&path, good.replacen(from, to, 1)).unwrap();
            assert!(
                records.reuse(&id(2), &sandbox_of(ALEX)).is_err(),
                "{from} {to}"
            );
            assert!(make_for(&records, 2, RILEY).is_err(), "{from} {to}");
        }
    }

    #[test]
    fn requests_for_one_sandbox_wait_for_each_other() {
        let (_folder, records) = records();
        let at_work = Mutex::new(());
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..20 {
                        let lock = records.lock(&id(1)).unwrap();
                        let alone = at_work.try_lock().expect("two at once");
                        sleep(Duration::from_millis(1));
                        drop(alone);
                        drop(lock);
                    }
                });
            }
        });
        // Without a record, nothing stays.
        assert_eq!(fs::read_dir(&records.0).unwrap().count(), 0);
    }

    #[test]
    fn only_root_can_open_them() {
        let (_folder, records) = records();
        for mode in [0o750, 0o705, 0o770] {
            fs::set_permissions(&records.0, Permissions::from_mode(mode)).unwrap();
            assert!(Records::open(&records.0).is_err(), "{mode:o}");
        }
    }
}
