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
/// For all accounts together. Without an answer, the usual one is taken.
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
}

#[derive(Clone, sqlx::FromRow, Serialize)]
pub struct Candidate {
    id: Uuid,
    pub account: String,
}

/// Which account a new session can work with.
#[derive(Default, Serialize)]
pub struct Choices {
    /// Nothing if it makes no difference, or if a person has to choose.
    pub chosen: Option<Uuid>,
    /// Those that fit equally well.
    pub accounts: Vec<Candidate>,
}

impl Choices {
    pub fn is_unclear(&self) -> bool {
        self.chosen.is_none() && self.accounts.len() > 1
    }

    /// For something that can't ask. The usual one comes first.
    pub fn first(&self) -> Option<Uuid> {
        self.chosen.or(self.accounts.first().map(|one| one.id))
    }
}

impl GitConnections {
    /// Which accounts fit a repository best, among all of a person's or only those that a personal sandbox
    /// may use.
    pub async fn choices(
        &self,
        of: &SignedIn,
        address: &str,
        sandbox: Option<Uuid>,
    ) -> sqlx::Result<Choices> {
        self.choices_of(of.user_id, address, sandbox).await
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
            return Ok(Choices {
                chosen: all.first().map(|one| one.id),
                accounts: all,
            });
        }
        let (rights, accounts) = self.0.best(all, &name).await;
        // Everyone can read a public one, so nothing says that they want to use an account for it.
        let accounts = if rights <= Rights::Public {
            Vec::new()
        } else {
            accounts
        };
        Ok(Choices {
            chosen: accounts
                .first()
                .filter(|_| accounts.len() == 1)
                .map(|one| one.id),
            accounts,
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
        let session: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as(
            "SELECT git_connection_id, repository FROM sessions
             WHERE sandbox_id = $1 AND (folder = $2 OR folder IS NULL)
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(sandbox)
        .bind(&request.folder)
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
        let (rights, best) = self.0.best(all, &name).await;
        let fits = rights == Rights::None || best.iter().any(|one| one.id == usual);
        let chosen = best.first().filter(|_| !fits).map_or(usual, |one| one.id);
        Ok(Ok(Some(chosen)))
    }
}

impl Inner {
    /// Those that may do the most with a repository, in the same order.
    async fn best(self: &Arc<Self>, all: Vec<Candidate>, name: &str) -> (Rights, Vec<Candidate>) {
        let late = Instant::now() + LONGEST_LOOK;
        let look = all.into_iter().map(async |one| {
            let before = self.known_of(one.id, name);
            if let Some(found) = before.filter(|found| found.rights == Rights::None) {
                return (Some(found), one);
            }
            let found = tokio::time::timeout_at(late, self.look(one.id, name)).await;
            (found.ok().flatten(), one)
        });
        let all = join_all(look).await;
        let rights = |found: &Option<Found>| found.as_ref().map_or(Rights::None, |it| it.rights);
        let best = all.iter().map(|(found, _)| rights(found)).max();
        let best = best.unwrap_or(Rights::None);
        // Each `git fetch` would ask GitHub again about the accounts that don't reach it. But if none does,
        // someone may just have made it, and tries again at once.
        for (found, one) in &all {
            match found {
                Some(found) if found.rights == Rights::None && best == Rights::None => {
                    self.known().remove(&(one.id, name.to_owned()));
                }
                Some(found) if found.rights == Rights::None => {
                    self.remember(one.id, name, found.clone());
                }
                _ => {}
            }
        }
        let fits = all.into_iter().filter(|(found, _)| rights(found) == best);
        (best, fits.map(|(_, one)| one).collect())
    }

    /// Nothing if GitHub doesn't answer, or if this account can't be used right now.
    pub(super) async fn look(self: &Arc<Self>, connection: Uuid, name: &str) -> Option<Found> {
        let before = self.known_of(connection, name);
        if let Some(found) = before.filter(|found| found.rights != Rights::None) {
            return Some(found);
        }
        let login = match self.clone().current(connection, None).await {
            Ok(Some(Current::Login(login, _))) => login,
            Ok(_) => return None,
            Err(error) => {
                let error = format!("{error:#}");
                tracing::warn!(error, "can't look what an account at GitHub reaches");
                return None;
            }
        };
        let mut found = self.github.look(&login, name).await.ok()?;
        found.name = checked(&found.name)?;
        if found.rights != Rights::None {
            self.remember(connection, name, found.clone());
        }
        Some(found)
    }

    fn known_of(&self, connection: Uuid, name: &str) -> Option<Found> {
        let known = self.known();
        let (found, since) = known.get(&(connection, name.to_owned()))?;
        (since.elapsed() < KNOWN_FOR).then(|| found.clone())
    }

    fn remember(&self, connection: Uuid, name: &str, found: Found) {
        let key = (connection, name.to_owned());
        let mut known = self.known();
        // An old answer doesn't get any newer by being used.
        if let Some((same, since)) = known.get(&key)
            && *same == found
            && since.elapsed() < KNOWN_FOR
        {
            return;
        }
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
fn checked(name: &str) -> Option<String> {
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
