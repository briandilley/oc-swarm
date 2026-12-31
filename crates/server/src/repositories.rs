//! Git repositories that sessions start from. The server clones each one with a command
//! in its sandbox, before the agent starts. Whether that worked is only decided here, so
//! an interrupted try never counts and can always start over.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sqlx::PgPool;
use swarm_protocol::{address::is_public, v1::Run};
use tokio::{task::AbortHandle, time::timeout};
use url::{Host, Url};
use uuid::Uuid;

use crate::{
    agents::Agents,
    commands::{Command, Event},
    git::{GitConnections, Waiting, Way},
    github,
    hosts::Hosts,
};

const LONGEST_ADDRESS: usize = 500;
const LONGEST_BRANCH: usize = 200;
const TIME_LIMIT: Duration = Duration::from_secs(10 * 60);
/// After losing the connection this often, something else must be wrong, such as the
/// sandbox itself.
const MOST_TRIES: i32 = 5;
/// What Git says at the end explains why it failed.
const MOST_KEPT: usize = 8 * 1024;
const LONGEST_QUOTE: usize = 200;

const SCRIPT: &str = include_str!("clone.sh");
/// How the script says why it didn't start.
const NO_GIT: i32 = 90;
const NOT_EMPTY: i32 = 91;

pub const STOPPED: &str = "You stopped this before the repository was cloned.";
pub const DISCONNECTED: &str = "The AI connection was disconnected before the repository was \
     cloned.";
pub const SIGNED_OUT: &str = "You signed out of the plan that this session uses before the repository was \
     cloned.";

/// Where to clone from. Safe to give to Git, and has no secrets.
#[derive(Debug, PartialEq)]
pub struct Repository {
    pub address: String,
    pub branch: Option<String>,
}

impl Repository {
    /// Nothing if both are empty. Otherwise says what is wrong, in words to show the
    /// person who entered it.
    pub fn parse(address: &str, branch: &str) -> Result<Option<Self>, &'static str> {
        let (address, branch) = (address.trim(), branch.trim());
        if address.is_empty() {
            return if branch.is_empty() {
                Ok(None)
            } else {
                Err("Enter the address of the repository that this branch is in.")
            };
        }
        if !branch.is_empty() && !is_branch(branch) {
            return Err("That isn't the name of a branch.");
        }
        Ok(Some(Self {
            address: parse_address(address)?.into(),
            branch: (!branch.is_empty()).then(|| branch.into()),
        }))
    }
}

fn parse_address(text: &str) -> Result<Url, &'static str> {
    const EXAMPLE: &str =
        "Enter the repository's full address, such as https://github.com/alex/shop.";
    if text.len() > LONGEST_ADDRESS {
        return Err("That address is too long.");
    }
    let ssh = "Addresses for SSH don't work here. Use the one that starts with https://.";
    let url = match Url::parse(text) {
        Ok(url) => url,
        // Such as git@github.com:alex/shop.git.
        Err(_) if text.contains('@') && text.contains(':') => return Err(ssh),
        Err(_) => return Err(EXAMPLE),
    };
    match url.scheme() {
        "https" => {}
        "ssh" | "git+ssh" | "ssh+git" => return Err(ssh),
        _ => return Err("The repository's address must start with https://."),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(
            "Leave the username and password out of the address. For private repositories at GitHub, use the page \"Git connections\" instead.",
        );
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Leave out everything from the ? or # in the address.");
    }
    let public = match url.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name != "localhost" && !name.ends_with(".localhost")
        }
        Some(Host::Ipv4(address)) => is_public(IpAddr::V4(address)),
        Some(Host::Ipv6(address)) => is_public(IpAddr::V6(address)),
        None => return Err(EXAMPLE),
    };
    if !public {
        return Err("The repository can't be on a private network.");
    }
    if url.path() == "/" {
        return Err(EXAMPLE);
    }
    Ok(url)
}

/// The rules of `git check-ref-format --branch`.
pub fn is_branch(name: &str) -> bool {
    let wrong = |one: char| one.is_control() || " ~^:?*[\\".contains(one);
    name.len() <= LONGEST_BRANCH
        && !name.starts_with('-')
        && !name.ends_with('.')
        && !["@", "HEAD"].contains(&name)
        && !["..", "@{"].iter().any(|part| name.contains(part))
        && !name.contains(wrong)
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

/// Clones what sessions wait for.
#[derive(Clone)]
pub struct Clones(Arc<Inner>);

struct Inner {
    pool: PgPool,
    hosts: Hosts,
    agents: Agents,
    git: GitConnections,
    /// By session. Ending one also ends its command in the sandbox.
    running: Mutex<HashMap<Uuid, AbortHandle>>,
}

#[derive(sqlx::FromRow)]
struct Job {
    session: Uuid,
    sandbox: Uuid,
    owner: Uuid,
    address: String,
    branch: Option<String>,
    folder: Option<String>,
    personal: bool,
}

enum End {
    Cloned,
    Failed(String),
    /// Nobody knows how far it got.
    Lost,
}

/// Lets a session's next try start once this one is over, however it ends.
struct Place(Arc<Inner>, Uuid);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.running().remove(&self.1);
    }
}

impl Clones {
    pub fn new(pool: PgPool, hosts: Hosts, agents: Agents, git: GitConnections) -> Self {
        Self(Arc::new(Inner {
            pool,
            hosts,
            agents,
            git,
            running: Mutex::default(),
        }))
    }

    pub fn git(&self) -> &GitConnections {
        &self.0.git
    }

    /// Starts on everything whose sandbox runs on this host by now.
    pub async fn look(&self, host: Uuid) -> sqlx::Result<()> {
        let jobs: Vec<Job> = sqlx::query_as(
            "SELECT s.id AS session, b.id AS sandbox, s.owner_id AS owner,
                 repository AS address, branch, folder, personal
             FROM sessions s JOIN sandboxes b ON b.id = sandbox_id
                 JOIN machines m ON m.id = b.machine_id
             WHERE host_id = $1 AND clone = 'waiting' AND wanted = 'running'
                 AND reported = 'running'",
        )
        .bind(host)
        .fetch_all(&self.0.pool)
        .await?;
        for job in jobs {
            let mut running = self.0.running();
            let session = job.session;
            if running.contains_key(&session) {
                continue;
            }
            let place = Place(self.0.clone(), session);
            let work = tokio::spawn(async move {
                if let Err(error) = place.0.fetch(host, &job).await {
                    let error = format!("{error:#}");
                    tracing::warn!(%session, error, "can't clone a repository");
                }
            });
            running.insert(session, work.abort_handle());
        }
        Ok(())
    }

    /// Ends the command. Save first that the session doesn't wait for it any more.
    pub fn stop(&self, session: Uuid) {
        let work = self.0.running().get(&session).cloned();
        if let Some(work) = work {
            work.abort();
        }
    }
}

impl Inner {
    fn running(&self) -> MutexGuard<'_, HashMap<Uuid, AbortHandle>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn fetch(&self, host: Uuid, job: &Job) -> anyhow::Result<()> {
        let attempt = format!("{}.{}", job.session, Uuid::new_v4());
        let at_github = Url::parse(&job.address)
            .ok()
            .filter(|url| url.host_str() == Some(github::HOST) && url.port().is_none());
        // Whoever wants this repository in a sandbox of its own may not trust it with their
        // login. So that only gets what it needs for this repository, while Git gets the files.
        let way = match &at_github {
            Some(address) => {
                let waiting = Waiting {
                    session: job.session,
                    owner: job.owner,
                    sandbox: job.sandbox,
                    host,
                    address,
                    attempt: &attempt,
                };
                if job.personal {
                    self.git.settle_in(&waiting).await?;
                    Way::Alone
                } else {
                    self.git.way_to_clone(&waiting).await?
                }
            }
            None => Way::Alone,
        };
        let through = match &way {
            Way::Through(through) => &*through.address,
            _ => "",
        };
        let run = Run {
            command: [
                "sh",
                "-c",
                SCRIPT,
                "clone",
                &job.address,
                job.branch.as_deref().unwrap_or_default(),
                job.folder.as_deref().unwrap_or_default(),
                through,
            ]
            .map(String::from)
            .into(),
            folder: String::new(),
            environment: [
                ("SWARM_CLONE", attempt.as_str()),
                // Nobody else can listen there. Where others could, this never goes through the server.
                (
                    "GIT_ALLOW_PROTOCOL",
                    if through.is_empty() { "https" } else { "http" },
                ),
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_ASKPASS", ""),
                // What it says is read below.
                ("LC_ALL", "C"),
            ]
            .map(|(name, value)| (name.into(), value.into()))
            .into(),
            input: false,
            // For deleting the session.
            group: job.session.to_string(),
            finds_own_programs: false,
        };
        let refused = if let Way::Unclear { signed_out } = way {
            if signed_out { SIGN_IN_AGAIN } else { NO_LOGIN }.into()
        } else if let Some(address) = &at_github {
            let git = &self.git;
            let why = git.why_refused(job.session, job.owner, job.sandbox, address);
            why.await?
        } else {
            NOT_PUBLIC.into()
        };
        let end = if let Way::Impossible(why) = way {
            End::Failed(why.into())
        } else {
            let Ok(command) = self.hosts.run(host, job.sandbox, job.owner, run).await else {
                // The next look tries again.
                return Ok(());
            };
            let end = timeout(TIME_LIMIT, follow(command, &job.address, &refused)).await;
            end.unwrap_or_else(|_| End::Failed(TOO_SLOW.into()))
        };
        let end = match way {
            Way::Narrowed(login) => {
                login.end().await?;
                end
            }
            // Dropped here, so that it's over before anything of the repository runs.
            Way::Through(through) if through.was_too_large() => End::Failed(TOO_LARGE.into()),
            Way::Through(_through) => end,
            Way::Alone | Way::Unclear { .. } | Way::Impossible(_) => end,
        };
        let (clone, problem) = match end {
            End::Cloned => ("done", String::new()),
            End::Failed(problem) => ("failed", problem),
            End::Lost => {
                let lost = "UPDATE sessions SET clone_tries = clone_tries + 1 WHERE id = $1
                     RETURNING clone_tries";
                let tries: Option<i32> = sqlx::query_scalar(lost)
                    .bind(job.session)
                    .fetch_optional(&self.pool)
                    .await?;
                if tries.is_none_or(|tries| tries < MOST_TRIES) {
                    return Ok(());
                }
                ("failed", LOST_OFTEN.into())
            }
        };
        // Unless its owner stopped it in the meantime.
        sqlx::query(
            "UPDATE sessions SET clone = $2, clone_problem = $3, active_at = now()
             WHERE id = $1 AND clone = 'waiting'",
        )
        .bind(job.session)
        .bind(clone)
        .bind(problem)
        .execute(&self.pool)
        .await?;
        // The agent can start now, or isn't needed.
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(())
    }
}

const NOT_PUBLIC: &str = "There is no public repository at this address. The address may have a \
     mistake. Private repositories only work at GitHub so far.";
const NO_LOGIN: &str = "GitHub isn't giving the server a login right now. Try again later.";
const SIGN_IN_AGAIN: &str = "You have to sign in to GitHub again, on the page \"Git \
     connections\". Then try again.";
const LOST_OFTEN: &str =
    "The connection to the sandbox was lost again and again while cloning. Try again later.";
const TOO_LARGE: &str = "The repository is too large for this machine's sandboxes, which don't have enough space or \
     memory for it. Ask an administrator to change that, or use a smaller one.";
const TOO_SLOW: &str = "Cloning took too long, so it was stopped. The repository may be very \
     large, or the connection slow. Try again later.";

async fn follow(mut command: Command, address: &str, refused: &str) -> End {
    let mut said = Vec::new();
    loop {
        match command.next().await {
            Event::Stdout(_) => {}
            Event::Stderr(bytes) => {
                said.extend(bytes);
                said.drain(..said.len().saturating_sub(MOST_KEPT));
            }
            Event::Exit(0) => return End::Cloned,
            Event::Exit(code) => {
                let said = String::from_utf8_lossy(&said);
                return End::Failed(explain(code, &said, address, refused));
            }
            Event::Problem(problem) => return End::Failed(problem),
            Event::Lost => return End::Lost,
        }
    }
}

/// Why a clone failed, in words to show the session's owner. What Git said comes from the
/// sandbox and the Git host, so it only picks one of these, or is quoted shortly.
/// `refused` is for a host that didn't let the sandbox in.
pub fn explain(code: i32, said: &str, address: &str, refused: &str) -> String {
    let url = Url::parse(address).ok();
    let host = url.as_ref().and_then(Url::host_str).unwrap_or("The host");
    let has = |parts: &[&str]| parts.iter().any(|part| said.contains(part));
    if code == NO_GIT {
        "This machine's image has no Git, which cloning needs. Ask an administrator to choose \
         an image with Git, such as buildpack-deps:stable-scm. Virtual machines can use it once \
         it is prepared on the host. The guide about hosts explains how. Then start over."
            .into()
    } else if code == NOT_EMPTY {
        "There are already files in the workspace, so nothing can be cloned there. They come from \
         this machine's image, or you added them. Start over, or ask an administrator to choose \
         another image."
            .into()
    } else if has(&["No space left", "File too large", "unable to write file"]) {
        TOO_LARGE.into()
    } else if has(&[
        "CONNECT tunnel failed, response 403",
        "HTTP code 403 from proxy",
    ]) {
        format!(
            "This machine's network rules blocked cloning from {host}. The page of the sandbox \
             shows what was blocked. Ask an administrator to allow it for this machine."
        )
    } else if has(&["CONNECT tunnel failed", "from proxy after CONNECT"]) {
        format!("{host} can't be found, or isn't answering. Check the address, or try again later.")
    // What our own helper says, before Git says that it got nothing.
    } else if has(&["didn't give the server a new login"]) {
        NO_LOGIN.into()
    } else if has(&["sign in to GitHub again"]) {
        SIGN_IN_AGAIN.into()
    } else if has(&["Remote branch"]) {
        "The repository has no such branch.".into()
    } else if has(&[
        "could not read Username",
        "Authentication failed",
        "not found",
        "returned error: 401",
        "returned error: 403",
        "returned error: 404",
    ]) {
        refused.into()
    } else if has(&["certificate"]) {
        format!(
            "The certificate of {host} couldn't be checked. Either something is wrong with it, \
             or this machine's image has no list of trusted authorities, such as the package \
             ca-certificates."
        )
    } else if has(&["too slow", "timed out"]) {
        TOO_SLOW.into()
    } else if has(&[
        "early EOF",
        "unexpected disconnect",
        "Connection reset",
        "RPC failed",
        "returned error: 502",
    ]) {
        format!("The connection to {host} was lost while cloning. Try again.")
    // Git doesn't say what ended the part of it that unpacks everything.
    } else if has(&["index-pack"]) {
        TOO_LARGE.into()
    } else {
        let line = said
            .lines()
            .rfind(|line| line.starts_with("fatal: ") || line.starts_with("error: "));
        let quote: String = line
            .unwrap_or_default()
            .chars()
            .filter(|one| !one.is_control())
            .take(LONGEST_QUOTE)
            .collect();
        if quote.is_empty() {
            format!("Git couldn't clone the repository. It ended with code {code}.")
        } else {
            format!("Git couldn't clone the repository. It said: {quote}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_waits_for_the_port_of_our_helper() {
        let port = format!(":{:04X} ", swarm_protocol::MODELS_PORT);
        assert!(SCRIPT.contains(&port), "{port}");
    }

    #[test]
    fn only_public_https_addresses_are_accepted() {
        for (text, address) in [
            (
                "https://github.com/alex/shop",
                "https://github.com/alex/shop",
            ),
            (
                " https://GitHub.com/alex/shop.git ",
                "https://github.com/alex/shop.git",
            ),
            ("https://git.example:8443/a", "https://git.example:8443/a"),
            ("https://1.1.1.1/a", "https://1.1.1.1/a"),
            // Can't be more than one argument or line.
            (
                "https://git.example/a b\n;$(id)",
                "https://git.example/a%20b;$(id)",
            ),
        ] {
            let parsed = Repository::parse(text, "").unwrap().unwrap();
            assert_eq!(parsed.address, address);
        }
        for (text, reason) in [
            ("https://alex:secret@github.com/alex/shop", "username"),
            ("https://token@github.com/alex/shop", "username"),
            ("https://github.com/alex/shop?token=secret", "?"),
            ("https://github.com/alex/shop#main", "#"),
            ("http://github.com/alex/shop", "https://"),
            ("git://github.com/alex/shop", "https://"),
            ("ssh://git@github.com/alex/shop", "SSH"),
            ("git@github.com:alex/shop.git", "SSH"),
            ("file:///etc", "https://"),
            ("ext::sh -c id", "https://"),
            ("C:\\shop", "https://"),
            ("/home/alex/shop", "full address"),
            ("../shop", "full address"),
            ("--upload-pack=id", "full address"),
            ("github.com/alex/shop", "full address"),
            ("https://github.com", "full address"),
            ("https://localhost/a", "private"),
            ("https://git.localhost./a", "private"),
            ("https://127.0.0.1/a", "private"),
            ("https://0x7f.1/a", "private"),
            ("https://192.168.1.2/a", "private"),
            ("https://169.254.169.254/a", "private"),
            ("https://[::1]/a", "private"),
            ("https://[fd00::1]/a", "private"),
        ] {
            let refused = Repository::parse(text, "").unwrap_err();
            assert!(refused.contains(reason), "{text}: {refused}");
            assert!(!refused.contains("secret"));
        }
        assert_eq!(Repository::parse(" ", "").unwrap(), None);
        assert!(Repository::parse("", "main").is_err());
    }

    #[test]
    fn branches_follow_the_rules_of_git() {
        for name in [
            "main",
            "alex/new-cart",
            "v1.2",
            "a@b",
            "größe",
            "a-",
            "a.b/c",
        ] {
            assert!(is_branch(name), "{name}");
        }
        for name in [
            "-b",
            "--upload-pack=id",
            "@",
            "HEAD",
            "a..b",
            "a b",
            "a~1",
            "a^",
            "a:b",
            "a?",
            "a*",
            "a[b",
            "a\\b",
            "a@{1}",
            "/a",
            "a/",
            "a//b",
            ".a",
            "a/.b",
            "a.lock",
            "a.lock/b",
            "a.",
            "a\nb",
            "a\u{7f}",
        ] {
            assert!(!is_branch(name), "{name}");
        }
    }

    #[test]
    fn failures_are_explained() {
        let address = "https://git.example/a";
        for (code, said, reason) in [
            (90, "", "has no Git"),
            (91, "", "already files in"),
            (
                128,
                "fatal: unable to access 'https://git.example/a/': Received HTTP code 403 from proxy after CONNECT",
                "network rules blocked cloning from git.example",
            ),
            (
                128,
                "fatal: unable to access 'https://git.example/a/': CONNECT tunnel failed, response 502",
                "git.example can't be found",
            ),
            (
                128,
                "fatal: could not read Username for 'https://git.example': terminal prompts disabled",
                "no public repository",
            ),
            (
                128,
                "OpenCode Swarm: You have to sign in to GitHub again.\nfatal: could not read Username",
                "sign in to GitHub again",
            ),
            (
                128,
                "fatal: Remote branch x not found in upstream origin",
                "no such branch",
            ),
            (
                128,
                "fatal: write error: No space left on device",
                "too large",
            ),
            (
                128,
                "error: unable to write file a\nfatal: unable to checkout working tree",
                "too large",
            ),
            (
                128,
                "fatal: fetch-pack: invalid index-pack output",
                "too large",
            ),
            (
                128,
                "fatal: early EOF\nfatal: fetch-pack: invalid index-pack output",
                "git.example was lost",
            ),
            (
                128,
                "fatal: unable to access: server certificate verification failed. CAfile: none",
                "certificate",
            ),
            (1, "", "code 1"),
            (
                128,
                "noise\nfatal: something \u{1b}[31mnew",
                "It said: fatal: something [31mnew",
            ),
        ] {
            let explained = explain(code, said, address, NOT_PUBLIC);
            assert!(explained.contains(reason), "{said}: {explained}");
        }
        let long = format!("fatal: {}", "x".repeat(10_000));
        assert!(explain(128, &long, address, NOT_PUBLIC).len() < 300);
    }
}
