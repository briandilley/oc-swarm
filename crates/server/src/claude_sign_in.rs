//! Signing in to a person's own Claude plan. Claude Code itself does that, unchanged, in a
//! terminal next to their agent daemon. This passes the terminal on to their browser, and never
//! logs or stores any of it. The worker decides what runs there, so nothing here can start
//! anything else. See ADR 0037.

use std::time::Duration;

use futures_util::future::join_all;
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        ClaudeAccount, ClaudeSignIn, EndTerminals, ListTerminals, ShowTerminal, StartClaudeSignIn,
        TerminalSize, claude_sign_in::Body as Asked, end_terminals::Which, helper_reply::Body,
    },
};
use tokio::time::sleep;
use uuid::Uuid;

use crate::{
    claude::SigningIn,
    commands::only_answer,
    hosts::Hosts,
    identity::SignedIn,
    lasting::{Lasting, lost, work_unless},
    plans::{CLAUDE, Plans},
    sandboxes::Denied,
    terminals::{Shown, Views},
    without_asking::UNREAD,
};

/// How often a page that shows it gives its person their full time again. The terminal itself
/// ends if they do nothing there for that long.
const EXTEND_EVERY: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct ClaudeSignIns {
    hosts: Hosts,
    plans: Plans,
    lasting: Lasting,
    views: Views,
}

/// The agent daemon that a login belongs to.
#[derive(Clone, Copy, sqlx::FromRow)]
pub struct Daemon {
    pub host_id: Uuid,
    pub agent_id: Uuid,
    pub owner_id: Uuid,
}

impl ClaudeSignIns {
    pub fn new(hosts: Hosts, plans: Plans, lasting: Lasting, views: Views) -> Self {
        Self {
            hosts,
            plans,
            lasting,
            views,
        }
    }

    /// Whether the person is in the middle of it, in whatever browser.
    pub async fn is_running(
        &self,
        by: &SignedIn,
        login: Uuid,
    ) -> sqlx::Result<Result<bool, Denied>> {
        let listed = self
            .ask(by, login, Asked::List(ListTerminals::default()))
            .await?;
        let id = login.to_string();
        Ok(listed.map(|answer| match answer {
            Body::Terminals(all) => all.terminals.iter().any(|one| one.id == id),
            _ => false,
        }))
    }

    /// Starts it, unless it already runs. Its terminal has the ID of the login.
    pub async fn start(
        &self,
        by: &SignedIn,
        login: Uuid,
        account: ClaudeAccount,
        size: TerminalSize,
    ) -> sqlx::Result<Result<(), Denied>> {
        let SigningIn { daemon, own_folder } = match self.plans.signing_in(by, login).await? {
            Ok(found) => found,
            Err(denied) => return Ok(Err(denied)),
        };
        let start = Asked::Start(StartClaudeSignIn {
            id: login.to_string(),
            account: account.into(),
            size: Some(size),
            sign_in: by.id.to_string(),
            own_folder,
        });
        let started = self.ask(by, login, start).await?;
        // They may have signed out or lost access just before it started, and then nobody else
        // ends it.
        let allowed = self.plans.signing_in(by, login).await?;
        let started = started.and_then(|_| allowed.map(|_| ()));
        if started.is_err() {
            let hosts = self.hosts.clone();
            tokio::spawn(async move { hosts.end_claude_sign_in(daemon, which(login)).await });
        }
        Ok(started)
    }

    /// Shows it until the page leaves, or until its person may not go on.
    pub async fn show(
        &self,
        by: &SignedIn,
        login: Uuid,
        show: ShowTerminal,
    ) -> sqlx::Result<Result<Shown, Denied>> {
        let daemon = match self.plans.signing_in(by, login).await? {
            Ok(found) => found.daemon,
            Err(denied) => return Ok(Err(denied)),
        };
        let open = async {
            let stream = self.hosts.claude_sign_in(daemon, Asked::Show(show)).await?;
            self.views.open(by.user_id, by.id, stream)
        };
        // A host that is stuck can take a while, and must not show it to them after that.
        let shown = work_unless(self.lost(by, login), open).await;
        Ok(shown.map_err(Denied::Unavailable))
    }

    /// Returns once the person may not go on signing in, and says why, unless they are signed
    /// out here. Until then, they have time for it.
    pub async fn over(self, by: SignedIn, login: Uuid) -> Option<String> {
        let extend = async {
            loop {
                if let Err(error) = self.plans.extend_sign_in(login).await {
                    tracing::warn!(%error, "can't give someone more time to sign in to Claude");
                }
                sleep(EXTEND_EVERY).await;
            }
        };
        tokio::select! {
            why = self.lost(&by, login) => why,
            () = extend => None,
        }
    }

    /// Ends it. Without a login from before, this deletes everything that Claude Code wrote, as
    /// signing out does. Returns whether there is such a login.
    pub async fn cancel(&self, by: &SignedIn, login: Uuid) -> anyhow::Result<bool> {
        let Some(daemon) = self.plans.keep_old_login(by, login).await? else {
            return self.plans.sign_out(by, CLAUDE, login, true).await;
        };
        let ended = self.hosts.end_claude_sign_in(daemon, which(login)).await;
        if let Err(error) = ended {
            // It ends by itself, because no page can show it any more.
            tracing::info!(error, "can't end signing in to Claude");
        }
        Ok(true)
    }

    /// Ends what a person started, with their terminals. See [`crate::terminals::Terminals`].
    pub async fn end_all(&self, owner: Uuid, which: Which) -> sqlx::Result<()> {
        let daemons = self.plans.claude_daemons_of(owner).await?;
        let end = |daemon| self.hosts.end_claude_sign_in(daemon, which.clone());
        join_all(daemons.into_iter().map(end)).await;
        Ok(())
    }

    async fn ask(
        &self,
        by: &SignedIn,
        login: Uuid,
        asked: Asked,
    ) -> sqlx::Result<Result<Body, Denied>> {
        let daemon = match self.plans.signing_in(by, login).await? {
            Ok(found) => found.daemon,
            Err(denied) => return Ok(Err(denied)),
        };
        let answer = self.hosts.ask_claude_sign_in(daemon, asked);
        let answer = work_unless(self.lost(by, login), answer).await;
        Ok(answer.map_err(Denied::Unavailable))
    }

    async fn lost(&self, by: &SignedIn, login: Uuid) -> Option<String> {
        let access = lost(self.hosts.changes(), || async {
            let found = self.plans.signing_in(by, login).await?;
            Ok(found.err().map(|denied| match denied {
                Denied::Missing => "This sign-in was canceled.".into(),
                Denied::Unavailable(why) => why,
                Denied::Full(full) => full.reason,
                Denied::Unread(_) => UNREAD.into(),
            }))
        });
        self.lasting.clone().unless_signed_out(by, access).await
    }
}

impl Hosts {
    /// Asks a worker for something about signing in to Claude. Otherwise says why it can't, in
    /// words to show the owner.
    async fn claude_sign_in(&self, daemon: Daemon, asked: Asked) -> Result<Stream, String> {
        if let Some(reason) = self.refuses_sign_ins(daemon.host_id) {
            return Err(reason);
        }
        let asked = ClaudeSignIn { body: Some(asked) };
        self.open_claude_sign_in(daemon.host_id, daemon.agent_id, daemon.owner_id, asked)
            .await
    }

    async fn ask_claude_sign_in(&self, daemon: Daemon, asked: Asked) -> Result<Body, String> {
        let mut stream = self.claude_sign_in(daemon, asked).await?;
        only_answer(streams::read(&mut stream)).await
    }

    /// Returns once nothing of it runs any more, so it can't write a login after that.
    pub async fn end_claude_sign_in(&self, daemon: Daemon, which: Which) -> Result<(), String> {
        // Such a worker starts none, and signing out still has to work there.
        if self.refuses_sign_ins(daemon.host_id).is_some() {
            return Ok(());
        }
        let end = Asked::End(EndTerminals {
            which: Some(which),
            unless_busy: false,
        });
        self.ask_claude_sign_in(daemon, end).await.map(|_| ())
    }
}

/// The only one of a login.
pub fn which(login: Uuid) -> Which {
    Which::Id(login.to_string())
}
