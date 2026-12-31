//! Which of several accounts at GitHub something is done with.
//!
//! What a sandbox says about that is only a hint, because any program there can say anything. So this only chooses
//! between accounts that may be used there anyway, and never lets a sandbox know that there are others.

use futures_util::future::join_all;
use serde::Serialize;

use super::*;

/// How long an answer of GitHub's counts. Whoever just got rights waits for that at most.
const KNOWN_FOR: Duration = Duration::from_secs(10 * 60);
const MOST_KNOWN: usize = 2000;
/// For all accounts together.
const LONGEST_LOOK: Duration = Duration::from_secs(8);

const NOT_HERE: &str = "This sandbox may not use a GitHub account with that name. Leave out \
    SWARM_GITHUB, or turn on that account for this sandbox on the page \"Git connections\".";

/// What GitHub said about a repository, by connection and name.
pub(super) type Known = HashMap<(Uuid, String), (Found, Instant)>;

/// What an account may do with a repository, the most last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rights {
    /// GitHub doesn't say whether there is one at all.
    None,
    /// What everyone may do.
    Public,
    Read,
    Push,
}

/// A repository as an account sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub rights: Rights,
    pub private: bool,
    /// Its name now, which can be another one than someone asked for.
    pub name: String,
    /// The branch that people get if they name none.
    pub branch: Option<String>,
}

#[derive(Clone, sqlx::FromRow, Serialize)]
pub struct Candidate {
    pub(super) id: Uuid,
    pub account: String,
}

/// Which account a new session can work with.
#[derive(Default, Serialize)]
pub struct Choices {
    /// Nothing if it makes no difference, or if a person has to choose.
    pub chosen: Option<Uuid>,
    /// Those that fit equally well, and then those that GitHub says nothing about right now.
    pub accounts: Vec<Candidate>,
    /// For something that can't ask. The usual one, if that is among those that fit.
    #[serde(skip)]
    pub(super) best: Option<Uuid>,
    /// Whether it may only look as if none fits, because GitHub isn't answering.
    #[serde(skip)]
    pub(super) is_unsure: bool,
}

/// Why nobody knows what an account may do with a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoAnswer {
    SignedOut,
    Unclear,
}

/// Which accounts may do the most with a repository.
pub(super) struct Best {
    pub rights: Rights,
    private: bool,
    /// In the same order as before.
    pub fits: Vec<Candidate>,
    pub unclear: Vec<Candidate>,
    pub signed_out: Vec<Uuid>,
}

impl Choices {
    pub fn is_unclear(&self) -> bool {
        self.chosen.is_none() && self.accounts.len() > 1
    }
}

impl GitConnections {
    /// Which accounts fit a repository best, among all of a person's or only those that a personal sandbox
    /// may use. Nothing if that isn't theirs.
    pub async fn choices(
        &self,
        of: &SignedIn,
        address: &str,
        sandbox: Option<Uuid>,
    ) -> sqlx::Result<Option<Choices>> {
        if !self.is_own(of, sandbox).await? {
            return Ok(None);
        }
        self.choices_of(of.user_id, address, sandbox)
            .await
            .map(Some)
    }

    /// Whether this is one of the person's sandboxes, or none at all.
    pub(super) async fn is_own(&self, of: &SignedIn, sandbox: Option<Uuid>) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT $1::uuid IS NULL
                 OR EXISTS (SELECT 1 FROM sandboxes WHERE id = $1 AND owner_id = $2)",
        )
        .bind(sandbox)
        .bind(of.user_id)
        .fetch_one(&self.0.pool)
        .await
    }

    pub(super) async fn choices_of(
        &self,
        owner: Uuid,
        address: &str,
        sandbox: Option<Uuid>,
    ) -> sqlx::Result<Choices> {
        let Some(name) = name_at(address) else {
            return Ok(Choices::default());
        };
        let all: Vec<Candidate> = sqlx::query_as(
            "SELECT id, account FROM git_connections c
             WHERE owner_id = $1 AND account IS NOT NULL AND confirmed
                 AND ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM git_access
                     WHERE connection_id = c.id AND sandbox_id = $2))
             ORDER BY usual DESC, created_at",
        )
        .bind(owner)
        .bind(sandbox)
        .fetch_all(&self.0.pool)
        .await?;
        if all.len() < 2 {
            let only = all.first().map(|one| one.id);
            return Ok(Choices {
                chosen: only,
                best: only,
                accounts: all,
                is_unsure: false,
            });
        }
        let Best {
            rights,
            mut fits,
            unclear,
            ..
        } = self.0.best(all, &name).await;
        // Everyone can read a public one, so nothing says that they want to use an account for it.
        if rights <= Rights::Public {
            return Ok(Choices {
                is_unsure: rights == Rights::None && !unclear.is_empty(),
                ..Choices::default()
            });
        }
        let best = fits.first().map(|one| one.id);
        fits.extend(unclear);
        Ok(Choices {
            chosen: best.filter(|_| fits.len() == 1),
            accounts: fits,
            best,
            is_unsure: false,
        })
    }

    /// Whether someone has this account and may use it.
    pub async fn has(&self, by: &SignedIn, connection: Uuid) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM git_connections
                 WHERE id = $1 AND owner_id = $2 AND account IS NOT NULL AND confirmed)",
        )
        .bind(connection)
        .bind(by.user_id)
        .fetch_one(&self.0.pool)
        .await
    }

    /// Whether this is the account that counts if nothing says which.
    pub async fn is_usual(&self, connection: Uuid) -> sqlx::Result<bool> {
        let usual = sqlx::query_scalar("SELECT usual FROM git_connections WHERE id = $1");
        let usual: Option<bool> = usual.bind(connection).fetch_optional(&self.0.pool).await?;
        Ok(usual.unwrap_or_default())
    }

    /// The account for a program in a sandbox, or what to tell it.
    pub(super) async fn pick(
        &self,
        host: Uuid,
        sandbox: Uuid,
        request: &LoginRequest,
    ) -> sqlx::Result<Result<Option<Uuid>, &'static str>> {
        let all: Vec<Candidate> = sqlx::query_as(
            "SELECT c.id, account FROM git_access a JOIN git_connections c ON c.id = connection_id
             WHERE sandbox_id = $1 AND host_id = $2 AND provider = $3 AND account IS NOT NULL
             ORDER BY usual DESC, created_at",
        )
        .bind(sandbox)
        .bind(host)
        .bind(GITHUB)
        .fetch_all(&self.0.pool)
        .await?;
        if !request.account.is_empty() {
            let mut all = all.iter();
            let found = all.find(|one| one.account.eq_ignore_ascii_case(&request.account));
            // The same words if there is none at all.
            return Ok(found.map(|one| Some(one.id)).ok_or(NOT_HERE));
        }
        let Some(first) = all.first().map(|one| one.id) else {
            return Ok(Ok(None));
        };
        if all.len() == 1 {
            return Ok(Ok(Some(first)));
        }
        // Older workers say nothing else, and only for a clone.
        let cloning = request.clone.split_once('.');
        let cloning: Option<Uuid> = cloning.and_then(|(session, _)| session.parse().ok());
        let session: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as(
            "SELECT git_connection_id, repository FROM sessions
             WHERE sandbox_id = $1 AND (folder = $2 OR folder IS NULL OR id = $3)
             ORDER BY id = $3 DESC NULLS LAST, created_at DESC LIMIT 1",
        )
        .bind(sandbox)
        .bind(&request.folder)
        .bind(cloning)
        .fetch_optional(&self.0.pool)
        .await?;
        let (own, began_with) = session.unwrap_or_default();
        let own = own.filter(|own| all.iter().any(|one| one.id == *own));
        let usual = own.unwrap_or(first);
        let Some(name) = checked(&request.repository) else {
            return Ok(Ok(Some(usual)));
        };
        if own.is_some() && began_with.and_then(|address| name_at(&address)).as_ref() == Some(&name)
        {
            return Ok(Ok(own));
        }
        let best = self.0.best(all, &name).await;
        let is_usual = |one: &Candidate| one.id == usual;
        // Without an answer about this one, another could speak in public in the name of the wrong account. Only
        // a private repository says that it's for those who reach it.
        let is_unsure = best.unclear.iter().any(is_usual) || best.signed_out.contains(&usual);
        let stays = best.rights == Rights::None
            || best.fits.iter().any(is_usual)
            || is_unsure && (own.is_some() || !best.private);
        let mut fits = best.fits.iter();
        let chosen = fits.next().filter(|_| !stays);
        Ok(Ok(Some(chosen.map_or(usual, |one| one.id))))
    }
}

impl Inner {
    pub(super) async fn best(self: &Arc<Self>, all: Vec<Candidate>, name: &str) -> Best {
        let late = Instant::now() + LONGEST_LOOK;
        let look = all.into_iter().map(async |one| {
            // Each `git fetch` would ask GitHub again about the accounts that don't reach it.
            let before = self.known_of(one.id, name, KNOWN_FOR);
            if let Some(found) = before.filter(|found| found.rights == Rights::None) {
                return (one, Ok(found));
            }
            let found = tokio::time::timeout_at(late, self.look(one.id, name)).await;
            let found = match found.unwrap_or(Err(NoAnswer::Unclear)) {
                // What it said before is still the best guess.
                Err(NoAnswer::Unclear) => self
                    .known_of(one.id, name, Duration::MAX)
                    .ok_or(NoAnswer::Unclear),
                found => found,
            };
            (one, found)
        });
        let all = join_all(look).await;
        let found = all.iter().filter_map(|(_, found)| found.as_ref().ok());
        let rights = found.map(|found| found.rights).max();
        let mut best = Best {
            rights: rights.unwrap_or(Rights::None),
            private: false,
            fits: Vec::new(),
            unclear: Vec::new(),
            signed_out: Vec::new(),
        };
        for (one, found) in all {
            // If none reaches it, someone may just have made it, and tries again at once.
            if best.rights == Rights::None {
                self.known().remove(&(one.id, name.to_owned()));
            }
            match found {
                Ok(found) if found.rights == best.rights => {
                    best.private |= found.private;
                    best.fits.push(one);
                }
                Ok(_) => {}
                Err(NoAnswer::Unclear) => best.unclear.push(one),
                Err(NoAnswer::SignedOut) => best.signed_out.push(one.id),
            }
        }
        best
    }

    /// What GitHub says about a repository, for this account. If that doesn't reach it, this asks each time.
    pub(super) async fn look(
        self: &Arc<Self>,
        connection: Uuid,
        name: &str,
    ) -> Result<Found, NoAnswer> {
        let before = self.known_of(connection, name, KNOWN_FOR);
        if let Some(found) = before.filter(|found| found.rights != Rights::None) {
            return Ok(found);
        }
        let login = match self.clone().current(connection, None).await {
            Ok(Some(Current::Login(login, _))) => login,
            Ok(Some(Current::SignedOut)) => return Err(NoAnswer::SignedOut),
            Ok(Some(Current::Unclear) | None) => return Err(NoAnswer::Unclear),
            Err(error) => {
                let error = format!("{error:#}");
                tracing::warn!(error, "can't look what an account at GitHub reaches");
                return Err(NoAnswer::Unclear);
            }
        };
        let found = self.github.look(&login, name).await;
        let mut found = found.map_err(|_| NoAnswer::Unclear)?;
        found.name = checked(&found.name).ok_or(NoAnswer::Unclear)?;
        self.remember(connection, name, found.clone());
        Ok(found)
    }

    fn known_of(&self, connection: Uuid, name: &str, longest: Duration) -> Option<Found> {
        let known = self.known();
        let (found, since) = known.get(&(connection, name.to_owned()))?;
        (since.elapsed() < longest).then(|| found.clone())
    }

    fn remember(&self, connection: Uuid, name: &str, found: Found) {
        let key = (connection, name.to_owned());
        let mut known = self.known();
        if known.len() >= MOST_KNOWN {
            known.retain(|_, (_, since)| since.elapsed() < KNOWN_FOR);
        }
        // A sandbox can ask for as many names as it likes.
        if known.len() >= MOST_KNOWN {
            known.clear();
        }
        known.insert(key, (found, Instant::now()));
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The name of a repository at GitHub, in small letters, because GitHub doesn't tell them apart.
pub(super) fn name_at(address: &str) -> Option<String> {
    let address = Url::parse(address.trim()).ok()?;
    if address.host_str() != Some(github::HOST) || address.port().is_some() {
        return None;
    }
    let path = address.path().trim_matches('/');
    checked(path.strip_suffix(".git").unwrap_or(path))
}

/// Only what can be the name of one goes into the address of a request.
pub(super) fn checked(name: &str) -> Option<String> {
    let (owner, repository) = name.split_once('/')?;
    let is_name = |part: &str| {
        let fits = |one: u8| one.is_ascii_alphanumeric() || b"-_.".contains(&one);
        (1..=100).contains(&part.len()) && ![".", ".."].contains(&part) && part.bytes().all(fits)
    };
    (is_name(owner) && is_name(repository)).then(|| name.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_of_repositories_get_into_an_address() {
        for (name, expected) in [
            ("alex/shop", Some("alex/shop")),
            ("Alex/Shop.js", Some("alex/shop.js")),
            ("alex", None),
            ("alex/", None),
            ("alex/shop/issues", None),
            ("../user", None),
            ("alex/..", None),
            ("alex/shop?x=1", None),
            ("alex/sh op", None),
            ("alex/%2e%2e", None),
        ] {
            assert_eq!(checked(name).as_deref(), expected, "{name}");
        }
        for (address, expected) in [
            ("https://github.com/Alex/shop.git", Some("alex/shop")),
            ("https://github.com/alex/shop/", Some("alex/shop")),
            ("https://git.example/alex/shop", None),
            ("https://github.com:8443/alex/shop", None),
        ] {
            assert_eq!(name_at(address).as_deref(), expected, "{address}");
        }
    }
}
