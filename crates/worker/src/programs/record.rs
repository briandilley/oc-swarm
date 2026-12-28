//! Which of the server's programs each agent daemon here runs. A program can change OpenCode's
//! database, and another one may not be able to read it after that. So nobody may ever have to
//! guess this, not even after a power cut, or once the server came from an older backup.

use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use super::{Sum, hex};

const FILE: &str = "agent-daemons.json";

pub struct Record {
    folder: PathBuf,
    /// Daemons that aren't in here run what came with the worker, and nothing went wrong.
    daemons: Mutex<Daemons>,
    /// Held while this is written, which can take long. Nobody who only reads waits for that.
    saving: Mutex<()>,
}

type Daemons = BTreeMap<String, Daemon>;

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Daemon {
    /// What it runs, or ran last. Missing if that came with the worker.
    #[serde(default, with = "text")]
    pub runs: Option<Sum>,
    /// The last change that didn't work.
    #[serde(default)]
    pub failed: Option<Failed>,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    /// Always filled in, also for the one that came with the worker.
    #[serde(with = "text")]
    pub program: Option<Sum>,
    /// For administrators.
    pub problem: String,
    /// The number of the server's wish that this answers.
    pub asked: i64,
}

impl Record {
    pub fn load(folder: &Path) -> anyhow::Result<Self> {
        let path = folder.join(FILE);
        let daemons = match fs::read(&path) {
            Ok(saved) => serde_json::from_slice(&saved).with_context(|| {
                format!(
                    "{} is damaged. It says which OpenCode each person's agents here run. If there is \
                     no backup of it, remove it. They then start with the one that came with this \
                     worker, which may not be able to go on with their sessions",
                    path.display()
                )
            })?,
            Err(error) if error.kind() == ErrorKind::NotFound => Daemons::default(),
            Err(error) => {
                return Err(error).with_context(|| format!("can't read {}", path.display()));
            }
        };
        Ok(Self {
            folder: folder.into(),
            daemons: Mutex::new(daemons),
            saving: Mutex::default(),
        })
    }

    pub fn of(&self, daemon: &str) -> Daemon {
        self.daemons().get(daemon).cloned().unwrap_or_default()
    }

    /// All programs that daemons run, besides the one that came with the worker.
    pub fn in_use(&self) -> Vec<Sum> {
        let daemons = self.daemons();
        let mut all: Vec<_> = daemons.values().filter_map(|one| one.runs).collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Only call this right before a daemon starts with another program. It counts once this
    /// returns, also after a power cut. If it fails, nothing has changed.
    #[cfg_attr(not(test), expect(dead_code, reason = "no daemon changes yet"))]
    pub fn changed(&self, daemon: &str, runs: Option<Sum>) -> anyhow::Result<()> {
        let now = Daemon { runs, failed: None };
        self.update(|all| drop(all.insert(daemon.into(), now)))
    }

    /// Counts until the worker ends, even if it can't be saved.
    #[cfg_attr(not(test), expect(dead_code, reason = "no daemon changes yet"))]
    pub fn failed(&self, daemon: &str, failed: Failed) -> anyhow::Result<()> {
        let fail = |all: &mut Daemons| {
            all.entry(daemon.into()).or_default().failed = Some(failed.clone());
        };
        let saved = self.update(fail);
        if saved.is_err() {
            fail(&mut self.daemons());
        }
        saved
    }

    /// Forgets daemons that don't exist any more.
    pub fn forget(&self, gone: &[String]) -> anyhow::Result<()> {
        self.update(|all| all.retain(|daemon, _| !gone.contains(daemon)))
    }

    pub fn ids(&self) -> Vec<String> {
        self.daemons().keys().cloned().collect()
    }

    fn daemons(&self) -> MutexGuard<'_, Daemons> {
        self.daemons.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut Daemons)) -> anyhow::Result<()> {
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let before = self.daemons().clone();
        let mut now = before.clone();
        change(&mut now);
        now.retain(|_, daemon| *daemon != Daemon::default());
        if now != before {
            self.save(&now)?;
            *self.daemons() = now;
        }
        Ok(())
    }

    /// In one step, so there is always either the old one or the new one.
    fn save(&self, daemons: &Daemons) -> anyhow::Result<()> {
        let path = self.folder.join(FILE);
        let new = path.with_extension("new");
        let save = || {
            let mut options = OpenOptions::new();
            // An earlier worker may have left half of one.
            options.write(true).create(true).truncate(true).mode(0o600);
            let mut file = options.open(&new)?;
            file.write_all(&serde_json::to_vec(daemons)?)?;
            file.sync_all()?;
            fs::rename(&new, &path)?;
            // Without this, a power cut can still bring the old one back.
            anyhow::Ok(File::open(&self.folder)?.sync_all()?)
        };
        save().with_context(|| format!("can't write {}", path.display()))
    }
}

/// Checksums as people know them.
mod text {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    use super::{Sum, hex};

    pub fn serialize<S: Serializer>(sum: &Option<Sum>, to: S) -> Result<S::Ok, S::Error> {
        sum.as_ref().map(hex).serialize(to)
    }

    pub fn deserialize<'a, D: Deserializer<'a>>(from: D) -> Result<Option<Sum>, D::Error> {
        let text: Option<String> = Deserialize::deserialize(from)?;
        text.map(|text| read(&text).ok_or_else(|| D::Error::custom("not a checksum")))
            .transpose()
    }

    fn read(text: &str) -> Option<Sum> {
        let mut sum = Sum::default();
        if text.len() != 2 * sum.len() || !text.bytes().all(|one| one.is_ascii_hexdigit()) {
            return None;
        }
        for (at, byte) in sum.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[2 * at..2 * at + 2], 16).ok()?;
        }
        Some(sum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: Sum = [1; 32];
    const TWO: Sum = [0xab; 32];

    fn failed(asked: i64) -> Failed {
        Failed {
            program: Some(TWO),
            problem: "answer a prompt".into(),
            asked,
        }
    }

    #[test]
    fn what_a_daemon_runs_outlives_the_worker() {
        let folder = tempfile::tempdir().unwrap();
        let record = Record::load(folder.path()).unwrap();
        assert_eq!(record.of("riley"), Daemon::default());
        record.changed("riley", Some(ONE)).unwrap();
        record.failed("riley", failed(3)).unwrap();
        record.failed("alex", failed(4)).unwrap();
        // The power went while the next one was written.
        fs::write(folder.path().join("agent-daemons.new"), "{\"riley\":{\"ru").unwrap();

        let record = Record::load(folder.path()).unwrap();
        let riley = Daemon {
            runs: Some(ONE),
            failed: Some(failed(3)),
        };
        assert_eq!(record.of("riley"), riley);
        assert_eq!(record.in_use(), [ONE]);
        record.changed("riley", Some(TWO)).unwrap();
        record.forget(&["alex".into()]).unwrap();
        let record = Record::load(folder.path()).unwrap();
        // What failed before says nothing about this one.
        assert_eq!(record.of("riley").failed, None);
        assert_eq!(record.of("alex"), Daemon::default());
        // Nobody else can read it, and it doesn't grow with daemons that need nothing.
        let file = folder.path().join(FILE);
        let mode = std::os::unix::fs::PermissionsExt::mode(&file.metadata().unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
        record.changed("riley", None).unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "{}");
    }

    #[test]
    fn nothing_changes_if_it_cant_be_saved() {
        let folder = tempfile::tempdir().unwrap();
        let record = Record::load(folder.path()).unwrap();
        record.changed("riley", Some(ONE)).unwrap();
        fs::create_dir(folder.path().join("agent-daemons.new")).unwrap();
        record.changed("riley", Some(TWO)).unwrap_err();
        assert_eq!(record.of("riley").runs, Some(ONE));
        // Otherwise it would be tried again and again.
        record.failed("riley", failed(1)).unwrap_err();
        assert_eq!(record.of("riley").failed, Some(failed(1)));
        let saved = Record::load(folder.path()).unwrap().of("riley");
        assert_eq!((saved.runs, saved.failed), (Some(ONE), None));
    }

    #[test]
    fn a_damaged_file_is_never_taken_for_an_empty_one() {
        let folder = tempfile::tempdir().unwrap();
        for damaged in ["", "{\"riley\":", "{\"riley\":{\"runs\":\"12\"}}"] {
            fs::write(folder.path().join(FILE), damaged).unwrap();
            let error = Record::load(folder.path()).err().unwrap().to_string();
            assert!(error.contains("agent-daemons.json is damaged"), "{error}");
        }
    }
}
