//! Which sandboxes are in use. Agents, their questions and their prompts are in the database
//! already, so this only adds what people do themselves. See the view `sandbox_uses`.

use uuid::Uuid;

use crate::{
    identity::SignedIn,
    sandboxes::{Denied, Sandboxes},
};

impl Sandboxes {
    /// Like `host_of_running`, for someone who does something there now. Pages that only look by
    /// themselves, such as at the list of terminals, must not call this.
    pub async fn enter(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Result<Uuid, Denied>> {
        // Most of what people do comes in many requests, and one change a minute is enough.
        sqlx::query(
            "UPDATE sandboxes SET used_at = now() WHERE id = $1 AND owner_id = $2
                 AND wanted = 'running' AND used_at < now() - interval '1 minute'",
        )
        .bind(id)
        .bind(by.user_id)
        .execute(&self.pool)
        .await?;
        self.host_of_running(by, id).await
    }
}
