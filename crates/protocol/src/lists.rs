//! How many things a message from a sandbox or a host names. They are counted before it is decoded, because
//! they take more memory after that.

use prost::{
    DecodeError,
    encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field},
};

/// Lists that share one limit.
pub struct Lists {
    most: usize,
    /// Where they are, as the numbers of the fields that lead there.
    ways: &'static [&'static [u32]],
}

/// In a `HelperReply`. Our helper says 200 at most.
pub const OF_A_HELPER: &[Lists] = &[Lists {
    most: 4096,
    ways: &[&[4, 1], &[11, 1], &[11, 2, 1], &[19, 1]],
}];

/// In a `WorkerMessage`. A host with more of them couldn't name them in one message anyway.
pub const OF_A_WORKER: &[Lists] = &[
    // Sandboxes, backends, disks, programs and setups.
    Lists {
        most: 16 * 1024,
        ways: &[
            &[1, 9],
            &[2, 2, 5],
            &[3, 1],
            &[3, 2],
            &[5, 1],
            &[7, 4],
            &[8, 1],
        ],
    },
    // What each of these lists itself, such as images and refused connections.
    Lists {
        most: 100_000,
        ways: &[
            &[1, 8],
            &[1, 9, 3],
            &[1, 9, 5],
            &[1, 9, 9],
            &[1, 9, 12],
            &[3, 1, 5],
            &[5, 1, 3],
            &[5, 1, 5],
            &[5, 1, 9],
            &[5, 1, 12],
            &[8, 1, 6, 5],
        ],
    },
];

/// Whether an encoded message has no more than that. One that can't be decoded doesn't count as
/// short, because decoding would only notice that after everything before it.
pub fn are_short(message: &[u8], lists: &[Lists]) -> bool {
    lists.iter().all(|Lists { most, ways }| {
        let mut left = *most;
        ways.iter().all(|way| count(message, way, &mut left))
    })
}

fn count(mut message: &[u8], list: &[u32], left: &mut usize) -> bool {
    let Some((field, deeper)) = list.split_first() else {
        return true;
    };
    while !message.is_empty() {
        let Ok((tag, inner)) = next(&mut message) else {
            return false;
        };
        let Some(inner) = inner.filter(|_| tag == *field) else {
            continue;
        };
        if deeper.is_empty() {
            let Some(less) = left.checked_sub(1) else {
                return false;
            };
            *left = less;
        } else if !count(inner, deeper, left) {
            return false;
        }
    }
    true
}

/// The number of the next field, and what is in it if it can have fields of its own.
fn next<'a>(message: &mut &'a [u8]) -> Result<(u32, Option<&'a [u8]>), DecodeError> {
    let (tag, kind) = decode_key(message)?;
    if kind != WireType::LengthDelimited {
        skip_field(kind, tag, message, DecodeContext::default())?;
        return Ok((tag, None));
    }
    let start = *message;
    skip_field(kind, tag, message, DecodeContext::default())?;
    let mut inner = &start[..start.len() - message.len()];
    decode_varint(&mut inner)?;
    Ok((tag, Some(inner)))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use prost::Message;

    use super::*;
    use crate::LARGEST_MESSAGE;
    use crate::v1::{
        Entries, Entry, HelperReply, Port, Ports, Programs, Refused, SandboxReport, SandboxReports,
        Terminal, Terminals, WorkerMessage, helper_reply::Body, worker_message,
    };

    const MOST: usize = OF_A_HELPER[0].most;

    fn reply(body: Body) -> Vec<u8> {
        HelperReply { body: Some(body) }.encode_to_vec()
    }

    #[test]
    fn a_list_in_one_message_has_a_limit() {
        let entries = |count| {
            let entries = vec![Entry::default(); count];
            reply(Body::Entries(Entries { entries }))
        };
        let terminals = |count, names| {
            reply(Body::Terminals(Terminals {
                terminals: vec![Terminal::default(); count],
                programs: Some(Programs {
                    names: vec![String::new(); names],
                }),
            }))
        };
        let ports = |count| {
            reply(Body::Ports(Ports {
                ports: vec![Port::default(); count],
                more: true,
            }))
        };
        for (fits, one_more) in [
            (entries(MOST), entries(MOST + 1)),
            (ports(MOST), ports(MOST + 1)),
            (terminals(MOST - 5, 5), terminals(MOST - 5, 6)),
            // Both would end up in the same list.
            (
                [entries(5), entries(MOST - 5)].concat(),
                [entries(6), entries(MOST - 5)].concat(),
            ),
        ] {
            assert!(are_short(&fits, OF_A_HELPER));
            assert!(!are_short(&one_more, OF_A_HELPER));
        }
        // What looks like a list in other fields is none.
        assert!(are_short(
            &reply(Body::Stdout(entries(100_000))),
            OF_A_HELPER
        ));
        assert!(are_short(&[], OF_A_HELPER));
        // Cut off in the middle.
        let entries = entries(10);
        assert!(!are_short(&entries[..entries.len() - 1], OF_A_HELPER));
    }

    #[test]
    fn a_host_can_have_far_more_than_any_has() {
        let message = |sandboxes, refused| {
            let connection = Refused {
                destination: "example.org:443".into(),
                reason: "address".into(),
                count: 1,
                last_at: 1_800_000_000,
            };
            let one = SandboxReport {
                id: "00000000-0000-0000-0000-000000000000".into(),
                refused: vec![connection; refused],
                ..Default::default()
            };
            let reports = SandboxReports {
                reports: vec![one; sandboxes],
                ..Default::default()
            };
            let body = Some(worker_message::Body::SandboxReports(reports));
            WorkerMessage { body }.encode_to_vec()
        };
        // Four times as many sandboxes as the server keeps of deleted machines, and four times as many
        // connections as it shows of each.
        assert!(are_short(&message(4000, 0), OF_A_WORKER));
        assert!(are_short(&message(1000, 80), OF_A_WORKER));
        // These are too large for one message.
        assert!(message(1000, 80).len() > LARGEST_MESSAGE);
        let most = OF_A_WORKER[0].most;
        assert!(are_short(&message(most, 0), OF_A_WORKER));
        assert!(!are_short(&message(most + 1, 0), OF_A_WORKER));
        assert!(are_short(&message(1, OF_A_WORKER[1].most), OF_A_WORKER));
        assert!(!are_short(
            &message(1, OF_A_WORKER[1].most + 1),
            OF_A_WORKER
        ));
    }

    /// So that no new list is forgotten.
    #[test]
    fn all_lists_are_known() {
        assert_eq!(lists_in("sandbox", "HelperReply"), known(OF_A_HELPER));
        assert_eq!(lists_in("worker", "WorkerMessage"), known(OF_A_WORKER));
    }

    fn known(lists: &[Lists]) -> Vec<Vec<u32>> {
        let ways = lists.iter().flat_map(|one| one.ways);
        let mut ways: Vec<_> = ways.map(|way| way.to_vec()).collect();
        ways.sort();
        ways
    }

    fn lists_in(file: &str, message: &str) -> Vec<Vec<u32>> {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("proto");
        let compiled = protox::compile([format!("swarm/v1/{file}.proto")], [folder]).unwrap();
        let messages: Vec<_> = compiled
            .file
            .iter()
            .flat_map(|file| {
                let name = |one: &str| format!(".{}.{one}", file.package());
                file.message_type
                    .iter()
                    .map(move |one| (name(one.name()), one))
            })
            .collect();
        let mut found = Vec::new();
        let mut left = vec![(format!(".swarm.v1.{message}"), Vec::new())];
        while let Some((name, way)) = left.pop() {
            // Enums, and messages inside of others, aren't among them.
            let Some((_, message)) = messages.iter().find(|(one, _)| *one == name) else {
                continue;
            };
            for field in &message.field {
                let number = u32::try_from(field.number()).unwrap();
                let way = [way.clone(), vec![number]].concat();
                if format!("{:?}", field.label()) == "Repeated" {
                    found.push(way.clone());
                }
                left.push((field.type_name().to_owned(), way));
            }
        }
        found.sort();
        found
    }
}
