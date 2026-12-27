//! Shows, sends and receives the files of a sandbox. What comes from there isn't trusted, not
//! even how much it says there is. Names and contents never go to the log.

use std::{
    collections::HashMap,
    fmt::Write,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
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
    commands::LOST_HOST,
    identity::SignedIn,
    lasting::Lasting,
    picture::{self, Picture},
    sandboxes::{Denied, Sandboxes},
    zip::{self, Item, Names, Zip, is_invisible},
};

/// A sandbox that says nothing for this long won't any more.
const SILENCE: Duration = Duration::from_secs(30);
/// Counting a large folder takes a while, and says nothing meanwhile.
const LONGEST_COUNT: Duration = Duration::from_secs(120);
/// Downloads and uploads end if their browser doesn't go on for this long.
const STALLED: Duration = Duration::from_secs(5 * 60);
/// How long the reason may take after a sandbox is gone.
const FIND_OUT_WHY: Duration = Duration::from_secs(1);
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
/// How much of what a download leaves out is listed on the page, and in the zip.
const LEFT_OUT_SHOWN: usize = 100;
/// How much memory the names in one download may take, and the note about what is missing.
const LARGEST_NAMES: usize = 48 << 20;
const LARGEST_NOTE: usize = 1 << 20;
const LONGEST_PATH: usize = 4096;
const NOTE: &[u8] = b"NOT IN THIS DOWNLOAD.txt";
const PART: usize = 64 * 1024;

type Result<T> = sqlx::Result<std::result::Result<T, Denied>>;

#[derive(Clone)]
pub struct Files {
    sandboxes: Sandboxes,
    lasting: Lasting,
    now: Arc<Mutex<Now>>,
}

#[derive(Default)]
struct Now {
    /// How many downloads and uploads each person has.
    busy: HashMap<Uuid, usize>,
    packs: HashMap<Uuid, Pack>,
    attempts: HashMap<Uuid, Attempt>,
}

/// Someone tapped a link to download something. The page can't see the answer to that, so it
/// asks what became of it.
struct Attempt {
    sign_in: Uuid,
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
        let mut all = Vec::new();
        loop {
            match self.next().await? {
                // The helper never sends a list or a part with nothing in it. Someone who does could
                // go on like that forever.
                Body::Entries(more)
                    if !more.entries.is_empty()
                        && all.len() + more.entries.len() <= MOST_LISTED =>
                {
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
        let (mut left_out, mut left_out_count) = (Vec::new(), 0);
        loop {
            match self.next_within(LONGEST_COUNT).await? {
                Body::LeftOut(one) => {
                    left_out_count += 1;
                    if left_out_count > MOST_PACKED {
                        return Err(TOO_MANY.into());
                    }
                    if left_out.len() < LEFT_OUT_SHOWN {
                        left_out.push(one);
                    }
                }
                Body::Packed(packed) => return Ok((packed, left_out, left_out_count)),
                _ => return Err(UNEXPECTED.into()),
            }
        }
    }
}

fn answer(
    read: std::result::Result<io::Result<HelperReply>, tokio::time::error::Elapsed>,
) -> std::result::Result<Body, String> {
    let reply = read.map_err(|_| "The sandbox isn't answering.")?;
    answered(reply.ok().and_then(|reply| reply.body))
}

fn answered(body: Option<Body>) -> std::result::Result<Body, String> {
    match body {
        Some(Body::Problem(problem)) => {
            let start: String = problem.chars().take(300).collect();
            Err(visible(start.as_bytes()))
        }
        Some(body) => Ok(body),
        None => Err(LOST_HOST.into()),
    }
}

pub const UNEXPECTED: &str = "The sandbox gave an answer that makes no sense.";
pub const NOT_ALLOWED: &str = "You are signed out, or the server couldn't check that you aren't.";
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
        }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn ask(&self, by: &SignedIn, sandbox: Uuid, body: Request) -> Result<Asked> {
        let host = match self.sandboxes.host_of_running(by, sandbox).await? {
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
        let opened = self.while_allowed(by, sandbox, open).await;
        Ok(opened.map_err(Denied::Unavailable))
    }

    pub async fn list(&self, by: &SignedIn, sandbox: Uuid, folder: ListFolder) -> Result<Listing> {
        let mut asked = match self.ask(by, sandbox, Request::ListFolder(folder)).await? {
            Ok(asked) => asked,
            Err(denied) => return Ok(Err(denied)),
        };
        Ok(asked.listing().await.map_err(Denied::Unavailable))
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

    pub async fn view(&self, by: &SignedIn, sandbox: Uuid, path: Vec<u8>) -> Result<(Entry, View)> {
        let mut opened = match self.open(by, sandbox, path).await? {
            Ok(opened) => opened,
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
            .map(|view| (opened.entry, view))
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
                Ok(())
            };
            files.while_allowed(&by, sandbox, work).await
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
            match self.while_allowed(by, sandbox, asked.count()).await {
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
        let theirs = attempts.iter().filter(|(_, one)| one.sign_in == by.id);
        if theirs.clone().count() >= MOST_ATTEMPTS
            && let Some(oldest) = theirs.min_by_key(|(_, one)| one.at).map(|(id, _)| *id)
        {
            attempts.remove(&oldest);
        }
        let one = Attempt {
            sign_in: by.id,
            at: Instant::now(),
            now: started,
        };
        attempts.insert(attempt, one);
    }

    pub fn attempt(&self, by: &SignedIn, attempt: Uuid) -> Start {
        let now = self.now();
        let found = now.attempts.get(&attempt);
        found
            .filter(|one| one.sign_in == by.id)
            .map_or(Start::Waiting, |one| one.now.clone())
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
            let work = pack_all(asked, &top, pack.leaves_hidden, progress, &to);
            let sent = files.while_allowed(&by, sandbox, work).await;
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
        let done = self.while_allowed(by, sandbox, work).await;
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

    /// Drops `work` once the person may not use the sandbox any more, and says why.
    async fn while_allowed<T>(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        work: impl Future<Output = std::result::Result<T, String>>,
    ) -> std::result::Result<T, String> {
        let lost = self.lasting.clone().sandbox_lost(by.clone(), sandbox);
        tokio::pin!(lost);
        let ended = tokio::select! {
            biased;
            why = &mut lost => return Err(why.unwrap_or(NOT_ALLOWED.into())),
            ended = work => ended,
        };
        match ended {
            // A sandbox that stops can be quicker than whoever knows why.
            Err(problem) if problem == LOST_HOST => match timeout(FIND_OUT_WHY, lost).await {
                Ok(Some(why)) => Err(why),
                _ => Err(problem),
            },
            ended => ended,
        }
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

    /// An answer that `work` writes. A browser sees that it was cut off unless `work` ends well.
    /// Runs on its own, because nobody asks an answer for more while its browser is stuck.
    fn stream<Work>(place: impl Send + 'static, work: impl FnOnce(To) -> Work) -> Answer
    where
        Work: Future<Output = std::result::Result<(), String>> + Send + 'static,
    {
        let (to, from) = mpsc::channel(1);
        let work = work(To(to.clone()));
        tokio::spawn(async move {
            let _place = place;
            tokio::select! {
                () = to.closed() => {}
                done = work => {
                    if done.is_ok() {
                        let _ = timeout(STALLED, to.send(None)).await;
                    }
                }
            }
        });
        Answer::from_stream(unfold(Some(from), async |from| {
            let mut from = from?;
            match from.recv().await {
                Some(Some(part)) => Some((Ok(part), Some(from))),
                Some(None) => None,
                None => Some((Err(io::Error::other("cut off")), None)),
            }
        }))
    }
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
            () = tokio::time::sleep(SILENCE), if sent => {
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
            _ => Err("The browser didn't go on with it.".into()),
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
                if note.len() < LARGEST_NOTE {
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
        assert_eq!(parts.next().await.unwrap().unwrap().len(), 10);
        assert!(parts.next().await.unwrap().is_err());
    }
}
