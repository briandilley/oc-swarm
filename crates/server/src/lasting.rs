//! When an answer that goes on for long has to end, because its person may not see the rest.

use std::{
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures_util::{
    Stream,
    stream::{StreamExt, unfold},
};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;

use crate::{
    commands::LOST_HOST,
    identity::{Identity, SignedIn},
    sandboxes::{Denied, Sandboxes},
    without_asking::UNREAD,
};

/// The changes themselves say so at once. This is only for what nobody says, such as a sign-in
/// that is too old.
const CHECK_EVERY: Duration = Duration::from_secs(10);
/// How long an answer goes on after the last check that worked. A command or a large file can't
/// start again where it was, so a database that restarts shouldn't end them.
const UNSURE_FOR: Duration = Duration::from_secs(30);
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(1);
/// A connection may be dead without saying so.
const LONGEST_CHECK: Duration = Duration::from_secs(5);
/// How long the reason may take after a sandbox is gone.
const FIND_OUT_WHY: Duration = Duration::from_secs(1);

const NOT_ALLOWED: &str = "You are signed out, or the server couldn't check that you aren't.";

#[derive(Clone)]
pub struct Lasting {
    identity: Identity,
    sandboxes: Sandboxes,
}

impl Lasting {
    pub fn new(identity: Identity, sandboxes: Sandboxes) -> Self {
        Self {
            identity,
            sandboxes,
        }
    }

    /// Returns once the person is signed out, however that happens.
    pub async fn signed_out(self, by: SignedIn) {
        self.identity.ended(by.id).await;
    }

    /// Returns once the person may not use a sandbox any more: they are signed out, lost access
    /// to its machine or were removed, or the sandbox was stopped or deleted. Says why, in words
    /// to show them, unless they are signed out.
    pub async fn sandbox_lost(self, by: SignedIn, sandbox: Uuid) -> Option<String> {
        self.lost_in(by, sandbox, false).await
    }

    /// The same for something that counts as use of the sandbox for as long as it goes on.
    pub async fn used_sandbox_lost(self, by: SignedIn, sandbox: Uuid) -> Option<String> {
        self.lost_in(by, sandbox, true).await
    }

    async fn lost_in(self, by: SignedIn, sandbox: Uuid, uses: bool) -> Option<String> {
        let access = lost(self.sandboxes.hosts.changes(), || async {
            let found = if uses {
                self.sandboxes.enter(&by, sandbox).await?
            } else {
                self.sandboxes.host_of_running(&by, sandbox).await?
            };
            Ok(found.err().map(|denied| match denied {
                Denied::Missing => "This sandbox was deleted.".into(),
                Denied::Unavailable(why) => why,
                Denied::Full(full) => full.reason,
                Denied::Unread(_) => UNREAD.into(),
            }))
        });
        self.unless_signed_out(&by, access).await
    }

    /// Returns what `access` does, or nothing as soon as the person is signed out.
    pub async fn unless_signed_out(
        &self,
        by: &SignedIn,
        access: impl Future<Output = Option<String>>,
    ) -> Option<String> {
        tokio::select! {
            biased;
            () = self.identity.ended(by.id) => None,
            why = access => why,
        }
    }

    /// Drops `work` once the person may not use the sandbox any more, and says why.
    pub async fn while_allowed<T>(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        work: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        work_unless(self.clone().sandbox_lost(by.clone(), sandbox), work).await
    }

    /// The same for `work` that counts as use of the sandbox.
    pub async fn while_using<T>(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        work: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        work_unless(self.clone().used_sandbox_lost(by.clone(), sandbox), work).await
    }
}

/// Drops `work` once `lost` returns, and says why, or that they are signed out.
pub async fn work_unless<T>(
    lost: impl Future<Output = Option<String>>,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::pin!(lost);
    let ended = tokio::select! {
        biased;
        why = &mut lost => return Err(why.unwrap_or(NOT_ALLOWED.into())),
        ended = work => ended,
    };
    match ended {
        // What stops can be quicker than whoever knows why.
        Err(problem) if problem == LOST_HOST => match timeout(FIND_OUT_WHY, lost).await {
            Ok(Some(why)) => Err(why),
            _ => Err(problem),
        },
        ended => ended,
    }
}

/// What the task behind an answer hands over.
enum Next<T> {
    Part(T),
    /// Nothing follows, except for this, if there is something.
    End(Option<T>),
}

/// The parts of an answer that goes on for long, until `lost` returns, perhaps with a last one. From then
/// on nobody gets another part, not even one that was waiting here, and the source is dropped at once.
///
/// Runs on its own, because nobody asks an answer for more while its browser is stuck. `lost` would
/// stand still too, and take someone for signed out once the browser goes on. It ends with the answer.
pub fn until_lost<T: Send + 'static>(
    parts: impl Stream<Item = T> + Send + 'static,
    lost: impl Future<Output = Option<T>> + Send + 'static,
) -> impl Stream<Item = T> + Send {
    let (to, from) = mpsc::channel(1);
    let is_lost = Arc::new(AtomicBool::new(false));
    let is_over = is_lost.clone();
    tokio::spawn(async move {
        let pass_on = async {
            let mut parts = pin!(parts);
            while let Some(part) = parts.next().await {
                if to.send(Next::Part(part)).await.is_err() {
                    return;
                }
            }
            // Access still counts until the last part is taken. So a command that is done goes on
            // counting as use of its sandbox until its browser reads that, or leaves.
            let _ = to.send(Next::End(None)).await;
        };
        let last = tokio::select! {
            // Looked at first, because there may always be another part.
            biased;
            () = to.closed() => return,
            last = lost => last,
            () = pass_on => return,
        };
        is_lost.store(true, Ordering::Release);
        let _ = to.send(Next::End(last)).await;
    });
    unfold(Some((from, is_over)), async |state| {
        let (mut from, is_over) = state?;
        loop {
            // Whoever gets an answer whose task failed must not take it for complete.
            match from.recv().await.expect("the task says when it ends") {
                Next::Part(_) if is_over.load(Ordering::Acquire) => {}
                Next::Part(part) => return Some((part, Some((from, is_over)))),
                Next::End(last) => return last.map(|last| (last, None)),
            }
        }
    })
}

/// Checks after every change, and now and then, until something is lost, and returns that. Also
/// returns, with nothing, when the checks fail for so long that nobody knows any more, or when
/// already the first one fails. Something always has to wait for this, or the time runs out without
/// any check. For the parts of an answer, that takes [`until_lost`].
pub async fn lost<T, Check>(
    mut changes: watch::Receiver<()>,
    check: impl Fn() -> Check,
) -> Option<T>
where
    Check: Future<Output = sqlx::Result<Option<T>>>,
{
    let mut sure_until = None;
    loop {
        let start = Instant::now();
        let longest = start + LONGEST_CHECK;
        let until = sure_until.map_or(longest, |until| longest.min(until));
        let wait = match timeout_at(until, check()).await {
            Ok(Ok(None)) => {
                sure_until = Some(start + unsure_for());
                check_every()
            }
            Ok(Ok(lost)) => return lost,
            Ok(Err(_)) | Err(_) => TRY_AGAIN_AFTER,
        };
        if sure_until.is_none_or(|until| Instant::now() + wait > until) {
            return None;
        }
        let _ = timeout(wait, changes.changed()).await;
    }
}

/// Tests can't wait for minutes.
#[cfg(debug_assertions)]
fn check_every() -> Duration {
    let seconds = std::env::var("SWARM_TEST_ACCESS_CHECKS").ok();
    let seconds = seconds.and_then(|seconds| seconds.parse().ok());
    seconds.map_or(CHECK_EVERY, Duration::from_secs)
}

#[cfg(not(debug_assertions))]
fn check_every() -> Duration {
    CHECK_EVERY
}

fn unsure_for() -> Duration {
    UNSURE_FOR.min(3 * check_every())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use futures_util::{future::pending, stream::iter};
    use tokio::{runtime::Handle, sync::oneshot, time::sleep};

    use super::*;

    /// Numbers that never end. Nobody can count on after the receiver says that they are gone.
    fn numbers() -> (impl Stream<Item = u32> + Send, oneshot::Receiver<()>) {
        let (kept, gone) = oneshot::channel::<()>();
        let all = unfold((0, kept), async |(number, kept)| {
            Some((number, (number + 1, kept)))
        });
        (all, gone)
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_goes_on_after_its_browser_was_stuck() {
        let (_changes, watch) = watch::channel(());
        let allowed = lost(watch, || async {
            // Never there at once, like every answer of the database.
            sleep(Duration::from_millis(1)).await;
            Ok(None)
        });
        let mut all = pin!(until_lost(numbers().0, allowed));
        for expected in 0..10 {
            assert_eq!(all.next().await, Some(expected));
            sleep(2 * UNSURE_FOR).await;
        }
    }

    #[tokio::test]
    async fn nothing_that_waited_goes_out_once_access_is_lost() {
        for last in [None, Some(1000)] {
            let (lose, lost) = oneshot::channel();
            let lost = async { lost.await.unwrap() };
            let (parts, gone) = numbers();
            let mut all = pin!(until_lost(parts, lost));
            assert_eq!(all.next().await, Some(0));
            // The next ones wait here now.
            sleep(Duration::from_millis(50)).await;
            lose.send(last).unwrap();
            // Before anyone asks for more.
            let source = timeout(Duration::from_secs(5), gone).await;
            assert!(source.expect("the source goes on").is_err());
            let rest: Vec<_> = all.collect().await;
            assert_eq!(rest, Vec::from_iter(last));
        }
        // Already lost.
        let none = until_lost(numbers().0, async { None });
        assert_eq!(none.count().await, 0);
    }

    #[tokio::test]
    async fn the_task_behind_an_answer_ends_with_it() {
        let tasks = || Handle::current().metrics().num_alive_tasks();
        let before = tasks();
        for _ in 0..20 {
            // One that is stuck, one that is quiet, one that nobody ever read, and one at its end.
            let mut stuck = Box::pin(until_lost(numbers().0, pending()));
            assert_eq!(stuck.next().await, Some(0));
            let mut quiet = Box::pin(until_lost(
                iter([1]).chain(futures_util::stream::pending()),
                pending(),
            ));
            assert_eq!(quiet.next().await, Some(1));
            let unread = Box::pin(until_lost(numbers().0, async { Some(2) }));
            let short: Vec<_> = until_lost(iter([1, 2]), pending()).collect().await;
            assert_eq!(short, [1, 2]);
            assert!(tasks() >= before + 2);
            drop((stuck, quiet, unread));
        }
        let ends = async {
            while tasks() > before {
                sleep(Duration::from_millis(5)).await;
            }
        };
        let ended = timeout(Duration::from_secs(5), ends).await;
        assert!(ended.is_ok(), "{} tasks stay", tasks() - before);
    }

    #[tokio::test]
    #[should_panic = "the task says when it ends"]
    async fn an_answer_whose_source_fails_never_looks_complete() {
        let fails = iter([1, 2]).map(|part| if part == 1 { part } else { panic!("it fails") });
        until_lost(fails, pending()).count().await;
    }

    /// How many seconds an answer goes on, if this is what the checks say after so many seconds.
    async fn goes_on(
        check: impl AsyncFn(u64) -> sqlx::Result<Option<&'static str>>,
    ) -> (u64, Option<&'static str>) {
        let (_changes, watch) = watch::channel(());
        let start = Instant::now();
        let lost = lost(watch, || check(start.elapsed().as_secs())).await;
        (start.elapsed().as_secs(), lost)
    }

    fn gone<T>() -> sqlx::Result<T> {
        Err(sqlx::Error::PoolTimedOut)
    }

    #[tokio::test(start_paused = true)]
    async fn answers_go_on_while_the_database_restarts() {
        let restarts = goes_on(async |now| match now {
            5..25 | 45..60 => gone(),
            100.. => Ok(Some("It is gone.")),
            _ => Ok(None),
        });
        assert_eq!(restarts.await, (100, Some("It is gone.")));
        // What was lost in the meantime ends them as soon as it is back.
        let lost = goes_on(async |now| match now {
            0..5 => Ok(None),
            5..23 => gone(),
            _ => Ok(Some("It is gone.")),
        });
        assert_eq!(lost.await, (23, Some("It is gone.")));
    }

    #[tokio::test(start_paused = true)]
    async fn answers_end_when_nobody_knows_any_more() {
        let gone_later = goes_on(async |now| if now < 15 { Ok(None) } else { gone() });
        // The last check that worked was after 10 seconds.
        let (seconds, lost) = gone_later.await;
        assert!((39..=40).contains(&seconds) && lost.is_none(), "{seconds}");
        assert_eq!(goes_on(async |_| gone()).await, (0, None));

        // Checks that never answer count as failed.
        let never = goes_on(async |now| {
            if now >= 5 {
                std::future::pending::<()>().await;
            }
            Ok(None)
        });
        let (seconds, lost) = never.await;
        assert!((29..=30).contains(&seconds) && lost.is_none(), "{seconds}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_is_seen_at_once() {
        let (changes, watch) = watch::channel(());
        let is_lost = Cell::new(false);
        let start = Instant::now();
        let change = async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            is_lost.set(true);
            changes.send_replace(());
        };
        let seen = lost(watch, || async { Ok(is_lost.get().then_some(())) });
        let ((), seen) = tokio::join!(change, seen);
        assert_eq!((seen, start.elapsed().as_secs()), (Some(()), 3));
    }
}
