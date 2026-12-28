//! Which program each daemon should run, and what became of changing to it. The server says when,
//! because only that knows whether someone's work would get lost.

use std::{collections::HashMap, sync::Arc, time::Duration};

use swarm_protocol::v1::{DaemonProgram, Sandboxes};
use tokio::{
    sync::watch,
    task::spawn_blocking,
    time::{Instant, timeout_at},
};

use super::{AgentPrograms, CHANGED, NOT_SAVED, Step, Sum, hex, record::Failed};

/// How long after the server's first list daemons wait to hear what they should run. An older server
/// never says it.
const LONGEST_UNHEARD: Duration = Duration::from_secs(5);

/// What each daemon should run. Missing until the server has said so.
pub type Wishes = Option<HashMap<String, Wish>>;

#[derive(Clone, Copy, PartialEq)]
pub struct Wish {
    /// Missing means the one that came with the worker.
    program: Option<Sum>,
    /// Another number each time an administrator wants another try.
    asked: i64,
}

/// A program that a daemon should change to, and could right now.
#[derive(Clone, Copy)]
pub struct Next {
    pub program: Option<Sum>,
    /// Also filled in for the worker's own.
    sum: Sum,
    asked: i64,
}

/// Notices what a daemon that runs should change to.
pub struct Watching {
    programs: Arc<AgentPrograms>,
    daemon: String,
    wishes: watch::Receiver<Wishes>,
    seen: Option<Wish>,
}

impl Watching {
    /// Returns once there is something to change to. A program that wasn't ready when the server
    /// named it waits for the daemon's next start: by the time it is, people may work with the old
    /// one again.
    pub async fn next(&mut self) -> Next {
        loop {
            self.changed().await;
            if let Some(next) = self.programs.next(&self.daemon) {
                return next;
            }
        }
    }

    /// Returns once the server wants something else than before, or the same once more. The first
    /// wish that arrives doesn't count, because nobody knows how old that is.
    pub async fn changed(&mut self) {
        loop {
            // Never closes, because this has the other end.
            let _ = self.wishes.changed().await;
            let now = self.programs.wish(&self.daemon);
            let before = std::mem::replace(&mut self.seen, now);
            if before.is_some() && before != now {
                return;
            }
        }
    }
}

impl AgentPrograms {
    /// Without `programs`, the list says nothing about this either. Otherwise all daemons would go
    /// back to the worker's own one after each new connection.
    pub(super) fn wish_for_daemons(&self, list: &Sandboxes) {
        let _ = self.unheard_until.set(Instant::now() + LONGEST_UNHEARD);
        if list.programs.is_none() {
            return;
        }
        let wishes = list.sandboxes.iter().filter_map(|one| {
            let agent = one.agent.as_ref()?;
            let program = match agent.program.as_slice() {
                [] => None,
                sum => Some(sum.try_into().ok()?),
            };
            let wish = Wish {
                // It has that already.
                program: program.filter(|sum| self.own.sum != Some(*sum)),
                asked: agent.program_asked,
            };
            Some((one.id.clone(), wish))
        });
        let wishes = Some(wishes.collect());
        self.daemons.send_if_modified(|before| {
            let changed = *before != wishes;
            *before = wishes;
            changed
        });
    }

    /// Returns once the server has said what daemons should run, but doesn't wait for long.
    pub async fn hear_wishes(&self) {
        let mut wishes = self.daemons.subscribe();
        if let Some(&until) = self.unheard_until.get() {
            let _ = timeout_at(until, wishes.wait_for(Option::is_some)).await;
        }
    }

    /// Call this before [`Self::next`], so that no wish gets lost between the two.
    pub fn watch(self: &Arc<Self>, daemon: &str) -> Watching {
        let wishes = self.daemons.subscribe();
        Watching {
            programs: self.clone(),
            daemon: daemon.into(),
            wishes,
            seen: self.wish(daemon),
        }
    }

    fn wish(&self, daemon: &str) -> Option<Wish> {
        if self.only_own {
            let (program, asked) = (None, 0);
            return Some(Wish { program, asked });
        }
        self.daemons.borrow().as_ref()?.get(daemon).copied()
    }

    /// Missing if a daemon runs what it should, if that isn't ready, or if it failed and nobody
    /// has asked for another try.
    pub fn next(&self, daemon: &str) -> Option<Next> {
        let Wish { program, asked } = self.wish(daemon)?;
        let sum = program.or(self.own.sum)?;
        let has = self.record.of(daemon);
        if has.runs.or(self.own.sum) == Some(sum) {
            return None;
        }
        // A host that refuses the other one has no choice.
        let failed = !self.only_own
            && has
                .failed
                .is_some_and(|last| last.program == Some(sum) && last.asked == asked);
        let is_ready = program.is_none_or(|sum| {
            let wanted = self.wanted.borrow();
            let mut all = wanted.all.iter();
            all.any(|one| one.sum == sum && one.step == Step::Ready)
        });
        (is_ready && !failed).then_some(Next {
            program,
            sum,
            asked,
        })
    }

    /// The program that a daemon runs, or ran last. Missing means the worker's own.
    pub fn of(&self, daemon: &str) -> Option<Sum> {
        let runs = self.record.of(daemon).runs;
        runs.filter(|sum| self.own.sum != Some(*sum))
    }

    /// Whether this host refuses what a daemon would have to run.
    pub fn refuses(&self, daemon: &str) -> bool {
        self.only_own && self.of(daemon).is_some()
    }

    /// Whether nothing can run for a daemon until someone helps: this host refuses what it has, and
    /// the worker's own didn't work, or a new program was never ready, and going back failed too.
    pub fn is_stuck(&self, daemon: &str) -> bool {
        let has = self.record.of(daemon);
        let Some(failed) = has.failed.and_then(|last| last.program) else {
            return false;
        };
        let runs = has.runs.or(self.own.sum);
        self.refuses(daemon) && self.own.sum == Some(failed)
            || has.before.is_some() && runs == Some(failed)
    }

    /// Whether an administrator wants another try of what a daemon runs, and hasn't heard how that
    /// went. It can arrive while the daemon runs, and then nothing has to change for it.
    pub fn is_unanswered(&self, daemon: &str) -> bool {
        let runs = self.of(daemon);
        let wish = self.wish(daemon).filter(|wish| wish.program == runs);
        let failed = self.record.of(daemon).failed;
        wish.zip(failed).is_some_and(|(wish, failed)| {
            failed.program == runs.or(self.own.sum) && failed.asked != wish.asked
        })
    }

    /// The one from before, if a daemon has changed and hasn't been ready since.
    pub fn before(&self, daemon: &str) -> Option<Option<Sum>> {
        let before = self.record.of(daemon).before?;
        Some(before.program.filter(|sum| self.own.sum != Some(*sum)))
    }

    /// Reads a program that the server sent, for a daemon. It is fetched again if it is damaged.
    pub async fn contents(&self, sum: &Sum) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(
            !self.only_own,
            "this host only takes its own program, and that can't go on with this daemon's files. \
             Without SWARM_ONLY_OWN_AGENT=1, it would run what it had before"
        );
        let contents = self.read(sum).await;
        // Daemons try again more often than anything is fetched, so only the first one counts.
        // Otherwise the pause before that would never be over.
        if contents.is_err() && self.is_here(sum) {
            self.try_later(sum, Step::Missing, CHANGED.into());
        }
        contents
    }

    fn is_here(&self, sum: &Sum) -> bool {
        let wanted = self.wanted.borrow();
        let mut all = wanted.all.iter();
        all.any(|one| one.sum == *sum && matches!(one.step, Step::Stored | Step::Ready))
    }

    /// Saves that a daemon runs another program from its next start on. Returns whether it does.
    pub async fn changed(self: &Arc<Self>, daemon: &str, next: Next) -> bool {
        let program = hex(&next.sum);
        tracing::info!(agent = daemon, program, "changing to another program");
        let id = daemon.to_owned();
        let saved = self.save(move |all| all.record.changed(&id, next.program, next.asked));
        let changes = saved.await.is_ok();
        if !changes {
            self.failed(daemon, next, NOT_SAVED.into()).await;
        }
        changes
    }

    /// Saves that a daemon goes on with what it had.
    pub async fn failed(self: &Arc<Self>, daemon: &str, next: Next, problem: String) {
        let program = hex(&next.sum);
        tracing::warn!(agent = daemon, program, problem, "can't change its program");
        let id = daemon.to_owned();
        let failed = Failed {
            program: Some(next.sum),
            problem,
            asked: next.asked,
        };
        let _ = self.save(move |all| all.record.failed(&id, failed)).await;
    }

    /// Saves that the program of a daemon works, because it is ready.
    pub async fn is_ready(self: &Arc<Self>, daemon: &str) {
        let id = daemon.to_owned();
        let own = self.own.sum;
        let _ = self.save(move |all| all.record.is_ready(&id, own)).await;
    }

    /// Saves that a daemon runs the one from before again, because the new one was never ready.
    /// Returns whether it does.
    pub async fn went_back(self: &Arc<Self>, daemon: &str, never_ready: &'static str) -> bool {
        tracing::warn!(
            agent = daemon,
            never_ready,
            "going back to the program from before"
        );
        let failed = self.never_ready(daemon, never_ready.into());
        let id = daemon.to_owned();
        let saved = self.save(move |all| all.record.went_back(&id, failed));
        let goes_back = saved.await.is_ok();
        if !goes_back {
            self.cant_go_back(daemon, never_ready, NOT_SAVED).await;
        }
        goes_back
    }

    /// Saves that the new program of a daemon was never ready, and that the one from before can't
    /// run either. `why` is a sentence, or the step at which its check failed.
    pub async fn cant_go_back(self: &Arc<Self>, daemon: &str, never_ready: &str, why: &str) {
        let problem = if why.ends_with('.') {
            format!("{never_ready} Going back didn't work either. {why}")
        } else {
            format!(
                "{never_ready} Going back didn't work either, because its check failed at this \
                 step: {why}."
            )
        };
        tracing::warn!(agent = daemon, problem, "no program can run for it");
        let failed = self.never_ready(daemon, problem);
        let id = daemon.to_owned();
        let _ = self.save(move |all| all.record.failed(&id, failed)).await;
    }

    /// Answers the server's latest wish for what a daemon runs, which can be another try of it.
    fn never_ready(&self, daemon: &str, problem: String) -> Failed {
        let has = self.record.of(daemon);
        let wish = self.wish(daemon);
        let wish = wish.filter(|wish| wish.program == self.of(daemon));
        let asked = has.before.map(|before| before.asked).unwrap_or_default();
        Failed {
            program: has.runs.or(self.own.sum),
            problem,
            asked: wish.map_or(asked, |wish| wish.asked),
        }
    }

    /// Writing can take long, and would hold up everything else on this thread.
    async fn save(
        self: &Arc<Self>,
        change: impl FnOnce(&Self) -> anyhow::Result<()> + Send + 'static,
    ) -> anyhow::Result<()> {
        let programs = self.clone();
        let saved = spawn_blocking(move || change(&programs)).await;
        let saved = saved.map_err(anyhow::Error::from).flatten();
        if let Err(error) = &saved {
            let error = format!("{error:#}");
            tracing::warn!(error, "can't save which programs agent daemons run");
        }
        // Has a program removed that no daemon runs any more.
        self.wanted.send_modify(|_| {});
        saved
    }

    /// What the server hears about a daemon. Missing if nobody can read the worker's own program.
    pub fn told(&self, daemon: &str) -> Option<DaemonProgram> {
        let has = self.record.of(daemon);
        // One that was never ready may still go back, unless this host refuses it.
        let before = has.before.filter(|_| !self.refuses(daemon));
        let runs = before.map_or(has.runs, |before| before.program);
        let failed = has.failed.unwrap_or_default();
        Some(DaemonProgram {
            sha256: runs.or(self.own.sum)?.into(),
            failed_sha256: failed.program.map(Vec::from).unwrap_or_default(),
            problem: failed.problem,
            asked: failed.asked,
        })
    }
}
