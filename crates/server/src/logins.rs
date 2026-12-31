//! Logins that people make in their own sandboxes, with the tools there. The tools do all of it.
//! The server only knows which command starts it, and asks whether the login still works.

use std::{collections::HashMap, time::Duration};

use serde::{Deserialize, Serialize};
use swarm_protocol::v1::Run;
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    commands::{Command, Event},
    identity::SignedIn,
    sandboxes::{Denied, Sandboxes},
};

const SCRIPT: &str = include_str!("logins.sh");
/// Longer than npm waits for its registry.
const TIME_LIMIT: Duration = Duration::from_secs(20);

/// Nothing else can be asked for, so no address of a page can start another command.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Npm,
    Gh,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Login {
    Works,
    None,
    /// The other side refuses it.
    Ended,
    /// The image of the sandbox doesn't have the tool.
    Missing,
    /// Such as without a connection. It may work.
    Unknown,
}

impl Tool {
    const ALL: [Self; 2] = [Self::Npm, Self::Gh];

    /// The terminal where its person signs in. There is one for each tool in a sandbox, so
    /// they find it again.
    pub const fn terminal(self) -> Uuid {
        Uuid::from_u128(match self {
            Self::Npm => 1,
            Self::Gh => 2,
        })
    }

    pub fn of_terminal(id: &str) -> Option<Self> {
        let id = Uuid::try_parse(id).ok()?;
        Self::ALL.into_iter().find(|tool| tool.terminal() == id)
    }

    pub fn sign_in(self) -> Vec<String> {
        let command = match self {
            Self::Npm => "npm login",
            Self::Gh => "gh auth login --hostname github.com --git-protocol https --web",
        };
        command.split(' ').map(Into::into).collect()
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Gh => "gh",
        }
    }
}

impl Login {
    /// Anything in the sandbox could say something else.
    fn from_word(word: &[u8]) -> Self {
        match word {
            b"works\n" => Self::Works,
            b"none\n" => Self::None,
            b"ended\n" => Self::Ended,
            b"missing\n" => Self::Missing,
            _ => Self::Unknown,
        }
    }
}

impl Sandboxes {
    /// Whether the login of a tool works right now. This changes nothing in the sandbox.
    pub async fn login(
        &self,
        by: &SignedIn,
        id: Uuid,
        tool: Tool,
    ) -> sqlx::Result<Result<Login, Denied>> {
        let host = match self.host_of_running(by, id).await? {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        let run = Run {
            command: ["sh", "-c", SCRIPT, "sh", tool.name()]
                .map(Into::into)
                .into(),
            folder: String::new(),
            environment: HashMap::new(),
            input: false,
            group: String::new(),
            finds_own_programs: false,
        };
        let command = match self.hosts.run(host, id, by.user_id, run).await {
            Ok(command) => command,
            Err(why) => return Ok(Err(Denied::Unavailable(why))),
        };
        let word = timeout(TIME_LIMIT, only_word(command)).await;
        Ok(Ok(
            word.map_or(Login::Unknown, |word| Login::from_word(&word))
        ))
    }
}

/// What a command prints, or nothing if that is long or it fails.
async fn only_word(mut command: Command) -> Vec<u8> {
    let mut word = Vec::new();
    loop {
        match command.next().await {
            Event::Stdout(bytes) if word.len() + bytes.len() <= 16 => word.extend(bytes),
            Event::Stderr(_) => {}
            Event::Exit(0) => return word,
            _ => return Vec::new(),
        }
    }
}
