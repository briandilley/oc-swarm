//! Stops work on this host when the server hasn't confirmed it for too long.

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use rustix::time::{ClockId, clock_gettime};
use tokio::{sync::watch, time::sleep};

const CHECK_EVERY: Duration = Duration::from_millis(250);

/// A point in time that changing the computer's date can't move. It keeps
/// counting while the computer sleeps.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
pub struct Moment(Duration);

impl Moment {
    pub fn now() -> Self {
        #[cfg(target_os = "linux")]
        const CLOCK: ClockId = ClockId::Boottime;
        #[cfg(not(target_os = "linux"))]
        const CLOCK: ClockId = ClockId::Monotonic;
        let time = clock_gettime(CLOCK);
        let seconds = u64::try_from(time.tv_sec).unwrap_or_default();
        let nanoseconds = u32::try_from(time.tv_nsec).unwrap_or_default();
        Self(Duration::new(seconds, nanoseconds))
    }
}

struct Authorized {
    asked_at: Moment,
    limit: Duration,
}

/// Locked until the server first authorizes this host, and again whenever its
/// answers stop for longer than the outage limit.
pub struct Lock {
    last: Mutex<Option<Authorized>>,
    locked: watch::Sender<bool>,
}

impl Lock {
    pub fn new() -> Arc<Self> {
        let lock = Arc::new(Self {
            last: Mutex::default(),
            locked: watch::Sender::new(true),
        });
        let checked = Arc::downgrade(&lock);
        tokio::spawn(async move {
            while let Some(lock) = checked.upgrade() {
                lock.check();
                drop(lock);
                sleep(CHECK_EVERY).await;
            }
        });
        lock
    }

    /// Records the server's answer. The time runs from when we asked, because
    /// the answer may have been delayed.
    pub fn authorized(&self, asked_at: Moment, limit: Duration) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Authorized { asked_at, limit });
        self.check();
    }

    /// Locks at once, because the server said this host no longer belongs.
    pub fn refused(&self) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.check();
    }

    fn check(&self) {
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let locked = last
            .as_ref()
            .is_none_or(|last| Moment::now().0.saturating_sub(last.asked_at.0) >= last.limit);
        let changed = self.locked.send_if_modified(|current| {
            let changed = *current != locked;
            *current = locked;
            changed
        });
        match (changed, locked) {
            (true, true) => tracing::warn!("locked: no work can run until the server confirms it"),
            (true, false) => tracing::info!("unlocked"),
            _ => {}
        }
    }
}
