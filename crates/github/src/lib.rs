//! What the server and the container `github` say to each other. That container has GitHub's own `gh`,
//! which signs people in to GitHub, renews their logins and ends them, and a keeper that runs it.
//!
//! The keeper listens on one Unix socket, which only the server can open. The server makes a new
//! connection for each thing that it wants, and both send lines of JSON. After [`Answer::Wants`], the
//! connection carries what `gh` and GitHub say to each other. That is encrypted, so neither side
//! can read it.
//!
//! **A new login replaces the one from before at GitHub, so it must not get lost.** The keeper holds it
//! until the server says [`Ask::Saved`], also if the server ends in between. Only a server that ends
//! while GitHub is answering can lose one, because the answer comes through the server. A normal stop waits for
//! that, but only for some seconds.

use std::{fmt, io};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

/// Raise it with every change here. The keeper refuses a server with another one, because for a moment
/// each can be from another version than the other.
///
/// Only [`Ask::Held`] and [`Ask::Saved`] with their answers may never change. The keeper from before
/// an update gives its logins to the new server with these.
pub const VERSION: u32 = 1;

const LONGEST_ASK: usize = 64 * 1024;
/// Enough for everything that waits to be saved after a long time without a server.
const LONGEST_ANSWER: usize = 4 * 1024 * 1024;

/// What the server wants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "camelCase", deny_unknown_fields)]
pub enum Ask {
    /// Signs someone in. The first answer is [`Answer::Code`]. Up to 15 minutes later comes
    /// [`Answer::SignedIn`], or why not. It stops if the server ends the connection before that.
    SignIn { connection: Uuid },
    /// A new login for this one, whenever it would end. GitHub ends the old one with that. The answer is
    /// [`Answer::Renewed`], or [`Answer::Ended`] if GitHub doesn't accept it any more.
    Renew { connection: Uuid, file: Secret },
    /// Ends it at GitHub. The answer is [`Answer::Ended`], also if it had ended before. If GitHub has
    /// trouble, it can be [`Answer::Renewed`], and then that one still has to be ended.
    End { connection: Uuid, file: Secret },
    /// Which logins the server hasn't saved. The answer is [`Answer::Held`].
    Held,
    /// The keeper may forget the login that it holds for this connection. The answer is
    /// [`Answer::Done`], also if there was none.
    Saved { connection: Uuid },
    /// Waits until `gh` wants to reach GitHub. The answer is [`Answer::Wants`], and from then on this
    /// is the connection to there.
    Serve,
}

/// What the keeper says to that.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "camelCase", deny_unknown_fields)]
pub enum Answer {
    /// What the person has to enter at [`CODE_PAGE`].
    Code {
        code: String,
    },
    SignedIn {
        login: Login,
    },
    Renewed {
        login: Login,
    },
    Ended,
    Held {
        all: Vec<Held>,
    },
    Done,
    Wants {
        host: Host,
    },
    Refused {
        why: Why,
    },
}

/// The keeper accepts no other address from `gh`.
pub const CODE_PAGE: &str = "https://github.com/login/device";

/// One that the server hasn't saved yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub connection: Uuid,
    pub login: Login,
}

/// Someone's login to GitHub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    /// The account's name.
    pub name: String,
    /// What `git` and `gh` need. This is all that a sandbox may ever get of it.
    pub token: Secret,
    /// When the token ends, such as `2026-12-30T13:25:49.72Z`. Nothing if it never does. The
    /// server doesn't want those, and only gets one if it still has to be ended.
    pub ends: Option<String>,
    /// All that `gh` wrote, also what renews it. The server only stores it and brings it back.
    pub file: Secret,
}

/// Where `gh` may go. The server opens connections to nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Host {
    #[serde(rename = "github.com")]
    Web,
    #[serde(rename = "api.github.com")]
    Api,
}

impl Host {
    pub const ALL: [Self; 2] = [Self::Web, Self::Api];

    /// Always at port 443.
    pub fn name(self) -> &'static str {
        match self {
            Self::Web => "github.com",
            Self::Api => "api.github.com",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    /// The person said no at GitHub.
    Denied,
    /// Nobody entered the code in time.
    Expired,
    /// GitHub gave a login that never ends by itself. The keeper ends such a one at once.
    NeverEnds,
    /// GitHub can't be reached, or has trouble. Trying again can help. Nothing has changed, unless GitHub
    /// got the question and its answer was lost.
    Trouble,
    /// `gh` wrote something that the keeper doesn't know. The container's log says more.
    Unclear,
    /// Something else goes on with this connection.
    Busy,
    /// As many people sign in as may at once.
    Full,
    /// The container is about to end. The next one comes soon.
    Stopping,
    /// The server and this container have different versions of this file.
    Version,
}

/// It can't be printed by accident, so it never gets into a log or an error.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(a secret)")
    }
}

#[derive(Serialize)]
struct Sent<'a> {
    version: u32,
    #[serde(flatten)]
    ask: &'a Ask,
}

#[derive(Deserialize)]
struct Received {
    version: u32,
    #[serde(flatten)]
    rest: serde_json::Value,
}

pub async fn ask<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    ask: &Ask,
) -> io::Result<Answer> {
    let sent = Sent {
        version: VERSION,
        ask,
    };
    send(stream, &sent).await?;
    next(stream).await
}

/// The second answer to [`Ask::SignIn`].
pub async fn next<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Answer> {
    receive(stream, LONGEST_ANSWER).await
}

/// Reads what the server wants. Returns nothing after it refused a server with another version.
pub async fn asked<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S) -> io::Result<Option<Ask>> {
    let Received { version, rest } = receive(stream, LONGEST_ASK).await?;
    let ask = serde_json::from_value(rest).map_err(unclear);
    let is_always_the_same = matches!(ask, Ok(Ask::Held | Ask::Saved { .. }));
    if version != VERSION && !is_always_the_same {
        let why = Why::Version;
        answer(stream, &Answer::Refused { why }).await?;
        return Ok(None);
    }
    ask.map(Some)
}

pub async fn answer<S: AsyncWrite + Unpin>(stream: &mut S, answer: &Answer) -> io::Result<()> {
    send(stream, answer).await
}

async fn send<S: AsyncWrite + Unpin>(stream: &mut S, what: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(what)?;
    line.push(b'\n');
    stream.write_all(&line).await?;
    stream.flush().await
}

/// Leaves out the reason, because that can quote what arrived, also a login.
fn unclear(_: serde_json::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "this line makes no sense")
}

/// Takes nothing of what comes after the line, because that is for someone else. The caller says how
/// long this may take.
async fn receive<T: DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
    longest: usize,
) -> io::Result<T> {
    let mut line = Vec::new();
    loop {
        match stream.read_u8().await? {
            b'\n' => return serde_json::from_slice(&line).map_err(unclear),
            _ if line.len() == longest => return Err(io::ErrorKind::InvalidData.into()),
            byte => line.push(byte),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::io::duplex;

    use super::*;

    fn login() -> Login {
        Login {
            name: "alex".into(),
            token: Secret::new("gho_hush".into()),
            ends: Some("2026-12-30T13:25:49Z".into()),
            file: Secret::new("ghr_hush".into()),
        }
    }

    #[tokio::test]
    async fn what_follows_a_line_is_left_for_others() {
        let (mut server, mut keeper) = duplex(1024);
        let wants = Answer::Wants { host: Host::Api };
        let keep = async {
            assert_eq!(asked(&mut keeper).await.unwrap(), Some(Ask::Serve));
            answer(&mut keeper, &wants).await.unwrap();
            keeper.write_all(b"\x16\x03\x01").await.unwrap();
            drop(keeper);
        };
        let ask = async {
            assert_eq!(ask(&mut server, &Ask::Serve).await.unwrap(), wants);
            let mut rest = Vec::new();
            server.read_to_end(&mut rest).await.unwrap();
            assert_eq!(rest, b"\x16\x03\x01");
        };
        tokio::join!(keep, ask);
    }

    /// Or logins would get lost with an update.
    #[tokio::test]
    async fn another_version_only_gets_what_is_held() {
        let connection = Uuid::nil();
        let id = "00000000-0000-0000-0000-000000000000";
        let newer = VERSION + 1;
        for (line, asks) in [
            (json!({ "version": newer, "ask": "held" }), Some(Ask::Held)),
            (
                json!({ "version": newer, "ask": "saved", "connection": id }),
                Some(Ask::Saved { connection }),
            ),
            (json!({ "version": newer, "ask": "serve" }), None),
            (json!({ "version": newer, "ask": "somethingNew" }), None),
        ] {
            let (mut server, mut keeper) = duplex(1024);
            send(&mut server, &line).await.unwrap();
            assert_eq!(asked(&mut keeper).await.unwrap(), asks, "{line}");
            if asks.is_none() {
                let why = Why::Version;
                assert_eq!(next(&mut server).await.unwrap(), Answer::Refused { why });
            }
        }
        let held = Answer::Held {
            all: vec![Held {
                connection,
                login: login(),
            }],
        };
        assert_eq!(
            serde_json::to_value(held).unwrap(),
            json!({ "answer": "held", "all": [{ "connection": id, "login": {
                "name": "alex", "token": "gho_hush", "ends": "2026-12-30T13:25:49Z", "file": "ghr_hush",
            } }] })
        );
        assert_eq!(
            serde_json::to_value(Answer::Done).unwrap(),
            json!({ "answer": "done" })
        );
    }

    #[tokio::test]
    async fn a_line_without_an_end_is_refused() {
        let endless = vec![b' '; LONGEST_ASK + 1];
        let read = receive::<Ask>(&mut endless.as_slice(), LONGEST_ASK).await;
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn no_login_is_ever_printed() {
        let connection = Uuid::nil();
        let file = Secret::new("ghr_hush".into());
        let printed = format!(
            "{:?} {:?}",
            Answer::SignedIn { login: login() },
            Ask::Renew { connection, file }
        );
        assert!(!printed.contains("hush"), "{printed}");
        for line in [
            r#"{"answer":"renewed","login":"hush"}"#,
            r#"{"answer":"renewed","login":{"name":"alex","token":["hush"]}}"#,
            r#"{"answer":"hush"}"#,
        ] {
            let error = next(&mut format!("{line}\n").as_bytes()).await.unwrap_err();
            assert!(!format!("{error} {error:?}").contains("hush"), "{line}");
        }
    }

    #[test]
    fn hosts_are_called_as_they_are_sent() {
        for host in Host::ALL {
            assert_eq!(serde_json::to_value(host).unwrap(), json!(host.name()));
        }
    }
}
