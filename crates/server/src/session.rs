//! What a session looks like to its owner, from what the database and its host say.

use sqlx::types::Json;
use swarm_protocol::WORKSPACE;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    agent_models,
    agents::Agents,
    background::name,
    hosts::Hosts,
    line::Waits,
    plans::Usable,
    room::{self, InTheWay, in_the_way, session_called},
    sleep::{explain_ended, these_ended},
    stops::{Because, StoppedBy},
    without_asking::{self, TURNED_OFF},
};

pub const NO_CONNECTION: &str =
    "The AI connection of this session was disconnected. Choose another one to continue.";

/// A session as its owner sees it in the list.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    id: Uuid,
    title: String,
    machine_id: Option<Uuid>,
    pub machine_name: String,
    sandbox_id: Option<Uuid>,
    /// Whether other sessions work in that too, each in its own folder.
    shares_sandbox: bool,
    /// Where it works in there.
    folder: String,
    ai_connection_id: Option<Uuid>,
    model: String,
    /// What to call it, which differs for a shared model.
    model_name: String,
    /// What its next prompt uses instead, if its owner chose something else.
    next: Option<Next>,
    /// How often they did so. They can choose again by saying this number.
    choices: i32,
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
    /// What the last prompt waits for. It goes on by itself, unless its owner takes it back.
    waits: Option<Waiting>,
    /// Why the agent stopped or can't work, unless its owner stopped it, and how to go on.
    stopped_because: Option<String>,
    /// The same if its owner or their local agent did, which isn't a problem.
    stopped_note: Option<&'static str>,
    /// Whether something ended what the agent did or waited for, and its owner may not know that.
    /// Otherwise `stopped_because` can be about one that was done, and just can't go on right now.
    stopped_by_swarm: bool,
    /// Whether its owner can choose another AI connection to go on.
    needs_connection: bool,
    /// Whether that is because of a shared model that they lost. Another one may do.
    model_gone: bool,
    /// Why it can never continue, if so.
    ended_because: Option<&'static str>,
    /// Its machine is, so nothing new arrives.
    offline: bool,
    /// The agent may have done more than the server knows about.
    behind: bool,
    /// Missing if its sandbox doesn't sleep, or while it is offline.
    sandbox_state: Option<Sleep>,
    /// The same for its owner, unless something else says more.
    sandbox_note: Option<String>,
    /// What ended with its sandbox or its agent daemon since the last prompt, in words.
    ended_programs: Option<String>,
    /// For how many hours its agent had worked when its owner heard of that last. Only while it goes on.
    worked_hours: Option<i32>,
    /// The plan for several agents that it started from, if any.
    delegation: Option<Uuid>,
    /// Which commands still run in the background, in words. If the agent waits for them, it counts
    /// as working. Its owner can stop them like an agent.
    background: Option<String>,
    /// Whether its agents run everything by themselves, instead of asking their owner first.
    without_asking: bool,
    /// Why they ask, if its owner didn't choose that.
    asks_because: Option<&'static str>,
    /// Whether its owner can choose the other. An administrator may have turned it off for the machine.
    may_work_without_asking: bool,
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
enum Sleep {
    FallingAsleep,
    Asleep,
    Waking,
}

#[derive(serde::Serialize)]
struct Waiting {
    #[serde(with = "time::serde::rfc3339")]
    since: OffsetDateTime,
    r#for: Waits,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Next {
    ai_connection_id: Uuid,
    /// The name of that.
    connection: String,
    model: String,
    model_name: String,
}

#[derive(Clone, Copy, serde::Serialize)]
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

/// Whether something still happens in a session, for a place that only shows that.
pub enum Progress {
    /// With what keeps it from going on right now, if anything.
    Works(Option<String>),
    /// With why it stopped or can't go on, unless its agent is just done.
    Rests(Option<String>),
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
    /// Where it works, if it shares that sandbox with others.
    pub folder: Option<String>,
    ai_connection_id: Option<Uuid>,
    model: String,
    /// What to call it, which differs for a shared model.
    model_name: String,
    next_connection_id: Option<Uuid>,
    next_connection: Option<String>,
    next_model: Option<String>,
    next_model_name: Option<String>,
    /// Whether its next prompt would use a shared model that its owner lost.
    pub model_gone: bool,
    choices: i32,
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
    ended_commands: Option<Vec<String>>,
    ended_by: Option<Because>,
    stopped_by: Option<StoppedBy>,
    /// Since its host connected, its agent daemon hasn't said yet all that happened before.
    behind: bool,
    waits_since: Option<OffsetDateTime>,
    waits_for: Option<Waits>,
    /// Which sandboxes have the place that it waits for. Only if that is its owner's share.
    in_the_way: Option<Json<Vec<InTheWay>>>,
    /// After a restore, nobody knows yet whether the agent has read its prompt.
    unheard: bool,
    /// Its agent daemon changes to another program, or waits for the person's other agents to do so.
    updating: bool,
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
    pub asleep: bool,
    /// The title of the session that needed the place of its sandbox, if that sleeps because of it.
    room_for: Option<String>,
    ended_programs: Option<Vec<String>>,
    sandbox_problem: Option<String>,
    earlier_setup: Option<bool>,
    workspace: Option<String>,
    worked_hours: Option<i32>,
    delegation: Option<Uuid>,
    /// Whether that still runs.
    pub delegation_runs: bool,
    /// Commands in the background that the agent waits for, and those that it left there on purpose.
    awaited: Option<Vec<String>>,
    left_running: Option<Vec<String>>,
    without_asking: bool,
    asks_because: Option<without_asking::Because>,
    may_work_without_asking: bool,
    plan_id: Option<Uuid>,
    #[sqlx(flatten)]
    plan: Usable,
}

const UNHEARD: &str = "The server was restored from a backup, and this machine hasn't said yet what \
    its agents did since. Your prompt starts by itself after that, unless the agent has read it \
    already. To take it back, stop the session.";

const EARLIER_TOOLS: &str = "Your sandbox has the tools from before a change to its machine, because the \
    script for the new ones had failed. Once an administrator has fixed it, a reset of the sandbox gets \
    them.";

const UPDATING: &str = "OpenCode is being updated on this machine, so your prompt waits. It starts by \
    itself, in 10 minutes at the latest.";

pub const SESSION: &str = concat!(
    "SELECT s.*, a.host_id, ",
    in_the_way!(),
    " AS in_the_way,
        EXISTS (SELECT 1 FROM runners r
            WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id) AS usable,
        -- One without a machine never goes on.
        coalesce((SELECT m.may_work_without_asking FROM machines m WHERE m.id = s.machine_id), true)
            AS may_work_without_asking,
        EXISTS (SELECT 1 FROM unheard_agents h WHERE h.id = s.agent_id) AS unheard,
        EXISTS (SELECT 1 FROM held_agents h WHERE h.id = s.agent_id) AS updating,
        EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id) AS waiting,
        EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id AND sent) AS sent,
        EXISTS (SELECT 1 FROM session_questions q
            WHERE q.session_id = s.id AND answer IS NULL) AS asking,
        EXISTS (SELECT 1 FROM session_entries e
            WHERE e.session_id = s.id AND source IS NOT NULL) AS begun,
        n.ai_connection_id AS next_connection_id, n.model AS next_model,
        shown_model(s.owner_id, s.model) AS model_name,
        shown_model(s.owner_id, n.model) AS next_model_name,
        EXISTS (SELECT 1 FROM ai_connections c
            WHERE c.id = coalesce(n.ai_connection_id, s.ai_connection_id) AND c.provider = 'shared'
                AND NOT EXISTS (SELECT 1 FROM agent_models g WHERE g.user_id = s.owner_id
                    AND g.model = coalesce(n.model, s.model))) AS model_gone,
        (SELECT name FROM ai_connections c WHERE c.id = n.ai_connection_id) AS next_connection,
        -- Without a login on its own host, it isn't signed in, wherever else its owner is.
        p.id AS plan_id, coalesce(signed_in, false) AS signed_in,
        coalesce(signing_out, false) AS signing_out, limited_until,
        coalesce(limited, false) AS limited, p.provider, p.name AS plan_name,
        coalesce(plan_problem, '') AS plan_problem,
        a.reported AS agent_reported, a.problem AS agent_problem, b.wanted AS sandbox_wanted,
        b.reported AS sandbox_reported, b.problem AS sandbox_problem, b.earlier_setup,
        asleep_since IS NOT NULL AS asleep, ended_programs, workspace,
        CASE WHEN asleep_since IS NOT NULL AND slept_for IS NOT NULL
            THEN coalesce((SELECT title FROM sessions r WHERE r.id = slept_for), '') END AS room_for,
        -- In one of a bot, its owner's choice counts.
        (SELECT w.told / 3600 FROM session_work w JOIN users u ON u.id =
                coalesce((SELECT b.owner_id FROM bots b WHERE b.id = s.owner_id), s.owner_id)
            WHERE w.session_id = s.id AND w.told > 0 AND long_work_hours IS NOT NULL) AS worked_hours,
        (SELECT delegation_id FROM delegation_tasks t JOIN delegation_versions v
            ON v.id = version_id WHERE t.session_id = s.id) AS delegation,
        EXISTS (SELECT 1 FROM running_tasks t WHERE t.session_id = s.id) AS delegation_runs,
        (SELECT array_agg(command ORDER BY c.id) FROM session_commands c
            WHERE c.session_id = s.id AND NOT on_purpose) AS awaited,
        -- As in `kept_commands`: they ended with their daemon.
        (SELECT array_agg(command ORDER BY c.id) FROM session_commands c
            WHERE c.session_id = s.id AND on_purpose
                AND a.reported IS DISTINCT FROM 'stopped') AS left_running
    FROM sessions s LEFT JOIN agents a ON a.id = s.agent_id
        LEFT JOIN sandboxes b ON b.id = sandbox_id
        LEFT JOIN next_models n ON n.session_id = s.id
        -- What counts is whether the next prompt can use it.
        LEFT JOIN ai_connections p ON p.id = coalesce(n.ai_connection_id, s.ai_connection_id)
            AND p.provider IN ('claude-plan', 'chatgpt-plan')
        LEFT JOIN usable_plans u ON u.plan_id = p.id AND u.agent_id = s.agent_id"
);

impl Session {
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn machine(&self) -> Option<Uuid> {
        self.machine_id
    }

    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    /// Whether its next prompt already uses this connection and model.
    pub fn goes_on_with(&self, connection: Uuid, model: &str) -> bool {
        match &self.next {
            Some(next) => next.ai_connection_id == connection && next.model == model,
            None => self.ai_connection_id == Some(connection) && self.model == model,
        }
    }

    /// How often its owner chose something else to go on with.
    pub fn choices(&self) -> i32 {
        self.choices
    }

    /// Whether it can never go on.
    pub fn is_over(&self) -> bool {
        self.ended_because.is_some()
    }

    pub fn progress(&self) -> Progress {
        if let Some(why) = self.ended_because {
            return Progress::Rests(Some(why.into()));
        }
        match self.state {
            State::Idle if self.stopping => Progress::Works(None),
            State::Idle => Progress::Rests(self.stopped_because.clone()),
            State::NotCloned => Progress::Rests(self.problem.clone()),
            _ => Progress::Works(self.problem.clone()),
        }
    }

    /// Whether its agent was done already, and its daemon only has to confirm a stop. Who else stopped it knows
    /// whether that ended something, but the swarm may have. `stopped_because` alone doesn't say so, because it can
    /// also be about one that was done.
    pub fn only_stops(&self) -> bool {
        matches!(self.state, State::Idle)
            && self.stopping
            && !self.stopped_by_swarm
            && self.ended_because.is_none()
    }

    /// What it does, for another agent of its plan.
    pub fn for_others(&self) -> &'static str {
        if self.ended_because.is_some() {
            return "gone for good";
        }
        if self.stopped_because.is_some() || self.stopped_note.is_some() {
            return "stopped, and only the person you work for can continue it";
        }
        if self.offline {
            return "out of reach, because its machine is offline";
        }
        match self.state {
            State::Starting | State::Cloning => "starting",
            State::NotCloned => "unable to start, because it has no repository to work on",
            State::Working => "at work",
            State::Asking => "waiting for an answer of the person you work for",
            State::Idle => "done for now, and a message wakes it up",
        }
    }
}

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
            Some(if self.folder.is_some() {
                "Its sandbox was reset or deleted, and its files with it. So this session can't \
                 continue, but you can still read it."
            } else {
                "Its sandbox was deleted, so this session can't continue."
            })
        } else {
            None
        }
    }

    /// Whether its next prompt has an AI connection.
    fn has_connection(&self) -> bool {
        self.next_connection_id.or(self.ai_connection_id).is_some()
    }

    /// Why its plan can't be used right now, or won't answer, if it has one.
    fn plan_problem(&self) -> Option<String> {
        self.plan_id?;
        let limit = || match self.working || self.helping || self.waiting {
            true => None,
            false => self.plan.limit(),
        };
        self.plan.problem().or_else(limit)
    }

    /// Its plan, if its owner can choose another AI connection instead. At a limit of a ChatGPT
    /// plan, nothing offers that, see ADR 0033. The session waits for the next prompt.
    pub fn unusable_plan(&self) -> Option<Uuid> {
        if self.is_at_chatgpt_limit() {
            return None;
        }
        self.plan_problem().and(self.plan_id)
    }

    /// Its plan, if its owner isn't signed in to that any more. A limit doesn't count.
    pub fn signed_out_plan(&self) -> Option<Uuid> {
        self.plan.refusal().and(self.plan_id)
    }

    /// Whether a ChatGPT plan is all that keeps it from going on.
    pub fn is_at_chatgpt_limit(&self) -> bool {
        self.plan.limited && self.plan.problem().is_none()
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
        if !self.has_connection() {
            return Some(NO_CONNECTION.into());
        }
        // A prompt may wait until this has passed.
        if let Some(problem) = self.plan_problem()
            && !(self.waiting && self.plan.refusal().is_none())
        {
            return Some(problem);
        }
        // Such a prompt goes on without another one, and `problem` says what it waits for.
        let goes_on = self.waiting && !(self.stopping && self.sent);
        if goes_on
            && matches!(
                self.stopped_because,
                Some(
                    Because::Owner
                        | Because::Sandbox
                        | Because::Unanswered
                        | Because::Silent
                        | Because::Plan
                        | Because::Command
                )
            )
        {
            return None;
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
            Because::Restored => (
                "The agent stopped because the server was restored from a backup.",
                "Send a prompt to continue.",
            ),
            Because::Memory => (
                "The agent stopped because your agents on this machine ran out of memory together.",
                "Send a prompt to continue, with fewer agents at work at once. An administrator \
                 can also give them more memory.",
            ),
            Because::Outage => (
                "The agent stopped because its machine lost contact with the server or restarted.",
                "Send a prompt to continue.",
            ),
            Because::Owner => (
                "The agent stopped because you stopped its sandbox.",
                "Your next prompt starts it again.",
            ),
            Because::Sandbox => (
                "The agent stopped because its sandbox can't start again.",
                "Send a prompt to continue once it runs.",
            ),
            Because::Waited => (
                "Your prompt waited a day and no agent could begin with it, so it was taken back.",
                "Send it again if you still want it.",
            ),
            Because::Unanswered => (
                "The agent asked you something and got no answer for a day. The question was taken \
                 back, and the sandbox went to sleep.",
                "Your next prompt wakes it up, and the agent goes on.",
            ),
            Because::Silent => (
                "Nothing was heard of the agent for a day, so its sandbox went to sleep.",
                "Your next prompt wakes it up, and the agent goes on.",
            ),
            Because::Plan => (
                "The agent stopped because the plan ended that it was part of.",
                "Send a prompt to continue.",
            ),
            Because::Connection => (
                "The agent stopped because its AI connection was disconnected or signed out.",
                "Send a prompt to continue.",
            ),
            Because::Direct => (
                "The agent stopped because an administrator turned off this kind of sandbox on \
                 its machine.",
                "Send a prompt to continue once it is on again.",
            ),
            Because::Command => (
                "A command ran for a day without an end, so it was ended.",
                "Send a prompt to continue.",
            ),
            Because::Unused => return None,
        };
        let why = match (&self.stopped_because, &self.sandbox_problem) {
            (Some(Because::Sandbox), Some(problem)) if !problem.is_empty() => {
                format!("The agent stopped. Its sandbox can't start again: {problem}")
            }
            (Some(Because::Command), _) => match self.ended_commands.as_deref() {
                None | Some([]) => why.into(),
                Some(one @ [_]) => format!(
                    "A command ran for a day without an end, so it was ended: {}.",
                    name(one)
                ),
                Some(all) => format!(
                    "A command ran for a day without an end, so everything this agent had in the \
                     background was ended: {}.",
                    name(all)
                ),
            },
            _ => why.into(),
        };
        let why = match (&self.stopped_because, self.ended_commands.as_deref()) {
            (Some(Because::Command), _) | (_, None | Some([])) => why,
            (_, Some(one @ [_])) => {
                format!(
                    "{why} A command in the background was ended: {}.",
                    name(one)
                )
            }
            (_, Some(all)) => {
                format!(
                    "{why} Commands in the background were ended: {}.",
                    name(all)
                )
            }
        };
        Some(if online && !self.waiting {
            format!("{why} {next}")
        } else {
            why
        })
    }

    /// Commands that ended although the agent was done. That is no reason to stop, but whoever relies
    /// on one has to know. Goes away with the next prompt.
    fn ended_since(&self) -> Option<String> {
        let commands = self.ended_commands.as_deref().unwrap_or_default();
        if commands.is_empty() || self.stopped_because.is_some() {
            return None;
        }
        let when = match self.ended_by? {
            Because::Access => "when you lost access to the machine",
            Because::Revoked => "when an administrator disconnected the machine",
            Because::Outage => "when the machine lost contact with the server or restarted",
            Because::Restart => "when the agent had to be started again",
            Because::Memory => "when your agents on this machine ran out of memory together",
            Because::Owner => "when you stopped the sandbox",
            Because::Sandbox => "when the sandbox failed",
            Because::Plan => "when the plan ended",
            Because::Connection => "when the AI connection was disconnected or signed out",
            Because::Direct => "when an administrator turned off this kind of sandbox",
            Because::Silent | Because::Unanswered => "when the sandbox fell asleep",
            Because::Unused => "after a while without use",
            // These say more, or don't end any.
            Because::Restored | Because::Waited | Because::Command => return None,
        };
        Some(these_ended(when, &name(commands)))
    }

    fn sleep(&self) -> Option<Sleep> {
        let wanted = self.sandbox_wanted.as_deref().filter(|_| self.asleep)?;
        match (wanted, self.sandbox_reported.as_deref()) {
            (_, Some("failed")) | ("running", Some("running")) => None,
            ("running", _) => Some(Sleep::Waking),
            ("stopped", Some("stopped")) => Some(Sleep::Asleep),
            ("stopped", _) => Some(Sleep::FallingAsleep),
            _ => None,
        }
    }

    /// Whether the agent may have done something that nobody told the server yet.
    fn is_behind(&self, online: bool, agents: &Agents) -> bool {
        // After an outage, it may still say that a command ended by itself, and nothing stopped it.
        if online && self.behind && self.stopped_because.is_some() {
            return true;
        }
        if online && (self.agent_id).is_some_and(|agent| agents.is_synced(agent, self.id)) {
            return false;
        }
        // After the end of a turn there is hardly ever more. Only a command that the agent
        // waits for wakes it again.
        let unfinished = self.working || self.helping || self.stopping || self.awaited.is_some();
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
        let ended_since = row.ended_since().filter(|_| ended_because.is_none());
        let sandbox_state = row.sleep().filter(|_| online && ended_because.is_none());
        // What a prompt waits for says more.
        let note = sandbox_state.filter(|_| row.waits_for.is_none());
        let room_for = row.room_for.as_deref().map(session_called);
        let sandbox_note = note.map(|state| match (state, room_for) {
            (Sleep::FallingAsleep, None) => {
                "Your sandbox is going to sleep. Your next prompt wakes it up.".into()
            }
            (Sleep::FallingAsleep, Some(other)) => format!(
                "Your sandbox is going to sleep because {other} needs its place. Your next prompt \
                 wakes it up."
            ),
            (Sleep::Asleep, None) => {
                "Your sandbox is asleep. Its files are safe. Your next prompt wakes it up.".into()
            }
            (Sleep::Asleep, Some(other)) => format!(
                "Your sandbox is asleep because {other} needed its place. Its files are safe. Your \
                 next prompt wakes it up."
            ),
            (Sleep::Waking, _) if row.waiting => {
                "Your sandbox is waking up. Your prompt starts by itself.".into()
            }
            (Sleep::Waking, _) => "Your sandbox is waking up.".into(),
        });
        let has_earlier = row.earlier_setup == Some(true)
            && row.sandbox_reported.as_deref() == Some("running")
            && ended_because.is_none();
        let sandbox_note = sandbox_note.or(has_earlier.then(|| EARLIER_TOOLS.into()));
        let plan_problem = row.plan_problem();
        let has_connection = row.has_connection();
        let needs_connection = !has_connection || row.unusable_plan().is_some() || row.model_gone;
        let clone = row.clone.as_deref();
        let state = match (row.waiting, row.working || row.helping) {
            _ if ended_because.is_some() || !row.usable => State::Idle,
            _ if clone == Some("failed") => State::NotCloned,
            _ if clone == Some("waiting") => match row.sandbox_reported.as_deref() {
                Some("running") => State::Cloning,
                _ => State::Starting,
            },
            // It has to stop, so it doesn't work or wait for an answer any more.
            _ if (stopped_because.is_some() || row.stopped_by.is_some()) && row.stopping => {
                State::Idle
            }
            _ if row.asking => State::Asking,
            (_, true) => State::Working,
            (true, false) => State::Starting,
            (false, false) if row.awaited.is_some() => State::Working,
            (false, false) => State::Idle,
        };
        let goes_on = matches!(state, State::Working) && online && !row.stopping;
        let at_rest = !(row.working || row.helping || row.waiting || row.stopping);
        let background = match (&state, &row.awaited, &row.left_running) {
            _ if !at_rest || !online => None,
            (State::Working, Some(one), _) if one.len() == 1 => {
                Some(format!("Waits for a command to end: {}", name(one)))
            }
            (State::Working, Some(all), _) => {
                Some(format!("Waits for commands to end: {}", name(all)))
            }
            (State::Idle, _, Some(all)) if ended_because.is_none() => {
                Some(format!("Still runs in the background: {}", name(all)))
            }
            _ => None,
        };
        let failed = |reported: &Option<String>| reported.as_deref() == Some("failed");
        let problem = match state {
            State::Idle if row.model_gone && row.usable && ended_because.is_none() => {
                Some(agent_models::GONE.into())
            }
            State::Idle => None,
            State::NotCloned => Some(row.clone_problem),
            _ if !online => {
                Some("This machine is offline. The session continues once it is back.".into())
            }
            // It needs an AI connection first, and `stopped_because` says so.
            _ if row.waits_for.is_some() && !has_connection => None,
            _ if row.unheard && row.waits_for.is_some() => Some(UNHEARD.into()),
            _ if let Some(Json(all)) = &row.in_the_way => Some(room::explain(all)),
            _ if let Some(waits) = row.waits_for => Some(waits.explain()),
            _ if row.sandbox_wanted.as_deref() == Some("stopped") => Some(
                if row.waiting {
                    "The sandbox of this session was stopped, so your prompt waits. It goes on \
                     once you start the sandbox or send another prompt."
                } else {
                    "The sandbox of this session was stopped."
                }
                .into(),
            ),
            _ if failed(&row.sandbox_reported) => row.sandbox_problem,
            State::Starting if row.updating && !row.sent => Some(UPDATING.into()),
            // Such as for the machine's script, which can take minutes.
            State::Starting
                if row.sandbox_reported.as_deref() == Some("preparing")
                    && row
                        .sandbox_problem
                        .as_ref()
                        .is_some_and(|why| !why.is_empty()) =>
            {
                row.sandbox_problem
            }
            _ if failed(&row.agent_reported) => row.agent_problem,
            State::Working | State::Asking
                if row.sandbox_reported.as_deref() == Some("preparing") =>
            {
                Some(
                    "The sandbox of this session is starting again. The agent waits for it.".into(),
                )
            }
            _ => plan_problem,
        };
        let stopped_note = match (state, row.stopped_by) {
            (State::Idle, Some(who)) if ended_because.is_none() && stopped_because.is_none() => {
                Some(match who {
                    StoppedBy::Owner => "You stopped this agent. It goes on once you write to it.",
                    StoppedBy::Agent => {
                        "The agent in your OpenCode stopped this one. It goes on once you or that \
                         agent write to it."
                    }
                })
            }
            _ => None,
        };
        // They stopped its sandbox themselves.
        let by_owner = matches!(row.stopped_because, Some(Because::Owner));
        let stopped_by_swarm = matches!(state, State::Idle)
            && stopped_because.is_some()
            && row.stopped_because.is_some()
            && row.stopped_by.is_none()
            && !by_owner;
        let next_model = row.next_model.zip(row.next_model_name);
        let next = row.next_connection_id.zip(next_model);
        // Once the one from before is gone, only what comes next is left to show.
        let (ai_connection_id, (model, model_name), next) = match (row.ai_connection_id, next) {
            (None, Some((connection, model))) => (Some(connection), model, None),
            (current, next) => (current, (row.model, row.model_name), next),
        };
        Session {
            id: row.id,
            title: row.title,
            machine_id: row.machine_id,
            machine_name: row.machine_name,
            sandbox_id: row.sandbox_id,
            shares_sandbox: row.folder.is_some(),
            folder: {
                // Without its sandbox, nothing is there any more.
                let workspace = row.workspace.unwrap_or_else(|| WORKSPACE.1.into());
                match row.folder {
                    Some(folder) => format!("{workspace}/{folder}"),
                    None => workspace,
                }
            },
            ai_connection_id,
            model,
            model_name,
            next: next.map(|(ai_connection_id, (model, model_name))| Next {
                ai_connection_id,
                connection: row.next_connection.unwrap_or_default(),
                model,
                model_name,
            }),
            choices: row.choices,
            repository: row.repository,
            branch: row.branch,
            created_at: row.created_at,
            active_at: row.active_at,
            state,
            // Without access, this would tell whether the machine is online.
            stopping: row.stopping && row.usable,
            problem,
            waits: row
                .waits_since
                .zip(row.waits_for)
                .filter(|_| row.usable && has_connection && !row.unheard)
                .map(|(since, r#for)| Waiting { since, r#for }),
            stopped_because,
            stopped_note,
            stopped_by_swarm,
            needs_connection: ended_because.is_none() && needs_connection,
            model_gone: ended_because.is_none() && row.model_gone,
            ended_because,
            offline: !online && ended_because.is_none() && row.usable,
            behind: behind && row.usable,
            sandbox_state,
            sandbox_note,
            ended_programs: match sandbox_state {
                Some(_) => explain_ended(row.ended_programs.as_deref()).or(ended_since),
                None => ended_since,
            },
            worked_hours: row.worked_hours.filter(|_| goes_on),
            delegation: row.delegation,
            background,
            without_asking: row.without_asking,
            asks_because: match row.may_work_without_asking {
                true => row.asks_because.map(without_asking::Because::explain),
                false => Some(TURNED_OFF),
            },
            may_work_without_asking: row.may_work_without_asking,
        }
    }
}
