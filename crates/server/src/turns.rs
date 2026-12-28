//! Who may use a model server next. Everyone waits in one line for each of them, and takes turns
//! however many requests they have there. The line isn't in the database, because requests end with
//! the server anyway.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use serde_json::Value;
use tokio::{
    sync::watch,
    time::{Instant, sleep, sleep_until},
};
use uuid::Uuid;

/// For each person and model server.
const MOST_WAITING: usize = 32;
/// OpenCode asks for a title at the same moment as for the first answer. This is how long a title
/// waits for that request to come first.
const TITLE_WAITS_FOR: Duration = Duration::from_secs(2);
/// How long a title may keep others waiting, if it didn't cost a turn.
const LONGEST_TITLE: Duration = Duration::from_secs(30);
const LOOK_AGAIN: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);

#[derive(Clone, Default)]
pub struct Turns(Arc<Mutex<Lines>>);

#[derive(Default)]
struct Lines {
    /// For the next request, so that older ones have lower numbers.
    next: u64,
    lines: HashMap<Uuid, Line>,
}

/// Goes away when nobody uses the model server any more.
#[derive(Default)]
struct Line {
    most: usize,
    /// For the models that have a lower number of their own.
    most_of: HashMap<Uuid, usize>,
    /// For the people and models that have any.
    limits: HashMap<(Uuid, Uuid), Limits>,
    waiting: Vec<Waiting>,
    running: Vec<Running>,
    /// When requests of people with a limit per minute began, for as long as that counts.
    began: Vec<(Instant, Uuid, Uuid)>,
    /// Higher for a later turn.
    last_turns: HashMap<Uuid, u64>,
}

/// Who asks for what.
#[derive(Clone)]
pub struct Asker {
    pub person: Uuid,
    pub model: Uuid,
    /// In OpenCode. Programs in a sandbox have none.
    pub session: Option<String>,
    /// Whether it's only about a title for that session.
    pub title: bool,
}

impl Asker {
    fn is_same(&self, person: Uuid, model: Uuid) -> bool {
        (self.person, self.model) == (person, model)
    }

    /// Whether this is about the title of the session that the other one works for.
    fn is_title_of(&self, other: &Self) -> bool {
        self.title
            && !other.title
            && self.session.is_some()
            && (self.person, &self.session) == (other.person, &other.session)
    }
}

/// How many requests may run at once.
#[derive(Clone, Copy)]
pub struct Most {
    pub server: usize,
    pub model: Option<usize>,
    /// For the person who asks, with this model.
    pub person: Limits,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Limits {
    pub at_once: Option<usize>,
    /// How many may begin. A title that goes along with a prompt doesn't count.
    pub per_minute: Option<usize>,
}

struct Waiting {
    id: u64,
    asker: Asker,
    since: Instant,
    /// It is a title, and the turn of its session's prompt counts for it too.
    free: bool,
    says: watch::Sender<Spot>,
}

struct Running {
    id: u64,
    asker: Asker,
    /// Whether a title already went along with it.
    had_title: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    Waiting(InLine),
    Turn,
    /// It was a title, and its session's prompt left.
    Gone,
}

/// Where a request waits. Without a place, it doesn't.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct InLine {
    /// 1 comes next. Titles don't count, because they are short and go along with a prompt.
    pub place: usize,
    /// Whether only its owner's own limits hold it back, because there would be room for it.
    pub limited: bool,
}

impl InLine {
    /// Older pages, plugins and daemons only know the place.
    pub fn add_to(self, mut entry: Value, place: &str) -> Value {
        entry[place] = self.place.into();
        if self.limited {
            entry["limited"] = true.into();
        }
        entry
    }
}

/// Somebody's request in the line or at the model server. Dropping it makes room for others.
pub struct Place {
    turns: Turns,
    server: Uuid,
    id: u64,
    title: bool,
    spot: watch::Receiver<Spot>,
}

impl Turns {
    /// Returns nothing if the person has too many requests waiting.
    pub fn join(&self, server: Uuid, asker: Asker, most: Most) -> Option<Place> {
        let mut all = self.lock();
        all.next += 1;
        let id = all.next;
        let line = all.lines.entry(server).or_default();
        let theirs = line.waiting.iter();
        if theirs
            .filter(|one| one.asker.person == asker.person)
            .count()
            >= MOST_WAITING
        {
            return None;
        }
        let (says, mut spot) = watch::channel(Spot::Waiting(InLine::default()));
        let title = asker.title;
        line.set_most(asker.person, asker.model, most);
        line.waiting.push(Waiting {
            id,
            asker,
            since: Instant::now(),
            free: false,
            says,
        });
        line.settle();
        drop(all);
        // Whoever asks hears this one without waiting for a change.
        spot.mark_unchanged();
        Some(Place {
            turns: self.clone(),
            server,
            id,
            title,
            spot,
        })
    }

    /// Someone may have chosen other numbers in the meantime.
    pub fn set_most(&self, server: Uuid, person: Uuid, model: Uuid, most: Most) {
        self.change(server, |line| line.set_most(person, model, most));
    }

    fn lock(&self) -> MutexGuard<'_, Lines> {
        self.0.lock().expect("nothing panics with this lock")
    }

    fn change<T>(&self, server: Uuid, change: impl FnOnce(&mut Line) -> T) -> Option<T> {
        let mut all = self.lock();
        let line = all.lines.get_mut(&server)?;
        let done = change(line);
        line.settle();
        if line.waiting.is_empty() && line.running.is_empty() {
            // Otherwise, a limit per minute would only count while something runs.
            if line.began.is_empty() {
                all.lines.remove(&server);
            } else {
                line.last_turns.clear();
            }
        }
        Some(done)
    }
}

impl Place {
    pub fn spot(&self) -> Spot {
        *self.spot.borrow()
    }

    /// Returns when the spot is another one than at the last time.
    pub async fn changed(&mut self) {
        loop {
            let again = self.look_again();
            tokio::select! {
                changed = self.spot.changed() => {
                    // Nobody says anything any more once it is gone.
                    if changed.is_err() {
                        std::future::pending::<()>().await;
                    }
                    return;
                }
                () = sleep_until(again.unwrap_or_else(Instant::now)), if again.is_some() => {
                    self.turns.change(self.server, |_| ());
                }
            }
        }
    }

    /// When only time may have changed something, which nobody else says: a title waited long enough
    /// for its prompt, or a limit per minute lets the next one begin.
    fn look_again(&self) -> Option<Instant> {
        if self.spot() == Spot::Turn {
            return None;
        }
        if self.title {
            return Some(Instant::now() + LOOK_AGAIN);
        }
        self.turns.lock().lines.get(&self.server)?.opens_at(self.id)
    }

    /// Returns when a title has had its time, and others wait. Nobody should gain by calling
    /// everything a title.
    pub async fn overdue(&self) {
        if !self.title {
            std::future::pending::<()>().await;
        }
        sleep_until(Instant::now() + LONGEST_TITLE).await;
        while self
            .turns
            .change(self.server, |line| line.waiting.is_empty())
            != Some(false)
        {
            sleep(LOOK_AGAIN).await;
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.turns.change(self.server, |line| line.leave(self.id));
    }
}

impl Line {
    fn set_most(&mut self, person: Uuid, model: Uuid, most: Most) {
        self.most = most.server;
        if most.person == Limits::default() {
            self.limits.remove(&(person, model));
        } else {
            self.limits.insert((person, model), most.person);
        }
        match most.model {
            Some(most) => self.most_of.insert(model, most),
            None => self.most_of.remove(&model),
        };
    }

    fn leave(&mut self, id: u64) {
        if let Some(index) = self.waiting.iter().position(|one| one.id == id) {
            let left = self.waiting.remove(index).asker;
            // OpenCode doesn't end the request for the title by itself.
            for title in self
                .waiting
                .extract_if(.., |one| one.asker.is_title_of(&left))
            {
                title.says.send_replace(Spot::Gone);
            }
        } else if let Some(index) = self.running.iter().position(|one| one.id == id) {
            let left = self.running.remove(index);
            let mut waiting = self.waiting.iter_mut();
            if !left.had_title
                && let Some(title) = waiting.find(|one| one.asker.is_title_of(&left.asker))
            {
                title.free = true;
            }
        }
    }

    /// Fills the free places, and tells everyone else where they are now.
    fn settle(&mut self) {
        self.began.retain(|(at, ..)| at.elapsed() < MINUTE);
        while let Some(index) = self.next() {
            let next = self.waiting.remove(index);
            let Asker { person, model, .. } = next.asker;
            let mut running = self.running.iter_mut();
            let prompt = running.find(|one| !one.had_title && next.asker.is_title_of(&one.asker));
            if let Some(prompt) = prompt {
                prompt.had_title = true;
            } else if !next.free {
                let last = self.last_turns.values().max().copied().unwrap_or(0);
                self.last_turns.insert(person, last + 1);
                let limits = self.limits.get(&(person, model));
                if limits.is_some_and(|limits| limits.per_minute.is_some()) {
                    self.began.push((Instant::now(), person, model));
                }
            }
            self.running.push(Running {
                id: next.id,
                asker: next.asker,
                had_title: false,
            });
            next.says.send_replace(Spot::Turn);
        }
        let mut place = 1;
        for index in self.order() {
            let one = &self.waiting[index];
            let limited = self.has_room(one.asker.model) && self.is_held(one);
            let spot = Spot::Waiting(InLine { place, limited });
            place += usize::from(!self.waiting[index].asker.title);
            self.waiting[index].says.send_if_modified(|old| {
                let changed = *old != spot;
                *old = spot;
                changed
            });
        }
    }

    fn next(&self) -> Option<usize> {
        let may_run = |one: &&(usize, &Waiting)| {
            self.has_room(one.1.asker.model)
                && !self.is_held(one.1)
                && !self.waits_for_prompt(one.1)
        };
        let waiting: Vec<_> = self.waiting.iter().enumerate().collect();
        let next = waiting.iter().filter(may_run);
        let next = next.min_by_key(|(_, one)| self.rank(one, &self.last_turns));
        next.map(|(index, _)| *index)
    }

    fn has_room(&self, model: Uuid) -> bool {
        let running = self.running.iter().filter(|one| one.asker.model == model);
        let most = self.most_of.get(&model);
        self.running.len() < self.most && most.is_none_or(|most| running.count() < *most)
    }

    /// Whether its owner's own limits don't let it begin yet.
    fn is_held(&self, one: &Waiting) -> bool {
        let Asker { person, model, .. } = one.asker;
        let Some(limits) = self.limits.get(&(person, model)) else {
            return false;
        };
        let running = self.running.iter();
        let running = running.filter(|one| one.asker.is_same(person, model));
        limits.at_once.is_some_and(|most| running.count() >= most)
            || !self.is_free(one) && self.opens_at(one.id).is_some()
    }

    /// When the limit per minute lets a request begin that it holds back now.
    fn opens_at(&self, id: u64) -> Option<Instant> {
        let one = self.waiting.iter().find(|one| one.id == id)?;
        let Asker { person, model, .. } = one.asker;
        let most = self.limits.get(&(person, model))?.per_minute?;
        // The oldest comes first.
        let began = self.began.iter();
        let began = began
            .filter(|(at, who, what)| (*who, *what) == (person, model) && at.elapsed() < MINUTE);
        let began: Vec<_> = began.map(|(at, ..)| *at).collect();
        let last = began.len().checked_sub(most)?;
        Some(began[last] + MINUTE)
    }

    /// The lowest comes next: titles that cost no turn, then whoever had none yet or whose last one
    /// is the longest ago, and their oldest request.
    fn rank(&self, one: &Waiting, last_turns: &HashMap<Uuid, u64>) -> (bool, u64, u64) {
        let last = last_turns.get(&one.asker.person).copied().unwrap_or(0);
        (!self.is_free(one), last, one.id)
    }

    fn is_free(&self, one: &Waiting) -> bool {
        let goes_along = |other: &Running| !other.had_title && one.asker.is_title_of(&other.asker);
        one.free || self.running.iter().any(goes_along)
    }

    fn waits_for_prompt(&self, one: &Waiting) -> bool {
        let mut others = self.waiting.iter();
        one.asker.title
            && !self.is_free(one)
            && (others.any(|other| one.asker.is_title_of(&other.asker))
                || (one.asker.session.is_some() && one.since.elapsed() < TITLE_WAITS_FOR))
    }

    /// Who comes after whom, if one place after the other gets free and nobody else comes. Whoever
    /// is held back by their own limits doesn't keep others waiting.
    fn order(&self) -> Vec<usize> {
        let mut last_turns = self.last_turns.clone();
        let mut last = last_turns.values().max().copied().unwrap_or(0);
        let held: Vec<_> = self.waiting.iter().map(|one| self.is_held(one)).collect();
        let mut left: Vec<_> = (0..self.waiting.len()).collect();
        let mut order = Vec::with_capacity(left.len());
        while let Some((at, _)) = left.iter().enumerate().min_by_key(|(_, index)| {
            let one = &self.waiting[**index];
            (held[**index], self.rank(one, &last_turns))
        }) {
            let index = left.swap_remove(at);
            last += 1;
            last_turns.insert(self.waiting[index].asker.person, last);
            order.push(index);
        }
        order
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: Uuid = Uuid::from_u128(1);
    const MODEL: Uuid = Uuid::from_u128(2);
    const ALEX: Uuid = Uuid::from_u128(3);
    const RILEY: Uuid = Uuid::from_u128(4);

    struct Test {
        turns: Turns,
        most: Most,
    }

    impl Test {
        fn new(server: usize) -> Self {
            let most = Most {
                server,
                model: None,
                person: Limits::default(),
            };
            let turns = Turns::default();
            Self { turns, most }
        }

        fn ask(&self, person: Uuid) -> Place {
            self.ask_for(person, "", false)
        }

        fn ask_for(&self, person: Uuid, session: &str, title: bool) -> Place {
            let asker = Asker {
                person,
                model: MODEL,
                session: (!session.is_empty()).then(|| session.into()),
                title,
            };
            self.turns.join(SERVER, asker, self.most).unwrap()
        }
    }

    fn spots<const N: usize>(places: [&Place; N]) -> [Spot; N] {
        places.map(Place::spot)
    }

    use Spot::{Gone, Turn};

    fn at(place: usize) -> Spot {
        Spot::Waiting(InLine {
            place,
            limited: false,
        })
    }

    fn limited(place: usize) -> Spot {
        Spot::Waiting(InLine {
            place,
            limited: true,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn people_take_turns_however_much_they_ask() {
        let test = Test::new(1);
        let running = test.ask(ALEX);
        let alex = [test.ask(ALEX), test.ask(ALEX), test.ask(ALEX)];
        let [a, b, c] = alex;
        assert_eq!(spots([&running, &a, &b, &c]), [Turn, at(1), at(2), at(3)]);
        // Someone new comes next, and then they take turns.
        let (d, e) = (test.ask(RILEY), test.ask(RILEY));
        assert_eq!(
            spots([&d, &a, &e, &b, &c]),
            [at(1), at(2), at(3), at(4), at(5)]
        );
        drop(running);
        assert_eq!(
            spots([&d, &a, &e, &b, &c]),
            [Turn, at(1), at(2), at(3), at(4)]
        );
        drop(d);
        assert_eq!(spots([&a, &e, &b, &c]), [Turn, at(1), at(2), at(3)]);
        // Leaving the line costs nobody else their turn.
        drop(e);
        assert_eq!(spots([&a, &b, &c]), [Turn, at(1), at(2)]);
        drop((a, b, c));
        assert!(test.turns.lock().lines.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn one_person_may_use_every_place_while_nobody_else_waits() {
        let test = Test::new(3);
        let places = [
            test.ask(ALEX),
            test.ask(ALEX),
            test.ask(ALEX),
            test.ask(ALEX),
        ];
        let [a, b, c, d] = &places;
        assert_eq!(spots([a, b, c, d]), [Turn, Turn, Turn, at(1)]);
        // Running ones finish when there is less room.
        let none = Limits::default();
        let most = Most {
            server: 1,
            model: None,
            person: none,
        };
        test.turns.set_most(SERVER, ALEX, MODEL, most);
        let [a, b, c, d] = places;
        drop((a, b));
        assert_eq!(spots([&c, &d]), [Turn, at(1)]);
        let most = Most {
            server: 5,
            model: Some(1),
            person: none,
        };
        test.turns.set_most(SERVER, ALEX, MODEL, most);
        assert_eq!(d.spot(), at(1));
        // Another model of the same server isn't held up by that.
        let other = Asker {
            person: ALEX,
            model: Uuid::from_u128(9),
            session: None,
            title: false,
        };
        let other = test.turns.join(
            SERVER,
            other,
            Most {
                model: None,
                ..most
            },
        );
        assert_eq!(other.unwrap().spot(), Turn);
        drop(c);
        assert_eq!(d.spot(), Turn);
    }

    #[tokio::test(start_paused = true)]
    async fn a_limit_for_one_person_holds_up_nobody_else() {
        let mut test = Test::new(3);
        test.most.person.at_once = Some(1);
        let [a, b] = [test.ask(ALEX), test.ask(ALEX)];
        test.most.person = Limits::default();
        let [c, d, e] = [test.ask(RILEY), test.ask(RILEY), test.ask(RILEY)];
        // Alex waits although Riley came later, and says so.
        assert_eq!(
            spots([&a, &b, &c, &d, &e]),
            [Turn, at(2), Turn, Turn, at(1)]
        );
        drop(c);
        assert_eq!(spots([&b, &e]), [at(1), Turn]);
        // Only now it's just the limit, and no longer once the model is full again.
        drop(d);
        assert_eq!(b.spot(), limited(1));
        let f = test.ask(RILEY);
        assert_eq!(spots([&b, &f]), [at(1), Turn]);
        drop(f);
        let most = Most {
            model: Some(2),
            ..test.most
        };
        test.turns.set_most(SERVER, RILEY, MODEL, most);
        assert_eq!(b.spot(), at(1));
        test.turns.set_most(SERVER, RILEY, MODEL, test.most);
        assert_eq!(b.spot(), limited(1));
        // Without it, everything is as usual.
        test.turns.set_most(SERVER, ALEX, MODEL, test.most);
        assert_eq!(b.spot(), Turn);
        test.most.person.at_once = Some(1);
        test.turns.set_most(SERVER, ALEX, MODEL, test.most);
        let next = test.ask(ALEX);
        drop(a);
        assert_eq!(next.spot(), limited(1));
        drop(b);
        assert_eq!(next.spot(), Turn);
    }

    #[tokio::test(start_paused = true)]
    async fn a_limit_per_minute_counts_what_began() {
        let mut test = Test::new(9);
        test.most.person.per_minute = Some(2);
        let start = Instant::now();
        drop(test.ask_for(ALEX, "one", false));
        sleep(Duration::from_secs(20)).await;
        // The title goes along with its prompt.
        let prompt = test.ask_for(ALEX, "one", false);
        let title = test.ask_for(ALEX, "one", true);
        assert_eq!(spots([&prompt, &title]), [Turn, Turn]);
        drop((prompt, title));
        // It counts too if nothing runs any more.
        let [mut third, mut fourth] = [test.ask(ALEX), test.ask(ALEX)];
        assert_eq!(spots([&third, &fourth]), [limited(1), limited(2)]);
        third.changed().await;
        assert_eq!((third.spot(), start.elapsed()), (Turn, MINUTE));
        drop(third);
        while fourth.spot() != Turn {
            fourth.changed().await;
        }
        assert_eq!(start.elapsed(), MINUTE + Duration::from_secs(20));
        drop(fourth);
        // Another person has their own.
        test.most.person = Limits::default();
        sleep(MINUTE).await;
        drop(test.ask(RILEY));
        assert!(test.turns.lock().lines.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_title_costs_its_owner_no_turn() {
        let test = Test::new(1);
        // OpenCode often asks for the title first.
        let title = test.ask_for(ALEX, "one", true);
        assert_eq!(title.spot(), at(1));
        let prompt = test.ask_for(ALEX, "one", false);
        assert_eq!(prompt.spot(), Turn);
        let riley = test.ask(RILEY);
        assert_eq!(spots([&title, &riley]), [at(1), at(1)]);
        // The next step comes before Riley's second one, as if there was no title.
        drop(prompt);
        let step = test.ask_for(ALEX, "one", false);
        let more = test.ask(RILEY);
        assert_eq!(
            spots([&title, &riley, &step, &more]),
            [Turn, at(1), at(2), at(3)]
        );
        // The turn was only good for one.
        let another = test.ask_for(ALEX, "one", true);
        drop(title);
        assert_eq!(spots([&riley, &step]), [Turn, at(1)]);
        // Without its prompt, it goes too.
        drop(step);
        assert_eq!(another.spot(), Gone);
    }

    #[tokio::test(start_paused = true)]
    async fn only_prompts_count_in_line() {
        let test = Test::new(1);
        let first = test.ask_for(ALEX, "one", false);
        let _titles = ["one", "two", "three"].map(|session| test.ask_for(ALEX, session, true));
        let [second, third] = ["two", "three"].map(|session| test.ask_for(ALEX, session, false));
        assert_eq!(spots([&first, &second, &third]), [Turn, at(1), at(2)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_title_without_a_prompt_waits_like_everything_else() {
        let test = Test::new(1);
        let mut title = test.ask_for(ALEX, "one", true);
        // Not someone else's prompt.
        let other = test.ask_for(RILEY, "one", false);
        assert_eq!(spots([&title, &other]), [at(1), Turn]);
        drop(other);
        assert_eq!(title.spot(), at(1));
        let start = Instant::now();
        title.changed().await;
        assert_eq!(title.spot(), Turn);
        assert_eq!(start.elapsed(), TITLE_WAITS_FOR);
        // It may go on for as long as nobody else waits.
        let early = tokio::time::timeout(LONGEST_TITLE * 2, title.overdue()).await;
        assert!(early.is_err());
        let _riley = test.ask(RILEY);
        let start = Instant::now();
        title.overdue().await;
        assert_eq!(start.elapsed(), LONGEST_TITLE);
    }

    #[tokio::test(start_paused = true)]
    async fn nobody_fills_the_line() {
        let test = Test::new(1);
        let _all: Vec<_> = (0..=MOST_WAITING).map(|_| test.ask(ALEX)).collect();
        let asker = Asker {
            person: ALEX,
            model: MODEL,
            session: None,
            title: false,
        };
        assert!(test.turns.join(SERVER, asker, test.most).is_none());
        assert_eq!(test.ask(RILEY).spot(), at(1));
    }
}
