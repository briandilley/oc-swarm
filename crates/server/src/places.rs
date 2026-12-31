//! Limits how much goes on at the same time, such as for each person, sandbox or host. What is too
//! much at first waits for its turn.

use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};

use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, timeout_at},
};

pub const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// Each place in use keeps its own count alive.
pub struct Places<K>(Arc<Mutex<HashMap<K, Weak<Semaphore>>>>);

/// Gives its places back when dropped.
pub type Taken = Vec<OwnedSemaphorePermit>;

impl<K> Clone for Places<K> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<K> Default for Places<K> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<K: Eq + Hash> Places<K> {
    fn of(&self, id: K, most: usize) -> Arc<Semaphore> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(places) = all.get(&id).and_then(Weak::upgrade) {
            return places;
        }
        all.retain(|_, places| places.strong_count() > 0);
        let places = Arc::new(Semaphore::new(most));
        all.insert(id, Arc::downgrade(&places));
        places
    }

    /// Takes a place for each of these, in this order, and keeps the first ones while it waits for the
    /// others. Each comes with how many places there are, and with what to say if none gets free in
    /// time.
    pub async fn take<const N: usize>(
        &self,
        wanted: [(K, usize, String); N],
    ) -> Result<Taken, String> {
        let until = Instant::now() + LONGEST_WAIT;
        let mut taken = Vec::with_capacity(N);
        for (id, most, full) in wanted {
            let place = timeout_at(until, self.of(id, most).acquire_owned()).await;
            taken.push(place.ok().and_then(Result::ok).ok_or(full)?);
        }
        Ok(taken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn places_get_free_and_are_forgotten() {
        let places = Places::default();
        let take = |id| places.take([(id, 1, "full".into()), (0, 2, "all full".into())]);
        let (first, second) = (take(1).await.unwrap(), take(2).await.unwrap());
        let start = Instant::now();
        assert_eq!(take(1).await.unwrap_err(), "full");
        assert_eq!(take(3).await.unwrap_err(), "all full");
        assert_eq!(start.elapsed(), 2 * LONGEST_WAIT);
        // Whoever waited in vain keeps nothing.
        drop(first);
        let third = take(3).await.unwrap();
        drop((second, third));
        drop(take(4).await.unwrap());
        assert_eq!(places.0.lock().unwrap().len(), 2);
    }
}
