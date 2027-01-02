//! What agents are told about where they work, before their first prompt. Administrators can change it for
//! everyone and for single machines. It's only ever text: approvals and what a sandbox may do never
//! depend on it.
//!
//! A session keeps what its agent was told. Otherwise its AI service would have to read the whole
//! conversation anew after each change, because this comes before it.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, types::Json};
use swarm_protocol::{ACCOUNTS, v1::Run};
use tokio::{
    sync::Notify,
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    commands::{Command, Event},
    hosts::{Backend, Hosts, Machine, NetworkKind, NetworkSettings, Saved, lock_host_of_machine},
    identity::SignedIn,
};
use facts::{Facts, Inside, Kind, LONGEST, PLACEHOLDERS};

mod facts;

pub use facts::network_now;

/// What everyone gets unless an administrator changed it.
const STANDARD: &str = include_str!("agent_text/standard.md");
const LOOK: &str = include_str!("agent_text/look.sh");
/// The first version of the protocol whose agent daemons take the text. Older ones would ignore it, and
/// people would read something that their agent never got.
pub const SINCE: u32 = 47;

/// A session waits for this, so it goes on without an answer.
const LONGEST_LOOK: Duration = Duration::from_secs(5);
const MOST_KEPT: usize = 4 * 1024;
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct AgentTexts(Arc<Inner>);

struct Inner {
    pool: PgPool,
    hosts: Hosts,
    /// The sessions whose text is being written.
    writing: Mutex<HashSet<Uuid>>,
}

/// The text of the swarm or of a machine, for administrators.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    text: String,
    /// Whether somebody wrote it for just this. If not, a machine has that of the swarm, and the swarm
    /// the standard one.
    own: bool,
    /// Whether another version of the swarm brought a new standard one since.
    standard_changed: bool,
    standard: &'static str,
    /// What a machine without its own has.
    swarm: String,
    longest: usize,
    placeholders: Vec<Placeholder>,
    /// Those with their own. Only for the text of the swarm.
    machines: Vec<OwnText>,
}

#[derive(serde::Serialize)]
struct Placeholder {
    name: &'static str,
    about: &'static str,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OwnText {
    id: Uuid,
    host_id: Uuid,
    name: String,
}

/// What an agent would get, or why this text can't be saved.
#[derive(serde::Serialize)]
pub struct Preview {
    told: String,
    problem: Option<String>,
}

/// What a session's agent was told, or why nothing.
#[derive(serde::Serialize)]
pub struct Told {
    told: Option<String>,
    why: Option<&'static str>,
}

/// A session whose agent is about to get its first prompt.
#[derive(Clone, Copy)]
pub struct New {
    pub session: Uuid,
    pub host: Uuid,
    pub sandbox: Uuid,
    pub owner: Uuid,
}

#[derive(sqlx::FromRow)]
struct Written {
    text: Option<String>,
    standard: Option<Vec<u8>>,
}

fn standard() -> &'static str {
    STANDARD.trim()
}

fn mark(text: &str) -> Vec<u8> {
    Sha256::digest(text.as_bytes()).to_vec()
}

impl Written {
    fn standard_changed(&self) -> bool {
        let saved = self.standard.as_ref();
        saved.is_some_and(|saved| *saved != mark(standard()))
    }

    fn describe(&self, otherwise: &str) -> String {
        match &self.text {
            Some(text) => describe(text),
            None => otherwise.into(),
        }
    }
}

fn describe(text: &str) -> String {
    format!("A text of its own with {} characters", text.chars().count())
}

/// As browsers send it, without what nobody sees.
fn tidy(text: &str) -> String {
    text.replace("\r\n", "\n").trim().into()
}

/// Why nobody can save this, in words to show whoever wrote it.
fn problem(text: &str, filled: &str) -> Option<String> {
    let unknown = facts::unknown(text);
    if let [first, ..] = unknown[..] {
        let all: Vec<_> = unknown.iter().map(|one| format!("{{{one}}}")).collect();
        return Some(format!(
            "The swarm doesn't know {}. Use a word from the list below, or write {{{{{first}}}}} to \
             keep the braces.",
            all.join(", ")
        ));
    }
    if text.is_empty() {
        return Some("Enter a text, or go back to the standard one.".into());
    }
    if text.contains('\0') {
        return Some("Leave control characters out of the text.".into());
    }
    let length = text.chars().count().max(filled.chars().count());
    (length > LONGEST).then(|| {
        format!(
            "This text is too long. It can have up to {LONGEST} characters, with everything filled in."
        )
    })
}

fn kind_of(backend: Option<&str>, offered: &[Backend]) -> Kind {
    let mut offered = offered.iter();
    match backend {
        Some(ACCOUNTS) => Kind::Direct,
        Some(name) if offered.any(|one| one.name == name && !one.containers) => {
            Kind::VirtualMachine
        }
        _ => Kind::Container,
    }
}

fn reaches_internet(network: Option<NetworkKind>, settings: &NetworkSettings) -> bool {
    network.or(settings.network) == Some(NetworkKind::Normal) || settings.public_internet
}

/// A machine that nobody has, for showing the text of the swarm.
fn example() -> Facts {
    let kind = Kind::Container;
    Facts {
        machine: "Workshop".into(),
        kind,
        cpu_millis: 2000,
        memory_mb: 4096,
        folder: "/workspace/0a1b2c3d".into(),
        personal: true,
        sleeps: true,
        internet: true,
        inside: Inside::example(kind),
    }
}

fn example_of(machine: &Machine) -> Facts {
    let settings = &machine.sandboxes;
    let kind = kind_of(settings.backend.as_deref(), &machine.host_backends);
    Facts {
        machine: machine.name.clone(),
        kind,
        cpu_millis: settings.cpu_millis,
        memory_mb: settings.memory_mb,
        internet: reaches_internet(None, &machine.network),
        inside: Inside::example(kind),
        ..example()
    }
}

impl AgentTexts {
    pub fn new(pool: PgPool, hosts: Hosts) -> Self {
        Self(Arc::new(Inner {
            pool,
            hosts,
            writing: Mutex::default(),
        }))
    }

    pub async fn show(&self) -> sqlx::Result<Shown> {
        let written = of_swarm(&mut *self.0.pool.acquire().await?).await?;
        let machines = sqlx::query_as(
            "SELECT id, host_id, name FROM machines WHERE agent_text IS NOT NULL ORDER BY lower(name)",
        )
        .fetch_all(&self.0.pool)
        .await?;
        Ok(shown(written, standard().into(), machines))
    }

    pub async fn show_of(&self, machine: Uuid) -> sqlx::Result<Option<Shown>> {
        let mut connection = self.0.pool.acquire().await?;
        let swarm = of_swarm(&mut connection).await?;
        let swarm = swarm.text.unwrap_or_else(|| standard().into());
        let written = of_machine(&mut connection, machine).await?;
        Ok(written.map(|written| shown(written, swarm, Vec::new())))
    }

    /// What an agent would be told, on this machine or an invented one.
    pub fn preview(&self, text: &str, machine: Option<&Machine>) -> Preview {
        let text = tidy(text);
        let told = facts::fill(&text, &machine.map_or_else(example, example_of));
        Preview {
            problem: problem(&text, &told),
            told,
        }
    }

    /// Without a text, the swarm goes back to the standard one.
    pub async fn set(&self, by: &SignedIn, text: Option<&str>) -> sqlx::Result<Saved> {
        let text = match self.checked(text, None) {
            Ok(text) => text.filter(|text| text != standard()),
            Err(problem) => return Ok(Saved::Refused(problem)),
        };
        let mut change = self.0.pool.begin().await?;
        sqlx::query("SELECT 1 FROM installation FOR UPDATE")
            .execute(&mut *change)
            .await?;
        let old = of_swarm(&mut change).await?;
        sqlx::query("UPDATE installation SET agent_text = $1, agent_text_standard = $2")
            .bind(&text)
            .bind(text.as_ref().map(|_| mark(standard())))
            .execute(&mut *change)
            .await?;
        if old.text != text {
            let new = text.as_deref().map(describe);
            let detail = format!(
                "{}. Was: {}",
                new.unwrap_or_else(|| "The standard text".into()),
                old.describe("The standard text")
            );
            Entry::new(Action::AgentTextChanged)
                .by(&by.username)
                .detail(&detail)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(Saved::Done)
    }

    /// Without a text, the machine uses that of the swarm again.
    pub async fn set_of(
        &self,
        by: &SignedIn,
        machine: &Machine,
        text: Option<&str>,
    ) -> sqlx::Result<Saved> {
        // It may well be the same as that of the swarm, and then stays when that changes.
        let text = match self.checked(text, Some(machine)) {
            Ok(text) => text,
            Err(problem) => return Ok(Saved::Refused(problem)),
        };
        let mut change = self.0.pool.begin().await?;
        lock_host_of_machine(&mut change, machine.id).await?;
        let Some(old) = of_machine(&mut change, machine.id).await? else {
            return Ok(Saved::Missing);
        };
        sqlx::query("UPDATE machines SET agent_text = $2, agent_text_standard = $3 WHERE id = $1")
            .bind(machine.id)
            .bind(&text)
            .bind(text.as_ref().map(|_| mark(standard())))
            .execute(&mut *change)
            .await?;
        if old.text != text {
            let new = text.as_deref().map(describe);
            let detail = format!(
                "{}. Was: {}",
                new.unwrap_or_else(|| "The text of the swarm".into()),
                old.describe("The text of the swarm")
            );
            Entry::new(Action::MachineTextChanged)
                .by(&by.username)
                .about(&machine.name)
                .detail(&detail)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(Saved::Done)
    }

    fn checked(
        &self,
        text: Option<&str>,
        machine: Option<&Machine>,
    ) -> Result<Option<String>, String> {
        let Some(text) = text else {
            return Ok(None);
        };
        match self.preview(text, machine).problem {
            Some(problem) => Err(problem),
            None => Ok(Some(tidy(text))),
        }
    }

    /// Writes what a new session's agent is told, in the background, and says so once it is saved. Its
    /// sandbox has to run.
    pub fn write(&self, new: New, more: Arc<Notify>) {
        if !self.writing().insert(new.session) {
            return;
        }
        let texts = self.clone();
        tokio::spawn(async move {
            if let Err(error) = texts.write_now(new).await {
                let session = new.session;
                tracing::warn!(%session, %error, "can't write what an agent is told");
                sleep(TRY_AGAIN_AFTER).await;
            }
            texts.writing().remove(&new.session);
            more.notify_one();
        });
    }

    async fn write_now(&self, new: New) -> sqlx::Result<()> {
        #[derive(sqlx::FromRow)]
        struct Row {
            machine_name: String,
            backend: String,
            cpu_millis: i32,
            memory_mb: i32,
            workspace: String,
            folder: Option<String>,
            personal: bool,
            sleeps: bool,
            has: Option<NetworkKind>,
            #[sqlx(flatten)]
            network: NetworkSettings,
            backends: Json<Vec<Backend>>,
            text: Option<String>,
        }
        let inside = self.look(new).await;
        let row: Option<Row> = sqlx::query_as(
            "SELECT machine_name, b.backend, b.cpu_millis, b.memory_mb, workspace, folder, personal,
                 personal OR b.owner_id IN (SELECT id FROM users WHERE bot) AS sleeps,
                 b.network AS has, m.network, public_internet, destinations, backends,
                 coalesce(m.agent_text, i.agent_text) AS text
             FROM sessions s JOIN sandboxes b ON b.id = sandbox_id
                 JOIN machines m ON m.id = b.machine_id JOIN hosts h ON h.id = host_id
                 CROSS JOIN installation i
             WHERE s.id = $1",
        )
        .bind(new.session)
        .fetch_optional(&self.0.pool)
        .await?;
        let Some(row) = row else {
            return Ok(());
        };
        let facts = Facts {
            machine: row.machine_name,
            kind: kind_of(Some(&row.backend), &row.backends),
            cpu_millis: row.cpu_millis,
            memory_mb: row.memory_mb,
            folder: match row.folder {
                Some(folder) => format!("{}/{folder}", row.workspace),
                None => row.workspace,
            },
            personal: row.personal,
            sleeps: row.sleeps,
            internet: reaches_internet(row.has, &row.network),
            inside,
        };
        let told = facts::fill(row.text.as_deref().unwrap_or(standard()), &facts);
        sqlx::query(
            "UPDATE sessions SET told = $2, told_internet = $3 WHERE id = $1 AND told IS NULL",
        )
        .bind(new.session)
        .bind(told)
        .bind(facts.internet)
        .execute(&self.0.pool)
        .await?;
        Ok(())
    }

    /// Asks the sandbox itself. What it doesn't say in time isn't mentioned.
    async fn look(&self, new: New) -> Inside {
        let run = Run {
            command: ["sh", "-c", LOOK].map(String::from).into(),
            ..Default::default()
        };
        let mut said = Vec::new();
        let look = async {
            let started = self.0.hosts.run(new.host, new.sandbox, new.owner, run);
            if let Ok(command) = started.await {
                read(command, &mut said).await;
            }
        };
        let _ = timeout(LONGEST_LOOK, look).await;
        Inside::parse(&String::from_utf8_lossy(&said))
    }

    fn writing(&self) -> MutexGuard<'_, HashSet<Uuid>> {
        self.0
            .writing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// What the agent of one of the person's own sessions was told.
    pub async fn told(&self, by: &SignedIn, session: Uuid) -> sqlx::Result<Option<Told>> {
        let found: Option<(Option<String>, bool)> = sqlx::query_as(
            "SELECT told, EXISTS (SELECT 1 FROM session_entries
                 WHERE session_id = s.id AND source IS NOT NULL)
             FROM sessions s WHERE id = $1 AND owner_id = $2",
        )
        .bind(session)
        .bind(by.user_id)
        .fetch_optional(&self.0.pool)
        .await?;
        Ok(found.map(|(told, began)| Told {
            why: match (&told, began) {
                (Some(_), _) => None,
                (None, true) => Some(
                    "The server has nothing about what this agent was told. Either its session is \
                     from before agents were told something, its host needed an update then, or the \
                     server was restored from a backup since.",
                ),
                (None, false) => Some("This agent hasn't started yet."),
            },
            told,
        }))
    }
}

async fn read(mut command: Command, said: &mut Vec<u8>) {
    loop {
        match command.next().await {
            Event::Stdout(bytes) if said.len() + bytes.len() <= MOST_KEPT => said.extend(bytes),
            Event::Stderr(_) => {}
            _ => return,
        }
    }
}

fn shown(written: Written, swarm: String, machines: Vec<OwnText>) -> Shown {
    let placeholders = PLACEHOLDERS.into_iter();
    Shown {
        own: written.text.is_some(),
        standard_changed: written.standard_changed(),
        text: written.text.unwrap_or_else(|| swarm.clone()),
        standard: standard(),
        swarm,
        longest: LONGEST,
        placeholders: placeholders
            .map(|(name, about)| Placeholder { name, about })
            .collect(),
        machines,
    }
}

async fn of_swarm(from: &mut PgConnection) -> sqlx::Result<Written> {
    sqlx::query_as("SELECT agent_text AS text, agent_text_standard AS standard FROM installation")
        .fetch_one(from)
        .await
}

async fn of_machine(from: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Written>> {
    sqlx::query_as(
        "SELECT agent_text AS text, agent_text_standard AS standard FROM machines WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(from)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mistake_is_named_before_anyone_saves_it() {
        let why = |text: &str| problem(text, &facts::fill(text, &example()));
        assert_eq!(why(standard()), None);
        let said = why("On {machin} in {foldr}").unwrap();
        assert!(
            said.starts_with("The swarm doesn't know {machin}, {foldr}. Use a word"),
            "{said}"
        );
        assert!(said.contains("write {{machin}} to keep"), "{said}");
        assert!(why("").unwrap().starts_with("Enter a text"));
        assert!(why("a\0b").unwrap().contains("control characters"));
        assert_eq!(why(&"é".repeat(LONGEST)), None);
        assert!(why(&"é".repeat(LONGEST + 1)).unwrap().contains("too long"));
        // It would be, once it's filled in.
        assert!(why(&"{running}".repeat(60)).unwrap().contains("too long"));
    }

    #[test]
    fn a_new_standard_text_shows_next_to_a_changed_one() {
        let written = |standard: Option<Vec<u8>>| Written {
            text: standard.as_ref().map(|_| "Own".into()),
            standard,
        };
        assert!(!written(None).standard_changed());
        assert!(!written(Some(mark(standard()))).standard_changed());
        assert!(written(Some(mark("An earlier one"))).standard_changed());
    }
}
