//! Shows, sends and receives the files of a sandbox. What comes from there isn't trusted, not
//! even how much it says there is. Names and contents never go to the log.

use std::{
    collections::HashMap,
    fmt::Write,
    io,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::body::{Body as Answer, Bytes};
use futures_util::{Stream as Parts, StreamExt, stream::unfold};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        Entry, FilePart, HelperReply, HelperRequest, LeftOut, ListFolder, Listed, PackFolder,
        Packed, ReadFile, Upload, entry::Kind, helper_reply::Body, helper_request::Body as Request,
        left_out::Reason,
    },
};
use tokio::{
    io::{AsyncWriteExt, split},
    sync::mpsc,
    time::{Instant, timeout},
};
use uuid::Uuid;

use crate::{
    commands::{LOST_HOST, short},
    identity::SignedIn,
    lasting::Lasting,
    picture::{self, Picture},
    places::{Places, Taken},
    sandboxes::{Denied, Sandboxes},
    zip::{self, Item, Names, Zip, is_invisible},
};

/// A sandbox that says nothing for this long won't any more.
const SILENCE: Duration = Duration::from_secs(30);
/// The end of a file can still be on its way when all of it was sent. With a slow line to the host,
/// some MB of it are.
const LAST_PARTS: Duration = Duration::from_secs(3 * 60);
/// Counting a large folder takes a while, and says nothing meanwhile.
const LONGEST_COUNT: Duration = Duration::from_secs(120);
/// Downloads and uploads end if their browser doesn't go on for this long.
const STALLED: Duration = Duration::from_secs(5 * 60);
const LET_FINISH: Duration = Duration::from_secs(5);
/// Downloads and uploads of one person at once.
const MOST_AT_ONCE: usize = 3;
pub const LARGEST_UPLOAD: u64 = 1 << 30;
/// Before the zip makes it smaller. Files can say that they are far larger than their disk.
const LARGEST_PACK: u64 = 10 << 30;
const MOST_PACKED: usize = 100_000;
const LARGEST_TEXT: u64 = 1 << 20;
const LARGEST_PICTURE: u64 = 20 << 20;
/// Each takes 4 bytes in the browser.
const MOST_PIXELS: u64 = 50_000_000;
/// Where the size of a picture has to be.
const PICTURE_START: usize = 1 << 20;
/// How long a prepared download can be started.
const READY_FOR: Duration = Duration::from_secs(10 * 60);
const MOST_READY: usize = 5;
/// How long a page can ask whether a download started, and for how many of one sign-in.
const REMEMBER_ATTEMPTS: Duration = Duration::from_secs(60);
const MOST_ATTEMPTS: usize = 10;
const MOST_LISTED: usize = 1000;
/// What a listing may take in memory. The helper sends 500 names at most, and all of them could be
/// links that are as long as Linux allows.
const LARGEST_LISTING: usize = 4 << 20;
/// How many folders and files each person can look at at the same time, and how many of them in one
/// sandbox. The whole answer to each is in memory.
const MOST_LOOKS: usize = 8;
const MOST_LOOKS_IN_SANDBOX: usize = 4;
/// How much of what a download leaves out is listed on the page, and in the zip.
const LEFT_OUT_SHOWN: usize = 100;
/// What those may take in memory. The others are only counted.
const LARGEST_LEFT_OUT: usize = 1 << 20;
/// How much memory the names in one download may take, and the note about what is missing.
const LARGEST_NAMES: usize = 48 << 20;
const LARGEST_NOTE: usize = 1 << 20;
const LONGEST_PATH: usize = 4096;
const NOTE: &[u8] = b"NOT IN THIS DOWNLOAD.txt";
const PART: usize = 64 * 1024;
const STUCK: &str = "The browser didn't go on with it.";

type Result<T> = sqlx::Result<std::result::Result<T, Denied>>;

#[derive(Clone)]
pub struct Files {
    sandboxes: Sandboxes,
    lasting: Lasting,
    now: Arc<Mutex<Now>>,
    /// Of each person, everywhere and in each sandbox.
    looks: Places<(Uuid, Option<Uuid>)>,
}

#[derive(Default)]
struct Now {
    /// How many downloads and uploads each person has.
    busy: HashMap<Uuid, usize>,
    packs: HashMap<Uuid, Pack>,
    /// By the sign-in, and the ID that its page chose.
    attempts: HashMap<(Uuid, Uuid), Attempt>,
}

/// Someone tapped a link to download something. The page can't see the answer to that, so it
/// asks what became of it.
struct Attempt {
    at: Instant,
    now: Start,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum Start {
    Waiting,
    Started,
    Refused { problem: String },
}

/// A folder that is ready to download.
#[derive(Clone)]
struct Pack {
    owner: Uuid,
    /// Nobody else can use it, not even the same person in another browser.
    sign_in: Uuid,
    sandbox: Uuid,
    path: Vec<u8>,
    with_hidden: bool,
    /// Whether that leaves out any.
    leaves_hidden: bool,
    used: Instant,
    progress: Progress,
}

#[derive(Clone, serde::Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "state"
)]
pub enum Progress {
    Ready,
    /// How much of the files was sent, before the zip made it smaller.
    Running {
        bytes: u64,
    },
    Done {
        bytes: u64,
        /// What isn't in it or isn't complete. That can be more than when it was counted.
        left_out: usize,
    },
    CutOff {
        problem: String,
    },
}

pub struct Prepared {
    pub id: Uuid,
    pub files: u32,
    pub bytes: u64,
    pub hidden: u32,
    pub more_hidden: bool,
    /// Only the first ones.
    pub left_out: Vec<LeftOut>,
    pub left_out_count: usize,
}

pub enum Listing {
    Folder(Vec<Entry>, Listed),
    /// Anything else, for itself.
    Other(Entry),
}

/// What a page shows of a file.
pub enum View {
    /// And whether all of it was text that could be read.
    Text(String, bool),
    Picture(Picture),
    /// Only a download, and why.
    Nothing(String),
}

pub enum Uploaded {
    /// What the file is now.
    Done(Entry),
    /// Another one that the person hasn't seen has this name. It is as it was.
    Exists(Entry),
}

/// A conversation with the helper in a sandbox.
struct Asked(Stream);

impl Asked {
    async fn next(&mut self) -> std::result::Result<Body, String> {
        self.next_within(SILENCE).await
    }

    async fn next_within(&mut self, limit: Duration) -> std::result::Result<Body, String> {
        answer(timeout(limit, streams::read(&mut self.0)).await)
    }

    async fn listing(&mut self) -> std::result::Result<Listing, String> {
        let (mut all, mut size) = (Vec::new(), 0);
        loop {
            match self.next().await? {
                // The helper never sends a list or a part with nothing in it. Someone who does could
                // go on like that forever.
                Body::Entries(more)
                    if !more.entries.is_empty()
                        && all.len() + more.entries.len() <= MOST_LISTED =>
                {
                    size += more.entries.iter().map(size_of_entry).sum::<usize>();
                    if size > LARGEST_LISTING {
                        return Err(UNEXPECTED.into());
                    }
                    all.extend(more.entries);
                }
                Body::Listed(listed) => return Ok(Listing::Folder(all, listed)),
                Body::Found(entry) => return Ok(Listing::Other(entry)),
                _ => return Err(UNEXPECTED.into()),
            }
        }
    }

    /// What is in a folder, and the first and the number of what a download would leave out.
    async fn count(&mut self) -> std::result::Result<(Packed, Vec<LeftOut>, usize), String> {
        let (mut left_out, mut left_out_count, mut size) = (Vec::new(), 0, 0);
        loop {
            match self.next_within(LONGEST_COUNT).await? {
                Body::LeftOut(one) => {
                    left_out_count += 1;
                    if left_out_count > MOST_PACKED {
                        return Err(TOO_MANY.into());
                    }
                    let with_it = size + size_of_left_out(&one);
                    if left_out.len() < LEFT_OUT_SHOWN && with_it <= LARGEST_LEFT_OUT {
                        size = with_it;
                        left_out.push(one);
                    }
                }
                Body::Packed(packed) => return Ok((packed, left_out, left_out_count)),
                _ => return Err(UNEXPECTED.into()),
            }
        }
    }
}

/// In memory, with all that belongs to it.
fn size_of_entry(one: &Entry) -> usize {
    size_of::<Entry>() + one.name.capacity() + one.version.capacity() + one.target.capacity()
}

fn size_of_left_out(one: &LeftOut) -> usize {
    size_of::<LeftOut>() + one.path.capacity() + one.target.capacity()
}

fn answer(
    read: std::result::Result<io::Result<HelperReply>, tokio::time::error::Elapsed>,
) -> std::result::Result<Body, String> {
    let reply = read.map_err(|_| "The sandbox isn't answering.")?;
    answered(reply.ok().and_then(|reply| reply.body))
}

fn answered(body: Option<Body>) -> std::result::Result<Body, String> {
    match body {
        Some(Body::Problem(problem)) => Err(short(&problem)),
        Some(body) => Ok(body),
        None => Err(LOST_HOST.into()),
    }
}

pub const UNEXPECTED: &str = "The sandbox gave an answer that makes no sense.";
const TOO_LARGE: &str = "A download can have up to 10 GB of files, and this folder has more. \
    Download the folders in it one by one.";
const TOO_MANY: &str =
    "This folder has too many files for one download. Download the folders in it one by one.";
pub const UPLOAD_TOO_LARGE: &str = "A file can have up to 1 GB.";

/// A file that is being read.
pub struct Opened {
    pub entry: Entry,
    asked: Asked,
    /// What was read already.
    start: Vec<u8>,
}

impl Opened {
    /// Reads on until there is this much, or all.
    async fn read_to(&mut self, length: usize) -> std::result::Result<(), String> {
        let length = (length as u64).min(self.entry.bytes) as usize;
        while self.start.len() < length {
            match self.asked.next().await? {
                Body::Contents(part) if !part.is_empty() => self.start.extend(part),
                _ => return Err(UNEXPECTED.into()),
            }
        }
        Ok(())
    }

    /// Finds out whether a page can show this as a picture. Otherwise says why not, or nothing
    /// if it isn't one.
    pub async fn picture(
        &mut self,
    ) -> std::result::Result<std::result::Result<Picture, Option<&'static str>>, String> {
        self.read_to(PART).await?;
        if picture::kind(&self.start).is_none() {
            return Ok(Err(None));
        }
        if self.entry.bytes > LARGEST_PICTURE {
            return Ok(Err(Some("Only pictures up to 20 MB are shown.")));
        }
        let mut found = picture::look(&self.start);
        if found.is_none() {
            self.read_to(PICTURE_START).await?;
            found = picture::look(&self.start);
        }
        let Some(picture) = found else {
            return Ok(Err(Some("This picture doesn't say how large it is.")));
        };
        if u64::from(picture.width) * u64::from(picture.height) > MOST_PIXELS {
            return Ok(Err(Some("Only pictures up to 50 megapixels are shown.")));
        }
        Ok(Ok(picture))
    }
}

impl Files {
    pub fn new(sandboxes: Sandboxes, lasting: Lasting) -> Self {
        Self {
            sandboxes,
            lasting,
            now: Arc::default(),
            looks: Places::default(),
        }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn ask(&self, by: &SignedIn, sandbox: Uuid, body: Request) -> Result<Asked> {
        let host = match self.sandboxes.wake(by, sandbox).await? {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        let hosts = &self.sandboxes.hosts;
        let open = async {
            let mut stream = hosts.open_sandbox(host, sandbox, by.user_id, false).await?;
            let request = HelperRequest { body: Some(body) };
            let sent = streams::write(&mut stream, &request).await;
            sent.map_err(|_| LOST_HOST)?;
            Ok(Asked(stream))
        };
        // A host that is stuck can take a while.
        let opened = self.lasting.while_using(by, sandbox, open).await;
        Ok(opened.map_err(Denied::Unavailable))
    }

    /// Waits until this person isn't looking at too much else. Only once the sandbox is awake, because that
    /// can take longer than anyone waits here.
    async fn look(&self, by: &SignedIn, sandbox: Uuid) -> std::result::Result<Taken, Denied> {
        let person = by.user_id;
        // Nobody else counts, so nobody can take someone's places.
        let places = self.looks.take([
            (
                (person, Some(sandbox)),
                MOST_LOOKS_IN_SANDBOX,
                "This sandbox is still busy with other folders and files. Try again shortly."
                    .into(),
            ),
            (
                (person, None),
                MOST_LOOKS,
                format!(
                    "You are opening {MOST_LOOKS} folders and files already. Try again shortly."
                ),
            ),
        ]);
        places.await.map_err(Denied::Unavailable)
    }

    /// The answer has to keep the places until it was sent, see [`in_memory`].
    pub async fn list(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        folder: ListFolder,
    ) -> Result<(Listing, Taken)> {
        let mut asked = match self.ask(by, sandbox, Request::ListFolder(folder)).await? {
            Ok(asked) => asked,
            Err(denied) => return Ok(Err(denied)),
        };
        let places = match self.look(by, sandbox).await {
            Ok(places) => places,
            Err(denied) => return Ok(Err(denied)),
        };
        let listing = asked.listing().await;
        Ok(listing
            .map(|listing| (listing, places))
            .map_err(Denied::Unavailable))
    }

    pub async fn open(&self, by: &SignedIn, sandbox: Uuid, path: Vec<u8>) -> Result<Opened> {
        let read = Request::ReadFile(ReadFile { path });
        let mut asked = match self.ask(by, sandbox, read).await? {
            Ok(asked) => asked,
            Err(denied) => return Ok(Err(denied)),
        };
        Ok(match asked.next().await {
            Ok(Body::Found(entry)) => Ok(Opened {
                entry,
                asked,
                start: Vec::new(),
            }),
            Ok(_) => Denied::unavailable(UNEXPECTED),
            Err(problem) => Err(Denied::Unavailable(problem)),
        })
    }

    /// The same goes for this one's places.
    pub async fn view(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        path: Vec<u8>,
    ) -> Result<(Entry, View, Taken)> {
        let mut opened = match self.open(by, sandbox, path).await? {
            Ok(opened) => opened,
            Err(denied) => return Ok(Err(denied)),
        };
        let places = match self.look(by, sandbox).await {
            Ok(places) => places,
            Err(denied) => return Ok(Err(denied)),
        };
        let view = async {
            match opened.picture().await? {
                Ok(picture) => return Ok(View::Picture(picture)),
                Err(Some(why)) => return Ok(View::Nothing(why.into())),
                Err(None) => {}
            }
            // Before the rest is read, because most large files aren't text.
            if !may_be_text(&opened.start) {
                return Ok(View::Nothing("This is neither text nor a picture.".into()));
            }
            if opened.entry.bytes > LARGEST_TEXT {
                return Ok(View::Nothing("Only text up to 1 MB is shown.".into()));
            }
            opened.read_to(LARGEST_TEXT as usize).await?;
            Ok(match text(&opened.start) {
                Some((text, exact)) => View::Text(text, exact),
                None => View::Nothing("This is neither text nor a picture.".into()),
            })
        };
        let view: std::result::Result<_, String> = view.await;
        Ok(view
            .map(|view| (opened.entry, view, places))
            .map_err(Denied::Unavailable))
    }

    /// Sends a file as it is. The answer has to say its size, so that a browser notices if it
    /// was cut off.
    pub fn send(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        opened: Opened,
    ) -> std::result::Result<Answer, Denied> {
        let place = self.take_place(by)?;
        let Opened {
            entry,
            mut asked,
            start,
        } = opened;
        let (files, by) = (self.clone(), by.clone());
        Ok(Self::stream(place, |to| async move {
            let work = async {
                let left = entry.bytes.checked_sub(start.len() as u64);
                let mut left = left.ok_or(UNEXPECTED)?;
                if !start.is_empty() {
                    to.send(start).await?;
                }
                while left > 0 {
                    let part = match asked.next().await? {
                        Body::Contents(part) if !part.is_empty() => part,
                        _ => return Err(UNEXPECTED.into()),
                    };
                    left = left.checked_sub(part.len() as u64).ok_or(UNEXPECTED)?;
                    to.send(part).await?;
                }
                to.is_taken().await
            };
            files.lasting.while_using(&by, sandbox, work).await
        }))
    }

    /// Counts what is in a folder, and makes it ready to download for a short time.
    pub async fn prepare(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        path: Vec<u8>,
        with_hidden: bool,
    ) -> Result<Prepared> {
        // It takes as much work as a download.
        let _place = match self.take_place(by) {
            Ok(place) => place,
            Err(denied) => return Ok(Err(denied)),
        };
        let pack = PackFolder {
            path: path.clone(),
            contents: false,
            with_hidden,
        };
        let mut asked = match self.ask(by, sandbox, Request::PackFolder(pack)).await? {
            Ok(asked) => asked,
            Err(denied) => return Ok(Err(denied)),
        };
        let (counted, left_out, left_out_count) =
            match self.lasting.while_using(by, sandbox, asked.count()).await {
                Ok(counted) => counted,
                Err(problem) => return Ok(Err(Denied::Unavailable(problem))),
            };
        if counted.bytes > LARGEST_PACK {
            return Ok(Denied::unavailable(TOO_LARGE));
        }
        let id = Uuid::new_v4();
        let pack = Pack {
            owner: by.user_id,
            sign_in: by.id,
            sandbox,
            path,
            with_hidden,
            leaves_hidden: !with_hidden && (counted.hidden > 0 || counted.more_hidden),
            used: Instant::now(),
            progress: Progress::Ready,
        };
        self.now().add(id, pack);
        Ok(Ok(Prepared {
            id,
            files: counted.files,
            bytes: counted.bytes,
            hidden: counted.hidden,
            more_hidden: counted.more_hidden,
            left_out,
            left_out_count,
        }))
    }

    pub fn progress(&self, by: &SignedIn, sandbox: Uuid, id: Uuid) -> Option<Progress> {
        let mut now = self.now();
        let pack = now.pack(by, sandbox, id)?;
        Some(pack.progress.clone())
    }

    /// The page chose the number of the attempt before someone tapped the link.
    pub fn attempted(&self, by: &SignedIn, attempt: Uuid, started: Start) {
        let mut now = self.now();
        let attempts = &mut now.attempts;
        attempts.retain(|_, one| one.at.elapsed() < REMEMBER_ATTEMPTS);
        let theirs = attempts
            .iter()
            .filter(|((sign_in, _), _)| *sign_in == by.id);
        if theirs.clone().count() >= MOST_ATTEMPTS
            && let Some(oldest) = theirs.min_by_key(|(_, one)| one.at).map(|(id, _)| *id)
        {
            attempts.remove(&oldest);
        }
        let one = Attempt {
            at: Instant::now(),
            now: started,
        };
        attempts.insert((by.id, attempt), one);
    }

    pub fn attempt(&self, by: &SignedIn, attempt: Uuid) -> Start {
        let now = self.now();
        let found = now.attempts.get(&(by.id, attempt));
        found.map_or(Start::Waiting, |one| one.now.clone())
    }

    /// Sends a folder that was prepared, and its name.
    pub async fn send_pack(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        id: Uuid,
    ) -> Result<(String, Answer)> {
        let found = self.now().pack(by, sandbox, id).cloned();
        let Some(pack) = found else {
            return Ok(Denied::unavailable(
                "This download isn't ready any more. Go back to the folder and download it again.",
            ));
        };
        let place = match self.take_place(by) {
            Ok(place) => place,
            Err(denied) => return Ok(Err(denied)),
        };
        let request = PackFolder {
            path: pack.path.clone(),
            contents: true,
            with_hidden: pack.with_hidden,
        };
        let asked = match self.ask(by, sandbox, Request::PackFolder(request)).await? {
            Ok(asked) => asked,
            Err(denied) => return Ok(Err(denied)),
        };
        let top = top(&pack.path);
        let name = format!("{}.zip", zip::safe(&top));
        // Says that it was cut off, unless it learns more.
        let shown = Shown {
            files: self.clone(),
            id,
            last: Progress::CutOff {
                problem: "Cut off.".into(),
            },
        };
        shown.say(Progress::Running { bytes: 0 });
        let (files, by) = (self.clone(), by.clone());
        let answer = Self::stream(place, |to| async move {
            let mut shown = shown;
            let progress = |bytes| shown.say(Progress::Running { bytes });
            let work = async {
                let packed = pack_all(asked, &top, pack.leaves_hidden, progress, &to).await?;
                to.is_taken().await?;
                Ok(packed)
            };
            let sent = files.lasting.while_using(&by, sandbox, work).await;
            shown.last = match &sent {
                Ok((bytes, left_out)) => Progress::Done {
                    bytes: *bytes,
                    left_out: *left_out,
                },
                Err(problem) => Progress::CutOff {
                    problem: problem.clone(),
                },
            };
            sent.map(|_| ())
        });
        Ok(Ok((name, answer)))
    }

    /// Receives a file. `parts` may come from anywhere, and can end early with an error, which
    /// leaves nothing behind.
    pub async fn upload(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        upload: Upload,
        mut parts: impl Parts<Item = std::result::Result<Bytes, axum::Error>> + Unpin,
    ) -> Result<Uploaded> {
        let _place = match self.take_place(by) {
            Ok(place) => place,
            Err(denied) => return Ok(Err(denied)),
        };
        let asked = match self.ask(by, sandbox, Request::Upload(upload)).await? {
            Ok(asked) => asked,
            Err(denied) => return Ok(Err(denied)),
        };
        let work = async { answered(Some(fill(asked.0, &mut parts).await?)) };
        let done = self.lasting.while_using(by, sandbox, work).await;
        if !matches!(done, Ok(Body::Found(_))) {
            // Many browsers only look at an answer once they have sent everything.
            let rest = async { while let Some(Ok(_)) = parts.next().await {} };
            let _ = timeout(LET_FINISH, rest).await;
        }
        Ok(match done {
            Ok(Body::Found(entry)) => Ok(Uploaded::Done(entry)),
            Ok(Body::Exists(entry)) => Ok(Uploaded::Exists(entry)),
            Ok(_) => Denied::unavailable(UNEXPECTED),
            Err(problem) => Err(Denied::Unavailable(problem)),
        })
    }

    fn take_place(&self, by: &SignedIn) -> std::result::Result<Place, Denied> {
        let mut now = self.now();
        let busy = now.busy.entry(by.user_id).or_default();
        if *busy >= MOST_AT_ONCE {
            return Err(Denied::Unavailable(format!(
                "You have {MOST_AT_ONCE} downloads and uploads already. Wait until one is done."
            )));
        }
        *busy += 1;
        Ok(Place(self.clone(), by.user_id))
    }

    /// An answer that `work` writes. If that doesn't end well, the browser sees that it was cut off, and
    /// what still waited here is dropped.
    ///
    /// Runs on its own, because nobody asks an answer for more while its browser is stuck.
    fn stream<Work>(place: impl Send + 'static, work: impl FnOnce(To) -> Work) -> Answer
    where
        Work: Future<Output = std::result::Result<(), String>> + Send + 'static,
    {
        let (to, from) = mpsc::channel(1);
        let work = work(To(to.clone()));
        let is_cut = Arc::new(AtomicBool::new(false));
        let cut = is_cut.clone();
        tokio::spawn(async move {
            let _place = place;
            tokio::select! {
                () = to.closed() => {}
                done = work => {
                    if done.is_ok() {
                        let _ = timeout(STALLED, to.send(None)).await;
                    } else {
                        cut.store(true, Ordering::Release);
                    }
                }
            }
        });
        Answer::from_stream(unfold(Some((from, is_cut)), async |state| {
            let (mut from, is_cut) = state?;
            match from.recv().await {
                Some(Some(part)) if !is_cut.load(Ordering::Acquire) => {
                    Some((Ok(part), Some((from, is_cut))))
                }
                Some(None) => None,
                Some(Some(_)) | None => Some((Err(io::Error::other("cut off")), None)),
            }
        }))
    }
}

/// An answer that is in memory. It keeps its places until a browser has taken all of it.
pub fn in_memory(all: Vec<u8>, places: Taken) -> Answer {
    Files::stream(places, |to| async move {
        for part in all.chunks(PART) {
            to.send(part.to_vec()).await?;
        }
        Ok(())
    })
}

/// Sends the contents of a file to the helper, which was asked for that, and returns its answer.
pub async fn fill<E>(
    stream: Stream,
    parts: &mut (impl Parts<Item = std::result::Result<Bytes, E>> + Unpin),
) -> std::result::Result<Body, String> {
    let (mut from, mut to) = split(stream);
    let send = async {
        let mut total = 0;
        loop {
            let part = timeout(STALLED, parts.next()).await;
            let part = part.map_err(|_| "The upload didn't go on.")?;
            let last = part.is_none();
            let contents = part.transpose().map_err(|_| "The upload was cut off.")?;
            let contents = contents.unwrap_or_default();
            total += contents.len() as u64;
            if total > LARGEST_UPLOAD {
                return Err(UPLOAD_TOO_LARGE.to_owned());
            }
            // Browsers send parts that fit in a message, but nothing promises that.
            let mut pieces = contents.chunks(PART).peekable();
            loop {
                let contents = pieces.next().unwrap_or_default().to_vec();
                let last = last && pieces.peek().is_none();
                let part = FilePart { contents, last };
                let sent = timeout(SILENCE, streams::write(&mut to, &part)).await;
                sent.map_err(|_| LOST_HOST)?.map_err(|_| LOST_HOST)?;
                if pieces.peek().is_none() {
                    break;
                }
            }
            if last {
                let _ = to.flush().await;
                return Ok(());
            }
        }
    };
    tokio::pin!(send);
    let mut sent = false;
    // The answer can come before everything was sent, for example if the disk is full.
    let mut reply = Box::pin(streams::read::<HelperReply>(&mut from));
    loop {
        tokio::select! {
            reply = &mut reply => {
                break match reply {
                    Ok(reply) => reply.body.ok_or(UNEXPECTED.into()),
                    Err(error) if error.kind() == io::ErrorKind::InvalidData => Err(UNEXPECTED.into()),
                    Err(_) => Err(LOST_HOST.into()),
                };
            }
            done = &mut send, if !sent => {
                done?;
                sent = true;
            }
            () = tokio::time::sleep(LAST_PARTS), if sent => {
                break Err("The sandbox isn't answering.".into());
            }
        }
    }
}

/// Where a download goes. It is complete only after `None`.
struct To(mpsc::Sender<Option<Vec<u8>>>);

impl To {
    async fn send(&self, part: Vec<u8>) -> std::result::Result<(), String> {
        let sent = timeout(STALLED, self.0.send(Some(part))).await;
        match sent {
            Ok(Ok(())) => Ok(()),
            _ => Err(STUCK.into()),
        }
    }

    /// Waits until the last part is on its way to the browser. Until then, access to it still counts.
    async fn is_taken(&self) -> std::result::Result<(), String> {
        match timeout(STALLED, self.0.reserve()).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err(STUCK.into()),
        }
    }
}

/// One of the downloads and uploads that a person may have at once.
struct Place(Files, Uuid);

impl Drop for Place {
    fn drop(&mut self) {
        let mut now = self.0.now();
        if let Some(busy) = now.busy.get_mut(&self.1) {
            *busy -= 1;
            if *busy == 0 {
                now.busy.remove(&self.1);
            }
        }
    }
}

impl Now {
    fn clean_up(&mut self) {
        self.packs.retain(|_, pack| {
            matches!(pack.progress, Progress::Running { .. }) || pack.used.elapsed() < READY_FOR
        });
    }

    /// Forgets the oldest one of a person who has too many.
    fn add(&mut self, id: Uuid, pack: Pack) {
        self.clean_up();
        let theirs = self.packs.iter().filter(|(_, one)| {
            one.owner == pack.owner && !matches!(one.progress, Progress::Running { .. })
        });
        if theirs.clone().count() >= MOST_READY
            && let Some(oldest) = theirs.min_by_key(|(_, one)| one.used).map(|(id, _)| *id)
        {
            self.packs.remove(&oldest);
        }
        self.packs.insert(id, pack);
    }

    fn pack(&mut self, by: &SignedIn, sandbox: Uuid, id: Uuid) -> Option<&Pack> {
        self.clean_up();
        let pack = self.packs.get(&id)?;
        (pack.sign_in == by.id && pack.sandbox == sandbox).then_some(pack)
    }
}

/// Shows how far a download is. However that ends, `last` is what stays.
struct Shown {
    files: Files,
    id: Uuid,
    last: Progress,
}

impl Shown {
    fn say(&self, progress: Progress) {
        if let Some(pack) = self.files.now().packs.get_mut(&self.id) {
            pack.progress = progress;
            pack.used = Instant::now();
        }
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.say(self.last.clone());
    }
}

/// Sends a whole folder as a zip. Returns how many bytes of files are in it, and how much had to
/// be left out.
async fn pack_all(
    mut asked: Asked,
    top: &[u8],
    leaves_hidden: bool,
    progress: impl Fn(u64),
    to: &To,
) -> std::result::Result<(u64, usize), String> {
    let mut names = Names::new(top);
    let mut zip = Zip::default();
    // Small files share a part.
    let mut out = Vec::new();
    let (mut count, mut total, mut left) = (0, 0, 0);
    let (mut note, mut left_out, mut more) = (String::new(), 0, 0);
    loop {
        match asked.next().await? {
            Body::Found(entry) => {
                count += 1;
                if entry.name.len() > LONGEST_PATH {
                    return Err(UNEXPECTED.into());
                }
                let (name, kind) = if entry.kind() == Kind::Folder {
                    left = 0;
                    (names.folder(&entry.name), zip::Kind::Folder)
                } else {
                    left = entry.bytes;
                    let (bytes, executable) = (entry.bytes, entry.executable);
                    let kind = zip::Kind::File { bytes, executable };
                    (names.file(&entry.name), kind)
                };
                // The helper has a lower limit, so that people hear it before the download.
                if count > MOST_PACKED || names.length() > LARGEST_NAMES {
                    return Err(TOO_MANY.into());
                }
                let (name, changed) = (&name, entry.changed);
                out.extend(zip.start(&Item {
                    name,
                    changed,
                    kind,
                }));
            }
            Body::Contents(part) if !part.is_empty() => {
                left = left.checked_sub(part.len() as u64).ok_or(UNEXPECTED)?;
                total += part.len() as u64;
                if total > LARGEST_PACK {
                    return Err(TOO_LARGE.into());
                }
                out.extend(zip.add(&part));
            }
            Body::LeftOut(one) => {
                left_out += 1;
                if left_out > MOST_PACKED {
                    return Err(TOO_MANY.into());
                }
                let is_long = one.path.len().max(one.target.len()) > LONGEST_PATH;
                if note.len() < LARGEST_NOTE && !is_long {
                    let _ = writeln!(note, "{}: {}", visible(&one.path), why(&one));
                } else {
                    more += 1;
                }
            }
            Body::Packed(_) => break,
            _ => return Err(UNEXPECTED.into()),
        }
        if out.len() >= PART {
            to.send(std::mem::take(&mut out)).await?;
            progress(total);
        }
    }
    if more > 0 {
        let _ = writeln!(note, "and {more} more");
    }
    if leaves_hidden {
        note.push_str("Hidden files, which can contain saved logins.\n");
    }
    if !note.is_empty() {
        let note = format!("These files are in the sandbox, but not in this download:\n\n{note}");
        let kind = zip::Kind::File {
            bytes: note.len() as u64,
            executable: false,
        };
        let name = &names.file(NOTE);
        let changed = time::OffsetDateTime::now_utc().unix_timestamp();
        out.extend(zip.start(&Item {
            name,
            changed,
            kind,
        }));
        out.extend(zip.add(note.as_bytes()));
    }
    out.extend(zip.finish());
    to.send(out).await?;
    Ok((total, left_out))
}

/// Why something isn't in a download, for its owner.
pub fn why(one: &LeftOut) -> String {
    match one.reason() {
        Reason::Link => format!("a link to {}", visible(&one.target)),
        Reason::Special => "not an ordinary file".into(),
        Reason::OtherDisk => "not on the sandbox's own disk".into(),
        Reason::CutShort => "changed while it was read, so only its first part is there".into(),
        Reason::Unreadable | Reason::Unspecified => "can't be read".into(),
    }
}

/// A name as text that nothing in it can disguise.
pub fn visible(name: &[u8]) -> String {
    let mut visible = String::new();
    for character in String::from_utf8_lossy(name).chars() {
        if character.is_control() || is_invisible(character) {
            let _ = write!(visible, "[U+{:04X}]", u32::from(character));
        } else {
            visible.push(character);
        }
    }
    visible
}

/// What a folder is called in its zip.
fn top(path: &[u8]) -> Vec<u8> {
    let mut parts = path.split(|byte| *byte == b'/').rev();
    let last = parts.find(|part| !part.is_empty());
    match last {
        Some(last) => last.into(),
        None if path.is_empty() => b"workspace".into(),
        None => b"sandbox".into(),
    }
}

/// Everything else has zeros early on.
fn may_be_text(start: &[u8]) -> bool {
    is_utf16(start) || !start.contains(&0)
}

fn is_utf16(start: &[u8]) -> bool {
    start.starts_with(&[0xff, 0xfe]) || start.starts_with(&[0xfe, 0xff])
}

/// Whether all of it could be read comes with it.
fn text(bytes: &[u8]) -> Option<(String, bool)> {
    if is_utf16(bytes) {
        let read = if bytes[0] == 0xff {
            |pair: &[u8]| u16::from_le_bytes([pair[0], pair[1]])
        } else {
            |pair: &[u8]| u16::from_be_bytes([pair[0], pair[1]])
        };
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(read).collect();
        let exact = String::from_utf16(&units);
        return Some(match exact {
            Ok(text) => (text, true),
            Err(_) => (String::from_utf16_lossy(&units), false),
        });
    }
    if bytes.contains(&0) {
        return None;
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let exact = std::str::from_utf8(bytes).is_ok();
    Some((String::from_utf8_lossy(bytes).into_owned(), exact))
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use flate2::read::DeflateDecoder;
    use swarm_protocol::{streams::End, v1::Entries};
    use tokio::io::duplex;

    use super::*;
    use crate::lasting::work_unless;

    /// A sandbox that answers with this.
    async fn sandbox(all: Vec<Body>) -> Asked {
        let (here, there) = duplex(1 << 20);
        let (opener, work) = streams::connect(here, End::Near(1, 0), async |_| {});
        tokio::spawn(work);
        let all = Arc::new(all);
        let (_, work) = streams::connect(there, End::Far(1, 0), move |mut stream| {
            let all = all.clone();
            async move {
                let _: HelperRequest = streams::read(&mut stream).await.unwrap();
                for body in all.iter().cloned() {
                    let reply = HelperReply { body: Some(body) };
                    if streams::write(&mut stream, &reply).await.is_err() {
                        return;
                    }
                }
            }
        });
        tokio::spawn(work);
        let mut stream = opener.open().await.unwrap();
        let request = HelperRequest::default();
        streams::write(&mut stream, &request).await.unwrap();
        Asked(stream)
    }

    /// The zip of a folder, if a sandbox says that this is in it.
    async fn pack(mut all: Vec<Body>) -> std::result::Result<Vec<u8>, String> {
        all.push(Body::Packed(Packed::default()));
        let asked = sandbox(all).await;
        let (to, mut from) = mpsc::channel(1);
        let zip = async {
            let mut zip = Vec::new();
            while let Some(Some(part)) = from.recv().await {
                zip.extend(part);
            }
            zip
        };
        let work = async {
            let to = To(to);
            pack_all(asked, b"top", false, |_| {}, &to).await
        };
        let (done, zip) = tokio::join!(work, zip);
        done.map(|_| zip)
    }

    fn long(number: usize, letter: &str) -> Vec<u8> {
        format!("{}/{number}", letter.repeat(3990)).into_bytes()
    }

    #[tokio::test]
    async fn names_can_only_take_so_much_memory() {
        let file = |number| {
            Body::Found(Entry {
                name: long(number, "a"),
                kind: Kind::File.into(),
                ..Default::default()
            })
        };
        assert!(pack((0..100).map(file).collect()).await.is_ok());
        // The first part of each is cut to what a name can have, but not what is remembered.
        let folder = |number| {
            let name = [long(number, "a/"), long(number, "")].concat();
            Body::Found(Entry {
                name: name[name.len() - 4000..].into(),
                kind: Kind::Folder.into(),
                ..Default::default()
            })
        };
        let refused = pack((0..15_000).map(folder).collect()).await;
        assert!(refused.unwrap_err().contains("too many files"));
    }

    #[tokio::test]
    async fn the_note_about_what_is_left_out_has_a_limit() {
        let left_out = |number| {
            Body::LeftOut(LeftOut {
                path: long(number, "\n"),
                reason: Reason::Link.into(),
                target: long(number, "\r"),
            })
        };
        let zip = pack((0..1000).map(left_out).collect()).await.unwrap();
        // The only file in there. Its contents follow its name and the exact time.
        let start = 30 + "top/".len() + NOTE.len() + 9;
        let mut note = String::new();
        DeflateDecoder::new(&zip[start..])
            .read_to_string(&mut note)
            .unwrap();
        assert!(note.len() < 1_100_000, "{}", note.len());
        assert!(note.starts_with("These files are in the sandbox"));
        let more = note.lines().last().unwrap();
        let lines = note.lines().count() - 3;
        assert_eq!(more, format!("and {} more", 1000 - lines));
    }

    #[tokio::test]
    async fn a_folders_listing_has_a_limit() {
        let list = async |count, name, target| {
            let entry = Entry {
                name: vec![b'a'; name],
                kind: Kind::Link.into(),
                target: vec![b'b'; target],
                ..Default::default()
            };
            let entries = Entries {
                entries: vec![entry; 10],
            };
            let mut all = vec![Body::Entries(entries); count / 10];
            all.push(Body::Listed(Listed::default()));
            match sandbox(all).await.listing().await? {
                Listing::Folder(all, _) => Ok(all.len()),
                Listing::Other(_) => Err("not a folder".to_owned()),
            }
        };
        // All that a real folder can have.
        assert_eq!(list(500, 255, LONGEST_PATH).await, Ok(500));
        assert_eq!(list(MOST_LISTED, 255, 0).await, Ok(MOST_LISTED));
        assert_eq!(list(MOST_LISTED + 10, 1, 0).await.unwrap_err(), UNEXPECTED);
        assert_eq!(list(500, 10_000, 0).await.unwrap_err(), UNEXPECTED);
        assert_eq!(list(500, 1, 10_000).await.unwrap_err(), UNEXPECTED);
        // What it takes besides its texts counts too.
        let entry = Entry::default();
        assert_eq!(size_of_entry(&entry), size_of::<Entry>());
    }

    #[tokio::test]
    async fn what_a_download_leaves_out_has_a_limit() {
        let count = async |length| {
            let one = Body::LeftOut(LeftOut {
                path: vec![b'a'; length],
                reason: Reason::Link.into(),
                target: vec![b'b'; length],
            });
            let mut all = vec![one; 150];
            all.push(Body::Packed(Packed::default()));
            let (_, shown, count) = sandbox(all).await.count().await.unwrap();
            (shown.len(), count)
        };
        assert_eq!(count(LONGEST_PATH).await, (LEFT_OUT_SHOWN, 150));
        // Those that aren't shown still count.
        assert_eq!(count(100_000).await, (5, 150));
    }

    #[tokio::test]
    async fn an_answer_keeps_its_places_until_it_was_sent() {
        let places = Places::default();
        let take = || places.take([(1, 1, "full".into())]);
        let answer = in_memory(vec![1; 3 * PART + 5], take().await.unwrap());
        let mut parts = answer.into_data_stream();
        let mut length = parts.next().await.unwrap().unwrap().len();
        assert!(timeout(Duration::from_millis(200), take()).await.is_err());
        while let Some(part) = parts.next().await {
            length += part.unwrap().len();
        }
        assert_eq!(length, 3 * PART + 5);
        assert!(take().await.is_ok());
        // Also if its browser leaves in the middle.
        drop(in_memory(vec![1; 3 * PART], take().await.unwrap()));
        assert!(take().await.is_ok());
    }

    #[tokio::test]
    async fn a_sandbox_that_never_gets_on_is_not_heard_out() {
        let file = Entry {
            bytes: 1,
            kind: Kind::File.into(),
            ..Default::default()
        };
        let nothing = Body::Contents(Vec::new());
        let zip = pack(vec![Body::Found(file.clone()), nothing.clone()]).await;
        assert_eq!(zip.unwrap_err(), UNEXPECTED);
        let mut opened = Opened {
            entry: file,
            asked: sandbox(vec![nothing, Body::Contents(vec![0])]).await,
            start: Vec::new(),
        };
        assert_eq!(opened.read_to(1).await.unwrap_err(), UNEXPECTED);
        let empty = Body::Entries(Entries::default());
        let listing = vec![empty, Body::Listed(Listed::default())];
        let listing = sandbox(listing).await.listing().await;
        assert_eq!(listing.err().unwrap(), UNEXPECTED);

        let mut endless = vec![Body::LeftOut(LeftOut::default()); MOST_PACKED + 1];
        assert_eq!(pack(endless.clone()).await.unwrap_err(), TOO_MANY);
        endless.push(Body::Packed(Packed::default()));
        let counted = sandbox(endless).await.count().await;
        assert_eq!(counted.unwrap_err(), TOO_MANY);
    }

    #[tokio::test]
    async fn problems_from_a_sandbox_hide_nothing() {
        let problem = Body::Problem("not \u{202e}found\n".into());
        let seen = sandbox(vec![problem]).await.next().await;
        assert_eq!(seen.unwrap_err(), "not [U+202E]found[U+000A]");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_download_makes_room_and_never_looks_complete() {
        let (place, freed) = tokio::sync::oneshot::channel::<()>();
        let start = Instant::now();
        let answer = Files::stream(place, |to| async move {
            for _ in 0..3 {
                to.send(vec![0; 10]).await?;
            }
            Ok(())
        });
        assert!(freed.await.is_err());
        assert_eq!(start.elapsed(), STALLED);
        let mut parts = answer.into_data_stream();
        assert!(parts.next().await.unwrap().is_err());
    }

    #[tokio::test]
    async fn a_download_ends_with_the_access_of_its_person() {
        // Whether the browser is stuck in the middle, or only the last part waits.
        for left in [100, 1] {
            let (lose, lost) = tokio::sync::oneshot::channel::<()>();
            let (place, freed) = tokio::sync::oneshot::channel::<()>();
            let answer = Files::stream(place, |to| async move {
                let lost = async { lost.await.ok().map(|()| "It stopped.".to_owned()) };
                let work = async {
                    for _ in 0..=left {
                        to.send(vec![0; 10]).await?;
                    }
                    to.is_taken().await
                };
                work_unless(lost, work).await
            });
            let mut parts = answer.into_data_stream();
            assert_eq!(parts.next().await.unwrap().unwrap().len(), 10);
            // The next one waits here now.
            tokio::time::sleep(Duration::from_millis(50)).await;
            lose.send(()).unwrap();
            // Before anyone asks for more.
            let freed = timeout(Duration::from_secs(5), freed).await;
            assert!(freed.expect("the download goes on").is_err());
            assert!(parts.next().await.unwrap().is_err(), "it goes on");
            assert!(parts.next().await.is_none());
        }
    }

    #[tokio::test]
    async fn a_download_that_ends_well_is_complete() {
        for parts in 0..4 {
            let answer = Files::stream((), |to| async move {
                for _ in 0..parts {
                    to.send(vec![0; 10]).await?;
                }
                to.is_taken().await
            });
            let all: Vec<_> = answer.into_data_stream().collect().await;
            assert_eq!(all.len(), parts);
            assert!(all.iter().all(|part| part.is_ok()));
        }
    }
}
