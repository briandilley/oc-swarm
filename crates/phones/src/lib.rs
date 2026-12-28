//! What the server and the container `phones` say to each other. That container has an OpenCode for
//! each person who uses the swarm from OpenCode Mobile, and a keeper that starts and ends them.
//!
//! The keeper listens on one Unix socket, which only the server can open. The server makes a new
//! connection for each thing that it wants, and both send one line of JSON. After [`Answer::Opened`]
//! and [`Answer::Asked`], the connection carries the bytes of HTTP/1.1, and the keeper doesn't look
//! at them. After all others, it ends.

use std::{fmt, io};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

/// Raise it with every change here. The keeper refuses a server with another one, because each can
/// be updated without the other.
pub const VERSION: u32 = 1;

/// Enough to name several thousand people.
const LONGEST_ASK: usize = 256 * 1024;
/// Neither side takes what the other says on trust. Answers are short, and end anything longer.
const LONGEST_ANSWER: usize = 16 * 1024;

/// What the server wants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "camelCase", deny_unknown_fields)]
pub enum Ask {
    /// What this container has and does. The answer is [`Answer::About`].
    About,
    /// A connection to the OpenCode of this person, which starts first if it doesn't run. The
    /// answer is [`Answer::Opened`], once it can list the person's sessions.
    Open { person: Uuid },
    /// Waits until one of the OpenCodes wants something from the server. The answer is
    /// [`Answer::Asked`], and from then on the server is the one that answers requests.
    Serve,
    /// Ends the OpenCode of this person with all its connections and deletes its folder. The
    /// answer is [`Answer::Done`] after that, also if there was nothing.
    Forget { person: Uuid },
    /// The same for everyone who isn't among these.
    Keep { people: Vec<Uuid> },
}

/// What the keeper says to that.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "answer",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Answer {
    About {
        /// The version of OpenCode, such as `2.6.7`.
        open_code: String,
        /// How many can run at once.
        most: u32,
        running: Vec<Uuid>,
    },
    Opened {
        /// For `Authorization: Basic`, with the name `opencode`. It changes with every start, and
        /// never reaches a phone.
        password: Password,
        /// Where each machine has a folder, as an absolute path.
        machines: String,
    },
    Asked {
        /// Whose OpenCode it is. The keeper knows that from the socket, whatever the OpenCode says.
        person: Uuid,
    },
    Done,
    Refused {
        why: Why,
    },
}

/// It can't be printed by accident, so it never gets into a log or an error.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Password(String);

impl Password {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    /// Only for the OpenCode that it belongs to.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(a password)")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    /// As many run as may, and all of them are in use.
    Full,
    /// It doesn't start. The container's log says more.
    Broken,
    /// The server and this container have different versions of this file.
    Version,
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
    receive(stream, LONGEST_ANSWER).await
}

/// Reads what the server wants. Returns nothing after it refused a server with another version.
pub async fn asked<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S) -> io::Result<Option<Ask>> {
    let Received { version, rest } = receive(stream, LONGEST_ASK).await?;
    if version != VERSION {
        let why = Why::Version;
        answer(stream, &Answer::Refused { why }).await?;
        return Ok(None);
    }
    Ok(Some(serde_json::from_value(rest).map_err(unclear)?))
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

/// Leaves out the reason, because that can quote what arrived, also a password.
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

    #[tokio::test]
    async fn what_follows_a_line_is_left_for_others() {
        let (mut server, mut keeper) = duplex(1024);
        let person = Uuid::new_v4();
        let opened = Answer::Opened {
            password: Password::new("secret".into()),
            machines: "/people/1/machines".into(),
        };
        let keep = async {
            assert_eq!(
                asked(&mut keeper).await.unwrap(),
                Some(Ask::Open { person })
            );
            answer(&mut keeper, &opened).await.unwrap();
            keeper.write_all(b"HTTP/1.1 200 OK").await.unwrap();
            drop(keeper);
        };
        let ask = async {
            let told = ask(&mut server, &Ask::Open { person }).await.unwrap();
            assert_eq!(told, opened);
            let mut rest = String::new();
            server.read_to_string(&mut rest).await.unwrap();
            assert_eq!(rest, "HTTP/1.1 200 OK");
        };
        tokio::join!(keep, ask);
    }

    #[tokio::test]
    async fn another_version_is_refused_whatever_it_wants() {
        let (mut server, mut keeper) = duplex(1024);
        let newer = json!({ "version": VERSION + 1, "ask": "somethingNew" });
        send(&mut server, &newer).await.unwrap();
        assert_eq!(asked(&mut keeper).await.unwrap(), None);
        let told: Answer = receive(&mut server, LONGEST_ANSWER).await.unwrap();
        assert_eq!(told, Answer::Refused { why: Why::Version });
    }

    #[tokio::test]
    async fn a_line_without_an_end_is_refused() {
        let endless = vec![b' '; LONGEST_ANSWER + 1];
        let read = receive::<Answer>(&mut endless.as_slice(), LONGEST_ANSWER).await;
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn no_password_is_ever_printed() {
        let opened = Answer::Opened {
            password: Password::new("hush".into()),
            machines: "/1".into(),
        };
        assert!(!format!("{opened:?}").contains("hush"));
        for line in [
            r#"{"answer":"opened","password":{"is":"hush"},"machines":"/1"}"#,
            r#"{"answer":"opened","password":"hush","machines":7}"#,
            r#"{"answer":"opened","password":"hush","machines":"/1","hush":"more"}"#,
            r#"{"answer":"hush"}"#,
        ] {
            let line = format!("{line}\n");
            let read = receive::<Answer>(&mut line.as_bytes(), LONGEST_ANSWER).await;
            let error = read.unwrap_err();
            assert!(!format!("{error} {error:?}").contains("hush"), "{line}");
        }
    }

    /// Stand-ins in other languages write these by hand.
    #[test]
    fn lines_look_like_this() {
        let person = Uuid::nil();
        let id = "00000000-0000-0000-0000-000000000000";
        let written = |ask: &Ask| {
            let version = VERSION;
            serde_json::to_value(Sent { version, ask }).unwrap()
        };
        assert_eq!(
            written(&Ask::Serve),
            json!({ "version": 1, "ask": "serve" })
        );
        assert_eq!(
            written(&Ask::Open { person }),
            json!({ "version": 1, "ask": "open", "person": id })
        );
        assert_eq!(
            written(&Ask::Keep {
                people: vec![person]
            }),
            json!({ "version": 1, "ask": "keep", "people": [id] })
        );
        let about = Answer::About {
            open_code: "2.6.7".into(),
            most: 6,
            running: vec![person],
        };
        assert_eq!(
            serde_json::to_value(about).unwrap(),
            json!({ "answer": "about", "openCode": "2.6.7", "most": 6, "running": [id] })
        );
        assert_eq!(
            serde_json::to_value(Answer::Refused { why: Why::Full }).unwrap(),
            json!({ "answer": "refused", "why": "full" })
        );
    }
}
