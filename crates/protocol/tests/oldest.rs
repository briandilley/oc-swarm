//! What workers of version `OLDEST_WORKER` say and understand is saved in `oldest/`.

use std::{collections::BTreeMap, fs, path::Path};

use prost::Message;
use swarm_protocol::{OLDEST_WORKER, v1};

/// Everything that matters for what is sent, such as `swarm.v1.Limits 1` and what that is.
fn messages(folder: &Path) -> BTreeMap<String, String> {
    let files = fs::read_dir(folder.join("swarm/v1")).unwrap();
    let files = files.map(|file| Path::new("swarm/v1").join(file.unwrap().file_name()));
    let compiled = protox::compile(files, [folder]).unwrap();
    let mut all = BTreeMap::new();
    for file in compiled.file {
        let package = file.package().to_owned();
        for one in &file.enum_type {
            for value in &one.value {
                let place = format!("{package}.{} {}", one.name(), value.number());
                all.insert(place, value.name().to_owned());
            }
        }
        let mut left: Vec<_> = file
            .message_type
            .into_iter()
            .map(|message| (package.clone(), message))
            .collect();
        while let Some((parent, message)) = left.pop() {
            let name = format!("{parent}.{}", message.name());
            all.insert(name.clone(), "message".into());
            for field in &message.field {
                let group = field.oneof_index.map(|index| {
                    let group = &message.oneof_decl[usize::try_from(index).unwrap()];
                    group.name().to_owned()
                });
                let what = format!(
                    "{:?} {:?} {} {} {group:?}",
                    field.label(),
                    field.r#type(),
                    field.type_name(),
                    field.name()
                );
                all.insert(format!("{name} {}", field.number()), what);
            }
            for one in &message.enum_type {
                for value in &one.value {
                    let place = format!("{name}.{} {}", one.name(), value.number());
                    all.insert(place, value.name().to_owned());
                }
            }
            let nested = message.nested_type.into_iter();
            left.extend(nested.map(|message| (name.clone(), message)));
        }
    }
    all
}

/// All that `oldest/27` has of it.
#[derive(Clone, PartialEq, Message)]
struct RejectedBefore {
    #[prost(int32, tag = "1")]
    reason: i32,
    #[prost(uint32, tag = "2")]
    protocol_version: u32,
}

/// A worker that is too old for the server is the one that gets this, so it has to read it although it has a newer field.
#[test]
fn an_older_worker_reads_a_refusal_with_the_servers_version() {
    let reason = v1::rejected::Reason::ProtocolVersion.into();
    let now = v1::Rejected {
        reason,
        protocol_version: 99,
        server_version: "9.0.0".into(),
    };
    let read = RejectedBefore::decode(now.encode_to_vec().as_slice()).unwrap();
    let as_before = RejectedBefore {
        reason,
        protocol_version: 99,
    };
    assert_eq!(read, as_before);
    // And from an older server, it is empty.
    let read = v1::Rejected::decode(as_before.encode_to_vec().as_slice()).unwrap();
    assert_eq!(read.server_version, "");
}

#[test]
fn the_oldest_workers_still_understand_the_messages() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let saved = fs::read_dir(here.join("oldest")).unwrap();
    let saved: Vec<_> = saved.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(
        saved,
        [OLDEST_WORKER.to_string().as_str()],
        "`oldest/` has to have what version {OLDEST_WORKER} says, and only that. See its README."
    );
    let (now, then) = (
        messages(&here.join("proto")),
        messages(&here.join("oldest").join(&saved[0])),
    );
    assert!(then.len() > 100, "{then:?}");
    let changed: Vec<_> = then
        .iter()
        .filter(|(place, what)| now.get(*place) != Some(*what))
        .map(|(place, what)| format!("{place} was {what} and is {:?}", now.get(place)))
        .collect();
    assert!(
        changed.is_empty(),
        "workers of version {OLDEST_WORKER} are still let in, and would get these wrong. Add new \
         fields instead, or raise `OLDEST_WORKER`: {changed:#?}"
    );
}
