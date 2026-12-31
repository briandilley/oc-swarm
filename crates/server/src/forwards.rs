//! Ports of sandboxes that a person's computer forwards to itself. A device opens one, and has a
//! connection of its own to the server for each that a program there makes.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, split},
    time::{Instant, timeout},
};
use uuid::Uuid;

use crate::{
    identity::SignedIn,
    opened::{Connection, NoConnection, Opened, OpenedPorts},
    own_cookies::{Encrypts, OwnCookies, SignIn, encrypts},
    sandboxes::Denied,
};

/// How long a device waits for the end of a port before it asks again.
const LONGEST_WATCH: Duration = Duration::from_secs(20);
/// A device that didn't ask for this long may be asleep, or its OpenCode was closed.
const AWAY_AFTER: Duration = Duration::from_secs(60);
/// Programs that encrypt say how in their first message, all at once.
const LONGEST_HELLO: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Forwards {
    opened: OpenedPorts,
    all: Arc<Mutex<HashMap<Uuid, Forward>>>,
}

struct Forward {
    /// The sign-in of the device that opened it.
    device: Uuid,
    person: Uuid,
    sandbox: Uuid,
    port: Arc<Opened>,
    /// When the device last asked about it.
    heard: Instant,
}

/// What a device learns about a port that it forwards.
pub enum State {
    Open,
    /// Why, if anyone knows.
    Closed(Option<String>),
}

impl Forwards {
    pub fn new(opened: OpenedPorts) -> Self {
        Self {
            opened,
            all: Arc::default(),
        }
    }

    fn all(&self) -> MutexGuard<'_, HashMap<Uuid, Forward>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens a port for the device that asks. Returns the ID that leads to it.
    pub async fn open(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        port: u16,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        self.make_room(by.user_id);
        let id = match self.opened.open(by, sandbox, port).await? {
            Ok(id) => id,
            Err(denied) => return Ok(Err(denied)),
        };
        if let Some(port) = self.opened.get(id) {
            let forward = Forward {
                device: by.id,
                person: by.user_id,
                sandbox,
                port,
                heard: Instant::now(),
            };
            self.all().insert(id, forward);
        }
        Ok(Ok(id))
    }

    /// OpenCode may have ended without closing its ports. They only go once someone needs their
    /// place, because a computer that slept goes on with them.
    fn make_room(&self, person: Uuid) {
        let mut all = self.all();
        all.retain(|_, one| !one.port.is_closed() || one.heard.elapsed() < AWAY_AFTER);
        if self.opened.has_room(person) {
            return;
        }
        let away = all
            .values()
            .filter(|one| one.person == person && one.heard.elapsed() >= AWAY_AFTER);
        if let Some(longest) = away.min_by_key(|one| one.heard) {
            longest.port.close("Another port needed its place.");
        }
    }

    /// The port behind an ID, only for the device that opened it.
    fn find(&self, by: &SignedIn, id: Uuid) -> Option<Arc<Opened>> {
        let mut all = self.all();
        let forward = all.get_mut(&id).filter(|one| one.device == by.id)?;
        forward.heard = Instant::now();
        Some(forward.port.clone())
    }

    /// Where a port is. Nothing if this device has no such port.
    pub fn sandbox_of(&self, by: &SignedIn, id: Uuid) -> Option<Uuid> {
        self.find(by, id)?;
        self.all().get(&id).map(|one| one.sandbox)
    }

    /// Waits a while for the end of a port. Nothing if this device has no such port, for example
    /// because the server restarted.
    pub async fn watch(&self, by: &SignedIn, id: Uuid) -> Option<State> {
        let port = self.find(by, id)?;
        let closed = timeout(LONGEST_WATCH, port.closed()).await;
        self.find(by, id)?;
        Some(closed.map_or(State::Open, State::Closed))
    }

    /// Returns false if this device has no such port.
    pub fn close(&self, by: &SignedIn, id: Uuid) -> bool {
        let Some(port) = self.find(by, id) else {
            return false;
        };
        port.close("It was closed in OpenCode.");
        self.all().remove(&id);
        true
    }

    /// Nothing if this device has no such port.
    pub async fn connect(
        &self,
        by: &SignedIn,
        id: Uuid,
    ) -> Option<Result<Connection, NoConnection>> {
        self.find(by, id)?;
        Some(self.opened.connect(id).await)
    }
}

/// Why nothing more goes to a program.
enum Stop {
    /// One side is gone, or what it said made no sense.
    Gone,
    SignIn,
}

impl From<io::Error> for Stop {
    fn from(_: io::Error) -> Self {
        Self::Gone
    }
}

const REFUSED: &str = "Your browser uses this address for the swarm too. It would give your sign-in \
    to the program in the sandbox, so nothing more was passed on. Open the address that OpenCode \
    shows, or use another browser.\n";

/// Passes everything on until both sides are done or one is gone, but never what signs a browser in
/// to the swarm.
pub async fn pass_on(
    device: impl AsyncRead + AsyncWrite + Unpin,
    program: impl AsyncRead + AsyncWrite + Unpin,
) {
    let (mut from_device, mut to_device) = split(device);
    let (mut from_program, mut to_program) = split(program);
    let mut answered = false;
    let there = async {
        let mut bytes = vec![0; 64 * 1024];
        let Some(mut cookies) = begin(&mut from_device, &mut to_program).await? else {
            to_program.shutdown().await?;
            return Ok(());
        };
        loop {
            let read = from_device.read(&mut bytes).await?;
            if read == 0 {
                to_program.shutdown().await?;
                return Ok(());
            }
            cookies.pass_on(&mut bytes[..read], &mut to_program).await?;
        }
    };
    let back = async {
        let mut bytes = vec![0; 64 * 1024];
        loop {
            let read = from_program.read(&mut bytes).await?;
            if read == 0 {
                to_device.shutdown().await?;
                return Ok(());
            }
            answered = true;
            to_device.write_all(&bytes[..read]).await?;
            to_device.flush().await?;
        }
    };
    let stopped = tokio::try_join!(there, back);
    // In the middle of an answer, nobody would understand this.
    if let Err(Stop::SignIn) = stopped
        && !answered
    {
        let answer = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain; charset=utf-8\r\n\
             Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{REFUSED}",
            REFUSED.len()
        );
        let _ = to_device.write_all(answer.as_bytes()).await;
        let _ = to_device.shutdown().await;
    }
}

/// How the bytes after the first ones go on.
enum Passing {
    /// Nobody can see into these, but they don't come from a browser.
    Encrypted,
    Looks(OwnCookies),
}

impl Passing {
    async fn pass_on(
        &mut self,
        bytes: &mut [u8],
        to: &mut (impl AsyncWrite + Unpin),
    ) -> Result<(), Stop> {
        if let Self::Looks(cookies) = self {
            cookies.remove(bytes).map_err(|SignIn| Stop::SignIn)?;
        }
        to.write_all(bytes).await?;
        to.flush().await?;
        Ok(())
    }
}

/// Passes on the first bytes, once they say whether a browser encrypts this. Nothing if there are
/// none.
async fn begin(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
) -> Result<Option<Passing>, Stop> {
    let mut first = vec![0; 16 * 1024];
    let mut read = from.read(&mut first).await?;
    if read == 0 {
        return Ok(None);
    }
    let hello = async {
        loop {
            match encrypts(&first[..read]) {
                Encrypts::Unknown if read < first.len() => {}
                Encrypts::Unknown | Encrypts::ForTheWeb => return Ok(None),
                Encrypts::No => return Ok(Some(Passing::Looks(OwnCookies::new()))),
                Encrypts::ForOthers => return Ok(Some(Passing::Encrypted)),
            }
            match from.read(&mut first[read..]).await? {
                0 => return Ok(None),
                more => read += more,
            }
        }
    };
    let passing: io::Result<_> = timeout(LONGEST_HELLO, hello).await.unwrap_or(Ok(None));
    let mut passing = passing?.ok_or(io::Error::from(io::ErrorKind::ConnectionRefused))?;
    passing.pass_on(&mut first[..read], to).await?;
    Ok(Some(passing))
}

#[cfg(test)]
mod tests {
    use tokio::io::{DuplexStream, duplex};

    use super::*;

    /// A browser and a program with this between them.
    fn between() -> (DuplexStream, DuplexStream) {
        let (browser, device) = duplex(1 << 20);
        let (program, sandbox) = duplex(1 << 20);
        tokio::spawn(pass_on(device, sandbox));
        (browser, program)
    }

    async fn all(mut from: impl AsyncRead + Unpin) -> String {
        let mut all = Vec::new();
        let _ = from.read_to_end(&mut all).await;
        String::from_utf8_lossy(&all).into()
    }

    #[tokio::test]
    async fn each_direction_ends_by_itself() {
        let (mut browser, mut program) = between();
        browser.write_all(b"question").await.unwrap();
        browser.shutdown().await.unwrap();
        let mut asked = String::new();
        program.read_to_string(&mut asked).await.unwrap();
        assert_eq!(asked, "question");
        program.write_all(b"answer").await.unwrap();
        drop(program);
        assert_eq!(all(browser).await, "answer");
    }

    #[tokio::test]
    async fn a_program_can_speak_first() {
        let (mut browser, mut program) = between();
        program.write_all(b"welcome").await.unwrap();
        let mut heard = [0; 7];
        browser.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"welcome");
    }

    #[tokio::test]
    async fn a_sign_in_ends_the_connection_and_says_why() {
        let (mut browser, program) = between();
        let request = b"GET / HTTP/1.1\r\nHost: localhost:3000\r\nCookie: sign-in=7777\r\n\r\n";
        browser.write_all(request).await.unwrap();
        let answer = all(browser).await;
        assert!(answer.starts_with("HTTP/1.1 403 ") && answer.ends_with(REFUSED));
        assert_eq!(all(program).await, "");

        // Also in a later request, where the browser already has an answer.
        let (mut browser, mut program) = between();
        browser.write_all(b"GET /1 HTTP/1.1\r\n\r\n").await.unwrap();
        let mut first = [0; 19];
        program.read_exact(&mut first).await.unwrap();
        program.write_all(b"one").await.unwrap();
        browser.read_exact(&mut [0; 3]).await.unwrap();
        browser.write_all(b"GET /2 HTTP/1.1\r\n").await.unwrap();
        browser.write_all(b"Cookie: sign-in=7777").await.unwrap();
        assert_eq!(all(browser).await, "");
        let got = all(program).await;
        assert!(!got.contains('7'), "{got}");
    }

    #[tokio::test(start_paused = true)]
    async fn what_never_says_how_it_encrypts_is_refused() {
        let (mut browser, program) = between();
        browser.write_all(b"\x16\x03\x01").await.unwrap();
        let start = Instant::now();
        assert_eq!(all(program).await, "");
        assert_eq!(start.elapsed(), LONGEST_HELLO);
        assert_eq!(all(browser).await, "");
    }
}
