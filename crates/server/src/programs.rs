//! The programs that agent daemons run, with OpenCode in them. Each server comes with one, and its
//! hosts fetch that from here. See ADR 0055.
//!
//! No route takes a program. What a host says about its own is only shown.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context, ensure};
use flate2::read::MultiGzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgExecutor, PgPool, types::Json};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        AgentProgram, FilePart, HostPrograms, ProgramStart, WantedPrograms, program_state::State,
    },
};
use tokio::{
    sync::Semaphore,
    task::spawn_blocking,
    time::{error::Elapsed, timeout},
};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    backup::closed_for,
    hosts::lock_host,
    identity::SignedIn,
    sandboxes::Denied,
};

/// The first version of the protocol whose workers can fetch programs.
pub const PROGRAMS_SINCE: u32 = 44;
/// Unpacked. A worker takes no larger one either.
const LARGEST: u64 = 64 * 1024 * 1024;
pub const LARGEST_PACKED: u64 = 32 * 1024 * 1024;
const LONGEST_LABEL: usize = 8 * 1024;
const BEFORE_LABEL: &str = "// swarm-agent ";
const LONGEST_PROBLEM: usize = 500;
/// How many programs a host can say something about at once. No worker has more on its list.
const MOST_STATES: usize = 8;
/// How many hosts can fetch at once. Others wait.
const MOST_FETCHING: usize = 4;
const PART: usize = 256 * 1024;
/// How long a host may take to read one part.
const LONGEST_SILENCE: Duration = Duration::from_secs(60);
const CHANGED: &str =
    "Something changed in the meantime. Look at the page again, and then choose again.";
const NO_WAY_BACK: &str = "There is no version that these hosts can go back to.";
const NOT_YOURS: &str = "The server doesn't have this program for this host.";

/// What a program says about itself, as far as the server needs it.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Label {
    /// The version of OpenCode in it.
    pub open_code: String,
    pub protocol: u16,
    /// The protocol of the oldest worker that it runs on.
    pub oldest_worker: u16,
    /// Of everything that it was built from. The same wherever that happened.
    pub source: String,
    /// The versions of OpenCode that can go on with everything after this one. Its build tried it.
    #[serde(default)]
    pub goes_back_to: Vec<String>,
}

impl Label {
    /// Returns nothing for what no build of ours says. Hosts can say anything.
    pub fn read(text: &str) -> Option<Self> {
        if text.len() > LONGEST_LABEL {
            return None;
        }
        let label: Self = serde_json::from_str(text).ok()?;
        let is_version = |one: char| one.is_ascii_alphanumeric() || ".-+".contains(one);
        let fits = (1..=40).contains(&label.open_code.len())
            && label.open_code.chars().all(is_version)
            && label
                .goes_back_to
                .iter()
                .flat_map(|one| one.chars())
                .all(is_version)
            && label.source.len() == 64
            && label.source.chars().all(|one| one.is_ascii_hexdigit());
        fits.then_some(label)
    }
}

/// A program for hosts, whether it came with this server or was built beside it.
#[derive(Debug)]
pub struct Program {
    pub sha256: [u8; 32],
    /// What it says about itself, exactly as it does.
    pub label: Box<RawValue>,
    /// With gzip, as hosts get it.
    pub packed: Vec<u8>,
    /// Unpacked.
    pub size: i64,
}

impl Program {
    fn open(file: &Path) -> anyhow::Result<Self> {
        let mut packed = Vec::new();
        let mut file = File::open(file)?.take(LARGEST_PACKED + 1);
        file.read_to_end(&mut packed)?;
        Self::read(packed)
    }

    /// Never runs it.
    pub fn read(packed: Vec<u8>) -> anyhow::Result<Self> {
        ensure!(packed.len() as u64 <= LARGEST_PACKED, "it is too large");
        let mut contents = Vec::new();
        let mut unpacked = MultiGzDecoder::new(packed.as_slice()).take(LARGEST + 1);
        unpacked.read_to_end(&mut contents)?;
        ensure!(contents.len() as u64 <= LARGEST, "it is too large unpacked");
        let line = contents.split(|&byte| byte == b'\n').next();
        let label = line
            .and_then(|line| str::from_utf8(line).ok())
            .and_then(|line| line.strip_prefix(BEFORE_LABEL))
            .filter(|label| Label::read(label).is_some())
            .context("it doesn't say what it is in its first line")?;
        Ok(Self {
            sha256: Sha256::digest(&contents).into(),
            label: RawValue::from_string(label.into())?,
            size: contents.len().try_into()?,
            packed,
        })
    }
}

/// Saves the program that came with this server, unless it is there already, and forgets those that
/// nobody needs any more. The one from before stays, so that people can go back.
///
/// A server without a program works, and so does one that can't read it. Its hosts then keep what
/// they have. Returns what the program says about itself.
pub async fn save_own(pool: &PgPool, file: Option<&Path>) -> anyhow::Result<Option<Label>> {
    let own = match file.map(Path::to_owned) {
        None => None,
        Some(file) => match spawn_blocking(move || Program::open(&file)).await? {
            Ok(own) => Some(own),
            Err(error) => {
                let error = format!("{error:#}");
                tracing::error!(error, "can't read the agent daemon in SWARM_AGENT_PROGRAM");
                None
            }
        },
    };
    let label = own.as_ref().and_then(|own| Label::read(own.label.get()));
    let mut change = pool.begin().await?;
    sqlx::query("UPDATE agent_programs SET own = false WHERE own AND sha256 IS DISTINCT FROM $1")
        .bind(own.as_ref().map(|own| own.sha256.to_vec()))
        .execute(&mut *change)
        .await?;
    if let Some(own) = own {
        sqlx::query(
            "INSERT INTO agent_programs (sha256, label, packed, size, own)
             VALUES ($1, $2, $3, $4, true)
             ON CONFLICT (sha256) DO UPDATE SET own = true, tested = true, failing_plans = '{}',
                 own_since =
                 CASE WHEN agent_programs.own THEN agent_programs.own_since ELSE now() END",
        )
        .bind(own.sha256.to_vec())
        .bind(Json(own.label))
        .bind(own.packed)
        .bind(own.size)
        .execute(&mut *change)
        .await?;
    }
    forget_unused(&mut change).await?;
    change.commit().await?;
    Ok(label)
}

/// Deletes programs that nobody needs any more. What stays are those that hosts have, the one that
/// came with the server before this one, and the last one that was tried here.
pub async fn forget_unused(change: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM agent_programs p WHERE NOT own
             AND NOT EXISTS (SELECT 1 FROM agents WHERE p.sha256 IN (program, wanted_program))
             AND NOT EXISTS (SELECT 1 FROM hosts
                 WHERE p.sha256 IN (wanted_program, program_before))
             AND sha256 IS DISTINCT FROM (SELECT sha256 FROM agent_programs WHERE NOT own AND tested
                 ORDER BY own_since DESC LIMIT 1)
             AND sha256 IS DISTINCT FROM (SELECT program FROM tried_versions
                 WHERE program IS NOT NULL ORDER BY started_at DESC LIMIT 1)",
    )
    .execute(change)
    .await?;
    Ok(())
}

/// Whether a person's agent daemon on a host has everything since this version of the protocol. A
/// host that has never connected can't say.
pub async fn daemon_knows(
    db: impl PgExecutor<'_>,
    host: Uuid,
    person: Uuid,
    since: u32,
) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar("SELECT daemon_protocol($1, $2) >= $3")
        .bind(host)
        .bind(person)
        .bind(since.cast_signed())
        .fetch_one(db)
        .await
}

/// A program that one host should have, and what it has of it.
#[derive(sqlx::FromRow)]
struct Offer {
    sha256: Vec<u8>,
    size: i64,
    packed_size: i32,
    asked: i64,
    label: Json<Label>,
}

/// What a host takes.
#[derive(sqlx::FromRow)]
struct Takes {
    protocol: Option<i32>,
    tells_programs: bool,
    own_program: Option<Json<Label>>,
    only_own_program: bool,
}

impl Takes {
    /// Whether it needs a newer worker for this program. Unknown before it has ever connected.
    fn is_too_old(&self, program: &Label) -> Option<bool> {
        let needed = PROGRAMS_SINCE.max(program.oldest_worker.into());
        self.protocol
            .map(|protocol| protocol.cast_unsigned() < needed)
    }

    /// Whether the same came with its worker.
    fn has(&self, program: &Label) -> bool {
        let own = self.own_program.as_ref();
        own.is_some_and(|own| own.source == program.source)
    }
}

#[derive(Clone)]
pub struct Programs {
    pool: PgPool,
    fetching: Arc<Semaphore>,
    /// Each host fetches only one, so that none can take the places of all others.
    hosts: Arc<Mutex<HashMap<Uuid, Arc<Semaphore>>>>,
}

impl Programs {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            fetching: Arc::new(Semaphore::new(MOST_FETCHING)),
            hosts: Arc::default(),
        }
    }

    /// Saves what a host says about its programs. Returns whether it may want others now.
    pub async fn report(&self, host: Uuid, told: &HostPrograms) -> sqlx::Result<bool> {
        let own = Label::read(&told.own_label).map(Json);
        let mut change = self.pool.begin().await?;
        lock_host(&mut change, host).await?;
        let changed = sqlx::query(
            "UPDATE hosts SET tells_programs = true, own_program = $2, only_own_program = $3,
                 own_program_sum = $4
             WHERE id = $1 AND (tells_programs, own_program, only_own_program, own_program_sum)
                 IS DISTINCT FROM (true, $2, $3, $4)",
        )
        .bind(host)
        .bind(own)
        .bind(told.only_own)
        .bind((told.own_sha256.len() == 32).then_some(&told.own_sha256))
        .execute(&mut *change)
        .await?;
        for one in told.states.iter().take(MOST_STATES) {
            let state = match one.state() {
                State::Unspecified => continue,
                State::Waiting => "waiting",
                State::Fetching => "fetching",
                State::Checking => "checking",
                State::Ready => "ready",
                State::Failed => "failed",
            };
            // The database can't store that character, and would refuse the whole report.
            let problem = one.problem.chars().filter(|&one| one != '\0');
            let problem: String = problem.take(LONGEST_PROBLEM).collect();
            sqlx::query(
                "INSERT INTO host_programs (host_id, sha256, state, percent, problem)
                 SELECT $1, sha256, $3, $4, $5 FROM agent_programs WHERE sha256 = $2
                 ON CONFLICT (host_id, sha256) DO UPDATE SET state = $3, percent = $4, problem = $5
                     -- What it says about an earlier attempt is over.
                     WHERE host_programs.asked <= $6",
            )
            .bind(host)
            .bind(&one.sha256)
            .bind(state)
            .bind(i32::try_from(one.percent.min(100)).unwrap_or_default())
            .bind(problem)
            .bind(one.asked)
            .execute(&mut *change)
            .await?;
        }
        change.commit().await?;
        Ok(changed.rows_affected() > 0)
    }

    /// What a host should have ready. Returns nothing if it should keep what it has.
    pub async fn wanted_on(&self, host: Uuid) -> sqlx::Result<Option<WantedPrograms>> {
        // After a restore, nothing changes on hosts until an administrator opens the server.
        if closed_for(&self.pool).await?.is_some() {
            return Ok(None);
        }
        let host_takes: Option<Takes> = sqlx::query_as(
            "SELECT protocol, tells_programs, own_program, only_own_program FROM hosts
             WHERE id = $1 AND EXISTS (SELECT 1 FROM agent_programs)",
        )
        .bind(host)
        .fetch_optional(&self.pool)
        .await?;
        // It says what it has right after it connects, so this doesn't take long.
        let can_take = |takes: &Takes| {
            let is_too_old = takes
                .protocol
                .is_none_or(|it| it.cast_unsigned() < PROGRAMS_SINCE);
            takes.tells_programs && !takes.only_own_program && !is_too_old
        };
        let Some(takes) = host_takes.filter(can_take) else {
            return Ok(None);
        };
        // This server's own is there early, so that an update of the agents doesn't wait for it.
        // The one from before stays there, so that going back is quick. Those that daemons there run
        // may be needed for another one's first start.
        let offers: Vec<Offer> = sqlx::query_as(
            "SELECT p.sha256, size, octet_length(packed) AS packed_size, label,
                 coalesce(asked, 0) AS asked
             FROM hosts h CROSS JOIN agent_programs p
                 LEFT JOIN host_programs s ON s.host_id = h.id AND s.sha256 = p.sha256
             WHERE h.id = $1 AND (own OR p.sha256 IN (wanted_program, program_before) OR EXISTS (
                 SELECT 1 FROM agents a
                 WHERE a.host_id = h.id AND p.sha256 IN (a.program, a.wanted_program)))
             ORDER BY p.sha256 = wanted_program DESC NULLS LAST, own DESC, own_since DESC
             LIMIT $2",
        )
        .bind(host)
        .bind(i64::try_from(MOST_STATES).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        let can_run = |offer: &Offer| takes.is_too_old(&offer.label) == Some(false);
        let can_run_all = !offers.is_empty() && offers.iter().all(can_run);
        let fits = |offer: &Offer| can_run(offer) && !takes.has(&offer.label);
        let programs = offers.into_iter().filter(fits).map(|offer| AgentProgram {
            sha256: offer.sha256,
            size: offer.size.unsigned_abs(),
            packed_size: offer.packed_size.unsigned_abs().into(),
            asked: offer.asked,
        });
        let programs: Vec<_> = programs.collect();
        // An empty list has the host delete those that it has, so it's only for one that needs none.
        if programs.is_empty() && !can_run_all {
            return Ok(None);
        }
        Ok(Some(WantedPrograms { programs }))
    }

    /// Sends a program to a host that asks for it, once it fetches no other and fewer than four hosts do.
    pub async fn serve(&self, host: Uuid, sha256: &[u8], mut stream: Stream) {
        let own = {
            let mut hosts = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
            let own = hosts.entry(host);
            own.or_insert_with(|| Arc::new(Semaphore::new(1))).clone()
        };
        let (Ok(_own), Ok(_place)) = (own.acquire().await, self.fetching.acquire().await) else {
            return;
        };
        // Only now, because waiting may have taken minutes.
        let found = async {
            let wanted = self.wanted_on(host).await?.unwrap_or_default();
            if !wanted.programs.iter().any(|one| one.sha256 == sha256) {
                return Ok(None);
            }
            sqlx::query_scalar("SELECT packed FROM agent_programs WHERE sha256 = $1")
                .bind(sha256)
                .fetch_optional(&self.pool)
                .await
        };
        let found: sqlx::Result<Option<Vec<u8>>> = found.await;
        let result = match found {
            Ok(Some(packed)) => send(&mut stream, &packed).await,
            Ok(None) => refuse(&mut stream, NOT_YOURS).await,
            Err(error) => {
                tracing::warn!(%error, "can't read a program for a host");
                refuse(&mut stream, "The server can't read it right now.").await
            }
        };
        // It just asks again.
        if let Err(error) = result {
            tracing::info!(%host, %error, "a host stopped fetching a program");
        }
    }
}

async fn send(stream: &mut Stream, packed: &[u8]) -> io::Result<()> {
    refuse(stream, "").await?;
    let count = packed.len().div_ceil(PART);
    for (index, part) in packed.chunks(PART).enumerate() {
        let part = FilePart {
            contents: part.into(),
            last: index + 1 == count,
        };
        timeout(LONGEST_SILENCE, streams::write(stream, &part))
            .await
            .map_err(|_: Elapsed| io::ErrorKind::TimedOut)??;
    }
    Ok(())
}

/// Without a problem, the program follows.
async fn refuse(stream: &mut Stream, problem: &str) -> io::Result<()> {
    let start = ProgramStart {
        problem: problem.into(),
    };
    timeout(LONGEST_SILENCE, streams::write(stream, &start))
        .await
        .map_err(|_: Elapsed| io::ErrorKind::TimedOut)?
}

/// For administrators: the program of this server, and how far each host is with it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    /// The version of OpenCode that came with this server. Missing if none did.
    open_code: Option<String>,
    /// What to call that program when choosing it.
    program: Option<String>,
    /// The versions that agents can go back to from this one, with all conversations.
    goes_back_to: Vec<String>,
    /// Another one once any host should run another program than it says here.
    mark: String,
    hosts: Vec<OnHost>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnHost {
    id: Uuid,
    name: String,
    online: bool,
    /// What its agents run, or should run in the end. Missing if nobody knows.
    open_code: Option<String>,
    /// Missing if this server has no program, or if the host hasn't said anything yet.
    state: Option<&'static str>,
    percent: i32,
    problem: String,
    /// Why no program can run for some agents there. Empty if there are none.
    cant_start: String,
    /// Whether an administrator chose this server's program for it.
    chosen: bool,
    /// How far it is with the program that an administrator chose, if that is another one than this
    /// server's, and some agents don't run it yet. Such as after going back.
    change: Option<Step>,
    /// The version from before, if it can go back to that.
    goes_back_to: Option<String>,
    /// Whether anything of this failed and waits for someone.
    can_retry: bool,
}

#[derive(Serialize)]
pub struct Step {
    state: &'static str,
    percent: i32,
    problem: String,
}

#[derive(sqlx::FromRow)]
struct OnHostRow {
    id: Uuid,
    name: String,
    state: Option<String>,
    percent: Option<i32>,
    problem: Option<String>,
    chosen: bool,
    /// The version that an administrator chose for it.
    chosen_version: Option<String>,
    /// Whether some daemons there haven't changed to it yet.
    pending: bool,
    /// Why one of them couldn't.
    agent_problem: Option<String>,
    cant_start: Option<String>,
    /// How far the host itself is with the chosen one.
    #[sqlx(json(nullable))]
    chosen_step: Option<ChosenStep>,
    goes_back_to: Option<String>,
    #[sqlx(flatten)]
    host: Takes,
}

#[derive(Deserialize)]
struct ChosenStep {
    state: String,
    percent: i32,
    problem: String,
}

impl OnHostRow {
    /// See [`OnHost::change`].
    fn change(&self) -> Option<Step> {
        if self.chosen || !self.host.tells_programs || self.host.only_own_program {
            return None;
        }
        let step = |state, percent, problem: &str| Step {
            state,
            percent,
            problem: problem.into(),
        };
        if let Some(problem) = &self.agent_problem {
            return Some(step("failedForSome", 0, problem));
        }
        let on_host = self.chosen_step.as_ref().and_then(|one| {
            let state = known(&one.state)?;
            (state != "ready").then(|| step(state, one.percent, &one.problem))
        });
        self.pending
            .then(|| on_host.unwrap_or_else(|| step("changing", 0, "")))
    }

    fn describe(self, own: Option<&Label>, online: bool) -> OnHost {
        let change = self.change();
        let state = own.and_then(|own| match self.state.as_deref() {
            _ if self.host.only_own_program => Some("refuses"),
            _ if self.host.is_too_old(own) == Some(true) => Some("tooOld"),
            _ if !self.host.tells_programs => None,
            _ if self.host.has(own) => Some("current"),
            Some("ready") if self.chosen && self.agent_problem.is_some() => Some("failedForSome"),
            Some("ready") if self.chosen && self.pending => Some("changing"),
            Some("ready") if self.chosen => Some("current"),
            state => state.and_then(known).or(Some("waiting")),
        });
        // Those of others are from before something changed.
        let told = matches!(state, Some("waiting" | "fetching" | "checking" | "failed"));
        let problem = match state {
            // Its own can also be too old for the files of some agents, and then those can't start.
            Some("failedForSome" | "refuses") => self.agent_problem,
            _ => self.problem.filter(|_| told),
        };
        let own_version = self.host.own_program.map(|label| label.0.open_code);
        let version = self.chosen_version.filter(|_| !self.host.only_own_program);
        let failed = |state| matches!(state, "failed" | "failedForSome");
        let can_retry = state.is_some_and(failed)
            || change.as_ref().is_some_and(|one| failed(one.state))
            // A host that refuses programs doesn't hear of it.
            || self.cant_start.is_some() && !self.host.only_own_program;
        OnHost {
            id: self.id,
            name: self.name,
            online,
            open_code: version.or(own_version),
            state,
            percent: self.percent.filter(|_| told).unwrap_or_default(),
            problem: problem.unwrap_or_default(),
            cant_start: self.cant_start.unwrap_or_default(),
            chosen: self.chosen,
            change,
            goes_back_to: self.goes_back_to,
            can_retry,
        }
    }
}

/// The states in the database.
fn known(state: &str) -> Option<&'static str> {
    let all = ["waiting", "fetching", "checking", "ready", "failed"];
    all.into_iter().find(|one| *one == state)
}

impl Programs {
    pub async fn overview(&self, is_online: impl Fn(Uuid) -> bool) -> sqlx::Result<Overview> {
        let own: Option<(String, Json<Label>)> =
            sqlx::query_as("SELECT encode(sha256, 'hex'), label FROM agent_programs WHERE own")
                .fetch_optional(&self.pool)
                .await?;
        let (program, own) = own.unzip();
        // First, so that a choice in between makes this one old.
        let mark = mark(&self.pool).await?;
        let rows: Vec<OnHostRow> = sqlx::query_as(
            "SELECT id, name, state, percent, problem, protocol, tells_programs, own_program,
                 only_own_program, coalesce(wanted_program = (
                     SELECT sha256 FROM agent_programs WHERE own), false) AS chosen,
                 (SELECT label->>'openCode' FROM agent_programs p WHERE p.sha256 = wanted_program)
                     AS chosen_version,
                 EXISTS (SELECT 1 FROM agents a JOIN host_targets t ON t.id = a.host_id
                     WHERE t.id = h.id AND (changing_since IS NOT NULL
                         OR a.wanted_program IS DISTINCT FROM t.program)) AS pending,
                 (SELECT program_problem FROM agents a JOIN host_targets t ON t.id = a.host_id
                     WHERE t.id = h.id AND failed_program = runs_then
                     ORDER BY program_problem LIMIT 1) AS agent_problem,
                 (SELECT cant_start FROM agents a WHERE a.host_id = h.id AND cant_start <> ''
                     ORDER BY cant_start LIMIT 1) AS cant_start,
                 (SELECT to_jsonb(c) FROM host_programs c
                     WHERE c.host_id = h.id AND c.sha256 = wanted_program) AS chosen_step,
                 (SELECT b.open_code FROM ways_back b WHERE b.id = h.id) AS goes_back_to
             FROM hosts h LEFT JOIN host_programs s ON s.host_id = h.id
                 AND s.sha256 = (SELECT sha256 FROM agent_programs WHERE own)
             ORDER BY name, id",
        )
        .fetch_all(&self.pool)
        .await?;
        let describe = |row: OnHostRow| {
            let online = is_online(row.id);
            row.describe(own.as_deref(), online)
        };
        Ok(Overview {
            hosts: rows.into_iter().map(describe).collect(),
            open_code: own.as_ref().map(|own| own.open_code.clone()),
            goes_back_to: own.map(|own| own.0.goes_back_to).unwrap_or_default(),
            program,
            mark,
        })
    }

    /// Has agents on these hosts run a program of this server, or on all that take one. `seen` is
    /// the mark of what the administrator saw, so that two of them can't undo each other's choice by
    /// accident. Returns the hosts that changed.
    pub async fn use_on(
        &self,
        by: &SignedIn,
        program: &str,
        hosts: Option<&[Uuid]>,
        seen: &str,
    ) -> sqlx::Result<Result<Vec<Uuid>, Denied>> {
        let mut change = self.pool.begin().await?;
        let ids = match locked(&mut change, hosts, seen).await? {
            Ok(ids) => ids,
            Err(denied) => return Ok(Err(denied)),
        };
        let found: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT sha256 FROM agent_programs WHERE encode(sha256, 'hex') = $1 AND tested
             FOR SHARE",
        )
        .bind(program)
        .fetch_optional(&mut *change)
        .await?;
        let Some(sha256) = found else {
            return Ok(Denied::unavailable(CHANGED));
        };
        let refusing: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM hosts WHERE id = ANY($1) AND only_own_program ORDER BY name",
        )
        .bind(&ids)
        .fetch_all(&mut *change)
        .await?;
        if hosts.is_some() && !refusing.is_empty() {
            return Ok(Err(Denied::Unavailable(format!(
                "These hosts take no programs from the server: {}.",
                refusing.join(", ")
            ))));
        }
        let changed: Vec<Chosen> = sqlx::query_as(
            "WITH before AS (
                 SELECT h.id, coalesce(label, own_program)->>'openCode' AS open_code,
                     -- One that never worked there is nothing to go back to.
                     wanted_program IS NULL OR EXISTS (SELECT 1 FROM host_programs s
                         WHERE s.host_id = h.id AND s.sha256 = wanted_program
                             AND state = 'ready') AS worked
                 FROM hosts h LEFT JOIN agent_programs p ON p.sha256 = wanted_program)
             UPDATE hosts h SET wanted_program = $2, goes_back = goes_back OR worked,
                 program_before = CASE WHEN worked THEN wanted_program ELSE program_before END
             FROM before, agent_programs p
             WHERE h.id = ANY($1) AND before.id = h.id AND p.sha256 = $2 AND NOT only_own_program
                 AND wanted_program IS DISTINCT FROM $2
             RETURNING h.id, h.name, before.open_code AS before, label->>'openCode' AS now",
        )
        .bind(&ids)
        .bind(sha256)
        .fetch_all(&mut *change)
        .await?;
        let ids = chosen(&mut change, by, changed, "To another agent program").await?;
        change.commit().await?;
        Ok(Ok(ids))
    }

    /// Has agents on these hosts run what they ran before the last choice, or on all that can go
    /// back. Otherwise like [`Self::use_on`].
    pub async fn go_back(
        &self,
        by: &SignedIn,
        hosts: Option<&[Uuid]>,
        seen: &str,
    ) -> sqlx::Result<Result<Vec<Uuid>, Denied>> {
        let mut change = self.pool.begin().await?;
        let ids = match locked(&mut change, hosts, seen).await? {
            Ok(ids) => ids,
            Err(denied) => return Ok(Err(denied)),
        };
        let changed: Vec<Chosen> = sqlx::query_as(
            "WITH back AS (
                 SELECT b.id, b.program, b.open_code, p.label->>'openCode' AS before
                 FROM ways_back b JOIN hosts USING (id)
                     JOIN agent_programs p ON p.sha256 = wanted_program)
             UPDATE hosts h SET wanted_program = back.program, goes_back = false,
                 program_before = NULL
             FROM back WHERE h.id = ANY($1) AND back.id = h.id
             RETURNING h.id, h.name, back.before, back.open_code AS now",
        )
        .bind(&ids)
        .fetch_all(&mut *change)
        .await?;
        if changed.is_empty() || hosts.is_some() && changed.len() < ids.len() {
            return Ok(Denied::unavailable(NO_WAY_BACK));
        }
        let ids = chosen(
            &mut change,
            by,
            changed,
            "Back to the agent program from before",
        )
        .await?;
        change.commit().await?;
        Ok(Ok(ids))
    }

    /// Has a host try everything again that failed there: its own check, and the daemons that went
    /// back to what they had. A host that is offline hears of it once it is back.
    pub async fn try_again(&self, by: &SignedIn, host: Uuid) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool.begin().await?;
        let name: Option<String> =
            sqlx::query_scalar("SELECT name FROM hosts WHERE id = $1 FOR UPDATE")
                .bind(host)
                .fetch_optional(&mut *change)
                .await?;
        let Some(name) = name else {
            return Ok(Err(Denied::Missing));
        };
        let checks = sqlx::query(
            "UPDATE host_programs SET asked = asked + 1, state = 'waiting', percent = 0,
                 problem = ''
             WHERE host_id = $1 AND state = 'failed'",
        )
        .bind(host)
        .execute(&mut *change)
        .await?;
        let daemons = forget_failures(&mut change, &[host]).await?;
        // Somebody else was faster.
        if checks.rows_affected() + daemons > 0 {
            Entry::new(Action::OpenCodeRetried)
                .by(&by.username)
                .about(&name)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(Ok(()))
    }
}

/// A host for which an administrator chose another program.
#[derive(sqlx::FromRow)]
struct Chosen {
    id: Uuid,
    name: String,
    before: Option<String>,
    now: Option<String>,
}

/// Locks these hosts, or all of them, unless something isn't any more as an administrator saw it.
async fn locked(
    change: &mut PgConnection,
    hosts: Option<&[Uuid]>,
    seen: &str,
) -> sqlx::Result<Result<Vec<Uuid>, Denied>> {
    // Everyone locks hosts in this order.
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM hosts WHERE $1::uuid[] IS NULL OR id = ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(hosts)
    .fetch_all(&mut *change)
    .await?;
    if hosts.is_some_and(|hosts| hosts.iter().any(|host| !ids.contains(host))) {
        return Ok(Err(Denied::Missing));
    }
    if mark(change).await? != seen {
        return Ok(Denied::unavailable(CHANGED));
    }
    Ok(Ok(ids))
}

/// Notes who chose this, and returns the hosts. `another` says it where the version of OpenCode stays
/// the same.
async fn chosen(
    change: &mut PgConnection,
    by: &SignedIn,
    changed: Vec<Chosen>,
    another: &str,
) -> sqlx::Result<Vec<Uuid>> {
    for one in &changed {
        let version = |version: &Option<String>| match version {
            Some(version) => version.clone(),
            None => "an unknown version".into(),
        };
        let (before, now) = (version(&one.before), version(&one.now));
        let detail = if one.now.is_some() && before == now {
            format!("{another}, with the same OpenCode {now}")
        } else {
            format!("From {before} to {now}")
        };
        Entry::new(Action::OpenCodeChosen)
            .by(&by.username)
            .about(&one.name)
            .detail(&detail)
            .record(&mut *change)
            .await?;
    }
    let ids: Vec<Uuid> = changed.into_iter().map(|one| one.id).collect();
    forget_failures(change, &ids).await?;
    Ok(ids)
}

/// Lets daemons change again to a program that didn't work for them. Workers need another number
/// for that. Returns how many there were.
async fn forget_failures(change: &mut PgConnection, hosts: &[Uuid]) -> sqlx::Result<u64> {
    let daemons = sqlx::query(
        "UPDATE agents SET program_asked = program_asked + 1, failed_program = NULL,
             program_problem = '', cant_start = ''
         WHERE host_id = ANY($1) AND (failed_program IS NOT NULL OR cant_start <> '')",
    )
    .bind(hosts)
    .execute(change)
    .await?;
    Ok(daemons.rows_affected())
}

/// Stands for what each host should run.
async fn mark(db: impl PgExecutor<'_>) -> sqlx::Result<String> {
    sqlx::query_scalar(
        "SELECT encode(sha256(convert_to(coalesce(string_agg(
             id || ' ' || coalesce(encode(wanted_program, 'hex'), ''), ',' ORDER BY id), ''),
             'UTF8')), 'hex')
         FROM hosts",
    )
    .fetch_one(db)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_labels_of_our_builds_count() {
        let source = "a".repeat(64);
        let label = |version: &str, source: &str| {
            format!(
                r#"{{"openCode":"{version}","protocol":44,"oldestWorker":42,"goesBackTo":[],"source":"{source}"}}"#
            )
        };
        let read = Label::read(&label("2.6.7", &source)).unwrap();
        assert_eq!((read.protocol, read.oldest_worker), (44, 42));
        let long = label("2.6.7", &source) + &" ".repeat(LONGEST_LABEL);
        for wrong in [
            label("", &source),
            label("<b>2</b>", &source),
            label(&"2".repeat(41), &source),
            label("2.6.7", "a"),
            label("2.6.7", &"\\u0000".repeat(64)),
            long,
            String::new(),
            "{}".into(),
        ] {
            assert_eq!(Label::read(&wrong), None, "{wrong}");
        }
    }
}
