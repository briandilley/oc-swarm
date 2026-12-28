//! Builds and checks a version that nobody tested with the swarm. What comes out reaches no host
//! by itself, and one that failed is never saved.

use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, types::Json};
use time::OffsetDateTime;
use tokio::time::sleep;
use uuid::Uuid;

use super::Versions;
use crate::{
    audit::{Action, Entry},
    builder::{Ended, NotStarted, Outcome, Part, PartIs, PartState, State},
    identity::SignedIn,
    packages::{Kind, Problem, Version},
    programs::{Program, forget_unused},
};

/// How long the builder may need after a try until it is there again.
const RESTARTS_WITHIN: Duration = Duration::from_secs(60);
const SAVE_AGAIN_AFTER: Duration = Duration::from_secs(5);
/// How often the database may refuse what came out. More of the same doesn't help.
const MOST_REFUSALS: u32 = 2;
const NOT_SAVED: &str = "The server couldn't save what came out. Its log says more.";

/// Why a version can't be tried, in words for people.
pub enum Refusal {
    /// They can enter another one.
    Mistake(String),
    /// Something is in the way.
    Conflict(String),
    Unreachable(String),
}

impl Refusal {
    fn of(version: &Version, problem: Problem) -> Self {
        match problem {
            Problem::Missing => {
                Self::Mistake(format!("There is no OpenCode {}.", version.number()))
            }
            Problem::Refused(why) => Self::Conflict(why),
            Problem::Unreachable(why) => Self::Unreachable(why),
        }
    }
}

impl From<NotStarted> for Refusal {
    fn from(why: NotStarted) -> Self {
        Self::Conflict(why.to_string())
    }
}

/// For administrators.
#[derive(Serialize)]
pub struct Tries {
    /// Whether anything can be built now.
    builder: State,
    /// Whether it isn't there only because the last try just ended. It starts again after each one.
    restarts: bool,
    running: Option<Running>,
    /// The last one that ended, unless the swarm was tested with something as new since.
    last: Option<Tried>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Running {
    id: Uuid,
    version: String,
    by: String,
    #[serde(with = "time::serde::rfc3339")]
    started_at: OffsetDateTime,
    parts: Vec<PartState>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Tried {
    version: String,
    state: String,
    parts: Value,
    problem: String,
    #[serde(with = "time::serde::rfc3339::option")]
    ended_at: Option<OffsetDateTime>,
    /// What to call it when choosing it for hosts. Missing if none may have it.
    program: Option<String>,
    /// Whether the swarm was updated since. Then it has to be built again before a host gets it.
    outdated: bool,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    version: String,
    state: String,
    parts: Value,
    problem: String,
    asked_by: String,
    started_at: OffsetDateTime,
    ended_at: Option<OffsetDateTime>,
    program: Option<String>,
    outdated: bool,
}

impl Versions {
    pub async fn tries(&self) -> sqlx::Result<Tries> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT DISTINCT ON (state = 'running') id, version, state, parts, problem, asked_by,
                 started_at, ended_at, encode(program, 'hex') AS program,
                 coalesce(built_beside IS DISTINCT FROM (
                     SELECT label->>'source' FROM agent_programs WHERE own), false)
                     AND program IS NOT NULL AS outdated
             FROM tried_versions LEFT JOIN agent_programs ON sha256 = program
             ORDER BY state = 'running', started_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        let builder = self.builder.state();
        let just_ended = OffsetDateTime::now_utc() - RESTARTS_WITHIN;
        let restarts = builder == State::Missing
            && rows
                .iter()
                .any(|row| row.ended_at.is_none_or(|at| at > just_ended));
        let (mut running, mut last) = (None, None);
        for row in rows {
            if row.state == "running" {
                let progress = self.builder.progress();
                let progress = progress.filter(|progress| progress.build == row.id);
                running = Some(Running {
                    id: row.id,
                    version: row.version,
                    by: row.asked_by,
                    started_at: row.started_at,
                    parts: progress.map(|progress| progress.parts).unwrap_or_default(),
                });
            } else if Version::parse(&row.version).is_some_and(|one| self.is_newer(&one)) {
                last = Some(Tried {
                    version: row.version,
                    state: row.state,
                    parts: row.parts,
                    problem: row.problem,
                    ended_at: row.ended_at,
                    program: row.program,
                    outdated: row.outdated,
                });
            }
        }
        Ok(Tries {
            builder,
            restarts,
            running,
            last,
        })
    }

    /// Begins to build and check a version. How that goes is in [`Self::tries`].
    pub async fn try_version(
        &self,
        by: &SignedIn,
        number: &str,
    ) -> sqlx::Result<Result<(), Refusal>> {
        let version = match self.can_try(number).await {
            Ok(version) => version,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let build = match self.builder.start(&version).await {
            Ok(build) => build,
            Err(why) => return Ok(Err(why.into())),
        };
        // If this fails, `build` is dropped, and that ends it.
        let mut change = self.pool.begin().await?;
        sqlx::query("INSERT INTO tried_versions (id, version, asked_by) VALUES ($1, $2, $3)")
            .bind(build.id)
            .bind(version.number())
            .bind(&by.username)
            .execute(&mut *change)
            .await?;
        Entry::new(Action::VersionTried)
            .by(&by.username)
            .about(&named(version.number()))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        let (pool, by) = (self.pool.clone(), by.username.clone());
        tokio::spawn(async move {
            let id = build.id;
            let mut ended = build.ended().await;
            let mut refusals = 0;
            // It took minutes, so a short problem with the database shouldn't lose it.
            while let Err(error) = save(&pool, id, &by, &ended).await {
                tracing::warn!(%error, "can't save how trying a version of OpenCode ended");
                refusals += u32::from(is_refusal(&error));
                // Nothing in this comes from the builder.
                if refusals >= MOST_REFUSALS {
                    let reason = NOT_SAVED.into();
                    ended.outcome = Outcome::Unfinished { reason };
                }
                sleep(SAVE_AGAIN_AFTER).await;
            }
        });
        Ok(Ok(()))
    }

    /// Only releases that are newer than ours, that npm signed, and that work with our Claude Code.
    async fn can_try(&self, number: &str) -> Result<Version, Refusal> {
        let tested = self.registry().tested().number();
        let version = Version::parse(number.trim())
            .filter(|version| version.kind() == Kind::Release)
            .ok_or_else(|| {
                Refusal::Mistake("Enter the number of a release, such as 2.7.0.".into())
            })?;
        if !self.is_newer(&version) {
            return Err(Refusal::Mistake(format!(
                "This swarm was tested with OpenCode {tested}. Enter a newer version."
            )));
        }
        let about = self.registry().start().about(&version).await;
        let about = about.map_err(|problem| Refusal::of(&version, problem))?;
        if !about.fits_claude {
            return Err(Refusal::Conflict(format!(
                "OpenCode {number} needs another Claude Code than this swarm has. It can only come \
                 with an update of the swarm."
            )));
        }
        Ok(version)
    }

    /// Ends a try. Returns whether it still ran.
    pub async fn stop_trying(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<bool> {
        if !self.builder.stop(id) {
            return Ok(false);
        }
        let version: Option<String> =
            sqlx::query_scalar("SELECT version FROM tried_versions WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        Entry::new(Action::VersionStopped)
            .by(&by.username)
            .about(&named(&version.unwrap_or_default()))
            .record(&self.pool)
            .await?;
        Ok(true)
    }
}

fn named(version: &str) -> String {
    format!("OpenCode {version}")
}

/// Those that a restart of the server ended.
pub async fn end_left(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tried_versions SET state = 'unfinished', ended_at = now(),
             problem = 'The server was restarted meanwhile.'
         WHERE state = 'running'",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Whether the database is there, but doesn't take this: for its contents, a constraint or its size.
fn is_refusal(error: &sqlx::Error) -> bool {
    let code = error.as_database_error().and_then(|error| error.code());
    code.is_some_and(|code| ["22", "23", "54"].iter().any(|kind| code.starts_with(kind)))
}

async fn save(pool: &PgPool, id: Uuid, by: &str, ended: &Ended) -> sqlx::Result<()> {
    let failed: Vec<Part> = ended
        .parts
        .iter()
        .filter(|one| one.state == PartIs::Failed)
        .map(|one| one.part)
        .collect();
    let plans: Vec<&str> = failed.iter().copied().filter_map(plan).collect();
    let (state, problem, detail, program) = match &ended.outcome {
        Outcome::Passed(program) => ("passed", "", "It passed the check".into(), Some(program)),
        Outcome::OnlyPlansFailed(program) => {
            let detail = format!("It passed, but not with these plans: {}", plans.join(", "));
            ("passed", "", detail, Some(program))
        }
        Outcome::Refused { reason } => {
            let detail = format!("It can't be used. {reason}");
            ("refused", reason.as_str(), detail, None)
        }
        Outcome::Unfinished { reason } => {
            let detail = format!("The check didn't end. {reason}");
            ("unfinished", reason.as_str(), detail, None)
        }
        // Whoever stopped it has an entry of their own.
        Outcome::Stopped => ("stopped", "", String::new(), None),
    };
    let mut change = pool.begin().await?;
    if let Some(program) = program {
        save_program(&mut change, program, &plans).await?;
    }
    sqlx::query(
        "UPDATE tried_versions SET state = $2, parts = $3, problem = $4, program = $5,
             ended_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(state)
    .bind(Json(&ended.parts))
    .bind(problem)
    .bind(program.map(|program| program.sha256.to_vec()))
    .execute(&mut *change)
    .await?;
    if !detail.is_empty() {
        Entry::new(Action::VersionChecked)
            .by(by)
            .about(&named(ended.version.number()))
            .detail(&detail)
            .record(&mut *change)
            .await?;
    }
    // The one that was tried before isn't needed any more, unless a host has it.
    forget_unused(&mut change).await?;
    change.commit().await
}

async fn save_program(
    change: &mut sqlx::PgConnection,
    program: &Program,
    plans: &[&str],
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO agent_programs (sha256, label, packed, size, own, tested, failing_plans,
             built_beside)
         VALUES ($1, $2, $3, $4, false, false, $5,
             (SELECT label->>'source' FROM agent_programs WHERE own))
         -- The same version gives the same program, and the last check counts.
         ON CONFLICT (sha256) DO UPDATE SET failing_plans = $5,
             built_beside = EXCLUDED.built_beside
         WHERE NOT agent_programs.tested",
    )
    .bind(program.sha256.to_vec())
    .bind(Json(&program.label))
    .bind(&program.packed)
    .bind(program.size)
    .bind(plans)
    .execute(change)
    .await?;
    Ok(())
}

/// Its name in the database.
fn plan(part: Part) -> Option<&'static str> {
    match part {
        Part::Claude => Some("claude"),
        Part::Chatgpt => Some("chatgpt"),
        _ => None,
    }
}
