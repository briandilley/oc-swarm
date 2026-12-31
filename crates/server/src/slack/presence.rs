//! Whether there is a bot in Slack at all. A server without one shouldn't notice any of this, so nothing here
//! asks anyone regularly before an administrator connects it.

use std::sync::Arc;

use tokio::sync::watch;

/// Has nothing until the server looked for the first time.
#[derive(Clone)]
pub struct Presence(Arc<watch::Sender<Option<bool>>>);

impl Default for Presence {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(None)))
    }
}

impl Presence {
    /// Also until that is known. Whoever asks then looks for nothing, which is better than missing something.
    pub fn is_there(&self) -> bool {
        self.0.borrow().unwrap_or(true)
    }

    pub(super) fn say(&self, is_there: bool) {
        self.0
            .send_if_modified(|before| before.replace(is_there) != Some(is_there));
    }

    /// Returns once there is one.
    pub(super) async fn begins(&self) {
        let mut changes = self.0.subscribe();
        // Whoever waits here has the other half, so it can't be gone.
        _ = changes.wait_for(|is_there| *is_there == Some(true)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nothing_is_missed_before_the_server_looked() {
        let presence = Presence::default();
        assert!(presence.is_there());
        let waits = tokio::spawn({
            let presence = presence.clone();
            async move { presence.begins().await }
        });
        presence.say(false);
        tokio::task::yield_now().await;
        assert!(!presence.is_there() && !waits.is_finished());
        presence.say(true);
        waits.await.unwrap();
        assert!(presence.is_there());
    }
}
