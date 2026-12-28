//! The way to the container where each person who uses a phone has an OpenCode. See
//! `swarm_phones` for what both say.
//!
//! What it says is checked like anything from outside, and only the kind of a wrong answer is logged,
//! because others can have a password in them.

use std::{io, path::PathBuf, sync::Arc, time::Duration};

use serde::Serialize;
use swarm_phones::{Answer, Ask, Password, Why};
use tokio::{net::UnixStream, time::timeout};
use uuid::Uuid;

/// It says no by itself before that.
const LONGEST_START: Duration = Duration::from_secs(25);
const LONGEST_ANSWER: Duration = Duration::from_secs(3);
/// One that is just starting has to end first, and everyone's files may have to go.
const LONGEST_END: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Keeper {
    socket: Arc<PathBuf>,
}

/// A connection to someone's OpenCode, for one request.
pub struct Opened {
    pub stream: UnixStream,
    pub password: Password,
    /// Where each machine has a folder.
    pub machines: String,
}

/// Why there is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NotOpened {
    /// The container is away, or that OpenCode doesn't start.
    Away,
    /// Others use all that may run at once.
    Full,
}

impl Keeper {
    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket: Arc::new(socket),
        }
    }

    async fn ask(&self, ask: Ask) -> io::Result<(UnixStream, Answer)> {
        let mut stream = UnixStream::connect(&*self.socket).await?;
        let answer = swarm_phones::ask(&mut stream, &ask).await?;
        Ok((stream, answer))
    }

    /// The version of OpenCode there, or nothing if the container doesn't answer.
    pub async fn version(&self) -> Option<String> {
        match timeout(LONGEST_ANSWER, self.ask(Ask::About)).await {
            Ok(Ok((_, Answer::About { open_code, .. }))) if is_version(&open_code) => {
                Some(open_code)
            }
            _ => {
                tracing::warn!("the container for phones doesn't say what it has");
                None
            }
        }
    }

    pub async fn open(&self, person: Uuid) -> Result<Opened, NotOpened> {
        match timeout(LONGEST_START, self.ask(Ask::Open { person })).await {
            Ok(Ok((stream, Answer::Opened { password, machines }))) if is_folder(&machines) => {
                Ok(Opened {
                    stream,
                    password,
                    machines,
                })
            }
            Ok(Ok((_, Answer::Refused { why: Why::Full }))) => Err(NotOpened::Full),
            Ok(Ok((_, Answer::Refused { why }))) => {
                tracing::warn!(
                    ?why,
                    "the container for phones refused to start an OpenCode"
                );
                Err(NotOpened::Away)
            }
            Ok(Ok(_)) => {
                tracing::warn!("the container for phones gave an answer that makes no sense");
                Err(NotOpened::Away)
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "the container for phones doesn't answer");
                Err(NotOpened::Away)
            }
            Err(_) => {
                tracing::warn!("an OpenCode for a phone took too long to start");
                Err(NotOpened::Away)
            }
        }
    }

    /// Ends the OpenCode of a person and deletes all that it has. Returns whether nothing of it is left.
    pub async fn forget(&self, person: Uuid) -> bool {
        self.clears(Ask::Forget { person }).await
    }

    /// The same for everyone else than these.
    pub async fn keep(&self, people: impl IntoIterator<Item = Uuid>) -> bool {
        let people = people.into_iter().collect();
        self.clears(Ask::Keep { people }).await
    }

    async fn clears(&self, ask: Ask) -> bool {
        let answer = timeout(LONGEST_END, self.ask(ask)).await;
        matches!(answer, Ok(Ok((_, Answer::Done))))
    }

    /// Waits until someone's OpenCode wants something from the server, and says whose it is.
    pub async fn serve(&self) -> io::Result<(UnixStream, Uuid)> {
        match self.ask(Ask::Serve).await? {
            (stream, Answer::Asked { person }) => Ok((stream, person)),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

/// The app gets this, and may do things by it.
fn is_version(text: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b".-+".contains(&byte);
    (1..=40).contains(&text.len()) && text.bytes().all(plain)
}

/// Machines have their folders below it, and phones may only name those. So nothing may lead out.
fn is_folder(path: &str) -> bool {
    let mut parts = path.split('/');
    let from_the_top = parts.next() == Some("");
    let is_plain = |part: &str| !part.is_empty() && part != "." && part != "..";
    from_the_top
        && (2..=1000).contains(&path.len())
        && parts.all(is_plain)
        && !path.contains(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_answers_count() {
        for (path, good) in [
            ("/people/1/sessions", true),
            ("/", false),
            ("", false),
            ("people/1", false),
            ("/people/../etc", false),
            ("/people//1", false),
            ("/people/1/", false),
            ("/people/\n", false),
        ] {
            assert_eq!(is_folder(path), good, "{path:?}");
        }
        assert!(is_version("2.6.7") && is_version("3.0.0-beta.1"));
        assert!(!is_version("") && !is_version("<b>") && !is_version(&"1".repeat(41)));
    }
}
