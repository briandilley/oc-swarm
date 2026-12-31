//! The record of sign-ins and access changes.

use sqlx::{PgExecutor, PgPool};
use time::OffsetDateTime;

pub const PAGE_SIZE: usize = 100;

macro_rules! actions {
    ($($name:ident $key:literal $label:literal)*) => {
        #[derive(Clone, Copy)]
        pub enum Action { $($name),* }

        impl Action {
            fn key(self) -> &'static str {
                match self { $(Self::$name => $key),* }
            }
        }

        fn label(key: &str) -> Option<&'static str> {
            match key { $($key => Some($label),)* _ => None }
        }
    };
}

// The stored name comes first. Changing one orphans existing entries.
actions! {
    InstallationSetUp "installation.set_up" "Set up the server"
    EncryptionKeyReplaced "installation.encryption_key_replaced" "Replaced the encryption key"
    Restored "installation.restored" "Restored a backup"
    Opened "installation.opened" "Opened the server after a restore"
    SignedIn "sign_in.started" "Signed in"
    SignInFailed "sign_in.failed" "Failed to sign in"
    Confirmed "sign_in.confirmed" "Confirmed who they are"
    SignedOut "sign_in.signed_out" "Signed out"
    SignInEnded "sign_in.ended" "Signed out another browser"
    DeviceSignedIn "device.signed_in" "Signed in a device"
    DeviceRenewed "device.renewed" "Approved a device again"
    DeviceRefused "device.refused" "Refused a device"
    DeviceSignedOut "device.signed_out" "Signed out a device"
    PhoneAdded "phone.added" "Added a phone"
    PhoneNotificationsOn "phone.notifications_on" "Turned on notifications on phones"
    PhoneNotificationsOff "phone.notifications_off" "Turned off notifications on phones"
    UnencryptedPhonesOn "phone.unencrypted_on" "Allowed phones without encryption"
    UnencryptedPhonesOff "phone.unencrypted_off" "Stopped phones without encryption"
    SharingStarted "device.sharing_started" "Started sharing tools of a device"
    SharingStopped "device.sharing_stopped" "Stopped sharing tools of a device"
    HostAdded "host.added" "Added a host"
    HostRenamed "host.renamed" "Renamed a host"
    HostRemoved "host.removed" "Removed a host"
    HostCodeCreated "host.code_created" "Created a code for a host"
    HostJoined "host.joined" "Host joined"
    HostRefused "host.refused" "Host refused"
    HostDrained "host.drained" "Started draining a host"
    HostUndrained "host.undrained" "Stopped draining a host"
    HostRevoked "host.revoked" "Revoked a host"
    DirectAllowed "host.direct_allowed" "Let sandboxes run directly on a host"
    DirectStopped "host.direct_stopped" "Turned off sandboxes directly on a host"
    OutageLimitChanged "host.outage_limit_changed" "Changed a host's outage limit"
    OpenCodeChosen "host.opencode_chosen" "Chose the OpenCode of a host's agents"
    OpenCodeRetried "host.opencode_retried" "Tried OpenCode again on a host"
    LookingForVersionsOn "opencode.looking_on" "Turned on looking for new versions of OpenCode"
    LookingForVersionsOff "opencode.looking_off" "Turned off looking for new versions of OpenCode"
    VersionTried "opencode.tried" "Began to try a version of OpenCode"
    VersionChecked "opencode.checked" "Finished trying a version of OpenCode"
    VersionStopped "opencode.stopped" "Stopped trying a version of OpenCode"
    SleepChanged "host.sleep_changed" "Changed when unused sandboxes on a host go to sleep"
    MachineDrained "machine.drained" "Started draining a machine"
    MachineUndrained "machine.undrained" "Stopped draining a machine"
    HostLimitsChanged "host.limits_changed" "Changed how much of a host sandboxes may take"
    AgentSizeChanged "host.agent_size_changed" "Changed how much agent daemons on a host may use"
    MachineLimitsChanged "machine.limits_changed" "Changed how much sandboxes on a machine may take"
    MachineSharesChanged "machine.shares_changed" "Changed how much of a machine each person gets"
    ExceptionChanged "machine.exception_changed" "Changed how much of a machine someone gets"
    MachineAdded "machine.added" "Added a machine"
    MachineChanged "machine.changed" "Changed a machine"
    MachineRemoved "machine.removed" "Removed a machine"
    MachineSandboxesChanged "machine.sandboxes_changed" "Changed how a machine runs sandboxes"
    MachineNetworkChanged "machine.network_changed" "Changed where a machine's sandboxes may connect"
    NewSessionsRun "person.without_asking_on" "Chose to have new sessions work without asking"
    NewSessionsAsk "person.without_asking_off" "Chose to have new sessions ask first"
    WithoutAskingOn "machine.without_asking_on" "Let agents work without asking on a machine"
    WithoutAskingOff "machine.without_asking_off" "Turned off working without asking on a machine"
    SandboxCreated "sandbox.created" "Created a sandbox"
    SandboxDeleted "sandbox.deleted" "Deleted a sandbox"
    SandboxGivenBack "sandbox.given_back" "Got back a sandbox that is newer than the backup"
    KeptDeleted "host.kept_deleted" "Deleted sandboxes that nobody owned"
    AgentTextChanged "agent_text.changed" "Changed what agents are told"
    MachineTextChanged "machine.agent_text_changed" "Changed what agents on a machine are told"
    PersonAdded "person.added" "Added a person"
    PersonRemoved "person.removed" "Removed a person"
    LinkCreated "person.link_created" "Created a sign-in link"
    LinkCanceled "person.link_canceled" "Canceled a sign-in link"
    PasswordChosen "person.password_chosen" "Chose a password"
    PasswordRemoved "person.password_removed" "Removed their password"
    PasskeyAdded "passkey.added" "Added a passkey"
    PasskeyRenamed "passkey.renamed" "Renamed a passkey"
    PasskeyRemoved "passkey.removed" "Removed a passkey"
    SignInProviderConnected "sign_in_provider.connected" "Connected a sign-in provider"
    SignInProviderChanged "sign_in_provider.changed" "Changed the sign-in provider"
    SignInProviderRemoved "sign_in_provider.removed" "Removed the sign-in provider"
    BotAdded "bot.added" "Added a bot"
    BotChanged "bot.changed" "Changed a bot"
    BotRemoved "bot.removed" "Deleted a bot"
    BotsAllowed "bots.allowed" "Let someone have bots"
    BotsNotAllowed "bots.not_allowed" "Stopped someone from having bots"
    BotStopped "bot.stopped" "Stopped someone's bot"
    BotAllowed "bot.allowed" "Let someone's bot work again"
    AccountLinked "account.linked" "Linked their account at the sign-in provider"
    AccountUnlinked "account.unlinked" "Unlinked their account at the sign-in provider"
    AdministratorGiven "administrator.given" "Made someone an administrator"
    AdministratorTaken "administrator.taken" "Removed an administrator role"
    GroupAdded "group.added" "Added a group"
    GroupRenamed "group.renamed" "Renamed a group"
    GroupRemoved "group.removed" "Removed a group"
    MemberAdded "group.member_added" "Added someone to a group"
    MemberRemoved "group.member_removed" "Removed someone from a group"
    RunnerGiven "runner.given" "Gave access to a machine"
    RunnerTaken "runner.taken" "Removed access to a machine"
    ModelAddressAdded "host.model_address_added" "Let a host reach a model server"
    ModelAddressRemoved "host.model_address_removed" "Stopped a host from reaching a model server"
    AddingModelsAllowed "model_servers.allowed" "Let someone add model servers"
    AddingModelsStopped "model_servers.stopped" "Stopped someone from adding model servers"
    ModelServerAdded "model_server.added" "Added a model server"
    ModelServerChanged "model_server.changed" "Changed a model server"
    ModelServerRemoved "model_server.removed" "Removed a model server"
    ModelPublished "model.published" "Published a model"
    ModelHidden "model.hidden" "Stopped sharing a model"
    ModelChanged "model.changed" "Changed a shared model"
    ModelRemoved "model.removed" "Removed a shared model"
    ModelGiven "model.given" "Gave access to a model"
    ModelTaken "model.taken" "Removed access to a model"
    ModelLimited "model.limited" "Changed someone's limits for a model"
}

/// What nobody can do any more, but older entries are about.
const FORMER: [(&str, &str); 2] = [
    (
        "host.claude_plans_allowed",
        "Let people use their Claude plans on a host",
    ),
    (
        "host.claude_plans_stopped",
        "Turned off Claude plans on a host",
    ),
];

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    action: String,
    pub actor: Option<String>,
    pub subject: Option<String>,
    pub detail: String,
}

impl Event {
    pub fn label(&self) -> &str {
        let former = || FORMER.iter().find(|(key, _)| *key == self.action);
        label(&self.action)
            .or_else(|| former().map(|(_, label)| *label))
            .unwrap_or(&self.action)
    }
}

/// An event to record. Leave out secrets: administrators can read all of it. Also leave out
/// that a session exists, which only its owner may know. That is why entries about sandboxes
/// don't have their names: those of sessions would look different.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    action: Action,
    actor: Option<&'a str>,
    subject: Option<&'a str>,
    detail: &'a str,
}

impl<'a> Entry<'a> {
    pub fn new(action: Action) -> Self {
        Self {
            action,
            actor: None,
            subject: None,
            detail: "",
        }
    }

    pub fn by(self, actor: &'a str) -> Self {
        Self {
            actor: Some(actor),
            ..self
        }
    }

    pub fn about(self, subject: &'a str) -> Self {
        Self {
            subject: Some(subject),
            ..self
        }
    }

    pub fn detail(self, detail: &'a str) -> Self {
        Self { detail, ..self }
    }

    /// For events that strangers can cause. Skips it if the same thing was
    /// recorded in the last ten minutes, so they can't fill the log.
    pub async fn record_occasionally(self, pool: &PgPool) -> sqlx::Result<()> {
        let recorded: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM audit_events
                 WHERE action = $1 AND subject IS NOT DISTINCT FROM $2 AND detail = $3
                     AND at > now() - interval '10 minutes')",
        )
        .bind(self.action.key())
        .bind(self.subject)
        .bind(self.detail)
        .fetch_one(pool)
        .await?;
        if recorded {
            return Ok(());
        }
        self.record(pool).await
    }

    /// Pass the transaction that makes the change, so neither happens alone.
    pub async fn record(self, executor: impl PgExecutor<'_>) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO audit_events (action, actor, subject, detail) VALUES ($1, $2, $3, $4)",
        )
        .bind(self.action.key())
        .bind(self.actor)
        .bind(self.subject)
        .bind(self.detail)
        .execute(executor)
        .await?;
        Ok(())
    }
}

/// Says what else a removal took away, or nothing if there wasn't anything.
pub fn listed(what: &str, names: &[String]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        format!("{what}: {}", names.join(", "))
    }
}

pub fn sentences<const N: usize>(parts: [String; N]) -> String {
    let used = parts.into_iter().filter(|part| !part.is_empty());
    used.collect::<Vec<_>>().join(". ")
}

/// Newest first, starting before the event with the given ID. Returns one more
/// than a page if there are older ones.
pub async fn list(pool: &PgPool, before: Option<i64>) -> sqlx::Result<Vec<Event>> {
    sqlx::query_as(
        "SELECT id, at, action, actor, subject, detail FROM audit_events
         WHERE id < $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(before.unwrap_or(i64::MAX))
    .bind(PAGE_SIZE as i64 + 1)
    .fetch_all(pool)
    .await
}
