//! How terminals share what they may print together.

use std::time::{Duration, Instant};

/// More than anyone can read. Twice as much used up a sandbox with half a processor, and a typed
/// character took 200 ms to show there instead of 5.
const BYTES_PER_SECOND: u32 = 1_000_000;
/// How far a terminal may get ahead of its share before it rests, so that what is typed shows at
/// once.
const AHEAD: Duration = Duration::from_millis(20);

/// Those that print a lot get equal shares. Each waits only for its own output, never for that
/// of another one. Has the time until which each used its share.
pub struct Shares<Id>(Vec<(Id, Instant)>);

impl<Id: PartialEq + Clone> Shares<Id> {
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// When a terminal may go on after it printed this much.
    pub fn after(&mut self, terminal: &Id, length: usize, now: Instant) -> Instant {
        self.0.retain(|(_, until)| *until > now);
        let own = self.0.iter().position(|(id, _)| id == terminal);
        let own = own.unwrap_or_else(|| {
            self.0.push((terminal.clone(), now));
            self.0.len() - 1
        });
        let sharing = u32::try_from(self.0.len()).unwrap_or(u32::MAX);
        let length = u32::try_from(length).unwrap_or(u32::MAX);
        let until = &mut self.0[own].1;
        *until += Duration::from_secs(length.into()) / BYTES_PER_SECOND * sharing;
        // Resting once is much less work than after each tiny piece. A program that prints
        // without end would otherwise use up the processor of a small sandbox.
        if *until - now > AHEAD { *until } else { now }
    }
}

impl<Id: PartialEq + Clone> Default for Shares<Id> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loud_terminals_share_and_quiet_ones_never_wait() {
        let start = Instant::now();
        let mut shares = Shares::new();
        // One that prints big pieces, one tiny ones, both without end, and one that is quiet.
        let mut loud = [("big", 4000, start, 0), ("tiny", 10, start, 0)];
        for step in 0..100_000 {
            let now = start + Duration::from_micros(10) * step;
            for (id, length, next, total) in &mut loud {
                if now >= *next {
                    *next = shares.after(id, *length, now);
                    *total += *length;
                }
            }
            if step % 1000 == 0 {
                assert_eq!(shares.after(&"quiet", 50, now), now);
            }
        }
        // In a second. The tiny pieces could have been 1,000,000 bytes, so each has its half.
        let [(.., big), (.., tiny)] = loud;
        assert!((450_000..550_000).contains(&big), "{big}");
        assert!((450_000..550_000).contains(&tiny), "{tiny}");

        // Alone, one gets everything again.
        let now = start + Duration::from_secs(10);
        let next = shares.after(&"big", 1_000_000, now);
        assert_eq!(next, now + Duration::from_secs(1));
    }
}
