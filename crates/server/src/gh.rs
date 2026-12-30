//! The way to the container `github`, where GitHub's own `gh` signs people in, renews their logins and
//! ends them. See `swarm_github` for what both say.
//!
//! That container has no network. It asks for each connection to GitHub, and this opens them.

use std::{io, mem, path::PathBuf, sync::Arc, time::Duration};

use swarm_github::{Answer, Ask, Host, Why};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    io::copy_bidirectional,
    net::{TcpStream, UnixStream},
    sync::{RwLock, Semaphore},
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{
    github::{Failure, Login},
    vault::Secret,
};

/// `gh` needs about a second until it has a code.
const LONGEST_CODE: Duration = Duration::from_secs(30);
/// It ends by itself after 15 minutes.
const LONGEST_SIGN_IN: Duration = Duration::from_secs(21 * 60);
/// Usually a second. The keeper goes on without us, and holds what comes out.
const LONGEST_JOB: Duration = Duration::from_secs(180);
/// Docker only gives the server ten seconds to end.
const LONGEST_FINISH: Duration = Duration::from_secs(8);
const LONGEST_ANSWER: Duration = Duration::from_secs(5);
/// How many connections wait there until `gh` needs one.
const WAITING: usize = 4;
/// Ten people who sign in and four other jobs need about two each.
const MOST_CONNECTIONS: usize = 64;
const LONGEST_CONNECT: Duration = Duration::from_secs(8);
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub struct Keeper {
    /// Nothing if this server has no such container.
    socket: Option<Arc<PathBuf>>,
    /// Shared by everything that can give a new login, because GitHub's answer comes through this
    /// server. Whoever has it alone ends the server.
    working: Arc<RwLock<()>>,
}

/// Someone who has a code now. If this is dropped, the code is worth nothing any more.
pub struct SignIn {
    stream: UnixStream,
}

/// What `gh` made of a login that has to end.
pub enum End {
    Ended,
    /// It got a new one for that, which still works.
    Renewed(Login),
    /// GitHub isn't answering, or this container isn't.
    Unclear,
}

/// One that the server may not have saved.
pub struct Held {
    pub connection: Uuid,
    /// Nothing if the server doesn't want it, because it never ends by itself.
    pub login: Option<Login>,
    pub file: Secret,
}

impl Keeper {
    pub fn new(socket: Option<PathBuf>) -> Self {
        Self {
            socket: socket.map(Arc::new),
            working: Arc::default(),
        }
    }

    async fn ask(&self, ask: Ask) -> io::Result<(UnixStream, Answer)> {
        let Some(socket) = &self.socket else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let mut stream = UnixStream::connect(&**socket).await?;
        let answer = swarm_github::ask(&mut stream, &ask).await?;
        Ok((stream, answer))
    }

    /// The same, but whatever goes wrong there is only trouble here.
    async fn answer(&self, ask: Ask, longest: Duration) -> Result<(UnixStream, Answer), Why> {
        match timeout(longest, self.ask(ask)).await {
            Ok(Ok((_, Answer::Refused { why }))) => {
                if matches!(why, Why::Version | Why::Unclear) {
                    tracing::warn!(?why, "the container github can't do that");
                }
                Err(why)
            }
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(error)) => {
                tracing::warn!(%error, "the container github doesn't answer");
                Err(Why::Trouble)
            }
            Err(_) => {
                tracing::warn!("the container github takes too long");
                Err(Why::Trouble)
            }
        }
    }

    /// Returns the code that someone has to enter at GitHub.
    pub async fn sign_in(&self, connection: Uuid) -> Result<(String, SignIn), Why> {
        match self
            .answer(Ask::SignIn { connection }, LONGEST_CODE)
            .await?
        {
            (stream, Answer::Code { code }) => Ok((code, SignIn { stream })),
            _ => Err(nonsense()),
        }
    }

    /// Gets a new login, which ends the current one. Has to be followed by [`Keeper::saved`].
    pub async fn renew(&self, connection: Uuid, file: &Secret) -> Result<Login, Failure> {
        let Ok(_working) = self.working.try_read() else {
            return Err(Failure::Unclear);
        };
        let file = swarm_github::Secret::new(file.reveal().into());
        let answer = self.answer(Ask::Renew { connection, file }, LONGEST_JOB);
        match answer.await {
            Ok((_, Answer::Renewed { login })) => read(login).ok_or_else(|| {
                nonsense();
                Failure::Unclear
            }),
            Ok((_, Answer::Ended)) => Err(Failure::Refused),
            _ => Err(Failure::Unclear),
        }
    }

    pub async fn end(&self, connection: Uuid, file: &Secret) -> End {
        let Ok(_working) = self.working.try_read() else {
            return End::Unclear;
        };
        let file = swarm_github::Secret::new(file.reveal().into());
        let answer = self.answer(Ask::End { connection, file }, LONGEST_JOB);
        match answer.await {
            Ok((_, Answer::Ended)) => End::Ended,
            Ok((_, Answer::Renewed { login })) => read(login).map_or(End::Unclear, End::Renewed),
            _ => End::Unclear,
        }
    }

    /// The keeper doesn't have to hold this login any more. If it can't be reached now, it still holds
    /// it, and that does no harm.
    pub async fn saved(&self, connection: Uuid) {
        let _ = self.answer(Ask::Saved { connection }, LONGEST_ANSWER).await;
    }

    pub async fn held(&self) -> Vec<Held> {
        // It may just be starting, and each look would write that into the log.
        let Ok(Ok((_, Answer::Held { all }))) = timeout(LONGEST_ANSWER, self.ask(Ask::Held)).await
        else {
            return Vec::new();
        };
        let held = all.into_iter().map(|one| Held {
            connection: one.connection,
            file: Secret::new(one.login.file.reveal()),
            login: read(one.login),
        });
        held.collect()
    }

    /// Before the server ends. Begins nothing any more, and waits for what goes on.
    pub async fn finish(&self) {
        match timeout(LONGEST_FINISH, self.working.write()).await {
            Ok(alone) => mem::forget(alone),
            Err(_) => tracing::warn!("GitHub takes too long to answer, so a login may get lost"),
        }
    }

    /// Lets `gh` reach GitHub, for as long as the server runs.
    pub async fn serve(self) {
        if self.socket.is_none() {
            return;
        }
        let places = Arc::new(Semaphore::new(MOST_CONNECTIONS));
        let one = async || {
            loop {
                match self.ask(Ask::Serve).await {
                    Ok((stream, Answer::Wants { host })) => {
                        let Ok(place) = places.clone().try_acquire_owned() else {
                            tracing::warn!("gh has too many connections to GitHub");
                            continue;
                        };
                        tokio::spawn(async move {
                            pass_on(stream, host).await;
                            drop(place);
                        });
                    }
                    // Not there yet, or from another version until the update is done.
                    _ => sleep(TRY_AGAIN_AFTER).await,
                }
            }
        };
        let all: [_; WAITING] = std::array::from_fn(|_| one());
        futures_util::future::join_all(all).await;
    }
}

impl SignIn {
    /// Waits until the person has said yes or no at GitHub. A login has to be followed by
    /// [`Keeper::saved`].
    pub async fn end(mut self) -> Result<Login, Why> {
        let answer = timeout(LONGEST_SIGN_IN, swarm_github::next(&mut self.stream)).await;
        match answer {
            Ok(Ok(Answer::SignedIn { login })) => read(login).ok_or_else(nonsense),
            Ok(Ok(Answer::Refused { why })) => Err(why),
            Ok(Ok(_)) => Err(nonsense()),
            Ok(Err(_)) | Err(_) => Err(Why::Trouble),
        }
    }
}

fn nonsense() -> Why {
    tracing::warn!("the container github gave an answer that makes no sense");
    Why::Trouble
}

/// Nothing if it never ends.
fn read(login: swarm_github::Login) -> Option<Login> {
    Some(Login {
        access: Secret::new(login.token.reveal()),
        ends_at: OffsetDateTime::parse(&login.ends?, &Rfc3339).ok()?,
        renewal: Secret::new(login.file.reveal()),
    })
}

/// The other end encrypts it, so this can't read any of it.
async fn pass_on(mut gh: UnixStream, host: Host) {
    match timeout(LONGEST_CONNECT, connect(host)).await {
        Ok(Ok(mut github)) => {
            let _ = copy_bidirectional(&mut gh, &mut github).await;
        }
        Ok(Err(error)) => tracing::warn!(%error, "can't reach GitHub"),
        Err(_) => tracing::warn!("can't reach GitHub in time"),
    }
}

async fn connect(host: Host) -> io::Result<TcpStream> {
    if let Some(address) = stand_in() {
        return TcpStream::connect(address).await;
    }
    TcpStream::connect((host.name(), 443)).await
}

/// Tests have their own GitHub.
#[cfg(debug_assertions)]
fn stand_in() -> Option<String> {
    std::env::var("SWARM_TEST_GITHUB_FOR_GH").ok()
}

#[cfg(not(debug_assertions))]
fn stand_in() -> Option<String> {
    None
}
