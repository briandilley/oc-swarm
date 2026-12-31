//! How many things a message from a sandbox names. They are counted before it is decoded, because they take
//! more memory after that.

use prost::{
    DecodeError,
    encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field},
};

/// In one message. Our helper says 200 at most.
pub const MOST_THINGS: usize = 4096;

/// Where a `HelperReply` has lists, as the numbers of the fields that lead there.
const LISTS: &[&[u32]] = &[&[4, 1], &[11, 1], &[11, 2, 1], &[19, 1]];

/// Whether an encoded `HelperReply` has no more than that. One that can't be decoded doesn't count as
/// short, because decoding would only notice that after everything before it.
pub fn are_short(reply: &[u8]) -> bool {
    let mut left = MOST_THINGS;
    LISTS.iter().all(|list| count(reply, list, &mut left))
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
    use crate::v1::{
        Entries, Entry, HelperReply, Port, Ports, Programs, Terminal, Terminals, helper_reply::Body,
    };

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
            (entries(MOST_THINGS), entries(MOST_THINGS + 1)),
            (ports(MOST_THINGS), ports(MOST_THINGS + 1)),
            (terminals(MOST_THINGS - 5, 5), terminals(MOST_THINGS - 5, 6)),
            // Both would end up in the same list.
            (
                [entries(5), entries(MOST_THINGS - 5)].concat(),
                [entries(6), entries(MOST_THINGS - 5)].concat(),
            ),
        ] {
            assert!(are_short(&fits));
            assert!(!are_short(&one_more));
        }
        // What looks like a list in other fields is none.
        assert!(are_short(&reply(Body::Stdout(entries(100_000)))));
        assert!(are_short(&[]));
        // Cut off in the middle.
        let entries = entries(10);
        assert!(!are_short(&entries[..entries.len() - 1]));
    }

    /// So that no new list is forgotten.
    #[test]
    fn all_lists_of_helpers_are_known() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("proto");
        let compiled = protox::compile(["swarm/v1/sandbox.proto"], [folder]).unwrap();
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
        let mut left = vec![(".swarm.v1.HelperReply".to_owned(), Vec::new())];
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
        assert_eq!(found, LISTS);
    }
}
