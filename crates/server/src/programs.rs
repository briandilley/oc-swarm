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
use sqlx::{PgExecutor, PgPool, types::Json};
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

use crate::{backup::closed_for, hosts::lock_host};

/// The first version of the protocol whose workers can fetch programs.
pub const PROGRAMS_SINCE: u32 = 44;
/// Unpacked. A worker takes no larger one either.
const LARGEST: u64 = 64 * 1024 * 1024;
const LARGEST_PACKED: u64 = 32 * 1024 * 1024;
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
}

impl Label {
    /// Returns nothing for what no build of ours says. Hosts can say anything.
    fn read(text: &str) -> Option<Self> {
        if text.len() > LONGEST_LABEL {
            return None;
        }
        let label: Self = serde_json::from_str(text).ok()?;
        let is_version = |one: char| one.is_ascii_alphanumeric() || ".-+".contains(one);
        let fits = (1..=40).contains(&label.open_code.len())
            && label.open_code.chars().all(is_version)
            && label.source.len() == 64
            && label.source.chars().all(|one| one.is_ascii_hexdigit());
        fits.then_some(label)
    }
}

/// One that came with this server.
struct Own {
    sha256: [u8; 32],
    label: Box<RawValue>,
    packed: Vec<u8>,
    size: i64,
}

impl Own {
    fn read(file: &Path) -> anyhow::Result<Self> {
        let mut packed = Vec::new();
        let mut file = File::open(file)?.take(LARGEST_PACKED + 1);
        file.read_to_end(&mut packed)?;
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
/// they have.
pub async fn save_own(pool: &PgPool, file: Option<&Path>) -> anyhow::Result<()> {
    let own = match file.map(Path::to_owned) {
        None => None,
        Some(file) => match spawn_blocking(move || Own::read(&file)).await? {
            Ok(own) => Some(own),
            Err(error) => {
                let error = format!("{error:#}");
                tracing::error!(error, "can't read the agent daemon in SWARM_AGENT_PROGRAM");
                None
            }
        },
    };
    let mut change = pool.begin().await?;
    sqlx::query("UPDATE agent_programs SET own = false WHERE own AND sha256 IS DISTINCT FROM $1")
        .bind(own.as_ref().map(|own| own.sha256.to_vec()))
        .execute(&mut *change)
        .await?;
    if let Some(own) = own {
        sqlx::query(
            "INSERT INTO agent_programs (sha256, label, packed, size, own)
             VALUES ($1, $2, $3, $4, true)
             ON CONFLICT (sha256) DO UPDATE SET own = true, own_since =
                 CASE WHEN agent_programs.own THEN agent_programs.own_since ELSE now() END",
        )
        .bind(own.sha256.to_vec())
        .bind(Json(own.label))
        .bind(own.packed)
        .bind(own.size)
        .execute(&mut *change)
        .await?;
    }
    sqlx::query(
        "DELETE FROM agent_programs p WHERE NOT own
             AND NOT EXISTS (SELECT 1 FROM agents WHERE program = p.sha256)
             AND sha256 <> (SELECT sha256 FROM agent_programs WHERE NOT own
                 ORDER BY own_since DESC LIMIT 1)",
    )
    .execute(&mut *change)
    .await?;
    change.commit().await?;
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

/// This server's own program, and what one host needs to know about it.
#[derive(sqlx::FromRow)]
struct Offer {
    sha256: Vec<u8>,
    size: i64,
    packed_size: i32,
    asked: i64,
    label: Json<Label>,
    #[sqlx(flatten)]
    host: Takes,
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
            "UPDATE hosts SET tells_programs = true, own_program = $2, only_own_program = $3
             WHERE id = $1 AND (tells_programs, own_program, only_own_program)
                 IS DISTINCT FROM (true, $2, $3)",
        )
        .bind(host)
        .bind(own)
        .bind(told.only_own)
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
        let offer: Option<Offer> = sqlx::query_as(
            "SELECT p.sha256, size, octet_length(packed) AS packed_size, label,
                 coalesce(asked, 0) AS asked, protocol, tells_programs, own_program, only_own_program
             FROM hosts h CROSS JOIN agent_programs p
                 LEFT JOIN host_programs s ON s.host_id = h.id AND s.sha256 = p.sha256
             WHERE h.id = $1 AND own",
        )
        .bind(host)
        .fetch_optional(&self.pool)
        .await?;
        let Some(offer) = offer else { return Ok(None) };
        let Offer { host, label, .. } = &offer;
        // It says what it has right after it connects, so this doesn't take long.
        let can_take = host.tells_programs && !host.only_own_program;
        if !can_take || host.is_too_old(label) != Some(false) {
            return Ok(None);
        }
        let programs = match host.has(label) {
            true => Vec::new(),
            false => vec![AgentProgram {
                sha256: offer.sha256,
                size: offer.size.unsigned_abs(),
                packed_size: offer.packed_size.unsigned_abs().into(),
                asked: offer.asked,
            }],
        };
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
    hosts: Vec<OnHost>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnHost {
    id: Uuid,
    name: String,
    online: bool,
    /// What came with its worker, and what its agents run until they are updated. Missing if it
    /// doesn't say.
    open_code: Option<String>,
    /// Missing if this server has no program, or if the host hasn't said anything yet.
    state: Option<&'static str>,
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
    #[sqlx(flatten)]
    host: Takes,
}

impl OnHostRow {
    fn describe(self, own: Option<&Label>, online: bool) -> OnHost {
        let state = own.and_then(|own| match self.state.as_deref() {
            _ if self.host.only_own_program => Some("refuses"),
            _ if self.host.is_too_old(own) == Some(true) => Some("tooOld"),
            _ if !self.host.tells_programs => None,
            _ if self.host.has(own) => Some("current"),
            Some("fetching") => Some("fetching"),
            Some("checking") => Some("checking"),
            Some("ready") => Some("ready"),
            Some("failed") => Some("failed"),
            _ => Some("waiting"),
        });
        // Those of others are from before something changed.
        let told = matches!(state, Some("waiting" | "fetching" | "checking" | "failed"));
        OnHost {
            id: self.id,
            name: self.name,
            online,
            open_code: self.host.own_program.map(|label| label.0.open_code),
            state,
            percent: self.percent.filter(|_| told).unwrap_or_default(),
            problem: self.problem.filter(|_| told).unwrap_or_default(),
        }
    }
}

impl Programs {
    pub async fn overview(&self, is_online: impl Fn(Uuid) -> bool) -> sqlx::Result<Overview> {
        let own: Option<Json<Label>> =
            sqlx::query_scalar("SELECT label FROM agent_programs WHERE own")
                .fetch_optional(&self.pool)
                .await?;
        let rows: Vec<OnHostRow> = sqlx::query_as(
            "SELECT id, name, state, percent, problem, protocol, tells_programs, own_program,
                 only_own_program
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
        })
    }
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
