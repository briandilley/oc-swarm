//! Terminals that people open. Each goes on while nobody looks, for as long as this helper
//! runs. Nothing that is typed or shown there leaves the memory of this process, except to
//! the one page that shows it.
//!
//! Each terminal has a supervisor, like a command. Unlike there, everything that was started
//! in a terminal ends with its shell. The worker can start a program in place of the shell.
//! How to open one is in a file for each system.

#[cfg(target_os = "linux")]
#[path = "terminals/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "terminals/macos.rs"]
mod system;

use std::{
    collections::VecDeque,
    env::{split_paths, var_os},
    ffi::OsString,
    io::{self, ErrorKind, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{fs::PermissionsExt, net::UnixStream, process::CommandExt},
    },
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use rustix::{
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    process::{Pid, Signal, WaitOptions, ioctl_tiocsctty, setsid, wait},
    termios::{Winsize, tcsetwinsize},
};
use swarm_protocol::{
    shares::Shares,
    streams::{self, Stream},
    v1::{
        EndTerminals, ShowTerminal, StartTerminal, Terminal as Listed, TerminalBusy, TerminalInput,
        TerminalMoved, TerminalShown, TerminalSize, Terminals, end_terminals::Which,
        helper_reply::Body,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf, unix::AsyncFd},
    process::Child,
    select,
    signal::unix::{SignalKind, signal},
    sync::{Notify, oneshot, watch},
    time::{Instant, sleep, sleep_until, timeout},
};

use crate::{
    DONE, Replies, Stop,
    commands::{GRACE, code, end_family, receive_file, send_file, start_in},
    kept::Kept,
    memory,
    processes::{self, Family},
    programs,
};

pub const SUPERVISE: &str = "terminal";
pub const ENTER: &str = "enter-terminal";
/// What comes after `SUPERVISE` if people get a shell there.
pub const SHELL: &str = "shell";

const MOST_TERMINALS: usize = 8;
const MOST_KEPT: usize = 512 * 1024;
/// How much more than a page has shown it gets, so that it never has to catch up for long.
const MOST_AHEAD: u64 = 256 * 1024;
/// How much typing may wait for a program that doesn't read it.
const MOST_WAITING: usize = 1024 * 1024;
const PART: usize = 32 * 1024;
/// A page that shows nothing of what it got for this long is gone.
const SILENCE: Duration = Duration::from_secs(15);
/// A terminal that no person used for this long ends, unless its start says otherwise.
const FORGOTTEN: Duration = Duration::from_secs(24 * 60 * 60);
/// Programs that didn't notice one change of the size may notice two.
const BETWEEN_SIZES: Duration = Duration::from_millis(50);
const GONE: &str =
    "This terminal isn't running any more. It ends when its sandbox or its host restarts.";

static ALL: Mutex<Vec<Arc<Terminal>>> = Mutex::new(Vec::new());
/// Endless output leaves the processor and the connection to others, even while nobody looks.
static SHARES: Mutex<Shares<String>> = Mutex::new(Shares::new());

struct Terminal {
    id: String,
    number: u32,
    folder: String,
    /// Our end. What is written here is typed, and what is read here is shown.
    screen: AsyncFd<OwnedFd>,
    state: Mutex<State>,
    /// For `keep`, after something here changed what it has to do.
    wake: Notify,
    /// For pages, after there is more to show, and for whoever waits for its end.
    changed: watch::Sender<()>,
}

struct State {
    kept: Kept,
    typed: VecDeque<u8>,
    size: (u16, u16),
    /// The page that shows it, or did last.
    page: String,
    /// How many bytes that page typed.
    taken: u64,
    sign_in: String,
    view: Option<View>,
    /// Counts views, so that an old one can't be taken for the one now.
    views: u64,
    /// When a person last did something here.
    used: Instant,
    /// It ends once no person used it for this long.
    forgotten_after: Duration,
    /// Who wants to know whether more than the shell runs, and who waits for the answer.
    asking: Vec<oneshot::Sender<bool>>,
    asked: Vec<oneshot::Sender<bool>>,
    ending: bool,
    ended: Option<i32>,
}

struct View {
    number: u64,
    shown: u64,
    /// When it last showed something, or had shown everything.
    progress: Instant,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn start(start: StartTerminal) -> Result<Body, Stop> {
    let folder = start_in(&start.folder)?;
    let command = if start.command.is_empty() {
        let Some(shell) = shell() else {
            let problem = "The image of this sandbox has no shell, so there is no terminal.";
            return Err(Stop::Problem(problem.into()));
        };
        vec![shell.into()]
    } else {
        start.command.iter().map(OsString::from).collect()
    };
    // Held until the end, so that two don't take the same place.
    let mut all = lock(&ALL);
    if all.iter().any(|one| one.id == start.id) {
        return Ok(DONE);
    }
    if all.len() >= MOST_TERMINALS {
        return Err(Stop::Problem(format!(
            "This sandbox has {MOST_TERMINALS} terminals already. Close one first."
        )));
    }
    let is_free = |number: &u32| all.iter().all(|one| one.number != *number);
    let number = (1..).find(is_free).unwrap_or_default();
    let started = Terminal::start(start, number, folder, &command);
    let (terminal, control, supervisor) =
        started.map_err(|error| Stop::Problem(format!("The terminal can't start: {error}.")))?;
    all.push(terminal.clone());
    tokio::spawn(terminal.keep(control, supervisor));
    Ok(DONE)
}

fn shell() -> Option<PathBuf> {
    let path = var_os("PATH").unwrap_or_default();
    let runs = |file: &PathBuf| {
        let found = file.metadata();
        found.is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
    };
    let mut all = system::SHELLS
        .iter()
        .flat_map(|name| split_paths(&path).map(move |folder| folder.join(name)));
    all.find(runs)
}

pub fn list(with_programs: bool) -> Body {
    let describe = |one: &Arc<Terminal>| Listed {
        id: one.id.clone(),
        number: one.number,
        folder: one.folder.clone(),
        idle_seconds: lock(&one.state).used.elapsed().as_secs(),
    };
    let mut terminals: Vec<_> = lock(&ALL).iter().map(describe).collect();
    terminals.sort_by_key(|one| one.number);
    Body::Terminals(Terminals {
        terminals,
        programs: with_programs.then(programs::running),
    })
}

pub async fn end(end: EndTerminals) -> Result<Body, Stop> {
    let is_meant = |one: &Arc<Terminal>| match &end.which {
        Some(Which::Id(id)) => one.id == *id,
        Some(Which::SignIn(sign_in)) => lock(&one.state).sign_in == *sign_in,
        Some(Which::All(all)) => *all,
        None => false,
    };
    let mut meant = lock(&ALL).clone();
    meant.retain(is_meant);
    if end.unless_busy {
        for terminal in &meant {
            if terminal.is_busy().await {
                return Ok(Body::TerminalBusy(TerminalBusy {}));
            }
        }
    }
    // All of them at once, because each may take a while.
    for terminal in &meant {
        lock(&terminal.state).ending = true;
        terminal.wake.notify_one();
    }
    for terminal in &meant {
        let mut changed = terminal.changed.subscribe();
        while lock(&terminal.state).ended.is_none() {
            let _ = changed.changed().await;
        }
    }
    Ok(DONE)
}

/// Shows a terminal to one page until that leaves, or until there is nothing more to show.
pub async fn show(
    show: ShowTerminal,
    from: &mut ReadHalf<Stream>,
    replies: &mut Replies,
) -> Result<Body, Stop> {
    let found = lock(&ALL).iter().find(|one| one.id == show.id).cloned();
    let terminal = found.ok_or_else(|| Stop::Problem(GONE.into()))?;
    let Some((looking, shown, redraw)) = terminal.look(&show) else {
        return Ok(Body::TerminalMoved(TerminalMoved {}));
    };
    let place = shown.from;
    replies.send(Body::TerminalShown(shown)).await?;
    let redraw = async {
        if redraw {
            terminal.redraw().await;
        }
        std::future::pending::<()>().await;
    };
    select! {
        result = looking.output(place, replies) => result,
        stop = looking.input(from) => Err(stop),
        () = redraw => Err(Stop::Canceled),
    }
}

impl Terminal {
    fn start(
        start: StartTerminal,
        number: u32,
        folder: PathBuf,
        command: &[OsString],
    ) -> io::Result<(Arc<Self>, tokio::net::UnixStream, Child)> {
        let (screen, inside) = system::open()?;
        fcntl_setfl(&screen, fcntl_getfl(&screen)? | OFlags::NONBLOCK)?;
        let size = allowed(start.size.unwrap_or_default());
        set_size(&screen, size)?;
        let (control, its_control) = UnixStream::pair()?;
        send_file(&control, Some(inside))?;
        control.set_nonblocking(true)?;
        let mut supervisor = crate::supervisor(true)?;
        if let ([shell], true) = (command, start.command.is_empty()) {
            supervisor.env("SHELL", shell);
        }
        let kind = if start.command.is_empty() {
            SHELL
        } else {
            "program"
        };
        let supervisor = supervisor
            .args([SUPERVISE, kind])
            .args(command)
            .current_dir(&folder)
            // Signing in runs a program that we chose, and gets a password.
            .envs(crate::environment(start.command.is_empty()))
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            // It ends everything once the other end closes, however that happens.
            .stdin(OwnedFd::from(its_control))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        #[allow(
            deprecated,
            reason = "it is only unsafe for types that can change their file"
        )]
        let screen = AsyncFd::new(screen)?;
        let terminal = Self {
            id: start.id,
            number,
            folder: folder.to_string_lossy().into_owned(),
            screen,
            state: Mutex::new(State {
                kept: Kept::new(MOST_KEPT),
                typed: VecDeque::new(),
                size,
                page: String::new(),
                taken: 0,
                sign_in: start.sign_in,
                view: None,
                views: 0,
                used: Instant::now(),
                forgotten_after: match start.forgotten_after_seconds {
                    0 => FORGOTTEN,
                    seconds => Duration::from_secs(seconds.into()),
                },
                asking: Vec::new(),
                asked: Vec::new(),
                ending: false,
                ended: None,
            }),
            wake: Notify::new(),
            changed: watch::Sender::new(()),
        };
        let control = tokio::net::UnixStream::from_std(control)?;
        Ok((Arc::new(terminal), control, supervisor))
    }

    /// Reads and writes until everything in the terminal has ended.
    async fn keep(self: Arc<Self>, mut control: tokio::net::UnixStream, mut supervisor: Child) {
        let mut buffer = vec![0; PART];
        let mut said = Vec::new();
        let mut code = None;
        let mut read_after = Instant::now();
        let mut kill_at = None;
        loop {
            let now = Instant::now();
            let next = lock(&self.state).next(now);
            if next.left {
                self.changed.send_replace(());
            }
            if next.ask {
                // A few bytes, which always fit.
                let _ = control.write_all(b"?").await;
            }
            if next.end && kill_at.is_none() {
                let _ = control.shutdown().await;
                kill_at = Some(now + 3 * GRACE);
            }
            if kill_at.is_some_and(|at| now >= at) {
                // Something in there keeps it from doing its work.
                let _ = supervisor.start_kill();
            }
            let wait = next.read && now < read_after;
            let until = [Some(next.look_at), kill_at, wait.then_some(read_after)];
            let until = until.into_iter().flatten().filter(|at| *at > now).min();
            select! {
                () = self.wake.notified() => {}
                ready = self.screen.readable(), if next.read && !wait => {
                    let Ok(mut ready) = ready else { continue };
                    let read = ready.try_io(|screen| read_all(screen.get_ref(), &mut buffer));
                    // It may have waited here for hours.
                    let now = Instant::now();
                    match read {
                        Ok(Ok(length @ 1..)) => {
                            read_after = lock(&SHARES).after(&self.id, length, now.into()).into();
                            lock(&self.state).add(&buffer[..length], now);
                            self.changed.send_replace(());
                        }
                        // No program has it open right now.
                        Ok(_) => read_after = now + Duration::from_millis(100),
                        Err(_) => {}
                    }
                }
                ready = self.screen.writable(), if !next.typed.is_empty() => {
                    let Ok(mut ready) = ready else { continue };
                    let write = |screen: &AsyncFd<OwnedFd>| {
                        Ok(rustix::io::write(screen.get_ref(), &next.typed)?)
                    };
                    if let Ok(written) = ready.try_io(write) {
                        let length = written.unwrap_or(next.typed.len());
                        lock(&self.state).typed.drain(..length);
                    }
                }
                read = control.read_buf(&mut said) => {
                    if !matches!(read, Ok(1..)) {
                        break;
                    }
                    while let Some((message, rest)) = said.split_first_chunk::<5>() {
                        let [kind, number @ ..] = *message;
                        let number = i32::from_ne_bytes(number);
                        said = rest.to_vec();
                        if kind == Said::Ended as u8 {
                            code = Some(number);
                        } else {
                            for asked in lock(&self.state).asked.drain(..) {
                                let _ = asked.send(number > 0);
                            }
                        }
                    }
                }
                () = sleep_until(until.unwrap_or(now + SILENCE)) => {}
            }
        }
        let _ = supervisor.wait().await;
        // The last words. Much less than what is kept, so whoever looks misses nothing.
        let rest = read_all(self.screen.get_ref(), &mut buffer).unwrap_or_default();
        lock(&ALL).retain(|one| !Arc::ptr_eq(one, &self));
        let mut state = lock(&self.state);
        state.add(&buffer[..rest], Instant::now());
        // It says nothing if something else ended it.
        state.ended = Some(code.unwrap_or(128 + Signal::KILL.as_raw()));
        state.asking.clear();
        state.asked.clear();
        drop(state);
        self.changed.send_replace(());
    }

    async fn is_busy(&self) -> bool {
        let (answer, busy) = oneshot::channel();
        lock(&self.state).asking.push(answer);
        self.wake.notify_one();
        match timeout(GRACE, busy).await {
            Ok(Ok(busy)) => busy,
            // It has just ended.
            Ok(Err(_)) => false,
            Err(_) => true,
        }
    }

    /// Makes this page the one that shows the terminal, unless it only connects again and
    /// another one has taken over. Also says whether the screen has to be drawn again.
    fn look(&self, show: &ShowTerminal) -> Option<(Looking<'_>, TerminalShown, bool)> {
        let now = Instant::now();
        let mut state = lock(&self.state);
        if show.again && state.page != show.page {
            return None;
        }
        if !show.again {
            state.used = now;
        }
        if state.page != show.page {
            state.page.clone_from(&show.page);
            state.taken = 0;
        }
        state.sign_in.clone_from(&show.sign_in);
        let (start, end) = (state.kept.start(), state.kept.end());
        let have = show.have.filter(|have| (start..=end).contains(have));
        let from = have.unwrap_or(start);
        state.views += 1;
        state.view = Some(View {
            number: state.views,
            shown: from,
            progress: now,
        });
        let same_size = !self.resize(&mut state, show.size);
        let fresh = have.is_none();
        let shown = TerminalShown {
            from,
            fresh,
            before: if fresh {
                state.kept.before()
            } else {
                Vec::new()
            },
            old_until: end,
            // Nothing more of it arrives through an earlier connection from here on.
            taken: state.taken,
        };
        let redraw = fresh && start > 0 && same_size && state.kept.on_second_screen();
        let looking = Looking {
            terminal: self,
            number: state.views,
        };
        drop(state);
        self.changed.send_replace(());
        self.wake.notify_one();
        Some((looking, shown, redraw))
    }

    /// Says whether it changed. The system then tells the programs.
    fn resize(&self, state: &mut State, size: Option<TerminalSize>) -> bool {
        let size = size.map_or(state.size, allowed);
        let changed = size != state.size;
        if changed && set_size(self.screen.get_ref(), size).is_ok() {
            state.size = size;
        }
        changed
    }

    /// Makes a program draw its whole screen, because the start of that isn't kept.
    async fn redraw(&self) {
        let (columns, rows) = lock(&self.state).size;
        let _ = set_size(
            self.screen.get_ref(),
            (columns, rows.saturating_sub(1).max(1)),
        );
        sleep(BETWEEN_SIZES).await;
        // It may have changed in the meantime.
        let size = lock(&self.state).size;
        let _ = set_size(self.screen.get_ref(), size);
    }
}

/// What `keep` does next.
struct Next {
    read: bool,
    typed: Vec<u8>,
    ask: bool,
    end: bool,
    /// Whether a page just turned out to be gone.
    left: bool,
    /// When to ask again if nothing happens.
    look_at: Instant,
}

impl State {
    fn next(&mut self, now: Instant) -> Next {
        let end = self.kept.end();
        let silent = |view: &View| view.shown < end && now >= view.progress + SILENCE;
        let left = self.view.take_if(|view| silent(view)).is_some();
        let forgotten_at = self.used + self.forgotten_after;
        self.ending |= now >= forgotten_at;
        let waiting = self.view.as_ref().filter(|view| view.shown < end);
        let silent_at = waiting.map(|view| view.progress + SILENCE);
        let ask = !self.asking.is_empty();
        self.asked.append(&mut self.asking);
        Next {
            read: waiting.is_none_or(|view| end - view.shown < MOST_AHEAD),
            typed: self.typed.iter().take(PART).copied().collect(),
            ask,
            end: self.ending,
            left,
            look_at: silent_at.map_or(forgotten_at, |at| at.min(forgotten_at)),
        }
    }

    fn add(&mut self, output: &[u8], now: Instant) {
        let end = self.kept.end();
        if let Some(view) = self.view.as_mut().filter(|view| view.shown == end) {
            view.progress = now;
        }
        self.kept.add(output);
    }

    fn view(&mut self, number: u64) -> Option<&mut View> {
        self.view.as_mut().filter(|view| view.number == number)
    }
}

/// One page that shows a terminal. It leaves when this is dropped.
struct Looking<'a> {
    terminal: &'a Terminal,
    number: u64,
}

impl Drop for Looking<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.terminal.state);
        if state.view(self.number).is_some() {
            state.view = None;
            self.terminal.wake.notify_one();
        }
    }
}

impl Looking<'_> {
    async fn output(&self, mut place: u64, replies: &mut Replies) -> Result<Body, Stop> {
        let mut changed = self.terminal.changed.subscribe();
        loop {
            let part = {
                let mut state = lock(&self.terminal.state);
                let Some(view) = state.view(self.number) else {
                    let moved = state.views != self.number;
                    return if moved {
                        Ok(Body::TerminalMoved(TerminalMoved {}))
                    } else {
                        Err(Stop::Canceled)
                    };
                };
                let most = (view.shown + MOST_AHEAD).saturating_sub(place);
                let most = usize::try_from(most).unwrap_or(PART).min(PART);
                let part = state.kept.part(place, most);
                if part.is_empty()
                    && place == state.kept.end()
                    && let Some(code) = state.ended
                {
                    return Ok(Body::Exit(code));
                }
                part
            };
            if part.is_empty() {
                let _ = changed.changed().await;
                continue;
            }
            place += part.len() as u64;
            replies.send(Body::Stdout(part)).await?;
        }
    }

    /// Returns once the page has left.
    async fn input(&self, from: &mut ReadHalf<Stream>) -> Stop {
        while let Ok(input) = streams::read::<TerminalInput>(from).await {
            let mut state = lock(&self.terminal.state);
            let now = Instant::now();
            let end = state.kept.end();
            let Some(view) = state.view(self.number) else {
                // The other part says why.
                continue;
            };
            if input.shown > view.shown {
                view.shown = input.shown.min(end);
                view.progress = now;
            }
            if input.active || !input.typed.is_empty() {
                state.used = now;
            }
            if state.typed.len() + input.typed.len() > MOST_WAITING {
                let problem = "The program in this terminal doesn't read what you type.";
                return Stop::Problem(problem.into());
            }
            state.taken += input.typed.len() as u64;
            state.typed.extend(input.typed);
            self.terminal.resize(&mut state, input.size);
            drop(state);
            self.terminal.wake.notify_one();
            self.terminal.changed.send_replace(());
        }
        Stop::Canceled
    }
}

fn allowed(size: TerminalSize) -> (u16, u16) {
    let side = |given: u32, usual: u16| match u16::try_from(given) {
        Ok(0) => usual,
        Ok(given) => given.min(1000),
        Err(_) => 1000,
    };
    (side(size.columns, 80), side(size.rows, 24))
}

fn set_size(screen: impl AsFd, (columns, rows): (u16, u16)) -> io::Result<()> {
    let size = Winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    Ok(tcsetwinsize(screen, size)?)
}

/// Linux gives only 4 KB at a time. Fails if there is nothing at all.
fn read_all(screen: &OwnedFd, buffer: &mut [u8]) -> io::Result<usize> {
    let mut length = 0;
    while length < buffer.len() {
        match rustix::io::read(screen, &mut buffer[length..]) {
            Ok(more @ 1..) => length += more,
            Ok(_) => break,
            Err(_) if length > 0 => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(length)
}

/// What a supervisor tells the helper, followed by a number.
#[derive(Clone, Copy)]
enum Said {
    /// The shell, with its exit code.
    Ended = 1,
    /// How many other programs run, because the helper asked.
    Others = 2,
}

/// Runs a shell in a terminal. Ends everything that was started there once the shell
/// ends, or once standard input closes, which is a socket to the helper.
pub async fn supervise(is_shell: bool, command: Vec<OsString>) -> io::Result<()> {
    let mut family = Family::adopt()?;
    let mut child_ended = signal(SignalKind::child())?;
    let control = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let screen = receive_file(&control)?.ok_or(ErrorKind::InvalidInput)?;
    control.set_nonblocking(true)?;
    let mut asked = tokio::net::UnixStream::from_std(control.try_clone()?)?;
    let say = |said: Said, number: i32| {
        let message = [&[said as u8][..], &number.to_ne_bytes()].concat();
        // Never has to wait. Fails if the helper is gone, which ends this too.
        let _ = (&control).write_all(&message);
    };
    // Only this program can make the terminal its own, so it starts first and then
    // becomes the shell.
    let mut shell = std::process::Command::new(processes::own_file()?);
    shell
        .arg(ENTER)
        .args(command)
        .stdin(screen.try_clone()?)
        .stdout(screen.try_clone()?)
        .stderr(screen);
    family.mark(&mut shell);
    let shell = memory::sooner(|| shell.spawn())?;
    let shell = Pid::from_child(&shell);
    family.add_session_of(shell);
    let mut byte = [0];
    'runs: loop {
        while let Ok(Some((process, status))) = wait(WaitOptions::NOHANG) {
            if process == shell {
                say(Said::Ended, code(status));
                break 'runs;
            }
        }
        select! {
            _ = child_ended.recv() => {}
            read = asked.read(&mut byte) => {
                if !matches!(read, Ok(1..)) {
                    break;
                }
                let others = family.running().into_iter().filter(|one| *one != shell);
                say(Said::Others, others.count().try_into().unwrap_or(i32::MAX));
            }
        }
    }
    // Closing a terminal means HUP, which shells end with. Those that are paused only
    // notice once they go on. Signing in must not succeed any more once it has to end, so that
    // isn't asked.
    let ask: &[Signal] = if is_shell {
        &[Signal::HUP, Signal::TERM, Signal::CONT]
    } else {
        &[]
    };
    end_family(&mut family, ask, |process, status| {
        if process == shell {
            say(Said::Ended, code(status));
        }
    })
    .await;
    Ok(())
}

/// Becomes the shell of the terminal that is its input.
pub fn enter(command: &[OsString]) -> io::Result<()> {
    let [program, arguments @ ..] = command else {
        return Err(ErrorKind::InvalidInput.into());
    };
    setsid()?;
    ioctl_tiocsctty(io::stdin())?;
    Err(std::process::Command::new(program).args(arguments).exec())
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use tokio::time::{advance, resume};

    use super::*;

    fn state(now: Instant) -> State {
        State {
            kept: Kept::new(MOST_KEPT),
            typed: VecDeque::new(),
            size: (80, 24),
            page: String::new(),
            taken: 0,
            sign_in: String::new(),
            view: None,
            views: 0,
            used: now,
            forgotten_after: FORGOTTEN,
            asking: Vec::new(),
            asked: Vec::new(),
            ending: false,
            ended: None,
        }
    }

    #[test]
    fn a_terminal_ends_a_day_after_a_person_used_it() {
        let start = Instant::now();
        let mut state = state(start);
        // Its page may still be open, and it may still print.
        state.view = Some(View {
            number: 1,
            shown: 0,
            progress: start,
        });
        let almost = start + FORGOTTEN - Duration::from_secs(1);
        assert!(!state.next(almost).end);
        assert_eq!(state.next(almost).look_at, start + FORGOTTEN);
        assert!(state.next(start + FORGOTTEN).end);
    }

    /// A page has as long to show something as if the program had printed all the time.
    #[tokio::test(start_paused = true)]
    async fn a_page_stays_when_something_comes_after_a_quiet_time() {
        let (screen, mut inside) = system::open()
            .map(|(ours, its)| (ours, File::from(its)))
            .unwrap();
        fcntl_setfl(&screen, fcntl_getfl(&screen).unwrap() | OFlags::NONBLOCK).unwrap();
        let (control, _its_control) = tokio::net::UnixStream::pair().unwrap();
        let mut program = tokio::process::Command::new("sleep");
        let program = program.arg("1000").kill_on_drop(true).spawn().unwrap();
        let start = Instant::now();
        #[allow(
            deprecated,
            reason = "it is only unsafe for types that can change their file"
        )]
        let screen = AsyncFd::new(screen).unwrap();
        let terminal = Arc::new(Terminal {
            id: String::new(),
            number: 1,
            folder: String::new(),
            screen,
            state: Mutex::new(State {
                view: Some(View {
                    number: 1,
                    shown: 0,
                    progress: start,
                }),
                ..state(start)
            }),
            wake: Notify::new(),
            changed: watch::Sender::new(()),
        });
        let mut changed = terminal.changed.subscribe();
        let keeping = tokio::spawn(terminal.clone().keep(control, program));
        tokio::task::yield_now().await;
        advance(2 * SILENCE).await;
        // What is printed takes real time.
        resume();
        inside.write_all(b"late").unwrap();
        changed.changed().await.unwrap();
        sleep(Duration::from_millis(100)).await;
        {
            let state = lock(&terminal.state);
            assert_eq!(state.kept.end(), 4);
            assert!(state.view.is_some(), "its page is gone");
        }
        keeping.abort();
    }

    #[test]
    fn a_program_waits_for_a_slow_page_and_not_for_one_that_is_gone() {
        let start = Instant::now();
        let mut state = state(start);
        let after = |seconds| start + Duration::from_secs(seconds);
        assert!(state.next(start).read);
        state.view = Some(View {
            number: 1,
            shown: 0,
            progress: start,
        });
        // It had nothing to show for a long time.
        state.add(&vec![b'x'; 300_000], after(60));
        assert!(!state.next(after(60)).read);
        state.view(1).unwrap().shown = 100_000;
        state.view(1).unwrap().progress = after(70);
        let next = state.next(after(80));
        assert!(next.read && !next.left);
        assert_eq!(next.look_at, after(85));
        let next = state.next(after(85));
        assert!(next.read && next.left);
        assert!(state.view.is_none());
    }
}
