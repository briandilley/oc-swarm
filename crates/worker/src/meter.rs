//! Measures what each sandbox is using.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use swarm_protocol::v1::SandboxUsage;
use tokio::{
    sync::Notify,
    time::{Instant, sleep, timeout},
};

use crate::backend::{Backend, Failure, Problems};

const MEASURE_EVERY: Duration = Duration::from_secs(5);
/// Counting files takes work, so do it less often.
const MEASURE_DISK_EVERY: Duration = Duration::from_secs(60);

#[derive(Clone, Default)]
pub struct Meter(Arc<Shared>);

#[derive(Default)]
struct Shared {
    readings: Mutex<HashMap<String, Reading>>,
    /// The disk space of a sandbox is known for the first time.
    measured: Notify,
}

#[derive(Default)]
struct Reading {
    /// The backend it came from. Each only knows its own sandboxes.
    from: &'static str,
    /// Total processor time so far, and when that was read.
    cpu_time: Option<(Duration, Instant)>,
    /// Missing until there are two readings to compare.
    cpu_millis: Option<u32>,
    memory_bytes: u64,
    disk_bytes: Option<u64>,
}

impl Meter {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Reading>> {
        let readings = self.0.readings.lock();
        readings.unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until the disk space of one more sandbox is known. New ones may wait for that.
    /// Only one can wait at a time.
    pub async fn measured_another(&self) {
        self.0.measured.notified().await;
    }

    pub fn latest(&self, id: &str) -> Option<SandboxUsage> {
        let readings = self.lock();
        let reading = readings.get(id)?;
        Some(SandboxUsage {
            cpu_millis: reading.cpu_millis?,
            memory_bytes: reading.memory_bytes,
            disk_bytes: reading.disk_bytes,
        })
    }

    /// Missing until it has been measured.
    pub fn disk_bytes(&self, id: &str) -> Option<u64> {
        self.lock().get(id)?.disk_bytes
    }

    /// Runs until dropped.
    pub async fn measure(self, name: &'static str, backend: Arc<dyn Backend>) {
        let new = Notify::new();
        tokio::join!(
            self.measure_activity(name, &*backend, &new),
            self.measure_disk(name, &*backend, &new)
        );
    }

    /// Tells `new` about sandboxes that weren't there before.
    async fn measure_activity(&self, name: &'static str, backend: &dyn Backend, new: &Notify) {
        let problems = Problems::default();
        loop {
            let activity = backend.activity().await;
            if !matches!(activity, Err(Failure::Explained(_) | Failure::Caused(..))) {
                problems.note(format!("measuring the sandboxes of {name}"), &activity);
            }
            match activity {
                Ok(activity) => {
                    let mut readings = self.lock();
                    readings.retain(|id, one| one.from != name || activity.contains_key(id));
                    for (id, activity) in activity {
                        let reading = readings.entry(id).or_insert_with(|| {
                            new.notify_one();
                            Reading::default()
                        });
                        reading.from = name;
                        let Some(activity) = activity else {
                            // Stopped, so it only uses disk space.
                            reading.cpu_time = None;
                            reading.cpu_millis = Some(0);
                            reading.memory_bytes = 0;
                            continue;
                        };
                        let now = Instant::now();
                        if let Some((before, at)) = reading.cpu_time {
                            reading.cpu_millis =
                                Some(rate(activity.cpu_time.saturating_sub(before), now - at));
                        }
                        reading.cpu_time = Some((activity.cpu_time, now));
                        reading.memory_bytes = activity.memory_bytes;
                    }
                }
                Err(Failure::Unexpected(_)) => {}
                // Reported with each sandbox already.
                Err(_) => self.lock().retain(|_, one| one.from != name),
            }
            sleep(MEASURE_EVERY).await;
        }
    }

    async fn measure_disk(&self, name: &str, backend: &dyn Backend, new: &Notify) {
        let mut last: Option<Instant> = None;
        loop {
            // Whatever comes first.
            let _ = timeout(MEASURE_EVERY, new.notified()).await;
            let due = last.is_none_or(|last| last.elapsed() >= MEASURE_DISK_EVERY);
            let is_needed = |one: &Reading| one.from == name && (due || one.disk_bytes.is_none());
            if !self.lock().values().any(is_needed) {
                continue;
            }
            last = Some(Instant::now());
            if let Ok(sizes) = backend.disk_use().await {
                let mut readings = self.lock();
                for (id, bytes) in sizes {
                    if let Some(reading) = readings.get_mut(&id)
                        && reading.disk_bytes.replace(bytes).is_none()
                    {
                        self.0.measured.notify_one();
                    }
                }
            }
        }
    }
}

/// Processor time used per second, where 1000 is one whole processor.
fn rate(used: Duration, over: Duration) -> u32 {
    let millis = used.as_millis() * 1000 / over.as_millis().max(1);
    u32::try_from(millis).unwrap_or(u32::MAX)
}
