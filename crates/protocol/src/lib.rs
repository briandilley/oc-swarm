//! What the parts of a swarm agree on: the messages in `proto/`, how a host
//! proves its identity, and which server addresses are safe.

pub mod address;
pub mod archive;
pub mod capacity;
pub mod fingerprint;
pub mod streams;

/// Raised when a change to the messages would break an older peer.
pub const PROTOCOL_VERSION: u32 = 20;

/// Where workers connect.
pub const WORKER_PATH: &str = "/worker";

/// The largest message that is accepted from most places.
pub const LARGEST_MESSAGE: usize = 1024 * 1024;

/// Workers accept more from the server, because it lists every sandbox at once.
pub const LARGEST_FROM_SERVER: usize = 64 * 1024 * 1024;

/// How many requests one host, and one sandbox, can work on at the same time.
pub const HOST_REQUESTS: usize = 512;
pub const SANDBOX_REQUESTS: usize = 128;

/// How many connections to the internet one sandbox can have at the same time.
pub const SANDBOX_CONNECTIONS: usize = 128;

/// How many times the worker can connect to one virtual machine at once. It needs one
/// connection, and shortly a second one when it connects again.
pub const VM_CONNECTIONS: usize = 8;

/// Where the helper offers its HTTP proxy, inside the sandbox only.
pub const PROXY_PORT: u16 = 3128;

/// Where agent daemons listen, inside their own containers only.
pub const AGENT_PORT: u16 = 4096;

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/swarm.v1.rs"));
}

/// The bytes a host signs to prove it holds its private key.
pub fn proof(nonce: &[u8], public_key: &[u8]) -> Vec<u8> {
    [b"oc-swarm host proof v1\0", nonce, public_key].concat()
}
