//! Ports that programs in a sandbox listen on, such as a development server. Only the owner of the
//! sandbox learns of them, and listing them opens none.

use swarm_protocol::v1::{self, ListPorts, helper_reply::Body, helper_request::Body as Request};
use uuid::Uuid;

use crate::{
    files::visible,
    identity::SignedIn,
    lasting::Lasting,
    sandboxes::{Denied, Sandboxes},
};

/// The helper keeps to these too, but what comes from a sandbox isn't trusted.
const MOST_LISTED: usize = 200;
const LONGEST_COMMAND: usize = 200;

pub const WORKER_TOO_OLD: &str = "The worker on this host is too old for ports and previews. An \
     administrator has to update it first.";

#[derive(Clone)]
pub struct Ports {
    sandboxes: Sandboxes,
    lasting: Lasting,
}

#[derive(serde::Serialize)]
pub struct Listed {
    ports: Vec<Port>,
    /// Whether some were left out.
    more: bool,
}

#[derive(serde::Serialize)]
struct Port {
    number: u16,
    /// Empty if nobody can tell. The program chooses this text itself.
    command: String,
}

impl Ports {
    pub fn new(sandboxes: Sandboxes, lasting: Lasting) -> Self {
        Self { sandboxes, lasting }
    }

    pub async fn list(&self, by: &SignedIn, sandbox: Uuid) -> sqlx::Result<Result<Listed, Denied>> {
        let host = match self.sandboxes.host_of_running(by, sandbox).await? {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        if self.sandboxes.hosts.is_too_old_for_ports(host) {
            return Ok(Denied::unavailable(WORKER_TOO_OLD));
        }
        let request = Request::ListPorts(ListPorts {});
        let answer = self.sandboxes.hosts.ask(host, sandbox, by.user_id, request);
        Ok(
            match self.lasting.while_allowed(by, sandbox, answer).await {
                Ok(Body::Ports(all)) => Ok(all.into()),
                Ok(_) => Denied::unavailable("The sandbox gave an answer that makes no sense."),
                Err(problem) => Err(Denied::Unavailable(problem)),
            },
        )
    }
}

impl From<v1::Ports> for Listed {
    fn from(all: v1::Ports) -> Self {
        let more = all.more || all.ports.len() > MOST_LISTED;
        let port = |port: v1::Port| {
            let number = u16::try_from(port.number).ok().filter(|port| *port > 0)?;
            let start: String = port.command.chars().take(LONGEST_COMMAND).collect();
            Some(Port {
                number,
                command: visible(start.as_bytes()),
            })
        };
        let mut ports: Vec<_> = all.ports.into_iter().filter_map(port).collect();
        // The page tells them apart by their number.
        ports.sort_by_key(|port| port.number);
        ports.dedup_by_key(|port| port.number);
        ports.truncate(MOST_LISTED);
        Self { ports, more }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hostile_list_stays_short_and_readable() {
        let port = |number, command: &str| v1::Port {
            number,
            command: command.into(),
        };
        let mut ports = vec![
            port(70_000, "too high"),
            port(0, "none"),
            port(3000, "node \u{1b}[2J\u{202e}server.js"),
            port(3000, "twice"),
            port(80, &"x".repeat(5000)),
        ];
        let few: Listed = v1::Ports {
            ports: ports.clone(),
            more: false,
        }
        .into();
        assert!(!few.more);
        let numbers: Vec<_> = few.ports.iter().map(|port| port.number).collect();
        assert_eq!(numbers, [80, 3000]);
        assert_eq!(few.ports[0].command.len(), LONGEST_COMMAND);
        let command = &few.ports[1].command;
        assert_eq!(command, "node [U+001B][2J[U+202E]server.js");

        ports.extend((10_000..20_000).map(|number| port(number, "")));
        let many: Listed = v1::Ports { ports, more: false }.into();
        assert!(many.more);
        assert_eq!(many.ports.len(), MOST_LISTED);
    }
}
