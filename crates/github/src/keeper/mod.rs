//! Runs `gh` for the server: one job at a time for each connection. A new login stays here until the
//! server has saved it.

mod file;
mod gh;
mod network;

use std::{
    collections::HashMap,
    fs::{self, Permissions},
    io::{self, ErrorKind},
    net::Ipv4Addr,
    os::unix::fs::PermissionsExt,
    pin::pin,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

use swarm_github::{Answer, Ask, CODE_PAGE, Held, Login, Secret, Why, answer, asked};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::{TcpListener, UnixListener, UnixStream},
    signal::unix::{SignalKind, signal},
    sync::{Semaphore, watch},
    time::{Instant, sleep, sleep_until, timeout},
};
use uuid::Uuid;

use file::Unclear;
use gh::{Ended, Folder, tell_to_end};
use network::{Network, is_gone};

const GITHUB: &str = "github.com";
const SOCKET: &str = "/run/github/keeper.sock";

/// How many people can sign in at once. Each `gh` needs about 25 MB, and may wait for 15 minutes.
const MOST_SIGN_INS: usize = 10;
/// Everything else takes a second, and waits for its turn. So nobody who signs in can hold it up.
const MOST_OTHERS: usize = 4;
/// `gh` ends by itself before that.
const LONGEST_SIGN_IN: Duration = Duration::from_secs(20 * 60);
/// Once `gh` has a login, it only asks GitHub for the name and writes both into its file.
const LONGEST_NAME: Duration = Duration::from_secs(60);
/// What a token of `gh` begins with. It says that others have ended too, but only removes its file.
const TOKEN: &str = "gho_";
/// The server says at once what it wants.
const PATIENCE: Duration = Duration::from_secs(10);
/// For a job to finish and the server to save it, before this container ends. `stop_grace_period` in
/// `deploy/compose.yaml` is a little longer.
const LONGEST_END: Duration = Duration::from_secs(150);

const SIGN_IN: [&str; 10] = [
    "auth",
    "login",
    "--web",
    "--git-protocol",
    "https",
    "--skip-ssh-key",
    "--insecure-storage",
    "--clipboard=false",
    // Without it, GitHub refuses a push that changes a workflow.
    "--scopes",
    "workflow",
];
/// This prints the login, but `gh` gets a new one first if it doesn't know when it ends.
const RENEW: [&str; 2] = ["auth", "token"];
const END: [&str; 2] = ["auth", "logout"];

const CODE: &str = "! First copy your one-time code: ";
const PAGE: &str = "Open this URL to continue in your web browser: ";
/// What it says if a login had ended before.
const HAD_ENDED: &str = "refresh token is invalid or expired";

pub fn keep() -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let keeper = Arc::new(Keeper::new());
        let mut stop = signal(SignalKind::terminate())?;
        let proxy = TcpListener::bind((Ipv4Addr::LOCALHOST, network::PORT)).await?;
        let socket = listen()?;
        println!("Ready to sign people in to GitHub.");
        let mut end = pin!(async {
            stop.recv().await;
            keeper.finish().await;
        });
        loop {
            tokio::select! {
                () = &mut end => return Ok(()),
                server = socket.accept() => match server {
                    Ok((stream, _)) => _ = tokio::spawn(keeper.clone().hear(stream)),
                    Err(error) => wait_after(error).await,
                },
                gh = proxy.accept() => match gh {
                    Ok((stream, _)) => {
                        let keeper = keeper.clone();
                        tokio::spawn(async move { keeper.network.pass_on(stream, None).await });
                    }
                    Err(error) => wait_after(error).await,
                },
            }
        }
    })
}

fn listen() -> io::Result<UnixListener> {
    match fs::remove_file(SOCKET) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let socket = UnixListener::bind(SOCKET)?;
    fs::set_permissions(SOCKET, Permissions::from_mode(0o600))?;
    Ok(socket)
}

async fn wait_after(error: io::Error) {
    eprintln!("Can't take a connection: {error}");
    sleep(Duration::from_millis(100)).await;
}

struct Keeper {
    jobs: Mutex<HashMap<Uuid, Job>>,
    /// Told whenever one of them ends.
    changed: watch::Sender<()>,
    stopping: watch::Sender<bool>,
    sign_ins: Semaphore,
    others: Semaphore,
    network: Network,
}

enum Job {
    Works,
    /// The server hasn't saved this login yet.
    Holds(Login),
}

/// A job that goes on until this is dropped.
struct Work {
    keeper: Arc<Keeper>,
    connection: Uuid,
    /// What the keeper holds afterwards, however it ends.
    holds: Option<Login>,
}

impl Drop for Work {
    fn drop(&mut self) {
        let mut jobs = self.keeper.jobs();
        match self.holds.take() {
            Some(login) => jobs.insert(self.connection, Job::Holds(login)),
            None => jobs.remove(&self.connection),
        };
        drop(jobs);
        self.keeper.changed.send_replace(());
    }
}

/// Something here doesn't work, and only this log can say what.
fn failed(error: io::Error) -> Why {
    eprintln!("gh can't run: {error}");
    Why::Trouble
}

fn unclear(_: Unclear) -> Why {
    eprintln!("The file with a login has a form that this version doesn't know.");
    Why::Unclear
}

impl Keeper {
    fn new() -> Self {
        Self {
            jobs: Mutex::default(),
            changed: watch::Sender::new(()),
            stopping: watch::Sender::new(false),
            sign_ins: Semaphore::new(MOST_SIGN_INS),
            others: Semaphore::new(MOST_OTHERS),
            network: Network::new(),
        }
    }

    fn jobs(&self) -> MutexGuard<'_, HashMap<Uuid, Job>> {
        self.jobs.lock().expect("nothing panics while it has this")
    }

    async fn hear(self: Arc<Self>, mut stream: UnixStream) {
        let ask = match timeout(PATIENCE, asked(&mut stream)).await {
            Ok(Ok(Some(ask))) => ask,
            Ok(Ok(None)) => {
                return eprintln!("The server has another version than this container.");
            }
            Ok(Err(error)) => return eprintln!("The server can't be understood: {error}"),
            Err(_) => return eprintln!("The server didn't say what it wants."),
        };
        let done = match ask {
            Ask::SignIn { connection } => self.sign_in(connection, &mut stream).await,
            Ask::Renew { connection, file } => self.renew(connection, file).await,
            Ask::End { connection, file } => self.end(connection, file).await,
            Ask::Held => Ok(Answer::Held { all: self.held() }),
            Ask::Saved { connection } => {
                self.forget(connection);
                Ok(Answer::Done)
            }
            Ask::Serve => return self.network.serve(stream).await,
        };
        let done = done.unwrap_or_else(|why| Answer::Refused { why });
        // If the server is gone, the next one asks what is held.
        let _ = answer(&mut stream, &done).await;
    }

    fn begin(self: &Arc<Self>, connection: Uuid) -> Result<Work, Why> {
        if *self.stopping.borrow() {
            return Err(Why::Stopping);
        }
        let mut jobs = self.jobs();
        let holds = match jobs.get(&connection) {
            Some(Job::Works) => return Err(Why::Busy),
            Some(Job::Holds(login)) => Some(login.clone()),
            None => None,
        };
        jobs.insert(connection, Job::Works);
        Ok(Work {
            keeper: self.clone(),
            connection,
            holds,
        })
    }

    fn held(&self) -> Vec<Held> {
        let jobs = self.jobs();
        let held = jobs.iter().filter_map(|(connection, job)| match job {
            Job::Works => None,
            Job::Holds(login) => Some(Held {
                connection: *connection,
                login: login.clone(),
            }),
        });
        held.collect()
    }

    fn forget(&self, connection: Uuid) {
        let mut jobs = self.jobs();
        if let Some(Job::Holds(_)) = jobs.get(&connection) {
            jobs.remove(&connection);
        }
        drop(jobs);
        self.changed.send_replace(());
    }

    async fn sign_in(
        self: &Arc<Self>,
        connection: Uuid,
        server: &mut UnixStream,
    ) -> Result<Answer, Why> {
        let mut work = self.begin(connection)?;
        if work.holds.is_some() {
            return Err(Why::Busy);
        }
        let _place = self.sign_ins.try_acquire().map_err(|_| Why::Full)?;
        let folder = Folder::new(connection).map_err(failed)?;
        // Of its own, to see what this one asks for.
        let proxy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
        let proxy = proxy.map_err(failed)?;
        let port = proxy.local_addr().map_err(failed)?.port();
        let has_login = Arc::new(AtomicBool::new(false));
        let mut gh = folder.start(&SIGN_IN, port).map_err(failed)?;
        let said = gh.stderr.take().expect("it has one");
        let mut said = BufReader::new(said.take(64 * 1024)).lines();
        let mut stopping = self.stopping.subscribe();
        let late = Instant::now() + LONGEST_SIGN_IN;
        let mut why = Why::Trouble;
        let mut code = None;
        // Nobody waits for the login any more.
        let mut is_over = false;
        // It has a login that nobody wants, and only its file can say which. So it goes on until then.
        let mut goes_on_until = None;
        loop {
            let line = tokio::select! {
                line = said.next_line() => line,
                one = proxy.accept() => {
                    match one {
                        Ok((one, _)) => {
                            let (keeper, has_login) = (self.clone(), has_login.clone());
                            tokio::spawn(async move {
                                keeper.network.pass_on(one, Some(has_login)).await;
                            });
                        }
                        Err(error) => wait_after(error).await,
                    }
                    continue;
                }
                () = is_enough(server, &mut stopping, late), if !is_over => {
                    is_over = true;
                    if has_login.load(Relaxed) {
                        goes_on_until = Some(Instant::now() + LONGEST_NAME);
                    } else {
                        tell_to_end(&gh);
                    }
                    continue;
                }
                () = sleep_until(goes_on_until.unwrap_or(late)), if goes_on_until.is_some() => {
                    eprintln!("GitHub may still show a login that nobody has.");
                    goes_on_until = None;
                    tell_to_end(&gh);
                    continue;
                }
            };
            let Ok(Some(line)) = line else { break };
            if let Some(shown) = line.strip_prefix(CODE) {
                code = is_code(shown).then(|| shown.to_owned());
            } else if let Some(page) = line.strip_prefix(PAGE) {
                match code.take().filter(|_| page == CODE_PAGE) {
                    // If this fails, the connection has ended, and the next round notices.
                    Some(code) => _ = answer(server, &Answer::Code { code }).await,
                    None => {
                        eprintln!("gh shows a code or an address that this version doesn't know.");
                        why = Why::Unclear;
                        is_over = true;
                        tell_to_end(&gh);
                    }
                }
            } else if line.contains("access_denied") {
                why = Why::Denied;
            } else if line.contains("context deadline exceeded") {
                why = Why::Expired;
            }
        }
        drop(said);
        gh.wait().await.map_err(failed)?;
        if *self.stopping.borrow() {
            why = Why::Stopping;
        }
        match folder.login() {
            Ok(None) => return Err(why),
            Ok(Some(login)) if login.ends.is_some() && !is_over => {
                work.holds = Some(login.clone());
                return Ok(Answer::SignedIn { login });
            }
            // It came although nobody wants it any more.
            Ok(Some(_)) if is_over => {}
            Ok(Some(_)) => why = Why::NeverEnds,
            Err(error) => why = unclear(error),
        }
        // It works at GitHub, so it can't just be forgotten.
        let token = folder.login().map_err(unclear)?.map(|login| login.token);
        let ended = folder.run(&END).await.map_err(failed)?;
        if !token.is_some_and(|token| has_ended(&ended, &token)) {
            eprintln!("A login that nobody wants can't be ended yet.");
            work.holds = folder.login().map_err(unclear)?;
        }
        Err(why)
    }

    async fn renew(self: &Arc<Self>, connection: Uuid, file: Secret) -> Result<Answer, Why> {
        let mut work = self.begin(connection)?;
        // Without the last answer, the server still has the one from before that.
        if let Some(login) = work.holds.clone()
            && login.file != file
        {
            return Ok(Answer::Renewed { login });
        }
        let before = known(&file)?;
        let _place = self.others.acquire().await;
        // It may have waited for that place.
        if *self.stopping.borrow() {
            return Err(Why::Stopping);
        }
        work.holds = None;
        let without_end = file::without_end(file.reveal());
        let folder = Folder::with(connection, &without_end).map_err(failed)?;
        folder.run(&RENEW).await.map_err(failed)?;
        // Its exit code says nothing about that, so only the file counts.
        if folder.still_has(&without_end) {
            return Err(Why::Trouble);
        }
        match folder.login().map_err(unclear)? {
            None => Ok(Answer::Ended),
            Some(login) if login.token != before.token => {
                work.holds = Some(login.clone());
                Ok(Answer::Renewed { login })
            }
            Some(_) => Err(Why::Trouble),
        }
    }

    async fn end(self: &Arc<Self>, connection: Uuid, file: Secret) -> Result<Answer, Why> {
        let mut work = self.begin(connection)?;
        // The server may not know yet that this is newer.
        let before = match work.holds.clone() {
            Some(login) => login,
            None => known(&file)?,
        };
        let _place = self.others.acquire().await;
        if *self.stopping.borrow() {
            return Err(Why::Stopping);
        }
        let folder = Folder::with(connection, before.file.reveal()).map_err(failed)?;
        let ended = folder.run(&END).await.map_err(failed)?;
        if has_ended(&ended, &before.token) {
            work.holds = None;
            return Ok(Answer::Ended);
        }
        match folder.login().map_err(unclear)? {
            // If the login has run out, `gh` first gets a new one, and ends that.
            Some(login) if login.token != before.token => {
                work.holds = Some(login.clone());
                Ok(Answer::Renewed { login })
            }
            _ => Err(Why::Trouble),
        }
    }

    /// Starts nothing any more, and waits until nothing can get lost.
    async fn finish(&self) {
        self.stopping.send_replace(true);
        let mut changed = self.changed.subscribe();
        let all = changed.wait_for(|()| self.jobs().is_empty());
        if timeout(LONGEST_END, all).await.is_err() {
            let left = self.jobs().len();
            eprintln!(
                "The server didn't save {left} new logins. Their owners have to connect GitHub again."
            );
        }
    }
}

fn known(file: &Secret) -> Result<Login, Why> {
    let login = file::read(file.reveal()).map_err(unclear)?;
    login.ok_or(Unclear).map_err(unclear)
}

/// Whether GitHub doesn't accept this login any more.
fn has_ended(ended: &Ended, token: &Secret) -> bool {
    ended.worked && token.reveal().starts_with(TOKEN) || ended.said.contains(HAD_ENDED)
}

/// Waits until a sign-in has to stop.
async fn is_enough(server: &mut UnixStream, stopping: &mut watch::Receiver<bool>, late: Instant) {
    tokio::select! {
        () = is_gone(server) => {}
        _ = stopping.wait_for(|stopping| *stopping) => {}
        () = sleep_until(late) => {}
    }
}

/// Such as `ABCD-1234`.
fn is_code(text: &str) -> bool {
    let is_part = |part: &str| {
        let fits = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit();
        part.len() == 4 && part.bytes().all(fits)
    };
    text.split_once('-')
        .is_some_and(|(one, two)| is_part(one) && is_part(two))
}
