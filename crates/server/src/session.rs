//! What a session looks like to its owner, from what the database and its host say.

use time::OffsetDateTime;
use uuid::Uuid;

use crate::{agents::Agents, hosts::Hosts, stops::Because};

pub const NO_CONNECTION: &str =
    "The AI connection of this session was disconnected. Choose another one to continue.";

/// A session as its owner sees it in the list.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    id: Uuid,
    title: String,
    machine_id: Option<Uuid>,
    machine_name: String,
    sandbox_id: Option<Uuid>,
    ai_connection_id: Option<Uuid>,
    model: String,
    /// What it started from, unless that was an empty folder.
    repository: Option<String>,
    branch: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    active_at: OffsetDateTime,
    state: State,
    /// The agent hears about it soon.
    stopping: bool,
    /// What keeps the agent from working right now.
    problem: Option<String>,
    /// Why the agent stopped or can't work, unless its owner stopped it, and how to go on.
    stopped_because: Option<String>,
    /// Why it can never continue, if so.
    ended_because: Option<&'static str>,
    /// Its machine is, so nothing new arrives.
    offline: bool,
    /// The agent may have done more than the server knows about.
    behind: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum State {
    /// A prompt waits for its machine.
    Starting,
    Cloning,
    /// There is no repository to work on, and the problem says why.
    NotCloned,
    Working,
    /// The agent waits for an answer.
    Asking,
    Idle,
}

/// The same as [`SESSION`] finds it.
#[derive(sqlx::FromRow)]
pub struct Row {
    pub id: Uuid,
    pub title: String,
    agent_id: Option<Uuid>,
    pub machine_id: Option<Uuid>,
    pub machine_name: String,
    pub sandbox_id: Option<Uuid>,
    ai_connection_id: Option<Uuid>,
    model: String,
    repository: Option<String>,
    branch: Option<String>,
    clone: Option<String>,
    clone_problem: String,
    created_at: OffsetDateTime,
    active_at: OffsetDateTime,
    working: bool,
    helping: bool,
    lost: bool,
    stopping: bool,
    stopped_because: Option<Because>,
    usable: bool,
    waiting: bool,
    sent: bool,
    asking: bool,
    begun: bool,
    pub host_id: Option<Uuid>,
    agent_reported: Option<String>,
    agent_problem: Option<String>,
    pub sandbox_wanted: Option<String>,
    pub sandbox_reported: Option<String>,
    sandbox_problem: Option<String>,
}

pub const SESSION: &str = "SELECT s.*, host_id,
        EXISTS (SELECT 1 FROM runners r
            WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id) AS usable,
        EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id) AS waiting,
        EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id AND sent) AS sent,
        EXISTS (SELECT 1 FROM session_questions q
            WHERE q.session_id = s.id AND answer IS NULL) AS asking,
        EXISTS (SELECT 1 FROM session_entries e
            WHERE e.session_id = s.id AND source IS NOT NULL) AS begun,
        a.reported AS agent_reported, a.problem AS agent_problem, b.wanted AS sandbox_wanted,
        b.reported AS sandbox_reported, b.problem AS sandbox_problem
    FROM sessions s LEFT JOIN agents a ON a.id = agent_id
        LEFT JOIN sandboxes b ON b.id = sandbox_id";

impl Row {
    pub fn ended_because(&self) -> Option<&'static str> {
        if self.lost {
            Some("The agent's files on this machine are gone, so this session can't continue.")
        } else if self.machine_id.is_none() || self.host_id.is_none() {
            Some("You can't use its machine any more, so this session can't continue.")
        } else if self
            .sandbox_wanted
            .as_deref()
            .is_none_or(|wanted| wanted == "deleted")
        {
            Some("Its sandbox was deleted, so this session can't continue.")
        } else {
            None
        }
    }

    /// Why the agent stopped, and how it goes on. While its machine is offline, that is the
    /// next thing to know, and it shows by itself. So does a new prompt that already waits.
    fn stopped_because(&self, online: bool) -> Option<String> {
        // Someone without access to the machine only learns that.
        if !self.usable {
            let why = "You can't use this machine any more. The agent can continue once you have \
                       access again.";
            return Some(why.into());
        }
        if self.ai_connection_id.is_none() {
            return Some(NO_CONNECTION.into());
        }
        let (why, next) = match self.stopped_because? {
            Because::Access => (
                "The agent stopped because you lost access to its machine.",
                "You have it again, so send a prompt to continue.",
            ),
            Because::Revoked => (
                "The agent stopped because an administrator disconnected its machine.",
                "It is connected again, so send a prompt to continue.",
            ),
            Because::Restart => (
                "The agent was interrupted and had to be started again. Nothing it was doing goes \
                 on by itself.",
                "Send a prompt to continue.",
            ),
            Because::Outage => (
                "The agent stopped because its machine lost contact with the server or restarted.",
                "Send a prompt to continue.",
            ),
        };
        Some(if online && !self.waiting {
            format!("{why} {next}")
        } else {
            why.into()
        })
    }

    /// Whether the agent may have done something that nobody told the server yet.
    fn is_behind(&self, online: bool, agents: &Agents) -> bool {
        if online && (self.agent_id).is_some_and(|agent| agents.is_synced(agent, self.id)) {
            return false;
        }
        // After the end of a turn there is hardly ever more. Only a command that the agent
        // left in the background wakes it again.
        let unfinished = self.working || self.helping || self.stopping;
        if online {
            unfinished && self.begun
        } else {
            unfinished || self.sent
        }
    }

    pub fn describe(self, hosts: &Hosts, agents: &Agents) -> Session {
        let row = self;
        let ended_because = row.ended_because();
        let online = row.usable && row.host_id.is_some_and(|host| hosts.is_online(host));
        let stopped_because = match ended_because {
            None => row.stopped_because(online),
            Some(_) => None,
        };
        let behind = row.is_behind(online, agents);
        let clone = row.clone.as_deref();
        let state = match (row.waiting, row.working || row.helping) {
            _ if ended_because.is_some() || !row.usable => State::Idle,
            _ if clone == Some("failed") => State::NotCloned,
            _ if clone == Some("waiting") => match row.sandbox_reported.as_deref() {
                Some("running") => State::Cloning,
                _ => State::Starting,
            },
            // It has to stop, so it doesn't work or wait for an answer any more.
            _ if stopped_because.is_some() && row.stopping => State::Idle,
            _ if row.asking => State::Asking,
            (_, true) => State::Working,
            (true, false) => State::Starting,
            (false, false) => State::Idle,
        };
        let failed = |reported: &Option<String>| reported.as_deref() == Some("failed");
        let problem = match state {
            State::Idle => None,
            State::NotCloned => Some(row.clone_problem),
            _ if !online => {
                Some("This machine is offline. The session continues once it is back.".into())
            }
            _ if row.sandbox_wanted.as_deref() == Some("stopped") => {
                Some("The sandbox of this session was stopped.".into())
            }
            _ if failed(&row.sandbox_reported) => row.sandbox_problem,
            _ if failed(&row.agent_reported) => row.agent_problem,
            _ => None,
        };
        Session {
            id: row.id,
            title: row.title,
            machine_id: row.machine_id,
            machine_name: row.machine_name,
            sandbox_id: row.sandbox_id,
            ai_connection_id: row.ai_connection_id,
            model: row.model,
            repository: row.repository,
            branch: row.branch,
            created_at: row.created_at,
            active_at: row.active_at,
            state,
            // Without access, this would tell whether the machine is online.
            stopping: row.stopping && row.usable,
            problem,
            stopped_because,
            ended_because,
            offline: !online && ended_because.is_none() && row.usable,
            behind: behind && row.usable,
        }
    }
}
