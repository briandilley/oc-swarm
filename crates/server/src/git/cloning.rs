//! Private repositories for sandboxes that may not use their owner's account.
//!
//! A login of `gh` reaches everything that the account does, and can't be made smaller. So such a sandbox never gets
//! it. Git there asks the server instead, at an address that only counts for one attempt, and the server adds the
//! login. It only passes on the two requests that read this one repository.

use std::{
    io,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

use axum::body::Bytes;
use futures_util::{Stream, StreamExt, stream};
use swarm_protocol::{ACCOUNTS, MODELS_PORT};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use super::{
    choosing::{Found, NoAnswer},
    *,
};
use crate::{github::Reading, lasting::until_lost};

/// For everyone together, and for one person. All bytes go through the server, which has other things to do.
const MOST_AT_ONCE: usize = 8;
const MOST_EACH: usize = 3;
/// As much as `clone.sh` lets one file have.
const MOST_BYTES: u64 = 2 * 1024 * 1024 * 1024;

const TOO_OLD: &str = "This host needs an update before it can clone private repositories with this GitHub \
    account. Ask an administrator to update it. Then try again.";
const BLOCKED: &str = "This machine's network rules don't allow github.com. Ask an administrator to allow it \
    for this machine. Then try again.";

/// Anyone on that computer could listen where Git asks the server, and answer in its place.
const DIRECT: &str = "Sandboxes on this machine run directly on its host, where the server can't clone a \
    private repository for one that may not use your GitHub account. Turn on GitHub for this sandbox on the page \
    \"Git connections\", or start a new session in your own sandbox. Then try again.";

/// How a sandbox gets a repository.
pub enum Way {
    /// By itself. Everyone may read the repository, the sandbox may use the account anyway, or no account
    /// reaches it.
    Alone,
    /// The same, but nobody knows what is there, because GitHub didn't say or didn't let the account in.
    Unclear {
        signed_out: bool,
    },
    /// With a login of an older connection, which can only read this repository.
    Narrowed(CloneLogin),
    Through(Through),
    Impossible(&'static str),
}

/// Lets one attempt read a repository through the server until this is dropped.
pub struct Through {
    _login: CloneLogin,
    /// What Git in the sandbox asks in place of GitHub.
    pub address: String,
    passing: Arc<Passing>,
    _places: [OwnedSemaphorePermit; 2],
}

impl Through {
    pub fn was_too_large(&self) -> bool {
        self.passing.too_large.load(Relaxed)
    }
}

impl Drop for Through {
    fn drop(&mut self) {
        // Also stops what is still on its way.
        self.passing.ended.cancel();
    }
}

/// What goes through the server for one attempt.
pub(super) struct Passing {
    /// Its name now, if it was renamed.
    name: String,
    left: AtomicU64,
    too_large: AtomicBool,
    ended: CancellationToken,
}

/// Who may begin next.
pub(super) struct Places {
    all: Arc<Semaphore>,
    each: Mutex<HashMap<Uuid, Arc<Semaphore>>>,
}

impl Default for Places {
    fn default() -> Self {
        Self {
            all: Arc::new(Semaphore::new(MOST_AT_ONCE)),
            each: Mutex::default(),
        }
    }
}

impl Places {
    /// Waits for as long as it takes. Whoever starts many only waits for themselves.
    pub(super) async fn take(&self, person: Uuid) -> anyhow::Result<[OwnedSemaphorePermit; 2]> {
        let own = {
            let mut each = self.each.lock().unwrap_or_else(PoisonError::into_inner);
            // Nobody has or waits for one of these.
            each.retain(|_, places| Arc::strong_count(places) > 1);
            let places = each.entry(person);
            let places = places.or_insert_with(|| Arc::new(Semaphore::new(MOST_EACH)));
            places.clone()
        };
        let own = own.acquire_owned().await?;
        Ok([own, self.all.clone().acquire_owned().await?])
    }
}

/// A session that waits for its repository.
pub struct Waiting<'a> {
    pub session: Uuid,
    pub owner: Uuid,
    pub sandbox: Uuid,
    pub host: Uuid,
    pub address: &'a Url,
    pub attempt: &'a str,
}

#[derive(sqlx::FromRow)]
struct Account {
    kind: Kind,
    /// What someone chose for this sandbox.
    chosen: Option<bool>,
    /// Whether the sandbox can use it by itself.
    given: bool,
    /// Whether the sandbox runs directly on its host.
    direct: bool,
}

/// Which account a session works with.
enum Settled {
    With(Uuid),
    Without,
    /// GitHub isn't answering.
    Unclear,
}

impl GitConnections {
    /// How a sandbox that isn't personal gets the repository of its session. Nothing from that may run there until
    /// the result is dropped.
    pub async fn way_to_clone(&self, waiting: &Waiting<'_>) -> anyhow::Result<Way> {
        let connection = match self.settle(waiting, None).await? {
            Settled::With(connection) => connection,
            Settled::Without => return Ok(Way::Alone),
            Settled::Unclear => return Ok(Way::Unclear { signed_out: false }),
        };
        let account: Option<Account> = sqlx::query_as(
            "SELECT kind, (SELECT allowed FROM git_choices
                     WHERE connection_id = c.id AND sandbox_id = $2) AS chosen,
                 EXISTS (SELECT 1 FROM git_access
                     WHERE connection_id = c.id AND sandbox_id = $2) AS given,
                 EXISTS (SELECT 1 FROM sandboxes WHERE id = $2 AND backend = $3) AS direct
             FROM git_connections c WHERE id = $1",
        )
        .bind(connection)
        .bind(waiting.sandbox)
        .bind(ACCOUNTS)
        .fetch_optional(&self.0.pool)
        .await?;
        let Some(account) = account else {
            return Ok(Way::Alone);
        };
        if account.given || account.chosen == Some(false) {
            return Ok(Way::Alone);
        }
        if account.kind == Kind::App {
            let login = self.for_clone(waiting, connection, None);
            return Ok(login.map_or(Way::Alone, Way::Narrowed));
        }
        let Some(name) = choosing::name_at(waiting.address.as_str()) else {
            return Ok(Way::Alone);
        };
        let name = match self.0.look(connection, &name).await {
            Ok(Found {
                private: true,
                name,
                ..
            }) => name,
            // Or nothing that this account may see.
            Ok(_) => return Ok(Way::Alone),
            Err(why) => {
                let signed_out = why == NoAnswer::SignedOut;
                return Ok(Way::Unclear { signed_out });
            }
        };
        if account.direct {
            return Ok(Way::Impossible(DIRECT));
        }
        if self.0.hosts.is_too_old_for_models(waiting.host) {
            return Ok(Way::Impossible(TOO_OLD));
        }
        let places = self.0.places.take(waiting.owner).await?;
        let passing = Arc::new(Passing {
            name,
            left: AtomicU64::new(MOST_BYTES),
            too_large: AtomicBool::new(false),
            ended: CancellationToken::new(),
        });
        let Some(login) = self.for_clone(waiting, connection, Some(passing.clone())) else {
            return Ok(Way::Alone);
        };
        // Only now, because waiting can take long. Whoever turns it off from here on ends what goes through.
        let is_off = "SELECT EXISTS (SELECT 1 FROM git_choices
             WHERE connection_id = $1 AND sandbox_id = $2 AND NOT allowed)";
        let is_off = sqlx::query_scalar(is_off).bind(connection);
        if is_off.bind(waiting.sandbox).fetch_one(&self.0.pool).await? {
            return Ok(Way::Alone);
        }
        // The server would get it past the rules that an administrator made for this machine.
        if !self
            .0
            .hosts
            .may_reach(waiting.sandbox, github::HOST)
            .await?
        {
            return Ok(Way::Impossible(BLOCKED));
        }
        Ok(Way::Through(Through {
            _login: login,
            address: format!("http://127.0.0.1:{MODELS_PORT}/git/{}", waiting.attempt),
            passing,
            _places: places,
        }))
    }

    /// The same for a personal sandbox. Git there asks for its login by itself, but commits need the name of the account.
    pub async fn settle_in(&self, waiting: &Waiting<'_>) -> anyhow::Result<()> {
        // Everything but the clone gets the usual account's login there, so the name should be that one's too.
        if self.0.hosts.is_too_old_for_accounts(waiting.host) {
            return Ok(());
        }
        self.settle(waiting, Some(waiting.sandbox)).await.map(drop)
    }

    /// The account that the session works with, for good. It may have none yet, such as if a plan began it, or
    /// if its owner has just connected one. `among` is a personal sandbox, where only some accounts may be on.
    async fn settle(&self, waiting: &Waiting<'_>, among: Option<Uuid>) -> anyhow::Result<Settled> {
        let session: Option<(Option<Uuid>, bool)> =
            sqlx::query_as("SELECT git_connection_id, without_github FROM sessions WHERE id = $1")
                .bind(waiting.session)
                .fetch_optional(&self.0.pool)
                .await?;
        let (own, without_github) = session.unwrap_or((None, true));
        if let Some(own) = own {
            return Ok(Settled::With(own));
        }
        if without_github {
            // It was started from where only connections with an app may be used, as ever.
            let app = "SELECT id FROM git_connections c
                 WHERE owner_id = $1 AND kind = 'app' AND account IS NOT NULL AND confirmed
                     AND ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM git_access
                         WHERE connection_id = c.id AND sandbox_id = $2))";
            let app: Option<Uuid> = sqlx::query_scalar(app)
                .bind(waiting.owner)
                .bind(among)
                .fetch_optional(&self.0.pool)
                .await?;
            return Ok(app.map_or(Settled::Without, Settled::With));
        }
        let address = waiting.address.as_str();
        // Nobody can choose here any more.
        let choices = self.choices_of(waiting.owner, address, among).await?;
        let Some(best) = choices.best else {
            return Ok(if choices.is_unsure {
                Settled::Unclear
            } else {
                Settled::Without
            });
        };
        sqlx::query(
            "UPDATE sessions SET git_connection_id = (SELECT id FROM git_connections
                 WHERE id = $2 FOR KEY SHARE) WHERE id = $1 AND git_connection_id IS NULL",
        )
        .bind(waiting.session)
        .bind(best)
        .execute(&self.0.pool)
        .await?;
        Ok(Settled::With(best))
    }

    /// Ends what goes through the server with an account, for one sandbox or for all.
    pub(super) fn stop_passing(&self, connection: Uuid, sandbox: Option<Uuid>) {
        for one in self.0.cloning().values() {
            if one.connection == connection
                && sandbox.is_none_or(|sandbox| sandbox == one.sandbox)
                && let Some(passing) = &one.passing
            {
                passing.ended.cancel();
            }
        }
    }

    /// Asks GitHub for a part of a repository, for Git in a sandbox. Says nothing about why that isn't possible,
    /// because any program there can ask.
    pub async fn read_for_clone(
        &self,
        sandbox: Uuid,
        attempt: &str,
        reading: Reading,
    ) -> anyhow::Result<Option<impl Stream<Item = io::Result<Bytes>> + use<>>> {
        let Some(cloning) = self.0.what_clones(sandbox, attempt) else {
            return Ok(None);
        };
        let Some(passing) = cloning.passing.filter(|one| !one.ended.is_cancelled()) else {
            return Ok(None);
        };
        let current = self.0.clone().current(cloning.connection, None).await?;
        let Some(Current::Login(login, _)) = current else {
            return Ok(None);
        };
        let answer = tokio::select! {
            answer = self.0.github.read(&login, &passing.name, reading) => answer,
            () = passing.ended.cancelled() => return Ok(None),
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(Failure::Refused) => return Ok(None),
            Err(Failure::Unclear) => anyhow::bail!("GitHub isn't answering"),
        };
        let parts = stream::unfold(answer, async |mut answer| {
            let part = answer.chunk().await.transpose()?;
            Some((part, answer))
        });
        Ok(Some(passing.pass_on(parts)))
    }
}

impl Passing {
    /// One part after the other, and only as fast as the sandbox takes them, until the attempt is over.
    fn pass_on<E>(
        self: Arc<Self>,
        parts: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    ) -> impl Stream<Item = io::Result<Bytes>> + Send {
        let ended = self.ended.clone();
        let over = async move {
            ended.cancelled().await;
            Some(Err(io::Error::other("it is over")))
        };
        let parts = stream::unfold(Some(Box::pin(parts)), move |parts| {
            let passing = self.clone();
            async move {
                let mut parts = parts?;
                let stopped = |why: &str| Some((Err(io::Error::other(why.to_owned())), None));
                match parts.next().await? {
                    Ok(part) if passing.takes(part.len()) => Some((Ok(part), Some(parts))),
                    Ok(_) => stopped("too large"),
                    Err(_) => stopped("GitHub stopped"),
                }
            }
        });
        until_lost(parts, over)
    }

    fn takes(&self, length: usize) -> bool {
        let less = |left: u64| left.checked_sub(length as u64);
        let fits = self.left.fetch_update(Relaxed, Relaxed, less).is_ok();
        if !fits {
            self.too_large.store(true, Relaxed);
        }
        fits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn whoever_clones_much_only_waits_for_themselves() {
        let places = Places::default();
        let (alex, riley) = (Uuid::new_v4(), Uuid::new_v4());
        let soon = async |person| {
            let take = timeout(Duration::from_millis(50), places.take(person));
            take.await.ok().map(Result::unwrap)
        };
        let mut all = Vec::new();
        for _ in 0..MOST_EACH {
            all.push(soon(alex).await.unwrap());
        }
        assert!(soon(alex).await.is_none());
        all.push(soon(riley).await.unwrap());
        drop(all.remove(0));
        assert!(soon(alex).await.is_some());
    }

    fn passing(left: u64) -> Passing {
        Passing {
            name: "alex/shop".into(),
            left: AtomicU64::new(left),
            too_large: AtomicBool::new(false),
            ended: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn an_attempt_that_is_over_ends_what_it_reads() {
        let passing = Arc::new(passing(1000));
        let (kept, gone) = tokio::sync::oneshot::channel::<()>();
        let endless = stream::unfold(kept, async |kept| {
            Some((Ok::<_, io::Error>(Bytes::from_static(b"part")), kept))
        });
        let mut all = std::pin::pin!(passing.clone().pass_on(endless));
        assert_eq!(all.next().await.unwrap().unwrap(), "part");
        sleep(Duration::from_millis(50)).await;
        passing.ended.cancel();
        // Also while Git takes nothing.
        let source = timeout(Duration::from_secs(5), gone).await;
        assert!(source.expect("GitHub is still asked").is_err());
        assert!(all.next().await.unwrap().is_err());
        assert!(all.next().await.is_none());
    }

    #[tokio::test]
    async fn what_git_reads_is_complete_or_ends_with_an_error() {
        let read = async |left, last: Option<Result<Bytes, io::Error>>| {
            let parts = [
                Ok(Bytes::from_static(b"12345")),
                Ok(Bytes::from_static(b"67890")),
            ];
            let parts = stream::iter(parts.into_iter().chain(last));
            let all: Vec<_> = Arc::new(passing(left)).pass_on(parts).collect().await;
            all.iter().map(Result::is_ok).collect::<Vec<_>>()
        };
        assert_eq!(read(10, None).await, [true, true]);
        assert_eq!(read(9, None).await, [true, false]);
        let stops = Some(Err(io::ErrorKind::ConnectionReset.into()));
        assert_eq!(read(10, stops).await, [true, true, false]);
    }

    #[test]
    fn a_repository_can_only_have_so_many_bytes() {
        let passing = passing(10);
        assert!(passing.takes(6) && passing.takes(4));
        assert!(!passing.too_large.load(Relaxed));
        assert!(!passing.takes(1));
        assert!(passing.too_large.load(Relaxed));
    }
}
