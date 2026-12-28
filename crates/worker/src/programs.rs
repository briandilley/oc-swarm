//! Programs for agent daemons that come from the server, so that a newer OpenCode doesn't need a
//! newer worker. This gets them, keeps them on the disk and tries each once. Whoever took over the
//! server could send anything, so none of them ever runs outside of a container, not even to ask
//! what it is. A host can refuse them all, see ADR 0055.

mod daemons;
mod record;
mod said;

use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::anyhow;
use flate2::write::GzDecoder;
use sha2::{Digest, Sha256};
use swarm_protocol::{
    streams,
    v1::{
        AgentProgram, FilePart, HostPrograms, ProgramStart, ProgramState, Sandboxes,
        program_state::State,
    },
};
use tokio::{
    sync::watch,
    task::spawn_blocking,
    time::{Instant, sleep_until, timeout},
};

use crate::{
    agents,
    backend::{Backend, Tried, clean},
    links::Links,
};
use daemons::Wishes;
pub use daemons::{Next, Watching};
use record::Record;
pub use said::Said;

/// Ours is about 15 MB.
const LARGEST: u64 = 64 << 20;
/// The server asks for the one in use and the one before. More could fill the disk.
const MOST: usize = 8;
/// How the first line of a program starts, see `agent/label.mjs`.
const LABEL: &str = "// swarm-agent ";
const LONGEST_LABEL: usize = 8 * 1024;
/// The server lets only a few hosts fetch at once, and the others wait for its first answer.
const LONGEST_WAIT: Duration = Duration::from_secs(10 * 60);
/// Without any progress.
const PART_TIMEOUT: Duration = Duration::from_secs(60);
const SHORTEST_PAUSE: Duration = Duration::from_secs(30);
/// Each pause is twice as long as the last, up to this.
const LONGEST_PAUSE: Duration = Duration::from_secs(60 * 60);
/// In percent, between what the server hears of it.
const STEP: u32 = 5;

const TOO_LARGE: &str = "It is larger than this host accepts.";
const NOT_SENT: &str = "The server didn't send it.";
const CUT_OFF: &str = "The connection to the server ended before all of it arrived.";
const DAMAGED: &str = "It was damaged on its way here.";
const CHANGED: &str = "The file changed on this host, so it is fetched again.";
const NOT_SAVED: &str = "This host couldn't save it. The worker's log says why.";
pub const SILENT: &str = "Its check ended without saying why.";
pub const NO_ROOM: &str = "There is no room on this host to check it right now.";

/// The SHA-256 of a program, which is also its name.
pub type Sum = [u8; 32];

pub struct AgentPrograms {
    folder: PathBuf,
    /// The one that came with the worker.
    own: Own,
    /// What each daemon runs.
    record: Record,
    /// This host only wants that one.
    only_own: bool,
    /// Between two tries, the shortest and the longest.
    pauses: (Duration, Duration),
    wanted: watch::Sender<Wishlist>,
    daemons: watch::Sender<Wishes>,
    /// When daemons start without having heard that. Missing until the server's first list.
    unheard_until: OnceLock<Instant>,
}

/// What the server wants here, as far as it has said so.
struct Wishlist {
    /// Whether its latest list says anything about programs. If not, nothing is fetched or removed,
    /// because it may want anything. What is known about them stays for when it does.
    told: bool,
    all: Vec<Wanted>,
}

#[derive(Default)]
struct Own {
    label: String,
    sum: Option<Sum>,
}

#[derive(Clone, PartialEq)]
struct Wanted {
    sum: Sum,
    size: u64,
    packed_size: u64,
    asked: i64,
    step: Step,
    /// Why it waits, or why it failed.
    problem: String,
    /// When something about it went wrong that may work later, and how long to wait after that.
    pause: Option<(Instant, Duration)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Missing,
    /// This much of it has arrived, in percent.
    Arrives(u32),
    /// It is here, and nobody has tried it since the worker started.
    Stored,
    Checking,
    Ready,
    Failed,
}

/// What administrators see, and what only the log says.
struct Trouble(&'static str, anyhow::Error);

impl Wanted {
    fn new(program: &AgentProgram) -> Option<Self> {
        Some(Self {
            sum: program.sha256.as_slice().try_into().ok()?,
            size: program.size,
            packed_size: program.packed_size,
            asked: program.asked,
            step: Step::Missing,
            problem: String::new(),
            pause: None,
        })
    }

    fn due(&self) -> Option<Instant> {
        self.pause.map(|(since, pause)| since + pause)
    }

    fn is_due(&self) -> bool {
        self.due().is_none_or(|due| due <= Instant::now())
    }

    fn state(&self) -> ProgramState {
        let (state, percent) = match self.step {
            // It tries again by itself.
            Step::Missing if !self.problem.is_empty() => (State::Fetching, 0),
            Step::Missing | Step::Stored => (State::Waiting, 0),
            Step::Arrives(percent) => (State::Fetching, percent),
            Step::Checking => (State::Checking, 0),
            Step::Ready => (State::Ready, 0),
            Step::Failed => (State::Failed, 0),
        };
        ProgramState {
            sha256: self.sum.into(),
            state: state.into(),
            percent,
            problem: self.problem.clone(),
            asked: self.asked,
        }
    }
}

impl AgentPrograms {
    /// `state` is the worker's folder, and `folders` are where its own program can be. Fails if it
    /// can't tell what the daemons here run.
    pub fn new(state: &Path, folders: &[PathBuf], only_own: bool) -> anyhow::Result<Arc<Self>> {
        Self::with_pauses(state, folders, only_own, (SHORTEST_PAUSE, LONGEST_PAUSE))
    }

    /// For tests, which can't wait that long.
    pub fn with_pauses(
        state: &Path,
        folders: &[PathBuf],
        only_own: bool,
        pauses: (Duration, Duration),
    ) -> anyhow::Result<Arc<Self>> {
        let own = agents::find(folders).and_then(|path| Ok(fs::read(path)?));
        // One that wants nothing has nothing to wait for, and removes what is left.
        let wishes = Wishlist {
            told: only_own,
            all: Vec::new(),
        };
        Ok(Arc::new(Self {
            folder: state.join("agent-programs"),
            own: own.map(|own| Own::new(&own)).unwrap_or_default(),
            record: Record::load(state)?,
            only_own,
            pauses,
            wanted: watch::Sender::new(wishes),
            // Nor does it wait to hear what its daemons should run.
            daemons: watch::Sender::new(only_own.then(Default::default)),
            unheard_until: OnceLock::new(),
        }))
    }

    pub fn want(&self, list: &Sandboxes) {
        if self.only_own {
            return;
        }
        self.wanted.send_if_modified(|wanted| {
            let told = list.programs.is_some();
            let mut changed = wanted.told != told;
            wanted.told = told;
            if let Some(list) = &list.programs {
                let mut new: Vec<Wanted> = Vec::new();
                for next in list.programs.iter().filter_map(Wanted::new) {
                    if new.len() < MOST && new.iter().all(|one| one.sum != next.sum) {
                        let known = wanted.all.iter().find(|one| one.sum == next.sum);
                        new.push(self.merge(known, next));
                    }
                }
                changed |= wanted.all != new;
                wanted.all = new;
            }
            changed
        });
        self.wish_for_daemons(list);
    }

    /// What is known about a program stays, unless somebody asked to try it again.
    fn merge(&self, known: Option<&Wanted>, next: Wanted) -> Wanted {
        let Some(known) = known else {
            return next;
        };
        let mut new = Wanted {
            size: next.size,
            packed_size: next.packed_size,
            asked: next.asked,
            ..known.clone()
        };
        if known.asked != next.asked {
            new.pause = self.sooner(new.pause);
            if new.step == Step::Failed {
                new.step = Step::Missing;
                new.problem = String::new();
            }
        }
        new
    }

    /// Whatever people or the server do, they can't keep the host busy with this.
    fn sooner(&self, pause: Option<(Instant, Duration)>) -> Option<(Instant, Duration)> {
        pause.map(|(since, _)| (since, self.pauses.0))
    }

    /// There is a new connection to the server, so what failed because of the old one may work.
    pub fn connected(&self) {
        self.wanted.send_if_modified(|wanted| {
            let mut changed = false;
            for one in wanted
                .all
                .iter_mut()
                .filter(|one| one.step == Step::Missing)
            {
                let sooner = self.sooner(one.pause);
                changed |= sooner != one.pause;
                one.pause = sooner;
            }
            changed
        });
    }

    /// Changes along with [`Self::report`].
    pub fn changes(&self) -> watch::Receiver<impl Sized + use<>> {
        self.wanted.subscribe()
    }

    /// What the server hears about all this.
    pub fn report(&self) -> HostPrograms {
        HostPrograms {
            own_label: self.own.label.clone(),
            own_sha256: self.own.sum.map(Vec::from).unwrap_or_default(),
            only_own: self.only_own,
            states: self.wanted.borrow().all.iter().map(Wanted::state).collect(),
        }
    }

    /// Forgets all other daemons. Only call this if the others are really gone, and not only
    /// because the server doesn't know them, which can change.
    pub fn keep_only(self: &Arc<Self>, exists: impl Fn(&str) -> bool) {
        let mut gone = self.record.ids();
        gone.retain(|daemon| !exists(daemon));
        if gone.is_empty() {
            return;
        }
        let programs = self.clone();
        spawn_blocking(move || {
            match programs.record.forget(&gone) {
                // Has its program removed, if no other one runs that.
                Ok(()) => programs.wanted.send_modify(|_| {}),
                // Tried again at the next look.
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(error, "can't forget agent daemons that are gone");
                }
            }
        });
    }

    /// Fetches what is missing, one after the other. Has to run in the background.
    pub async fn keep(self: Arc<Self>, links: Arc<Links>) {
        let mut changes = self.wanted.subscribe();
        loop {
            changes.mark_unchanged();
            self.clean_up();
            let (next, due) = {
                let wanted = changes.borrow();
                let missing = wanted.all.iter();
                let missing = missing.filter(|one| wanted.told && one.step == Step::Missing);
                let next = missing.clone().find(|one| one.is_due()).cloned();
                (next, missing.filter_map(Wanted::due).min())
            };
            let Some(next) = next else {
                let wait = async {
                    match due {
                        Some(due) => sleep_until(due).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    () = wait => {}
                    // Never closes, because this has the other end.
                    _ = changes.changed() => {}
                }
                continue;
            };
            let mut others = self.wanted.subscribe();
            let gone = others.wait_for(|wanted| wanted.all.iter().all(|one| one.sum != next.sum));
            let got = tokio::select! {
                got = self.get(&links, &next) => got,
                _ = gone => continue,
            };
            match got {
                Ok(()) => self.set(&next.sum, |one| {
                    one.step = Step::Stored;
                    one.problem = String::new();
                    one.pause = None;
                }),
                Err(Trouble(problem, error)) => {
                    let (program, error) = (hex(&next.sum), format!("{error:#}"));
                    tracing::warn!(program, problem, error, "can't get a program for agents");
                    self.try_later(&next.sum, Step::Missing, problem.into());
                }
            }
        }
    }

    /// Changes what is known about a program that is still wanted.
    fn set(&self, sum: &Sum, change: impl FnOnce(&mut Wanted)) {
        self.wanted.send_if_modified(|wanted| {
            let Some(one) = wanted.all.iter_mut().find(|one| one.sum == *sum) else {
                return false;
            };
            let before = one.clone();
            change(one);
            *one != before
        });
    }

    fn try_later(&self, sum: &Sum, step: Step, problem: String) {
        let (shortest, longest) = self.pauses;
        self.set(sum, |one| {
            let pause = one.pause.map_or(shortest, |(_, last)| last * 2);
            one.pause = Some((Instant::now(), pause.min(longest)));
            one.step = step;
            one.problem = problem;
        });
    }

    fn path(&self, sum: &Sum) -> PathBuf {
        self.folder.join(format!("{}.mjs", hex(sum)))
    }

    /// Removes what is neither wanted nor in use, and what is left of fetching. Nothing is
    /// fetched meanwhile.
    fn clean_up(&self) {
        let mut stay: Vec<_> = {
            let wanted = self.wanted.borrow();
            if !wanted.told {
                return;
            }
            wanted.all.iter().map(|one| self.path(&one.sum)).collect()
        };
        // Also on a host that refuses them now. If its own can't go on with what a daemon has, that
        // one could never start again without this.
        stay.extend(self.record.in_use().iter().map(|sum| self.path(sum)));
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if stay.contains(&path) {
                continue;
            }
            if let Err(error) = fs::remove_file(&path) {
                tracing::warn!(path = %path.display(), %error, "can't remove an old program");
            }
        }
    }

    async fn get(&self, links: &Links, wanted: &Wanted) -> Result<(), Trouble> {
        if self.read(&wanted.sum).await.is_ok() {
            return Ok(());
        }
        if wanted.size > LARGEST || wanted.packed_size > LARGEST {
            let sizes = (wanted.size, wanted.packed_size);
            return Err(Trouble(TOO_LARGE, anyhow!("{sizes:?} bytes")));
        }
        let program = hex(&wanted.sum);
        tracing::info!(program, "getting a program for agents from the server");
        let cut_off = |error: io::Error| Trouble(CUT_OFF, error.into());
        let asked = links.ask_for_program(&wanted.sum).await;
        let mut stream = asked.map_err(|problem| Trouble(NOT_SENT, anyhow!(problem)))?;
        let start = timeout(LONGEST_WAIT, streams::read::<ProgramStart>(&mut stream)).await;
        let start = start.map_err(|late| Trouble(NOT_SENT, late.into()))?;
        let start = start.map_err(cut_off)?;
        if !start.problem.is_empty() {
            return Err(Trouble(NOT_SENT, anyhow!(clean(&start.problem))));
        }
        self.set(&wanted.sum, |one| {
            one.step = Step::Arrives(0);
            one.problem = String::new();
        });

        let (folder, path) = (self.folder.clone(), self.path(&wanted.sum));
        let part = path.with_extension("part");
        let size = wanted.size;
        let mut file = in_background(move || Arriving::new(&folder, &part, size)).await?;
        let mut arrived = 0;
        loop {
            let part = timeout(PART_TIMEOUT, streams::read::<FilePart>(&mut stream)).await;
            let part = part.map_err(|late| Trouble(CUT_OFF, late.into()))?;
            let FilePart { contents, last } = part.map_err(cut_off)?;
            arrived += contents.len() as u64;
            if arrived > wanted.packed_size || (contents.is_empty() && !last) {
                return Err(Trouble(
                    DAMAGED,
                    anyhow!("it isn't as long as it should be"),
                ));
            }
            file = in_background(move || {
                file.0.write_all(&contents)?;
                Ok(file)
            })
            .await?;
            if last {
                break;
            }
            let percent = (arrived * 100 / wanted.packed_size.max(1)) as u32;
            self.set(&wanted.sum, |one| {
                if let Step::Arrives(told) = one.step
                    && percent >= told + STEP
                {
                    one.step = Step::Arrives(percent);
                }
            });
        }
        let sum = wanted.sum;
        in_background(move || file.finish(&sum, &path)).await
    }

    /// Reads a program that is here. Its checksum has to fit each time, because something else
    /// may have changed the file.
    async fn read(&self, expected: &Sum) -> anyhow::Result<Vec<u8>> {
        let (contents, found) = read(self.path(expected)).await?;
        anyhow::ensure!(found == *expected, "it has changed to {}", hex(&found));
        Ok(contents)
    }

    /// The next one that is here and that nobody has tried yet.
    pub fn to_try(&self) -> Option<Sum> {
        let wanted = self.wanted.borrow();
        let mut stored = wanted.all.iter();
        let next = stored.find(|one| one.step == Step::Stored && one.is_due());
        next.map(|one| one.sum)
    }

    pub fn wants(&self, sum: &Sum) -> bool {
        let wanted = self.wanted.borrow();
        wanted.all.iter().any(|one| one.sum == *sum)
    }

    /// Says why nobody can try it yet.
    pub fn has_to_wait(&self, sum: &Sum, problem: &str) {
        self.set(sum, |one| one.problem = problem.into());
    }

    /// Tries a program in a container of its own. If this is dropped, it can be tried again.
    pub async fn check(self: Arc<Self>, sum: Sum, backend: Arc<dyn Backend>) {
        let program = hex(&sum);
        self.set(&sum, |one| {
            one.step = Step::Checking;
            one.problem = String::new();
        });
        let checking = Checking(&self, sum);
        let contents = match self.read(&sum).await {
            Ok(contents) => contents,
            Err(error) => {
                let error = format!("{error:#}");
                tracing::warn!(program, error, "getting a program for agents again");
                return self.try_later(&sum, Step::Missing, CHANGED.into());
            }
        };
        match backend.try_program(&contents).await {
            Ok(Tried::Works) => {
                tracing::info!(program, "a program for agents works here");
                self.set(&sum, |one| {
                    one.step = Step::Ready;
                    one.pause = None;
                });
            }
            Ok(Tried::Fails(said)) => {
                let problem = reason(&said);
                tracing::warn!(program, problem, "a program for agents doesn't work here");
                self.set(&sum, |one| {
                    one.step = Step::Failed;
                    one.problem = problem;
                    one.pause = None;
                });
            }
            // That is about this host, and not about the program.
            Err(failure) => {
                tracing::warn!(program, ?failure, "can't check a program for agents");
                self.try_later(&sum, Step::Stored, failure.describe());
            }
        }
        drop(checking);
    }
}

/// Such as when the host locks in the middle of it.
struct Checking<'a>(&'a AgentPrograms, Sum);

impl Drop for Checking<'_> {
    fn drop(&mut self) {
        self.0.set(&self.1, |one| {
            if one.step == Step::Checking {
                one.step = Step::Stored;
            }
        });
    }
}

impl Own {
    fn new(program: &[u8]) -> Self {
        Self {
            label: label(program).unwrap_or_default(),
            sum: Some(sum(program)),
        }
    }
}

/// What a program says about itself in its first line.
fn label(program: &[u8]) -> Option<String> {
    let start = &program[..program.len().min(LONGEST_LABEL)];
    let end = start.iter().position(|&byte| byte == b'\n')?;
    let line = str::from_utf8(&start[..end]).ok()?;
    Some(line.strip_prefix(LABEL)?.into())
}

/// A program that is just coming in. It gets its name once all of it is on the disk.
struct Arriving(GzDecoder<Unpacked>);

struct Unpacked {
    path: PathBuf,
    file: File,
    sum: Sha256,
    /// How much may still come.
    left: u64,
}

impl Arriving {
    fn new(folder: &Path, path: &Path, size: u64) -> io::Result<Self> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut new = OpenOptions::new();
        let file = new.write(true).create_new(true).mode(0o600).open(path)?;
        Ok(Self(GzDecoder::new(Unpacked {
            path: path.into(),
            file,
            sum: Sha256::new(),
            left: size,
        })))
    }

    fn finish(mut self, expected: &Sum, path: &Path) -> io::Result<()> {
        self.0.try_finish()?;
        let unpacked = self.0.get_mut();
        let found: Sum = unpacked.sum.finalize_reset().into();
        if unpacked.left > 0 || found != *expected {
            let found = format!("its SHA-256 is {}", hex(&found));
            return Err(io::Error::new(ErrorKind::InvalidData, found));
        }
        unpacked.file.sync_all()?;
        fs::rename(&unpacked.path, path)
    }
}

impl Write for Unpacked {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(left) = self.left.checked_sub(bytes.len() as u64) else {
            let problem = "there is more in it than there should be";
            return Err(io::Error::new(ErrorKind::InvalidData, problem));
        };
        self.file.write_all(bytes)?;
        self.sum.update(bytes);
        self.left = left;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Reads any program, and says what its checksum is.
pub async fn read(path: PathBuf) -> anyhow::Result<(Vec<u8>, Sum)> {
    let read = move || {
        let mut contents = Vec::new();
        let file = File::open(&path)?;
        file.take(LARGEST + 1).read_to_end(&mut contents)?;
        let fits = contents.len() as u64 <= LARGEST;
        anyhow::ensure!(fits, "{} is too large", path.display());
        let sum = sum(&contents);
        Ok((contents, sum))
    };
    spawn_blocking(read).await?
}

/// Unpacking and writing would hold up everything else on this thread.
async fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, Trouble> {
    let done = spawn_blocking(work).await;
    let done = done.map_err(|error| Trouble(NOT_SAVED, error.into()))?;
    done.map_err(|error| {
        let is_damaged = matches!(
            error.kind(),
            ErrorKind::InvalidData
                | ErrorKind::InvalidInput
                | ErrorKind::UnexpectedEof
                | ErrorKind::WriteZero
        );
        let problem = if is_damaged { DAMAGED } else { NOT_SAVED };
        Trouble(problem, error.into())
    })
}

/// What a check said last, which names the part that failed.
fn reason(said: &str) -> String {
    let said = clean(said);
    let said = said.strip_prefix("failed: ").unwrap_or(&said).trim();
    if said.is_empty() {
        return SILENT.into();
    }
    said.into()
}

fn sum(contents: &[u8]) -> Sum {
    Sha256::digest(contents).into()
}

fn hex(sum: &Sum) -> String {
    sum.iter().map(|byte| format!("{byte:02x}")).collect()
}
