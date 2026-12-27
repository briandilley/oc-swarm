//! Messages exchanged between the parts of a swarm, generated from `proto/`.

/// Raised when a change to the messages would break an older peer.
pub const PROTOCOL_VERSION: u32 = 1;

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/swarm.v1.rs"));
}

#[cfg(test)]
mod tests {
    use super::{
        PROTOCOL_VERSION,
        v1::{WorkerHello, WorkerMessage, worker_message::Body},
    };
    use prost::Message;

    #[test]
    fn messages_survive_encoding() {
        let sent = WorkerMessage {
            body: Some(Body::Hello(WorkerHello {
                protocol_version: PROTOCOL_VERSION,
                worker_version: "0.1.0".into(),
            })),
        };
        let received = WorkerMessage::decode(sent.encode_to_vec().as_slice()).unwrap();
        assert_eq!(received, sent);
    }
}
