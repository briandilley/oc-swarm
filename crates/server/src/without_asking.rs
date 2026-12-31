//! Whether the agent of a session asks before it runs something. Its owner decides that, after they
//! have read what it means. They read each part of that once, and not for each session. See `unasked.rs`
//! for what the server does then.

use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use swarm_protocol::ACCOUNTS;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    access::Access,
    audit::{Action, Entry},
    history::add_entry,
    hosts::{Hosts, Machine, NetworkKind, lock_machine},
    identity::SignedIn,
    live::{Live, Update},
    long_work,
    sandboxes::Denied,
};

pub const TURNED_OFF: &str = "An administrator turned off working without asking on this machine.";
pub const UNREAD: &str = "You haven't read yet what working without asking means on this machine.";

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Part {
    General,
    /// For sandboxes with the normal network.
    Network,
    /// For those directly on a host.
    Direct,
}

impl Part {
    /// As the database has it.
    fn key(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Network => "network",
            Self::Direct => "direct",
        }
    }
}

/// What someone reads before they turn this on.
#[derive(Clone, Copy, Serialize)]
pub struct Warning {
    part: Part,
    /// Raise it when the text says something else than before. Then everyone reads it once more. That
    /// changes nothing for sessions that already work like this.
    version: i32,
    text: &'static str,
}

const WARNINGS: [Warning; 3] = [
    Warning {
        part: Part::General,
        version: 1,
        text: "It then runs any command in its sandbox by itself, also those of its subagents. It can use \
            everything that the sandbox reaches, change or delete all files there, also those of your other \
            sessions in it, and push with your GitHub account if that is connected. It still asks before it \
            uses tools that you share from your devices.",
    },
    Warning {
        part: Part::Network,
        version: 1,
        text: "This machine uses the normal network, so the agent also reaches your home or office network.",
    },
    Warning {
        part: Part::Direct,
        version: 1,
        text: "This sandbox is directly on the computer. Less separates the agent from the rest of it.",
    },
];

/// One that someone has read, as their browser or device says.
#[derive(Deserialize)]
pub struct Read {
    part: Part,
    version: i32,
}

/// Who or what decides whether an agent asks.
#[derive(Clone, Copy)]
pub enum By {
    /// The owner of its session, in this browser or on this device.
    Owner(Uuid),
    /// They want that for all their new sessions.
    AsUsual,
    /// They want that for all sessions of their bot.
    OwnerOfBot,
    /// They approved it with the plan that it belongs to.
    Plan,
    Swarm(Because),
}

/// Why an agent asks, although its owner didn't choose that.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Because {
    /// Turned it off for its machine.
    Administrator,
    /// The owner hasn't read what it means there.
    Unread,
}

impl Because {
    pub fn explain(self) -> &'static str {
        match self {
            Self::Administrator => TURNED_OFF,
            Self::Unread => UNREAD,
        }
    }
}

/// Where the agent of a session works, as far as it matters here.
#[derive(Clone, Copy, Default, sqlx::FromRow)]
pub struct Place {
    /// Whether its machine lets agents work like this.
    pub allowed: bool,
    /// Whether it has the normal network, or may have it.
    normal: bool,
    /// Whether that is directly on a host.
    direct: bool,
}

/// How a new session begins.
pub enum How {
    /// As its owner wants it for all new ones.
    AsUsual,
    AsksFirst,
    /// They chose that for this one, and have just read these.
    WithoutAsking(Vec<Read>),
    /// As they approved it for this task.
    InPlan(Uuid),
    /// As the owner of a bot chose it for all that it does. Its page says what that means.
    OfBot,
}

/// How someone wants their new sessions to work, and what they have read about that.
pub struct Wants {
    pub without_asking: bool,
    read: Vec<(Part, i32)>,
}

impl Wants {
    /// What they still have to read before their agents can work like this in such a place.
    fn unread(&self, place: Place) -> Vec<Warning> {
        let knows = |one: &Warning| {
            let mut read = self.read.iter();
            read.any(|(part, version)| *part == one.part && *version >= one.version)
        };
        place.warnings().filter(|one| !knows(one)).collect()
    }

    /// Why a new session can't work like this in such a place.
    pub fn why_not(&self, place: Place) -> Option<Because> {
        if !place.allowed {
            return Some(Because::Administrator);
        }
        (!self.unread(place).is_empty()).then_some(Because::Unread)
    }
}

async fn wants(change: &mut PgConnection, user: Uuid) -> sqlx::Result<Wants> {
    let without_asking = sqlx::query_scalar("SELECT without_asking FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(&mut *change)
        .await?;
    let read = sqlx::query_as("SELECT part, version FROM read_warnings WHERE user_id = $1")
        .bind(user)
        .fetch_all(change)
        .await?;
    Ok(Wants {
        without_asking,
        read,
    })
}

impl Access {
    pub async fn wants(&self, user: Uuid) -> sqlx::Result<Wants> {
        wants(&mut *self.pool.acquire().await?, user).await
    }

    /// Whether someone's new sessions work without asking, and what they still have to read about that for
    /// the machines that they can use now.
    pub async fn new_sessions(&self, user: Uuid) -> sqlx::Result<(bool, Vec<Warning>)> {
        let wants = self.wants(user).await?;
        let unread = wants.unread(self.everywhere(user).await?);
        Ok((wants.without_asking, unread))
    }

    /// Changes how someone's new sessions work, and none that they have. Changes nothing if they still
    /// have to read something, and returns that.
    pub async fn change_new_sessions(
        &self,
        by: &SignedIn,
        on: bool,
        read: &[Read],
    ) -> sqlx::Result<Vec<Warning>> {
        let everywhere = self.everywhere(by.user_id).await?;
        let mut change = self.pool.begin().await?;
        // New sessions wait for this.
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        remember(&mut change, by.user_id, read).await?;
        let wants = wants(&mut change, by.user_id).await?;
        let unread = wants.unread(everywhere);
        if on && !unread.is_empty() {
            change.commit().await?;
            return Ok(unread);
        }
        if wants.without_asking != on {
            sqlx::query("UPDATE users SET without_asking = $2 WHERE id = $1")
                .bind(by.user_id)
                .bind(on)
                .execute(&mut *change)
                .await?;
            let action = match on {
                true => Action::NewSessionsRun,
                false => Action::NewSessionsAsk,
            };
            let entry = Entry::new(action).by(&by.username);
            entry.record(&mut *change).await?;
        }
        change.commit().await?;
        Ok(Vec::new())
    }

    /// All machines that someone can use, as one place.
    async fn everywhere(&self, user: Uuid) -> sqlx::Result<Place> {
        let machines = self.machines(user).await?;
        let places = machines.iter().map(Place::on);
        Ok(places.fold(Place::default(), |all, one| Place {
            allowed: all.allowed || one.allowed,
            normal: all.normal || one.normal,
            direct: all.direct || one.direct,
        }))
    }
}

/// Decides how a session begins that this change adds. If its owner chose that it works without asking, and
/// it can't, this says why, and the session must not start. Otherwise it asks first then, and says why.
/// Comes after `people::lock_owner`.
pub async fn begin(
    change: &mut PgConnection,
    by: &SignedIn,
    session: Uuid,
    how: &How,
) -> sqlx::Result<Result<(), Denied>> {
    let who = match how {
        How::AsksFirst => return Ok(Ok(())),
        How::InPlan(task) => return Ok(Ok(begin_in_plan(change, session, *task).await?)),
        How::OfBot => return Ok(Ok(begin_of_bot(change, session).await?)),
        How::AsUsual => By::AsUsual,
        How::WithoutAsking(read) => {
            remember(change, by.user_id, read).await?;
            By::Owner(by.id)
        }
    };
    let chosen = matches!(how, How::WithoutAsking(_));
    let wants = wants(change, by.user_id).await?;
    if !chosen && !wants.without_asking {
        return Ok(Ok(()));
    }
    let place = Place::of(change, session).await?;
    match wants.why_not(place) {
        None => {
            // Nobody has this one open yet, so there is nobody to tell.
            set(change, session, true, who).await?;
        }
        Some(Because::Administrator) if chosen => return Ok(Denied::unavailable(TURNED_OFF)),
        Some(Because::Unread) if chosen => return Ok(Err(Denied::Unread(wants.unread(place)))),
        Some(because) => asks(change, session, because).await?,
    }
    Ok(Ok(()))
}

/// The machine may have changed since its owner approved the plan. Then the agent asks first, because they
/// aren't here to decide anything else.
async fn begin_in_plan(change: &mut PgConnection, session: Uuid, task: Uuid) -> sqlx::Result<()> {
    let chosen: bool = sqlx::query_scalar(
        "UPDATE sessions s SET read_parts = t.read_parts FROM delegation_tasks t
         WHERE s.id = $1 AND t.id = $2 RETURNING t.without_asking",
    )
    .bind(session)
    .bind(task)
    .fetch_one(&mut *change)
    .await?;
    if chosen {
        begin_if_possible(change, session, By::Plan).await?;
    }
    Ok(())
}

async fn begin_of_bot(change: &mut PgConnection, session: Uuid) -> sqlx::Result<()> {
    if let Some(true) = of_bot(change, session).await? {
        begin_if_possible(change, session, By::OwnerOfBot).await?;
    }
    Ok(())
}

async fn begin_if_possible(change: &mut PgConnection, session: Uuid, by: By) -> sqlx::Result<()> {
    match why_not(change, session).await? {
        None => {
            set(change, session, true, by).await?;
        }
        Some(because) => asks(change, session, because).await?,
    }
    Ok(())
}

/// Whether the owner of a bot wants that its agents work without asking. Nothing if a session isn't of a bot.
async fn of_bot(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar(
        // Bots only work where nothing else has to be read, and otherwise they ask.
        "UPDATE sessions s SET read_parts = '{general}' FROM bots b
         WHERE s.id = $1 AND b.id = s.owner_id RETURNING commands = 'never'",
    )
    .bind(session)
    .fetch_optional(change)
    .await
}

/// Has a session of a bot that is locked work as its owner and administrators want it by now.
pub async fn follow_bot(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Option<Update>> {
    let Some(wants) = of_bot(change, session).await? else {
        return Ok(None);
    };
    if !wants {
        return set(change, session, false, By::OwnerOfBot).await;
    }
    match why_not(change, session).await? {
        None => set(change, session, true, By::OwnerOfBot).await,
        Some(because) => set(change, session, false, By::Swarm(because)).await,
    }
}

/// Says why a new session asks first, although its owner chose something else.
async fn asks(change: &mut PgConnection, session: Uuid, because: Because) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET asks_because = $2 WHERE id = $1")
        .bind(session)
        .bind(because)
        .execute(change)
        .await?;
    Ok(())
}

/// What someone can choose for an agent of a plan that they are about to approve. They read all of it in
/// each plan, because that is what they approve.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    /// Whether they want it like that for their new sessions, so that the plan begins with it.
    usual: bool,
    /// What it means there, in short and in full.
    means: String,
    warnings: Vec<Warning>,
    /// Why they can't choose it, if so.
    impossible: Option<&'static str>,
}

pub async fn offer(
    change: &mut PgConnection,
    user: Uuid,
    machine: Option<Uuid>,
    sandbox: Option<Uuid>,
) -> sqlx::Result<Offer> {
    let found = Place::before(change, machine, sandbox).await?;
    // Without a machine, the plan says that it's gone.
    let turned_off = found.is_some_and(|place| !place.allowed);
    let place = found.unwrap_or_default();
    let wants = wants(change, user).await?;
    Ok(Offer {
        usual: wants.without_asking && wants.why_not(place).is_none(),
        means: place.in_short(),
        warnings: place.warnings().collect(),
        impossible: turned_off.then_some(TURNED_OFF),
    })
}

/// Has an agent of a plan work without asking that is approved in this change. `read` is what its owner
/// read in the plan. Returns why that isn't possible, if so.
pub async fn approve(
    change: &mut PgConnection,
    task: Uuid,
    machine: Option<Uuid>,
    sandbox: Option<Uuid>,
    read: &[Read],
) -> sqlx::Result<Option<&'static str>> {
    let place = Place::before(change, machine, sandbox).await?;
    let place = place.unwrap_or_default();
    if !place.allowed {
        return Ok(Some(TURNED_OFF));
    }
    let is_new = |one: &Warning| {
        let mut read = read.iter();
        !read.any(|read| read.part == one.part && read.version == one.version)
    };
    if place.warnings().any(|one| is_new(&one)) {
        return Ok(Some(
            "What working without asking means there has changed. Read the plan again, then approve it.",
        ));
    }
    let parts: Vec<&str> = place.warnings().map(|one| one.part.key()).collect();
    sqlx::query("UPDATE delegation_tasks SET without_asking = true, read_parts = $2 WHERE id = $1")
        .bind(task)
        .bind(parts)
        .execute(change)
        .await?;
    Ok(None)
}

impl Place {
    /// Where a new sandbox on this machine would be.
    pub fn on(machine: &Machine) -> Self {
        let direct = machine.sandboxes.is_direct();
        Self {
            allowed: machine.may_work_without_asking,
            normal: direct || machine.network.network != Some(NetworkKind::Proxy),
            direct,
        }
    }

    pub async fn of(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Self> {
        // A sandbox keeps its network until it starts again, so either may count.
        let place = sqlx::query_as(
            "SELECT coalesce(m.may_work_without_asking, false) AS allowed,
                 coalesce(b.backend = $2, false) AS direct,
                 b.id IS NOT NULL AND (b.network_unknown OR b.backend = $2
                     OR coalesce(b.network, m.network) IS NULL
                     OR b.network IS NOT DISTINCT FROM 'normal'
                     OR m.network IS NOT DISTINCT FROM 'normal') AS normal
             FROM sessions s LEFT JOIN sandboxes b ON b.id = s.sandbox_id
                 LEFT JOIN machines m ON m.id = b.machine_id
             WHERE s.id = $1",
        )
        .bind(session)
        .bind(ACCOUNTS)
        .fetch_optional(change)
        .await?;
        Ok(place.unwrap_or_default())
    }

    /// Where a session will be that hasn't started. Without a sandbox, it gets a new one there.
    async fn before(
        change: &mut PgConnection,
        machine: Option<Uuid>,
        sandbox: Option<Uuid>,
    ) -> sqlx::Result<Option<Self>> {
        sqlx::query_as(
            "SELECT may_work_without_asking AS allowed,
                 coalesce(b.backend, m.backend) IS NOT DISTINCT FROM $3 AS direct,
                 coalesce(b.backend, m.backend) IS NOT DISTINCT FROM $3
                     OR coalesce(b.network_unknown, false) OR m.network IS DISTINCT FROM 'proxy'
                     OR coalesce(b.network, 'proxy') <> 'proxy' AS normal
             FROM machines m LEFT JOIN sandboxes b ON b.id = $2 AND b.machine_id = m.id
             WHERE m.id = $1",
        )
        .bind(machine)
        .bind(sandbox)
        .bind(ACCOUNTS)
        .fetch_optional(change)
        .await
    }

    fn warnings(self) -> impl Iterator<Item = Warning> {
        WARNINGS.into_iter().filter(move |one| self.has(one.part))
    }

    fn has(self, part: Part) -> bool {
        match part {
            Part::General => true,
            Part::Network => self.normal,
            Part::Direct => self.direct,
        }
    }

    /// The same in one line, for everyone who has read all of it before.
    pub fn in_short(self) -> String {
        let network = match self.normal {
            true => ", and reaches your home network",
            false => "",
        };
        let direct = match self.direct {
            true => ". Little separates it from the computer of this machine",
            false => "",
        };
        format!("It runs every command by itself{network}{direct}")
    }
}

/// Remembers what someone has read. Older versions of a text don't count. Comes after
/// `people::lock_owner`.
pub async fn remember(change: &mut PgConnection, user: Uuid, read: &[Read]) -> sqlx::Result<()> {
    let is_read = |one: &&Warning| {
        let mut read = read.iter();
        read.any(|read| read.part == one.part && read.version == one.version)
    };
    for warning in WARNINGS.iter().filter(is_read) {
        sqlx::query(
            "INSERT INTO read_warnings AS r (user_id, part, version) VALUES ($1, $2, $3)
             ON CONFLICT (user_id, part) DO UPDATE SET version = greatest(r.version, $3)",
        )
        .bind(user)
        .bind(warning.part)
        .bind(warning.version)
        .execute(&mut *change)
        .await?;
    }
    Ok(())
}

/// What someone still has to read before their agents can work like this in such a place.
pub async fn unread(
    change: &mut PgConnection,
    user: Uuid,
    place: Place,
) -> sqlx::Result<Vec<Warning>> {
    Ok(wants(change, user).await?.unread(place))
}

/// Why an agent can't go on without asking, although its owner chose that. The machine may have changed
/// since. A new version of a text doesn't count, because only new sessions need that.
async fn why_not(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Option<Because>> {
    let place = Place::of(change, session).await?;
    if !place.allowed {
        return Ok(Some(Because::Administrator));
    }
    let read: Vec<Part> = sqlx::query_scalar(
        "SELECT part FROM read_warnings
         WHERE user_id = (SELECT owner_id FROM sessions WHERE id = $1)
         UNION SELECT unnest(read_parts) FROM sessions WHERE id = $1",
    )
    .bind(session)
    .fetch_all(change)
    .await?;
    let is_new = |one: &Warning| place.has(one.part) && !read.contains(&one.part);
    Ok(WARNINGS.iter().any(is_new).then_some(Because::Unread))
}

/// Has the agent of a session that is locked ask again if it has to. Returns whether it goes on without
/// that.
pub async fn check(
    change: &mut PgConnection,
    session: Uuid,
) -> sqlx::Result<(bool, Option<Update>)> {
    let on: bool = sqlx::query_scalar("SELECT without_asking FROM sessions WHERE id = $1")
        .bind(session)
        .fetch_one(&mut *change)
        .await?;
    if !on {
        return Ok((false, None));
    }
    let Some(because) = why_not(change, session).await? else {
        return Ok((true, None));
    };
    let added = set(change, session, false, By::Swarm(because)).await?;
    Ok((false, added))
}

/// The same for all sessions on a machine that was changed in this transaction, which has locked it. Show
/// what this returns on open pages afterward.
pub async fn check_all_on(
    change: &mut PgConnection,
    machine: Uuid,
) -> sqlx::Result<Vec<(Uuid, Update)>> {
    let sessions: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sessions WHERE machine_id = $1 AND without_asking ORDER BY id FOR UPDATE",
    )
    .bind(machine)
    .fetch_all(&mut *change)
    .await?;
    let mut all = Vec::new();
    for session in sessions {
        let (_, added) = check(change, session).await?;
        all.extend(added.map(|added| (session, added)));
    }
    Ok(all)
}

/// Keeps a machine as it is until the end of the change. Comes before its sessions are locked, as when an
/// administrator changes it.
pub async fn hold_machine(change: &mut PgConnection, machine: Option<Uuid>) -> sqlx::Result<()> {
    sqlx::query("SELECT 1 FROM machines WHERE id = $1 FOR SHARE")
        .bind(machine)
        .execute(change)
        .await?;
    Ok(())
}

impl Hosts {
    /// Lets people choose that their agents work without asking there, or has all of them ask again.
    /// Turning it on once more starts nothing by itself, except for bots. Their owners chose that for all threads.
    pub async fn let_work_without_asking(
        &self,
        by: &SignedIn,
        machine: Uuid,
        on: bool,
        live: &Live,
    ) -> sqlx::Result<()> {
        let mut change = self.pool().begin().await?;
        let found = lock_machine(&mut change, machine).await?;
        let Some(found) = found.filter(|found| found.may_work_without_asking != on) else {
            return Ok(());
        };
        sqlx::query("UPDATE machines SET may_work_without_asking = $2 WHERE id = $1")
            .bind(machine)
            .bind(on)
            .execute(&mut *change)
            .await?;
        let action = match on {
            true => Action::WithoutAskingOn,
            false => Action::WithoutAskingOff,
        };
        // Nothing about sessions, because administrators don't learn that there are any.
        let entry = Entry::new(action).by(&by.username).about(&found.name);
        entry.record(&mut *change).await?;
        let added = check_all_on(&mut change, machine).await?;
        change.commit().await?;
        live.tell_all(added);
        Ok(())
    }
}

/// Changes it for a session that is locked, and says so in the conversation. If it doesn't ask any more,
/// that also answers what it asks right now. Only a person can answer about shared tools and what isn't
/// known here, and an agent that has to stop gets no answers.
pub async fn set(
    change: &mut PgConnection,
    session: Uuid,
    on: bool,
    by: By,
) -> sqlx::Result<Option<Update>> {
    if on {
        let answered = sqlx::query(
            "UPDATE session_questions q SET answer = 'once', by_setting = true
             WHERE session_id = $1 AND answer IS NULL AND device IS NULL
                 AND EXISTS (SELECT 1 FROM sessions WHERE id = $1 AND NOT stopping)
                 AND NOT EXISTS (SELECT 1 FROM session_entries e
                     WHERE e.session_id = $1 AND entry->>'type' = 'asks' AND entry->>'id' = q.id
                         AND entry->>'kind' IS NOT NULL)",
        )
        .bind(session)
        .execute(&mut *change)
        .await?;
        if answered.rows_affected() > 0 && matches!(by, By::Owner(_)) {
            long_work::begin_anew(change, session).await?;
        }
    }
    let because = match by {
        By::Owner(_) | By::AsUsual | By::OwnerOfBot | By::Plan => None,
        By::Swarm(because) => Some(because),
    };
    let was: bool = sqlx::query_scalar(
        "UPDATE sessions s SET without_asking = $2, asks_because = $3
         FROM (SELECT id, without_asking AS was FROM sessions WHERE id = $1) before
         WHERE s.id = before.id RETURNING was",
    )
    .bind(session)
    .bind(on)
    .bind(because)
    .fetch_one(&mut *change)
    .await?;
    if was == on {
        return Ok(None);
    }
    let at = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default();
    let mut entry = json!({ "type": "without-asking", "on": on, "at": at });
    match by {
        By::Swarm(because) => entry["by"] = json!(because),
        By::AsUsual => entry["by"] = "default".into(),
        By::OwnerOfBot => entry["by"] = "bot".into(),
        By::Plan => entry["by"] = "plan".into(),
        By::Owner(sign_in) => {
            entry["by"] = "owner".into();
            let device: Option<Option<String>> =
                sqlx::query_scalar("SELECT device FROM sign_ins WHERE id = $1")
                    .bind(sign_in)
                    .fetch_optional(&mut *change)
                    .await?;
            if let Some(device) = device.flatten() {
                entry["device"] = device.into();
            }
        }
    }
    add_entry(change, session, None, entry).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_short_line_has_the_facts_of_its_place() {
        let line = |normal, direct| {
            Place {
                allowed: true,
                normal,
                direct,
            }
            .in_short()
        };
        assert_eq!(line(false, false), "It runs every command by itself");
        assert_eq!(
            line(true, false),
            "It runs every command by itself, and reaches your home network"
        );
        assert_eq!(
            line(true, true),
            "It runs every command by itself, and reaches your home network. Little separates it from the \
             computer of this machine"
        );
    }
}
