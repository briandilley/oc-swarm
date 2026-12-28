//! Starts and ends the OpenCode of each person, and passes connections on. It never looks into those.

mod addresses;
mod people;
mod running;
mod user;

use std::{
    collections::HashMap,
    env,
    fs::{self, Permissions},
    io,
    os::unix::fs::{PermissionsExt, chown},
    process::{ExitCode, Stdio},
    sync::{
        Arc, Mutex as Now, MutexGuard,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use nix::sys::stat::{Mode, umask};
use swarm_phones::{Answer, Ask, Why, answer, asked};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, copy, split},
    net::{UnixListener, UnixStream},
    process::Command,
    sync::{Mutex, OwnedSemaphorePermit, mpsc, watch},
    time::{MissedTickBehavior, interval, timeout},
};
use uuid::Uuid;

use addresses::NUMBERS;
use running::Running;

const OPENCODE: &str = "/bin/opencode";
const SOCKET: &str = "/run/phones/keeper.sock";
/// The server's user in its own container.
const SERVER: u32 = 65_532;
/// Without connections, before it ends.
const UNUSED: Duration = Duration::from_secs(600);
/// How often to look for that, and for how much memory each has.
const LOOK: Duration = Duration::from_secs(5);
/// In bytes. Usually it needs less than 400 MB.
const MOST_MEMORY: u64 = 1024 * 1024 * 1024;
/// What each may need when all of them do something. So 2 GB are enough for six.
const USUAL_MEMORY: u64 = 340 * 1024 * 1024;
/// The server says at once what it wants.
const PATIENCE: Duration = Duration::from_secs(10);

pub fn main() -> ExitCode {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let number = |text: &str| {
        let number = text.parse().ok().filter(|number| NUMBERS.contains(number));
        number.ok_or(io::Error::from(io::ErrorKind::InvalidInput))
    };
    let words: Vec<_> = arguments.iter().map(String::as_str).collect();
    let done = match words[..] {
        [] => keep(),
        // The keeper starts itself with these.
        ["start", one] => number(one).and_then(|one| {
            user::hold_own_place()?;
            Err(user::become_opencode(one))
        }),
        ["end", one] => number(one).and_then(user::end_all),
        ["empty", one] => number(one).and_then(user::empty_home),
        _ => Err(io::Error::other("It takes no arguments.")),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("The keeper of phones ({}): {error}", words.join(" "));
            ExitCode::FAILURE
        }
    }
}

/// Runs this program again, which then does this as somebody's Linux user.
async fn run_as(what: &str, number: u32) -> io::Result<()> {
    let done = Command::new("/proc/self/exe")
        .args([what, &number.to_string()])
        .env_clear()
        .stdin(Stdio::null())
        .status()
        .await?;
    let failed = || io::Error::other(format!("can't {what} what user {number} has"));
    done.success().then_some(()).ok_or_else(failed)
}

fn keep() -> io::Result<()> {
    addresses::separate()?;
    // Nobody else reads what the keeper makes, unless it says so.
    umask(Mode::from_bits_truncate(0o077));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let keeper = Arc::new(Keeper::new().await?);
        let socket = keeper.listen()?;
        println!(
            "Ready for the phones of up to {} people at once.",
            keeper.most
        );
        tokio::spawn(keeper.clone().watch());
        loop {
            match socket.accept().await {
                Ok((stream, _)) => _ = tokio::spawn(keeper.clone().hear(stream)),
                Err(error) => {
                    eprintln!("The server can't connect: {error}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    })
}

struct Keeper {
    open_code: String,
    most: usize,
    unused: Duration,
    server: u32,
    people: Mutex<HashMap<Uuid, Arc<Person>>>,
    /// Held by whoever decides which OpenCode may start and which has to end for that.
    room: Mutex<()>,
    asks: mpsc::UnboundedSender<Asked>,
    asked: Mutex<mpsc::UnboundedReceiver<Asked>>,
}

/// A plugin that wants something from the server.
struct Asked {
    person: Uuid,
    stream: UnixStream,
    here: watch::Receiver<()>,
    _place: OwnedSemaphorePermit,
}

struct Person {
    id: Uuid,
    number: u32,
    /// Held while it starts or ends.
    opencode: Mutex<Option<Running>>,
    /// Whether it takes one of the places, also while it starts or ends.
    has_place: AtomicBool,
    uses: Now<Uses>,
    /// Says yes once the person has to go.
    leaves: watch::Sender<bool>,
}

struct Uses {
    connections: usize,
    /// When the last one ended.
    since: Instant,
}

/// Counts as use as long as it exists.
struct Use(Arc<Person>);

impl Use {
    fn begin(person: &Arc<Person>) -> Self {
        person.uses().connections += 1;
        Self(person.clone())
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        let mut uses = self.0.uses();
        uses.connections -= 1;
        uses.since = Instant::now();
    }
}

impl Person {
    fn new(id: Uuid, number: u32) -> Arc<Self> {
        Arc::new(Self {
            id,
            number,
            opencode: Mutex::new(None),
            has_place: AtomicBool::new(false),
            uses: Now::new(Uses {
                connections: 0,
                since: Instant::now(),
            }),
            leaves: watch::channel(false).0,
        })
    }

    fn uses(&self) -> MutexGuard<'_, Uses> {
        self.uses.lock().expect("nothing panics while it has this")
    }

    /// How long nobody has used it, if so.
    fn unused(&self) -> Option<Duration> {
        let uses = self.uses();
        (uses.connections == 0).then(|| uses.since.elapsed())
    }

    fn say(&self, what: &str) {
        println!("The OpenCode of user {} {what}.", self.number);
    }

    /// Its place is free only once nothing of it runs any more.
    async fn end(&self, opencode: &mut Option<Running>, why: &str) -> io::Result<()> {
        if let Some(running) = opencode {
            self.say(why);
            running.end().await?;
        }
        *opencode = None;
        self.has_place.store(false, SeqCst);
        Ok(())
    }
}

impl Keeper {
    async fn new() -> io::Result<Self> {
        let setting = |name: &str| match env::var(name) {
            Ok(value) if !value.is_empty() => {
                let wrong = |_| io::Error::other(format!("{name} has to be a number"));
                value.parse::<u32>().map(Some).map_err(wrong)
            }
            _ => Ok(None),
        };
        let (known, unfinished) = people::everyone()?;
        for number in unfinished {
            people::delete(number).await?;
        }
        let people = known
            .into_iter()
            .map(|(id, number)| (id, Person::new(id, number)));
        let (asks, asked) = mpsc::unbounded_channel();
        let most = setting("SWARM_PHONES_MOST")?.map(|most| most as usize);
        let unused = setting("SWARM_PHONES_UNUSED")?.map(|it| Duration::from_secs(it.into()));
        Ok(Self {
            open_code: fs::read_to_string("/swarm/version")?.trim().into(),
            most: most.unwrap_or_else(usual_most).max(1),
            unused: unused.unwrap_or(UNUSED),
            server: setting("SWARM_PHONES_SERVER")?.unwrap_or(SERVER),
            people: Mutex::new(people.collect()),
            room: Mutex::new(()),
            asks,
            asked: Mutex::new(asked),
        })
    }

    /// Only the server's user can connect.
    fn listen(&self) -> io::Result<UnixListener> {
        match fs::remove_file(SOCKET) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let socket = UnixListener::bind(SOCKET)?;
        fs::set_permissions(SOCKET, Permissions::from_mode(0o600))?;
        chown(SOCKET, Some(self.server), Some(self.server))?;
        Ok(socket)
    }

    async fn hear(self: Arc<Self>, mut server: UnixStream) {
        // Whoever ends a connection early has a reason, and that is nothing for the log.
        let Ok(Ok(Some(ask))) = timeout(PATIENCE, asked(&mut server)).await else {
            return;
        };
        let answered = match ask {
            Ask::About => self.about().await,
            Ask::Open { person } => match self.open(person, &mut server).await {
                Ok(()) => return,
                Err(why) => Answer::Refused { why },
            },
            Ask::Serve => return self.serve(server).await,
            Ask::Forget { person } => self.forget(|id| *id == person).await,
            Ask::Keep { people } => self.forget(|id| !people.contains(id)).await,
        };
        let _ = answer(&mut server, &answered).await;
    }

    async fn about(&self) -> Answer {
        let people = self.people.lock().await;
        let running = people.values().filter(|one| one.has_place.load(SeqCst));
        Answer::About {
            open_code: self.open_code.clone(),
            most: self.most as u32,
            running: running.map(|one| one.id).collect(),
        }
    }

    async fn open(&self, person: Uuid, server: &mut UnixStream) -> Result<(), Why> {
        let person = self.person(person).await.map_err(|error| {
            eprintln!("Can't make a user for someone: {error}");
            Why::Broken
        })?;
        // From here on, so that it doesn't end for someone else as soon as it has started.
        let _use = Use::begin(&person);
        let (opencode, password, mut here) = {
            let mut opencode = person.opencode.lock().await;
            // Whoever left while this waited has nothing here any more, and their number can be someone else's.
            if *person.leaves.borrow() {
                return Err(Why::Broken);
            }
            let running = self.running(&person, &mut opencode).await?;
            let stream = running.connect().await.map_err(|_| Why::Broken)?;
            (stream, running.password.clone(), running.here())
        };
        let home = people::home_of(person.number);
        let opened = Answer::Opened {
            password,
            machines: home.join("data/oc-swarm/sessions").display().to_string(),
        };
        if answer(server, &opened).await.is_ok() {
            tokio::select! {
                () = both_ways(server, opencode) => {}
                _ = here.changed() => {}
            }
        }
        Ok(())
    }

    async fn person(&self, id: Uuid) -> io::Result<Arc<Person>> {
        let mut people = self.people.lock().await;
        if let Some(person) = people.get(&id) {
            return Ok(person.clone());
        }
        let is_free = |number: &u32| people.values().all(|one| one.number != *number);
        let number = NUMBERS.into_iter().find(is_free);
        let number = number.ok_or(io::Error::other("there are too many people"))?;
        if let Err(error) = people::make(id, number) {
            people::delete(number).await?;
            return Err(error);
        }
        let person = Person::new(id, number);
        people.insert(id, person.clone());
        Ok(person)
    }

    /// The person's OpenCode, which starts now if it has to.
    async fn running<'a>(
        &self,
        person: &Arc<Person>,
        opencode: &'a mut Option<Running>,
    ) -> Result<&'a mut Running, Why> {
        let broken = |error: io::Error| {
            person.say(&format!("doesn't work: {error}"));
            Why::Broken
        };
        if opencode.as_mut().is_some_and(Running::has_ended) {
            let ended = person.end(opencode, "ended by itself").await;
            ended.map_err(broken)?;
        }
        if opencode.is_none() {
            self.make_room(person).await?;
            let (id, asks) = (person.id, self.asks.clone());
            let mut leaves = person.leaves.subscribe();
            let started = tokio::select! {
                // First, so that nothing starts for someone who has to go.
                biased;
                _ = leaves.wait_for(|leaves| *leaves) => Err(io::Error::other("its person left")),
                started = Running::start(person.number, move |stream, place, here| {
                    // Fails only when the keeper ends.
                    let _ = asks.send(Asked { person: id, stream, here, _place: place });
                }) => started,
            };
            match started {
                Ok(running) => {
                    person.say("started");
                    *opencode = Some(running);
                }
                Err(error) => {
                    let why = broken(error);
                    // Something of it may still run, and then its place isn't free.
                    running::end_all(person.number).await.map_err(broken)?;
                    person.has_place.store(false, SeqCst);
                    return Err(why);
                }
            }
        }
        opencode.as_mut().ok_or(Why::Broken)
    }

    /// Takes a place for this person. If there is none, the one that nobody has used for longest ends.
    async fn make_room(&self, person: &Person) -> Result<(), Why> {
        let _room = self.room.lock().await;
        let running: Vec<_> = {
            let people = self.people.lock().await;
            let all = people.values().filter(|one| one.has_place.load(SeqCst));
            all.cloned().collect()
        };
        if running.len() >= self.most {
            let mut unused: Vec<_> = running
                .iter()
                .filter_map(|one| Some((one.unused()?, one)))
                .collect();
            unused.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
            let mut has_room = false;
            for (_, one) in unused {
                let Ok(mut opencode) = one.opencode.try_lock() else {
                    continue;
                };
                // Someone may have come back to it just now.
                if one.unused().is_none() {
                    continue;
                }
                match one.end(&mut opencode, "ends for someone else").await {
                    Ok(()) => {
                        has_room = true;
                        break;
                    }
                    Err(error) => one.say(&format!("doesn't end: {error}")),
                }
            }
            if !has_room {
                return Err(Why::Full);
            }
        }
        person.has_place.store(true, SeqCst);
        Ok(())
    }

    /// Gives the server the next plugin that wants something.
    async fn serve(&self, mut server: UnixStream) {
        let next = async { self.asked.lock().await.recv().await };
        let asked = tokio::select! {
            next = next => next,
            // The server says nothing before that, so it's gone.
            _ = server.read_u8() => return,
        };
        let Some(Asked {
            person,
            stream,
            mut here,
            _place,
        }) = asked
        else {
            return;
        };
        tokio::select! {
            () = async {
                if answer(&mut server, &Answer::Asked { person }).await.is_ok() {
                    both_ways(&mut server, stream).await;
                }
            } => {}
            _ = here.changed() => {}
        }
    }

    /// Ends the OpenCode of all these people and deletes what they have here.
    async fn forget(&self, goes: impl Fn(&Uuid) -> bool) -> Answer {
        let mut all_gone = true;
        let going: Vec<_> = {
            let people = self.people.lock().await;
            let all = people.values().filter(|one| goes(&one.id));
            all.cloned().collect()
        };
        for person in &going {
            person.leaves.send_replace(true);
        }
        for person in going {
            let mut opencode = person.opencode.lock().await;
            // Someone else forgot them while this waited. Their number can already be another person's.
            let known = self.people.lock().await.get(&person.id).cloned();
            if !known.is_some_and(|known| Arc::ptr_eq(&known, &person)) {
                continue;
            }
            let gone = async {
                person.end(&mut opencode, "ends with its person").await?;
                // Nothing in there runs any more, but something of an earlier keeper might.
                running::end_all(person.number).await?;
                people::delete(person.number).await
            };
            match gone.await {
                // Only now, so that nobody gets the same number before.
                Ok(()) => _ = self.people.lock().await.remove(&person.id),
                Err(error) => {
                    all_gone = false;
                    person.leaves.send_replace(false);
                    person.say(&format!("isn't gone: {error}"));
                }
            }
        }
        if all_gone {
            Answer::Done
        } else {
            Answer::Refused { why: Why::Broken }
        }
    }

    async fn watch(self: Arc<Self>) {
        let mut often = interval(LOOK.min(self.unused));
        often.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            often.tick().await;
            let all: Vec<_> = self.people.lock().await.values().cloned().collect();
            for person in all {
                let Ok(mut opencode) = person.opencode.try_lock() else {
                    continue;
                };
                let Some(running) = opencode.as_mut() else {
                    continue;
                };
                let why = if running.has_ended() {
                    "ended by itself"
                } else if running::memory_of(person.number).is_ok_and(|it| it > MOST_MEMORY) {
                    "has too much memory and ends"
                } else if person.unused().is_some_and(|time| time >= self.unused) {
                    "ends, because nobody uses it"
                } else {
                    continue;
                };
                if let Err(error) = person.end(&mut opencode, why).await {
                    person.say(&format!("doesn't end: {error}"));
                }
            }
        }
    }
}

/// How many fit into the memory that this container may have.
fn usual_most() -> usize {
    let limit = fs::read_to_string("/sys/fs/cgroup/memory.max");
    let limit = limit
        .ok()
        .and_then(|limit| limit.trim().parse::<u64>().ok());
    limit.map_or(6, |limit| (limit / USUAL_MEMORY) as usize)
}

/// Until either side ends. Neither of them has anything more to say to the other then.
async fn both_ways(one: &mut UnixStream, other: impl AsyncRead + AsyncWrite) {
    let ((mut from_one, mut to_one), (mut from_other, mut to_other)) = (split(one), split(other));
    tokio::select! {
        _ = copy(&mut from_one, &mut to_other) => {}
        _ = copy(&mut from_other, &mut to_one) => {}
    }
}
