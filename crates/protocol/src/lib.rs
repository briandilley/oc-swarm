//! What the parts of a swarm agree on: the messages in `proto/`, how a host
//! proves its identity, and which server addresses are safe.

pub mod address;
pub mod archive;
pub mod capacity;
pub mod fingerprint;
pub mod lists;
pub mod names;
pub mod parts;
pub mod shares;
pub mod streams;

use std::net::Ipv4Addr;

/// Raise it with every change to the messages between the server and workers, or to what the
/// server and agent daemons say to each other. Daemons and helpers come with the worker, so this
/// one number says what all of them know. Which worker a daemon needs at least is in
/// `agent/label.mjs`, and doesn't rise with this.
pub const PROTOCOL_VERSION: u32 = 49;

/// In place of that number, from a worker that only asks for the server's version before it joins. No server
/// ever lets it in, so older ones refuse it too.
pub const ONLY_ASKS: u32 = 0;

/// Workers from this version on are let in, so that hosts can be updated after their server.
///
/// Raise it to the new `PROTOCOL_VERSION` when an older worker would get something wrong. It
/// skips fields that it doesn't know and says nothing, so this is needed above all when a new
/// field restricts something, such as what a sandbox may reach. It is also needed when a daemon
/// can't read a request any more. Leave it when older workers only lack something new that they
/// refuse or that nobody can ask them for.
///
/// `oldest/` has what this version says and understands, and tests compare that with today.
pub const OLDEST_WORKER: u32 = 27;

/// Where workers connect.
pub const WORKER_PATH: &str = "/worker";

/// The name of the backend whose sandboxes run in accounts directly on the host. Nothing runs there
/// before an administrator has turned it on for that host.
pub const ACCOUNTS: &str = "accounts";

/// The largest message that is accepted from most places.
pub const LARGEST_MESSAGE: usize = 1024 * 1024;

/// Workers accept more from the server, because it lists every sandbox at once.
pub const LARGEST_FROM_SERVER: usize = 64 * 1024 * 1024;

/// How many requests one host, and one sandbox, can work on at the same time.
pub const HOST_REQUESTS: usize = 512;
pub const SANDBOX_REQUESTS: usize = 128;

/// How many programs on one host, and in one sandbox, can wait for a login at the same time.
pub const HOST_QUESTIONS: usize = 128;
pub const SANDBOX_QUESTIONS: usize = 4;

/// The same for requests to shared models, which can take minutes. So logins never wait for them.
/// As many again go the other way, to model servers that the host reaches, besides
/// [`HOST_REQUESTS`].
pub const HOST_MODEL_REQUESTS: usize = 128;
pub const SANDBOX_MODEL_REQUESTS: usize = 16;
/// The same for the agents of all people on one host, and of one person there. Programs in
/// sandboxes can't take these.
pub const HOST_AGENT_REQUESTS: usize = 128;
pub const AGENT_REQUESTS: usize = 32;

/// Every request to a model server has this. The swarm's own server refuses it, whichever name
/// or proxy it came through, so nobody can send it to itself.
pub const TO_MODEL_SERVER: &str = "x-swarm-to-model-server";

/// The worker's answer has this if the model server gave none.
pub const NO_MODEL_SERVER: &str = "x-swarm-no-model-server";

/// How many connections to the internet one sandbox can have at the same time.
pub const SANDBOX_CONNECTIONS: usize = 128;

/// How many times the worker can connect to one virtual machine at once. It needs one
/// connection, and shortly a second one when it connects again.
pub const VM_CONNECTIONS: usize = 8;

/// How many connections programs in one sandbox can have at the same time without the
/// proxy. As many of them can each make the worker keep 256 KB.
pub const PROGRAM_CONNECTIONS: usize = 256;

/// What the worker asks of a virtual machine's network, and what that answers once it has
/// started. The second answer continues with the reason.
pub const NORMAL_NETWORK: &str = "network";
pub const PROXY_NETWORK: &str = "proxy-network";
pub const READY: &str = "ready";
pub const ONLY_PROXY: &str = "ready with only the proxy: ";
/// What the helper in a container says before it is ready, once it waits for its network device.
pub const WAITING: &str = "waiting";

/// Who holds the network device of a container. Nothing else there runs as this user, so nothing
/// else can take it, apart from root in sandboxes where agents are that. Docker with user namespaces only knows numbers below 65536.
pub const DEVICE_USER: u32 = 64998;

/// Where virtual machines ask for names. With the normal network, the worker passes that on
/// to the host's own name servers. Otherwise the helper answers by itself. Nothing on any real
/// network has an address like this.
pub const NAME_SERVER: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 53);

/// Where the helper offers its HTTP proxy, inside the sandbox only.
pub const PROXY_PORT: u16 = 3128;

/// Why that proxy refuses what an administrator could approve. It has other reasons too.
pub const NOT_APPROVED: &str = "it isn't an approved destination for this machine.";

/// Says what in a sandbox needs this port for the swarm itself, if anything does. Nobody can open
/// such a port, and lists leave it out. All such ports belong here.
pub fn own_port(port: u16, with_proxy: bool) -> Option<String> {
    let user = match port {
        PROXY_PORT if with_proxy => "The sandbox's proxy uses",
        MODELS_PORT => "Shared models use",
        _ => return None,
    };
    Some(format!("{user} port {port}."))
}

/// Tells the helper to leave that out, because the sandbox has the normal network.
pub const NO_PROXY: &str = "no-proxy";

/// Tells the helper that others use the same computer, so its ports and sockets aren't only for
/// this sandbox. All that the sandbox has for itself is its user number and its folders. It has the
/// normal network too.
pub const SHARES_COMPUTER: &str = "shares-computer";

/// Follows that if an agent daemon runs there. Everybody on the computer could open its port, so the
/// helper has it use a socket in its home folder instead, and leads whoever asks for [`AGENT_PORT`]
/// there. This tells the daemon where.
pub const AGENT_DAEMON: &str = "agent-daemon";
pub const AGENT_SOCKET: &str = "SWARM_AGENT_SOCKET";

/// What the helper connects to in the same way as to the internet, to reach the part of the
/// server that gives out logins. No other name can end like this.
pub const LOGINS: &str = "logins.swarm";

/// The same for the part that lets sandboxes use shared models.
pub const MODELS: &str = "models.swarm";

/// Where the helper offers those, inside the sandbox only, and what tells programs there.
pub const MODELS_PORT: u16 = 3129;
pub const MODELS_URL: &str = "SWARM_MODELS_URL";

/// Git's settings for the whole system in every sandbox. The second file has the name and email
/// for commits. Everything that people set themselves counts more than both.
pub const GIT_SETTINGS: &str = "[include]\n\tpath = /etc/gitconfig\n\tpath = ~/.swarm-git\n";
/// In the home folder.
pub const GIT_AUTHOR: &str = ".swarm-git";

/// Tells the helper where the workspace is, if it isn't in the usual place.
pub const WORKSPACE: (&str, &str) = ("SWARM_WORKSPACE", "/workspace");

/// Where agent daemons listen, inside their own containers only. Elsewhere it is [`AGENT_SOCKET`].
pub const AGENT_PORT: u16 = 4096;

/// What a host and a server on one computer have in common until that starts again. Containers have
/// it too, but virtual machines don't. Empty if there is none.
pub fn boot_id() -> String {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
    id.trim().to_owned()
}

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/swarm.v1.rs"));
}

/// The bytes a host signs to prove it holds its private key.
pub fn proof(nonce: &[u8], public_key: &[u8]) -> Vec<u8> {
    [b"oc-swarm host proof v1\0", nonce, public_key].concat()
}
