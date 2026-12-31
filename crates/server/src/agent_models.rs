//! How sessions on hosts use shared models. Everyone has one AI connection for all of theirs,
//! without an address or a key, so that people choose such a model like any other. The agent daemon
//! asks the server for each answer, and never learns where the model runs.

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    hosts::AGENT_MODELS_SINCE,
    identity::SignedIn,
    models::{Models, UsableModel},
    providers::Model,
};

/// Of the AI connection.
pub const PROVIDER: &str = "shared";
pub const NAME: &str = "Shared local models";

pub const GONE: &str = "You can't use this shared model any more. Choose another model.";

/// Names the machine, because people don't hear which host it is on.
fn needs_update(machine: &str) -> String {
    format!("{NAME} don't work on \"{machine}\" yet. An administrator has to update its host.")
}

/// Someone's AI connection to shared models.
#[derive(serde::Serialize)]
pub struct Offered {
    pub id: Uuid,
    /// The person's machines where agents can use them.
    pub machines: Vec<Uuid>,
    /// Those where they can't yet.
    pub outdated: Vec<Outdated>,
}

/// A machine whose host is too old for shared models.
#[derive(serde::Serialize)]
pub struct Outdated {
    machine: Uuid,
    /// For people, with what has to happen.
    why: String,
}

/// A shared model that a person may use, but not their bot.
#[derive(serde::Serialize)]
pub struct NotForBot {
    name: String,
    why: String,
}

/// What an agent daemon has to know of the models that its sessions use.
#[derive(PartialEq, serde::Serialize)]
pub struct Given {
    /// Of the AI connection.
    id: Uuid,
    models: Vec<UsableModel>,
}

impl Models {
    /// Nothing if the person has no model that agents can use.
    pub async fn offered(&self, to: &SignedIn) -> sqlx::Result<Option<Offered>> {
        let id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM ai_connections WHERE owner_id = $1 AND provider = $2
                 AND EXISTS (SELECT 1 FROM agent_models WHERE user_id = $1)",
        )
        .bind(to.user_id)
        .bind(PROVIDER)
        .fetch_optional(&self.pool)
        .await?;
        let Some(id) = id else {
            return Ok(None);
        };
        let all: Vec<(Uuid, String, bool)> = sqlx::query_as(
            "SELECT m.id, m.name, daemon_protocol(h.id, $1) >= $2 IS TRUE
             FROM machines m JOIN hosts h ON h.id = host_id JOIN runners r ON r.machine_id = m.id
             WHERE r.user_id = $1 ORDER BY m.id",
        )
        .bind(to.user_id)
        .bind(AGENT_MODELS_SINCE.cast_signed())
        .fetch_all(&self.pool)
        .await?;
        let mut offered = Offered {
            id,
            machines: Vec::new(),
            outdated: Vec::new(),
        };
        for (machine, name, works) in all {
            if works {
                offered.machines.push(machine);
            } else {
                let why = needs_update(&name);
                offered.outdated.push(Outdated { machine, why });
            }
        }
        Ok(Some(offered))
    }

    /// The models to choose from. Nothing if this isn't the person's connection to them.
    pub async fn choices(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Vec<Model>>> {
        let is_theirs = sqlx::query(
            "SELECT 1 FROM ai_connections WHERE id = $1 AND owner_id = $2 AND provider = $3",
        )
        .bind(id)
        .bind(of.user_id)
        .bind(PROVIDER)
        .fetch_optional(&self.pool)
        .await?;
        if is_theirs.is_none() {
            return Ok(None);
        }
        let all: Vec<(String, String)> = sqlx::query_as(
            "SELECT a.model, name FROM agent_models a JOIN shared_models ON id = model_id
             WHERE user_id = $1 ORDER BY lower(name)",
        )
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await?;
        let model = |(id, name)| Model { id, name };
        Ok(Some(all.into_iter().map(model).collect()))
    }

    /// The models that someone may use, but their bot may not, and what they can do about it.
    pub async fn not_for_bot(&self, owner: Uuid, bot: Uuid) -> sqlx::Result<Vec<NotForBot>> {
        let all: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT m.name, u.username FROM agent_models a JOIN shared_models m ON m.id = model_id
                 JOIN model_servers s ON s.id = server_id LEFT JOIN users u ON u.id = s.owner_id
             WHERE user_id = $1 AND NOT EXISTS (SELECT 1 FROM agent_models own
                 WHERE own.user_id = $2 AND own.model_id = a.model_id)
             ORDER BY lower(m.name)",
        )
        .bind(owner)
        .bind(bot)
        .fetch_all(&self.pool)
        .await?;
        let all = all.into_iter().map(|(name, shares)| {
            let whom = shares.map_or("an administrator".into(), |one| {
                format!("{one}, who shares it")
            });
            let why = format!("It is only shared with people, not with their bots. Ask {whom}.");
            NotForBot { name, why }
        });
        Ok(all.collect())
    }

    /// Whose agents a daemon runs, while it may ask anything. A host can only ask for its own
    /// daemons.
    pub async fn owner_of(&self, host: Uuid, agent: Uuid) -> sqlx::Result<Option<Uuid>> {
        // Its worker may not have heard yet that everything has to stop.
        if self.hosts.are_closed().await? {
            return Ok(None);
        }
        sqlx::query_scalar(
            "SELECT owner_id FROM agents a JOIN hosts h ON h.id = host_id
             WHERE a.id = $1 AND h.id = $2 AND NOT revoked",
        )
        .bind(agent)
        .bind(host)
        .fetch_optional(&self.pool)
        .await
    }

    /// Whether a session in a daemon is at work, or was a moment ago, with this very model. Any
    /// session counts if the daemon doesn't say which one it is.
    pub async fn is_chosen(
        &self,
        host: Uuid,
        agent: Uuid,
        session: Option<Uuid>,
        model: Uuid,
    ) -> sqlx::Result<bool> {
        if self.owner_of(host, agent).await?.is_none() {
            return Ok(false);
        }
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM active_sessions a JOIN sessions s ON s.id = a.id
                     JOIN ai_connections c ON c.id = s.ai_connection_id
                 WHERE s.agent_id = $1 AND NOT s.stopping AND provider = $2 AND s.model = $3
                     AND ($4::uuid IS NULL OR s.id = $4))",
        )
        .bind(agent)
        .bind(PROVIDER)
        .bind(model.to_string())
        .bind(session)
        .fetch_one(&self.pool)
        .await
    }
}

/// Nothing if no session of a daemon uses any. Leaves out those that its owner lost.
pub async fn given(
    pool: &PgPool,
    owner: Uuid,
    needed: &[(Uuid, Vec<String>)],
) -> sqlx::Result<Option<Given>> {
    let ids: Vec<Uuid> = needed.iter().map(|(id, _)| *id).collect();
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM ai_connections WHERE id = ANY($1) AND owner_id = $2 AND provider = $3",
    )
    .bind(ids)
    .bind(owner)
    .bind(PROVIDER)
    .fetch_optional(pool)
    .await?;
    let Some((id, chosen)) = needed.iter().find(|(one, _)| Some(*one) == id) else {
        return Ok(None);
    };
    let models = sqlx::query_as(
        "SELECT s.id, name, protocol, context, longest_answer, tools, pictures
         FROM shared_models s JOIN agent_models a ON model_id = s.id
         WHERE user_id = $1 AND a.model = ANY($2) ORDER BY s.id",
    )
    .bind(owner)
    .bind(chosen)
    .fetch_all(pool)
    .await?;
    Ok(Some(Given { id: *id, models }))
}

/// Why no session on this machine can go on with this model, if it is a shared one.
pub async fn why_not(
    change: &mut PgConnection,
    connection: Uuid,
    model: &str,
    machine: Uuid,
) -> sqlx::Result<Option<String>> {
    let found: Option<(String, bool, bool)> = sqlx::query_as(
        "SELECT m.name, daemon_protocol(h.id, c.owner_id) >= $5 IS TRUE,
             EXISTS (SELECT 1 FROM agent_models a WHERE user_id = c.owner_id AND a.model = $2)
         FROM ai_connections c, machines m JOIN hosts h ON h.id = host_id
         WHERE c.id = $1 AND provider = $3 AND m.id = $4",
    )
    .bind(connection)
    .bind(model)
    .bind(PROVIDER)
    .bind(machine)
    .bind(AGENT_MODELS_SINCE.cast_signed())
    .fetch_optional(change)
    .await?;
    Ok(match found {
        Some((_, _, false)) => Some(GONE.into()),
        Some((name, false, _)) => Some(needs_update(&name)),
        _ => None,
    })
}

/// Whether someone lost the model of a session, if it is a shared one.
pub async fn is_gone(pool: &PgPool, connection: Uuid, model: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM ai_connections c WHERE id = $1 AND provider = $2
             AND NOT EXISTS (SELECT 1 FROM agent_models a
                 WHERE user_id = c.owner_id AND a.model = $3))",
    )
    .bind(connection)
    .bind(PROVIDER)
    .bind(model)
    .fetch_one(pool)
    .await
}
