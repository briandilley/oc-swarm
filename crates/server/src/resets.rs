//! What happens to sessions when the sandbox they work in goes away. Its owner first sees which
//! those are, and what would be lost.

use std::{collections::HashMap, time::Duration};

use swarm_protocol::v1::Run;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::{
    commands::{Command, Event},
    hosts::lock_host_of_machine,
    identity::SignedIn,
    name::Name,
    people::lock_owner,
    sandboxes::{Denied, New, delete_in},
    sessions::{Sessions, stop_in},
};

const SCRIPT: &str = include_str!("unsaved.sh");
const LONGEST_COUNT: Duration = Duration::from_secs(20);
/// How long agents may take to stop before their sandbox goes anyway.
const LONGEST_STOP: Duration = Duration::from_secs(10);
const LOOK_EVERY: Duration = Duration::from_millis(100);
const MOST_KEPT: usize = 256 * 1024;

const GONE: &str = "The sandbox was reset or deleted before the repository was cloned.";
const MORE: &str = "Another session started in this sandbox since you opened this. Look at the \
     list again.";

const NOT_SHOWN: &str = "Several sessions can work in this sandbox. Reload the page to see which \
     before you delete it.";

/// What becomes of a sandbox after everything in it ended.
#[derive(Clone, Copy)]
enum Then {
    /// Its owner gets a new personal one.
    Renew,
    Leave,
}

/// A session that can't go on without its sandbox.
#[derive(serde::Serialize)]
pub struct Affected {
    id: Uuid,
    title: String,
    /// Missing if nobody can tell.
    unsaved: Option<Unsaved>,
}

/// Work that only exists in the folder of a session, as Git in the sandbox tells it. Code in
/// there can make it say anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct Unsaved {
    files: u64,
    commits: u64,
    stashes: u64,
}

impl Sessions {
    /// The sessions that work in one of the person's own sandboxes, the latest first.
    pub async fn affected_by(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
    ) -> sqlx::Result<Option<Vec<Affected>>> {
        let found: Option<(Uuid, bool)> = sqlx::query_as(
            "SELECT host_id, wanted = 'running' AND coalesce(reported = 'running', false)
             FROM sandboxes b JOIN machines m ON m.id = machine_id
             WHERE b.id = $1 AND owner_id = $2",
        )
        .bind(sandbox)
        .bind(by.user_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((host, running)) = found else {
            return Ok(None);
        };
        let sessions: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
            "SELECT id, title, folder FROM sessions WHERE sandbox_id = $1 AND owner_id = $2
             ORDER BY active_at DESC, id",
        )
        .bind(sandbox)
        .bind(by.user_id)
        .fetch_all(&self.pool)
        .await?;
        let mut unsaved = HashMap::new();
        if running && !sessions.is_empty() {
            let folder = |(_, _, folder): &(Uuid, String, Option<String>)| {
                format!("/workspace/{}", folder.as_deref().unwrap_or_default())
            };
            let start = ["sh", "-c", SCRIPT, "unsaved"].map(String::from);
            let run = Run {
                command: start
                    .into_iter()
                    .chain(sessions.iter().map(folder))
                    .collect(),
                environment: [("GIT_OPTIONAL_LOCKS", "0"), ("LC_ALL", "C")]
                    .map(|(name, value)| (name.into(), value.into()))
                    .into(),
                ..Default::default()
            };
            // If it can't be reached, nobody can tell.
            if let Ok(command) = self
                .sandboxes
                .hosts
                .run(host, sandbox, by.user_id, run)
                .await
            {
                unsaved = count(command).await;
            }
        }
        let affected = |(number, (id, title, _)): (usize, _)| Affected {
            id,
            title,
            unsaved: unsaved.get(&number).copied(),
        };
        Ok(Some(
            sessions.into_iter().enumerate().map(affected).collect(),
        ))
    }

    /// Replaces a personal sandbox with a new one, and returns that. `shown` are the sessions
    /// that the person knows can't go on. If there are more by now, nothing happens.
    pub async fn reset(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        shown: &[Uuid],
    ) -> anyhow::Result<Result<Uuid, Denied>> {
        let new = self.end(by, sandbox, Some(shown), Then::Renew).await?;
        Ok(new.and_then(|new| new.ok_or(Denied::Missing)))
    }

    /// Deletes one of the person's own sandboxes. A personal one needs to know what they were
    /// `shown`, as for [`Self::reset`].
    pub async fn delete_sandbox(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        shown: Option<&[Uuid]>,
    ) -> anyhow::Result<Result<(), Denied>> {
        let ended = self.end(by, sandbox, shown, Then::Leave).await?;
        Ok(ended.map(|_| ()))
    }

    /// Ends all work in a sandbox and deletes it. All of it happens at once, or nothing does.
    async fn end(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        shown: Option<&[Uuid]>,
        then: Then,
    ) -> anyhow::Result<Result<Option<Uuid>, Denied>> {
        let keys = self.agents.keys(by.user_id).await?;
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let machine: Option<Uuid> =
            sqlx::query_scalar("SELECT machine_id FROM sandboxes WHERE id = $1 AND owner_id = $2")
                .bind(sandbox)
                .bind(by.user_id)
                .fetch_optional(&mut *change)
                .await?;
        let Some(machine) = machine else {
            return Ok(Err(Denied::Missing));
        };
        // Sessions that start or go on lock it first too.
        lock_host_of_machine(&mut change, machine).await?;
        // Everyone else takes the sandbox before its sessions.
        let found: Option<(bool, String)> = sqlx::query_as(
            "SELECT personal, name FROM sandboxes WHERE id = $1 AND wanted <> 'deleted' FOR UPDATE",
        )
        .bind(sandbox)
        .fetch_optional(&mut *change)
        .await?;
        let (personal, name) = match (found, then) {
            (None, _) | (Some((false, _)), Then::Renew) => return Ok(Err(Denied::Missing)),
            (Some(found), _) => found,
        };
        let sessions: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM sessions WHERE sandbox_id = $1 ORDER BY id FOR UPDATE",
        )
        .bind(sandbox)
        .fetch_all(&mut *change)
        .await?;
        if personal {
            let Some(shown) = shown else {
                return Ok(Denied::unavailable(NOT_SHOWN));
            };
            if sessions.iter().any(|one| !shown.contains(one)) {
                return Ok(Denied::unavailable(MORE));
            }
        }
        let mut dropped = Vec::new();
        for id in sessions {
            dropped.push((id, stop_in(&mut change, id, GONE, &keys).await?));
        }
        let Some(host) = delete_in(&mut change, by, sandbox).await? else {
            return Ok(Err(Denied::Missing));
        };
        let new = match then {
            Then::Renew => match self
                .sandboxes
                .create_in(
                    &mut change,
                    by,
                    machine,
                    &Name::again(name),
                    New::Again,
                    None,
                )
                .await?
            {
                Ok((new, ..)) => Some(new),
                // The sandbox itself is there, so it must be the machine.
                Err(Denied::Missing) => {
                    return Ok(Denied::unavailable("You can't use this machine any more."));
                }
                Err(denied) => return Ok(Err(denied)),
            },
            Then::Leave => None,
        };
        change.commit().await?;
        // Whatever its owner has open there ends now, even if the agents take a while to stop.
        self.sandboxes.hosts.say_changed();
        for (id, dropped) in dropped {
            self.clones.stop(id);
            self.agents.live().tell(id, dropped);
        }
        // It also has to happen if nobody waits for the answer any more.
        let sessions = self.clone();
        tokio::spawn(async move { sessions.delete_once_quiet(host, sandbox).await });
        self.agents.look(host).await?;
        Ok(Ok(new))
    }

    /// Has the host delete a sandbox after the agents in it have stopped. An agent whose
    /// sandbox went first would see its command end, and take another step. The host hears of
    /// it anyway whenever it connects, or if anything else changes there.
    async fn delete_once_quiet(&self, host: Uuid, sandbox: Uuid) {
        let quiet = async {
            loop {
                let stopping: sqlx::Result<bool> = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM sessions WHERE sandbox_id = $1 AND stopping)",
                )
                .bind(sandbox)
                .fetch_one(&self.pool)
                .await;
                if !stopping.unwrap_or(false) {
                    return;
                }
                sleep(LOOK_EVERY).await;
            }
        };
        let _ = timeout(LONGEST_STOP, quiet).await;
        self.sandboxes.hosts.sync(host);
    }
}

/// Reads what the script says, by the number of each folder.
async fn count(mut command: Command) -> HashMap<usize, Unsaved> {
    let mut said = Vec::new();
    let read = async {
        loop {
            match command.next().await {
                Event::Stdout(bytes) if said.len() + bytes.len() <= MOST_KEPT => said.extend(bytes),
                Event::Stderr(_) => {}
                _ => return,
            }
        }
    };
    // Those that it came to by then still count.
    let _ = timeout(LONGEST_COUNT, read).await;
    parse(&String::from_utf8_lossy(&said))
}

fn parse(said: &str) -> HashMap<usize, Unsaved> {
    let mut counts: HashMap<usize, Option<Unsaved>> = HashMap::new();
    let mut done = Vec::new();
    for line in said.lines() {
        let mut words = line.split_whitespace();
        let Some(number) = words.next().and_then(|word| word.parse().ok()) else {
            continue;
        };
        let words: Vec<_> = words.collect();
        if words == ["done"] {
            done.push(number);
            continue;
        }
        let numbers: Option<Vec<u64>> = words.iter().map(|word| word.parse().ok()).collect();
        let total = counts.entry(number).or_insert(Some(Unsaved::default()));
        *total = match (*total, numbers.as_deref()) {
            (Some(total), Some(&[files, commits, stashes])) => Some(Unsaved {
                files: total.files.saturating_add(files),
                commits: total.commits.saturating_add(commits),
                stashes: total.stashes.saturating_add(stashes),
            }),
            _ => None,
        };
    }
    let known = done.into_iter().filter_map(|number| {
        // A folder that isn't there has nothing to lose.
        let count = counts.get(&number).copied();
        Some((number, count.unwrap_or(Some(Unsaved::default()))?))
    });
    known.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_certain_counts() {
        let said = "0 2 1 0\n0 3 0 1\n0 done\n1 done\n2 unknown\n2 1 0 0\n2 done\nnoise\n3 1 0 0";
        let counts = parse(said);
        let first = Unsaved {
            files: 5,
            commits: 1,
            stashes: 1,
        };
        assert_eq!(counts.get(&0), Some(&first));
        assert_eq!(counts.get(&1), Some(&Unsaved::default()));
        // Git failed in one, and time ran out in the other.
        assert_eq!((counts.get(&2), counts.get(&3)), (None, None));
    }
}
