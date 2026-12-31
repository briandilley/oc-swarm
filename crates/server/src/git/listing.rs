//! Everything that a person can start a session from, in one list for all their accounts at GitHub.
//!
//! Names of private repositories are secrets of their owner. So lists are only in memory, for a short time, and nothing
//! here writes a name or an address into a log.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use futures_util::future::join_all;
use serde::Serialize;
use tokio::sync::OnceCell;

use super::{
    choosing::{Best, Candidate, checked, name_at},
    *,
};
use crate::{github::Refusing, repositories::is_branch};

/// Someone who just made a repository waits for that at most.
const KEPT_FOR: Duration = Duration::from_secs(60);
/// Repositories, for everyone together. Each needs a few hundred bytes.
const MOST_KEPT: usize = 40_000;
/// For each account, also if it has to wait for others.
const LONGEST_LIST: Duration = Duration::from_secs(8);
/// Of the repositories that someone used before.
const MOST_USED: i64 = 50;
/// After that, nobody knows any more whether they chose one themselves, because plans are deleted 30 days after they end.
const USED_WITHIN_DAYS: i32 = 30;

const NO_BRANCHES: &str =
    "GitHub isn't answering, so there is no list of branches right now. You can still type one.";
const CONNECT: &str = "If this repository is private, connect GitHub first.";
const ONLY_GITHUB: &str = "Private repositories only work at GitHub. This one has to be public.";

/// What accounts reached a moment ago, by connection.
#[derive(Default)]
pub(super) struct Lists {
    kept: Mutex<HashMap<Uuid, Arc<Slot>>>,
    places: cloning::Places,
}

/// One answer of GitHub's, for everyone who waits for it.
struct Slot {
    since: Instant,
    /// Set once nobody may have the answer any more, even if it still comes.
    over: AtomicBool,
    answer: OnceCell<Reach>,
}

impl Slot {
    fn len(&self) -> usize {
        let answer = self.answer.get();
        answer.map_or(0, |reach| reach.repositories.len())
    }
}

impl Lists {
    fn slot(&self, connection: Uuid) -> Arc<Slot> {
        self.forget_old();
        let new = || Slot {
            since: Instant::now(),
            over: AtomicBool::default(),
            answer: OnceCell::new(),
        };
        let mut kept = self.kept();
        let slot = kept.entry(connection).or_insert_with(|| Arc::new(new()));
        slot.clone()
    }

    /// The login of this connection has ended. Whoever still waits for GitHub has another slot than
    /// those who come later, so a late answer is never kept.
    pub fn forget(&self, connection: Uuid) {
        if let Some(slot) = self.kept().remove(&connection) {
            slot.over.store(true, Relaxed);
        }
    }

    pub fn forget_old(&self) {
        self.kept()
            .retain(|_, slot| slot.since.elapsed() < KEPT_FOR);
    }

    /// Makes room for others. Whoever waits for one of these still gets it.
    fn keep_few(&self, most: usize) {
        let mut kept = self.kept();
        let mut all: usize = kept.values().map(|slot| slot.len()).sum();
        while all > most {
            let filled = kept.iter().filter(|(_, slot)| slot.len() > 0);
            let oldest = filled.min_by_key(|(_, slot)| slot.since);
            let Some((id, slot)) = oldest.map(|(id, slot)| (*id, slot.len())) else {
                return;
            };
            kept.remove(&id);
            all -= slot;
        }
    }

    fn kept(&self) -> MutexGuard<'_, HashMap<Uuid, Arc<Slot>>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Everything that someone can start from. Their own last ones come first, and then the newest changes.
#[derive(Serialize)]
pub struct List {
    repositories: Vec<Listed>,
    accounts: Vec<Account>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    name: String,
    address: String,
    /// Missing if no account of theirs reaches it, because then nobody asked.
    private: Option<bool>,
    /// The one that people get if they name none.
    branch: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    changed_at: Option<OffsetDateTime>,
    /// When they last started a session from it.
    #[serde(with = "time::serde::rfc3339::option")]
    used_at: Option<OffsetDateTime>,
    /// Which of the accounts reach it.
    accounts: Vec<Uuid>,
}

#[derive(Serialize)]
struct Account {
    id: Uuid,
    account: String,
    /// Whether the sandbox where the session begins may use it.
    allowed: bool,
    problem: Option<NoList>,
    /// How many of its repositories aren't in the list.
    more: usize,
    refusing: Refusing,
}

/// Why nobody knows what an account reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum NoList {
    SignedOut,
    Unclear,
}

#[derive(sqlx::FromRow)]
struct Connected {
    id: Uuid,
    account: String,
    kind: Kind,
    allowed: bool,
}

#[derive(Default, Serialize)]
pub struct Branches {
    /// The one that people get if they name none.
    usual: Option<String>,
    names: Vec<String>,
    /// Whether there are others.
    more: bool,
}

/// What someone reads before a session begins with a repository.
#[derive(Serialize)]
pub struct Checked {
    #[serde(flatten)]
    choices: Choices,
    /// Why it won't work, as far as anyone knows now.
    problem: Option<String>,
    /// What they have to know themselves.
    hint: Option<&'static str>,
}

impl GitConnections {
    /// All that a person can start from, in one of their sandboxes or in a new one. Nothing if that isn't theirs.
    pub async fn repositories(
        &self,
        of: &SignedIn,
        sandbox: Option<Uuid>,
    ) -> anyhow::Result<Option<List>> {
        if !self.is_own(of, sandbox).await? {
            return Ok(None);
        }
        let connected: Vec<Connected> = sqlx::query_as(
            "SELECT id, account, kind, $2::uuid IS NULL OR EXISTS (SELECT 1 FROM git_access
                 WHERE connection_id = c.id AND sandbox_id = $2) AS allowed
             FROM git_connections c WHERE owner_id = $1 AND account IS NOT NULL AND confirmed
             ORDER BY usual DESC, created_at",
        )
        .bind(of.user_id)
        .bind(sandbox)
        .fetch_all(&self.0.pool)
        .await?;
        // Only what they started themselves, and not what an agent planned.
        let used: Vec<(String, OffsetDateTime)> = sqlx::query_as(
            "SELECT repository, max(created_at) FROM sessions s
             WHERE owner_id = $1 AND repository IS NOT NULL
                 AND created_at > now() - make_interval(days => $3)
                 AND NOT EXISTS (SELECT 1 FROM delegation_tasks WHERE session_id = s.id)
             GROUP BY repository ORDER BY 2 DESC LIMIT $2",
        )
        .bind(of.user_id)
        .bind(MOST_USED)
        .bind(USED_WITHIN_DAYS)
        .fetch_all(&self.0.pool)
        .await?;
        let ask = connected
            .iter()
            .map(|one| self.0.reaches_now(of.user_id, one.id, one.kind));
        let found = join_all(ask).await;

        let mut all = Merged::default();
        for (address, at) in used {
            all.used(&address, at);
        }
        let mut accounts = Vec::new();
        for (one, found) in connected.into_iter().zip(found) {
            let reach = found.as_ref().ok().and_then(|slot| slot.answer.get());
            for repository in reach.into_iter().flat_map(|reach| &reach.repositories) {
                all.reached(repository, one.id);
            }
            accounts.push(Account {
                id: one.id,
                account: one.account,
                allowed: one.allowed,
                more: reach.map_or(0, |reach| reach.more),
                refusing: reach
                    .map(|reach| reach.refusing.clone())
                    .unwrap_or_default(),
                problem: found.err(),
            });
        }
        Ok(Some(List {
            repositories: all.sorted(),
            accounts,
        }))
    }

    /// The branches of a repository at GitHub, with the login of this account or of the one that fits best. Nothing if
    /// that isn't the person's.
    pub async fn branches(
        &self,
        of: &SignedIn,
        address: &str,
        account: Option<Uuid>,
    ) -> anyhow::Result<Option<Result<Branches, &'static str>>> {
        let mut all = self.usable(of.user_id, None).await?;
        if let Some(account) = account {
            all.retain(|one| one.id == account);
            if all.is_empty() {
                return Ok(None);
            }
        }
        let Some(name) = name_at(address) else {
            return Ok(Some(Ok(Branches::default())));
        };
        let look = self.branches_of(of.user_id, all, &name);
        let found = timeout(LONGEST_LIST, look).await;
        Ok(Some(found.unwrap_or(Err(NO_BRANCHES))))
    }

    async fn branches_of(
        &self,
        owner: Uuid,
        all: Vec<Candidate>,
        name: &str,
    ) -> Result<Branches, &'static str> {
        let places = self.0.lists.places.take(owner).await;
        let _places = places.map_err(|_| NO_BRANCHES)?;
        let best = self.0.best(all, name).await;
        if best.rights == Rights::None {
            // None of them reaches it, or GitHub didn't say.
            let is_known = best.unclear.is_empty();
            return is_known.then(Branches::default).ok_or(NO_BRANCHES);
        }
        let account = best.fits.first().ok_or(NO_BRANCHES)?.id;
        let found = self.0.look(account, name).await.map_err(|_| NO_BRANCHES)?;
        let Ok(Some(Current::Login(login, _))) = self.0.clone().current(account, None).await else {
            return Err(NO_BRANCHES);
        };
        let answer = self.0.github.branches(&login, &found.name).await;
        let (mut names, more) = answer.map_err(|_| NO_BRANCHES)?;
        // Nobody can start from any other.
        names.retain(|name| is_branch(name));
        let usual = found.branch.filter(|name| is_branch(name));
        // It can be among those that are left out.
        if let Some(usual) = usual.as_ref().filter(|usual| !names.contains(usual)) {
            names.insert(0, usual.clone());
        }
        Ok(Branches { usual, names, more })
    }

    /// Which accounts fit a repository, and what is known to be in the way on this machine. Nothing if the sandbox or
    /// the machine isn't theirs.
    pub async fn check(
        &self,
        of: &SignedIn,
        address: &str,
        sandbox: Option<Uuid>,
        machine: Option<Uuid>,
    ) -> sqlx::Result<Option<Checked>> {
        let Some(choices) = self.choices(of, address, sandbox).await? else {
            return Ok(None);
        };
        let mut checked = Checked {
            choices,
            problem: None,
            hint: None,
        };
        let host = Url::parse(address.trim()).ok();
        let host = host.and_then(|address| address.host_str().map(str::to_owned));
        if let Some(machine) = machine {
            let name = host.as_deref().unwrap_or(github::HOST);
            let may = self
                .0
                .hosts
                .may_reach_from(of.user_id, machine, name)
                .await?;
            let Some(may) = may else {
                return Ok(None);
            };
            if !may {
                checked.problem = Some(format!(
                    "This machine's network rules don't allow {name}. Ask an administrator to allow it for this machine."
                ));
                return Ok(Some(checked));
            }
        }
        match name_at(address) {
            Some(name) => {
                (checked.problem, checked.hint) = self.reached(of, &name, sandbox).await?;
            }
            None if host.is_some_and(|host| host != github::HOST) => {
                checked.hint = Some(ONLY_GITHUB);
            }
            None => {}
        }
        Ok(Some(checked))
    }

    /// Whether an account that counts there reaches a repository at GitHub, in words for the person.
    async fn reached(
        &self,
        of: &SignedIn,
        name: &str,
        sandbox: Option<Uuid>,
    ) -> sqlx::Result<(Option<String>, Option<&'static str>)> {
        let all = self.usable(of.user_id, None).await?;
        if all.is_empty() {
            return Ok((None, Some(CONNECT)));
        }
        let here = match sandbox {
            Some(_) => self.usable(of.user_id, sandbox).await?,
            None => all.clone(),
        };
        let is_known = |best: &Best| best.unclear.is_empty() && best.signed_out.is_empty();
        let best = self.0.best(here.clone(), name).await;
        if best.rights != Rights::None || !is_known(&best) {
            return Ok((None, None));
        }
        let is_here = |one: &Candidate| here.iter().any(|other| other.id == one.id);
        let others: Vec<_> = all.into_iter().filter(|one| !is_here(one)).collect();
        let best = self.0.best(others, name).await;
        if let Some(one) = best.fits.first().filter(|_| best.rights > Rights::Public) {
            return Ok((
                Some(format!(
                    "Your GitHub account {} reaches this repository, but isn't turned on for this sandbox. Turn it on on \
                     the page \"Git connections\", or start in a new sandbox.",
                    one.account
                )),
                None,
            ));
        }
        if best.rights == Rights::Public || !is_known(&best) {
            return Ok((None, None));
        }
        let owner = name.split('/').next().unwrap_or_default();
        let problem = format!(
            "None of your GitHub accounts reaches a repository at this address. Check the address. {}",
            organization(owner)
        );
        Ok((Some(problem), None))
    }

    /// The person's accounts that can be used, in a sandbox or anywhere.
    async fn usable(&self, owner: Uuid, sandbox: Option<Uuid>) -> sqlx::Result<Vec<Candidate>> {
        sqlx::query_as(
            "SELECT id, account FROM git_connections c
             WHERE owner_id = $1 AND account IS NOT NULL AND confirmed
                 AND ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM git_access
                     WHERE connection_id = c.id AND sandbox_id = $2))
             ORDER BY usual DESC, created_at",
        )
        .bind(owner)
        .bind(sandbox)
        .fetch_all(&self.0.pool)
        .await
    }
}

impl Inner {
    /// What an account reaches, as GitHub said within the last minute.
    async fn reaches_now(
        self: &Arc<Self>,
        owner: Uuid,
        connection: Uuid,
        kind: Kind,
    ) -> Result<Arc<Slot>, NoList> {
        let slot = self.lists.slot(connection);
        let ask = async || {
            let places = self.lists.places.take(owner).await;
            let _places = places.map_err(|_| NoList::Unclear)?;
            // Twice, because the server may just have got the next login, which ends the one before.
            for _ in 0..2 {
                let login = match self.clone().current(connection, None).await {
                    Ok(Some(Current::Login(login, _))) => login,
                    Ok(Some(Current::SignedOut)) => return Err(NoList::SignedOut),
                    Ok(Some(Current::Unclear) | None) => return Err(NoList::Unclear),
                    Err(error) => {
                        let error = format!("{error:#}");
                        tracing::warn!(error, "can't list what an account at GitHub reaches");
                        return Err(NoList::Unclear);
                    }
                };
                match self.reach(kind, &login).await {
                    Ok(reach) => return Ok(reach),
                    Err(Failure::Refused) => {}
                    Err(Failure::Unclear) => return Err(NoList::Unclear),
                }
            }
            Err(NoList::SignedOut)
        };
        let answer = timeout(LONGEST_LIST, slot.answer.get_or_try_init(ask)).await;
        // Its owner disconnected it while GitHub was still answering, or its login ended.
        if slot.over.load(Relaxed) {
            return Err(NoList::SignedOut);
        }
        answer.map_err(|_| NoList::Unclear)??;
        self.lists.keep_few(MOST_KEPT);
        Ok(slot)
    }
}

/// The same repository can come from several accounts, and from earlier sessions.
#[derive(Default)]
struct Merged {
    all: Vec<Listed>,
    /// Where each is, by its name in small letters or its address.
    at: HashMap<String, usize>,
}

impl Merged {
    fn used(&mut self, address: &str, at: OffsetDateTime) {
        let Ok(url) = Url::parse(address) else {
            return;
        };
        let path = url.path().trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let host = url.host_str().unwrap_or_default();
        let (key, name) = match name_at(address) {
            Some(key) => (key, path.to_owned()),
            None => (address.to_owned(), format!("{host}/{path}")),
        };
        // The newest come first.
        if self.at.contains_key(&key) {
            return;
        }
        self.at.insert(key, self.all.len());
        self.all.push(Listed {
            name,
            address: address.into(),
            private: None,
            branch: None,
            changed_at: None,
            used_at: Some(at),
            accounts: Vec::new(),
        });
    }

    fn reached(&mut self, one: &github::Repository, account: Uuid) {
        let Some(key) = checked(&one.name) else {
            return;
        };
        let place = *self.at.entry(key).or_insert(self.all.len());
        if place == self.all.len() {
            self.all.push(Listed {
                name: String::new(),
                address: String::new(),
                private: None,
                branch: None,
                changed_at: None,
                used_at: None,
                accounts: Vec::new(),
            });
        }
        let listed = &mut self.all[place];
        listed.accounts.push(account);
        listed.name.clone_from(&one.name);
        listed.address.clone_from(&one.address);
        listed.private = Some(one.private);
        let branch = one.branch.as_ref().filter(|name| is_branch(name));
        listed.branch = branch.cloned();
        listed.changed_at = one.changed_at;
    }

    fn sorted(mut self) -> Vec<Listed> {
        self.all
            .sort_by_key(|one| std::cmp::Reverse((one.used_at, one.changed_at)));
        self.all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(lists: &Lists, count: usize) -> Uuid {
        let id = Uuid::new_v4();
        let one = |_| github::Repository {
            name: "alex/shop".into(),
            address: "https://github.com/alex/shop".into(),
            private: true,
            branch: None,
            changed_at: None,
        };
        let mut reach = Reach::default();
        reach.repositories.extend((0..count).map(one));
        assert!(lists.slot(id).answer.set(reach).is_ok());
        id
    }

    #[tokio::test(start_paused = true)]
    async fn lists_never_get_large_or_old() {
        let lists = Lists::default();
        let mut all = Vec::new();
        for count in [40, 30, 20] {
            all.push(filled(&lists, count));
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        let waits = lists.slot(Uuid::new_v4());
        let has = |id: &Uuid| lists.kept().contains_key(id);
        lists.keep_few(90);
        assert!(all.iter().all(has));
        // The oldest one goes, and nobody who still waits for GitHub.
        lists.keep_few(89);
        assert_eq!(all.iter().map(has).collect::<Vec<_>>(), [false, true, true]);
        lists.keep_few(0);
        assert_eq!(lists.kept().len(), 1);
        assert_eq!(waits.len(), 0);
        tokio::time::advance(KEPT_FOR).await;
        lists.forget_old();
        assert!(lists.kept().is_empty());
    }

    #[tokio::test]
    async fn a_late_answer_is_not_kept() {
        let lists = Lists::default();
        let id = Uuid::new_v4();
        let before = lists.slot(id);
        lists.forget(id);
        let after = lists.slot(id);
        assert!(before.answer.set(Reach::default()).is_ok());
        assert!(before.over.load(Relaxed) && !after.over.load(Relaxed));
        assert!(after.answer.get().is_none());
    }

    #[test]
    fn one_repository_is_there_once_however_it_was_written() {
        let account = Uuid::new_v4();
        let at = |seconds| OffsetDateTime::from_unix_timestamp(seconds).unwrap();
        let one = |name: &str, changed| github::Repository {
            name: name.into(),
            address: format!("https://github.com/{name}"),
            private: true,
            branch: Some("main".into()),
            changed_at: Some(at(changed)),
        };
        let mut all = Merged::default();
        all.used("https://git.example/alex/lamp.git", at(9));
        all.used("https://github.com/ALEX/shop.git", at(8));
        all.used("https://github.com/alex/shop", at(7));
        for account in [account, Uuid::new_v4()] {
            all.reached(&one("alex/old", 1), account);
            all.reached(&one("alex/Shop", 2), account);
            all.reached(&one("alex/new", 3), account);
        }
        let all = all.sorted();
        let names: Vec<_> = all.iter().map(|one| &*one.name).collect();
        let expected = ["git.example/alex/lamp", "alex/Shop", "alex/new", "alex/old"];
        assert_eq!(names, expected);
        assert_eq!(all[1].used_at, Some(at(8)));
        assert_eq!(all[1].accounts.len(), 2);
        assert_eq!(all[0].private, None);
    }
}
