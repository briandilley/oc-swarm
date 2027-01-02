//! Why the last file from someone's phone wasn't taken. The app has the same words for everything that
//! can go wrong, so the web page says it. Only kept in memory, because it soon means nothing any more.

use std::{collections::HashMap, sync::Mutex, time::Duration};

use tokio::time::Instant;
use uuid::Uuid;

use super::locked;

const SAYS_SO_FOR: Duration = Duration::from_secs(20 * 60);
/// The app sends all files of a prompt at once. So one that began earlier than this after the refusal may
/// belong to the same prompt, and its person still has to read why the other one is missing.
const SAME_PROMPT: Duration = Duration::from_secs(10);

/// By person.
#[derive(Default)]
pub struct NotTaken(Mutex<HashMap<Uuid, Refused>>);

struct Refused {
    /// The folder of the machine it was for. The app doesn't say for which session.
    machine: String,
    note: Note,
    since: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// So that a page which still shows an older one doesn't close this.
    pub id: Uuid,
    pub why: String,
}

impl NotTaken {
    /// `folder` is the one that the app named.
    pub fn refused(&self, person: Uuid, folder: &str, why: String) {
        let mut all = locked(&self.0);
        all.retain(|_, one| one.since.elapsed() < SAYS_SO_FOR);
        let refused = Refused {
            machine: folder.rsplit('/').next().unwrap_or_default().to_owned(),
            note: Note {
                id: Uuid::new_v4(),
                why,
            },
            since: Instant::now(),
        };
        all.insert(person, refused);
    }

    /// Another file arrived, which began at that time.
    pub fn arrived(&self, person: Uuid, began: Instant) {
        let mut all = locked(&self.0);
        if all
            .get(&person)
            .is_some_and(|one| began.saturating_duration_since(one.since) >= SAME_PROMPT)
        {
            all.remove(&person);
        }
    }

    /// The note for sessions on this machine, and how old it is.
    pub fn of(&self, person: Uuid, machine: &str) -> Option<(Note, Duration)> {
        let all = locked(&self.0);
        let one = all.get(&person).filter(|one| one.machine == machine)?;
        let age = one.since.elapsed();
        (age < SAYS_SO_FOR).then(|| (one.note.clone(), age))
    }

    /// Does nothing if it is gone already, or someone else's.
    pub fn close(&self, person: Uuid, id: Uuid) {
        let mut all = locked(&self.0);
        if all.get(&person).is_some_and(|one| one.note.id == id) {
            all.remove(&person);
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::{advance, pause};

    use super::*;

    const RILEY: Uuid = Uuid::from_u128(1);
    const ALEX: Uuid = Uuid::from_u128(2);

    fn refused(all: &NotTaken, why: &str) -> Uuid {
        all.refused(RILEY, "/people/1/Linux", why.into());
        all.of(RILEY, "Linux").unwrap().0.id
    }

    #[tokio::test]
    async fn a_note_goes_by_itself_after_a_while() {
        pause();
        let all = NotTaken::default();
        refused(&all, "too large");
        advance(SAYS_SO_FOR - Duration::from_secs(1)).await;
        let (note, age) = all.of(RILEY, "Linux").unwrap();
        assert_eq!(note.why, "too large");
        assert_eq!(age, SAYS_SO_FOR - Duration::from_secs(1));
        assert_eq!(all.of(RILEY, "Windows"), None);
        assert_eq!(all.of(ALEX, "Linux"), None);
        advance(Duration::from_secs(1)).await;
        assert_eq!(all.of(RILEY, "Linux"), None);
    }

    #[tokio::test]
    async fn only_a_later_file_takes_the_note_away() {
        pause();
        let all = NotTaken::default();
        let before = Instant::now();
        advance(Duration::from_secs(60)).await;
        refused(&all, "too large");
        advance(SAME_PROMPT - Duration::from_secs(1)).await;
        let soon = Instant::now();
        // However long these take to arrive.
        advance(Duration::from_secs(60)).await;
        all.arrived(RILEY, before);
        all.arrived(RILEY, soon);
        all.arrived(ALEX, Instant::now());
        assert!(all.of(RILEY, "Linux").is_some());
        all.arrived(RILEY, soon + Duration::from_secs(1));
        assert_eq!(all.of(RILEY, "Linux"), None);
    }

    #[test]
    fn its_person_closes_exactly_the_note_that_they_saw() {
        let all = NotTaken::default();
        let first = refused(&all, "too large");
        let second = refused(&all, "no room");
        all.close(RILEY, first);
        all.close(ALEX, second);
        assert_eq!(all.of(RILEY, "Linux").unwrap().0.why, "no room");
        all.close(RILEY, second);
        all.close(RILEY, second);
        assert_eq!(all.of(RILEY, "Linux"), None);
    }
}
